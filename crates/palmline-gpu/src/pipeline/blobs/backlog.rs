//! The bytes of blobs given to the writers and not written yet: bounded,
//! and read by the pipeline workers to pace queued work.
//!
//! Admission ([`Backlog::admit`]) never blocks: past [`PENDING_WRITE_BYTES_CAP`]
//! a blob is not written (counted, said once), the pipeline stays usable and
//! is compiled again by a later run. The pipeline workers do not take queued
//! work (nothing waits for it yet) while the bytes stand at
//! [`PENDING_WRITE_PACE_BYTES`] or more ([`WriterPace::Wait`]), and take it
//! one at a time again once that has lasted [`WRITER_STALL_TIMEOUT`]
//! ([`WriterPace::Stalled`]): a stalled disk never holds the warmup or the
//! world's load for good. Work a draw or dispatch asks for is never paced.
//!
//! The once-only warnings are only recorded where they happen (a worker
//! with the queue's lock held, a compile): said by [`Backlog::emit_pending_warnings`]
//! from the progress thread and the end, so that a slow log never holds a
//! worker or the title.
//!
//! Lock order: `Store::pending` -> [`Backlog`]'s state; the wake of the
//! workers (`on_room`, `super::super::make::wake_workers`, which takes the
//! workers' queue) only with neither held.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::{AcqRel, Acquire, Relaxed, Release}};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The most bytes of blobs queued for the writers or being written: a burst
/// of compiles while the disk is slow keeps no more than this in memory.
pub(super) const PENDING_WRITE_BYTES_CAP: u64 = 256 << 20;

/// The bytes queued and being written at which the workers stop taking
/// queued work ([`WriterPace::Wait`]): 64 MiB under the cap for compiles
/// running then and for asked-for work before any blob is left unwritten.
pub(super) const PENDING_WRITE_PACE_BYTES: u64 = 192 << 20;

/// How long the bytes may stay at [`PENDING_WRITE_PACE_BYTES`] or more before
/// queued work goes on one pipeline at a time ([`WriterPace::Stalled`]).
pub(super) const WRITER_STALL_TIMEOUT: Duration = Duration::from_secs(2);

/// What the writers' backlog tells the pipeline workers about queued work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WriterPace {
    /// Under the pacing mark (or the run is ending): queued work up to its share.
    Open,
    /// At the mark, for at most this much longer: no queued work is taken.
    Wait(Duration),
    /// At the mark past [`WRITER_STALL_TIMEOUT`]: queued work one at a time.
    Stalled,
}

/// What [`Backlog::admit`] did with a blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Admitted {
    /// Its bytes are counted in: it goes to the writers.
    Queued,
    /// Not written: with it the backlog would pass the cap.
    Full,
    /// Not written: it alone is larger than the cap.
    Oversized,
}

struct State {
    /// Bytes of the blobs admitted and not finished yet.
    bytes: u64,
    /// The most there were at once.
    peak: u64,
    /// Since when the bytes stand at the pacing mark, unbroken.
    paced_since: Option<Instant>,
    /// The run is ending ([`Backlog::release_with`]): no worker paces any more.
    released: bool,
    #[cfg(test)]
    skipped_full: u64,
    #[cfg(test)]
    skipped_oversized: u64,
}

/// Whether queued work waits for the writers: `bytes` at `mark` or more.
fn must_wait(s: &State, mark: u64) -> bool {
    !s.released && s.bytes > 0 && s.bytes >= mark
}

pub(crate) struct Backlog {
    state: Mutex<State>,
    /// The pacing mark ([`PENDING_WRITE_PACE_BYTES`]).
    mark: u64,
    stall_timeout: Duration,
    /// `must_wait` as last seen under the lock: a worker below the mark
    /// takes no lock ([`Backlog::pace_at`]).
    full: AtomicBool,
    /// The once-only warnings recorded and not said yet: 0 none, else the
    /// number to say plus one; `u64::MAX` once said.
    stall_warning: AtomicU64,
    full_warning: AtomicU64,
    oversized_warning: AtomicU64,
    /// The cap said with the oversized warning; stored before it.
    oversized_cap_mib: AtomicU64,
}

impl Backlog {
    pub(super) const fn new() -> Self {
        Self::with_pacing(PENDING_WRITE_PACE_BYTES, WRITER_STALL_TIMEOUT)
    }

    pub(super) const fn with_pacing(mark: u64, stall_timeout: Duration) -> Self {
        Self {
            state: Mutex::new(State {
                bytes: 0,
                peak: 0,
                paced_since: None,
                released: false,
                #[cfg(test)]
                skipped_full: 0,
                #[cfg(test)]
                skipped_oversized: 0,
            }),
            mark,
            stall_timeout,
            full: AtomicBool::new(false),
            stall_warning: AtomicU64::new(0),
            full_warning: AtomicU64::new(0),
            oversized_warning: AtomicU64::new(0),
            oversized_cap_mib: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Counts `len` bytes in against `cap`, or refuses them without
    /// blocking: [`Admitted::Oversized`] for more than `cap` alone,
    /// [`Admitted::Full`] when the backlog would pass it. Counted in until
    /// [`Backlog::finish_with`].
    pub(super) fn admit(&self, len: u64, cap: u64) -> Admitted {
        let mut s = self.lock();
        if len > cap {
            #[cfg(test)]
            {
                s.skipped_oversized += 1;
            }
            if self.oversized_warning.load(Relaxed) == 0 {
                self.oversized_cap_mib.store(cap >> 20, Relaxed);
                // Release: read after the Acquire in `emit_pending_warnings`.
                let _ = self.oversized_warning.compare_exchange(0, len.saturating_add(1).min(u64::MAX - 1), Release, Relaxed);
            }
            return Admitted::Oversized;
        }
        if len > cap.saturating_sub(s.bytes) {
            #[cfg(test)]
            {
                s.skipped_full += 1;
            }
            let _ = self.full_warning.compare_exchange(0, cap.saturating_add(1).min(u64::MAX - 1), Release, Relaxed);
            return Admitted::Full;
        }
        s.bytes += len;
        s.peak = s.peak.max(s.bytes);
        let full = must_wait(&s, self.mark);
        if full && s.paced_since.is_none() {
            s.paced_since = Some(Instant::now());
        }
        // Release: pairs with the Acquire in `pace_at`.
        self.full.store(full, Release);
        Admitted::Queued
    }

    /// `len` bytes admitted are written (or failed, or never sent): counted
    /// out. `on_room` runs with no lock held if that took the backlog under
    /// the pacing mark.
    pub(super) fn finish_with(&self, len: u64, on_room: impl FnOnce()) {
        let wake = {
            let mut s = self.lock();
            s.bytes = s.bytes.saturating_sub(len);
            let full = must_wait(&s, self.mark);
            if !full {
                s.paced_since = None;
            }
            self.full.swap(full, Release) && !full
        };
        if wake {
            on_room();
        }
    }

    /// What queued work may do now, at `now`. Takes no lock under the mark
    /// and never logs: a worker calls it with the workers' queue held.
    pub(super) fn pace_at(&self, now: Instant) -> WriterPace {
        if !self.full.load(Acquire) {
            return WriterPace::Open;
        }
        let mut s = self.lock();
        if !must_wait(&s, self.mark) {
            s.paced_since = None;
            self.full.store(false, Release);
            return WriterPace::Open;
        }
        let since = *s.paced_since.get_or_insert(now);
        let elapsed = now.saturating_duration_since(since);
        if elapsed >= self.stall_timeout {
            let _ = self.stall_warning.compare_exchange(0, s.bytes.saturating_add(1).min(u64::MAX - 1), Release, Relaxed);
            WriterPace::Stalled
        } else {
            WriterPace::Wait(self.stall_timeout - elapsed)
        }
    }

    pub(super) fn pace(&self) -> WriterPace {
        self.pace_at(Instant::now())
    }

    /// The run is ending: no worker paces for the writers any more; `on_room`
    /// wakes those waiting, with no lock held. The cap still holds.
    pub(super) fn release_with(&self, on_room: impl FnOnce()) {
        {
            let mut s = self.lock();
            s.released = true;
            s.paced_since = None;
            self.full.store(false, Release);
        }
        on_room();
    }

    /// Says the once-only warnings recorded since ([`Backlog::admit`],
    /// [`Backlog::pace_at`]), each once a run; how many it said. Called with
    /// no lock held.
    pub(super) fn emit_pending_warnings(&self) -> usize {
        let take = |cell: &AtomicU64| {
            let cur = cell.load(Acquire);
            (cur != 0 && cur != u64::MAX && cell.compare_exchange(cur, u64::MAX, AcqRel, Relaxed).is_ok())
                .then(|| cur - 1)
        };
        let mut said = 0;
        if let Some(bytes) = take(&self.stall_warning) {
            tracing::warn!(
                queued_mib = bytes >> 20,
                stall_ms = self.stall_timeout.as_millis() as u64,
                "pipeline blobs: the writers made no room, queued pipelines go on one at a time, the write cap kept \
                 (said once)"
            );
            said += 1;
        }
        if let Some(cap) = take(&self.full_warning) {
            tracing::warn!(
                cap_mib = cap >> 20,
                "pipeline blobs: the writers' queue is full, a blob is not written (said once); its pipeline is \
                 usable and compiled again by a later run"
            );
            said += 1;
        }
        if let Some(bytes) = take(&self.oversized_warning) {
            tracing::warn!(
                bytes,
                cap_mib = self.oversized_cap_mib.load(Relaxed),
                "pipeline blobs: a blob is larger than the writers' queue may hold, it is not written (said once); \
                 its pipeline is usable and compiled again by a later run"
            );
            said += 1;
        }
        said
    }

    /// Bytes now, the most at once, and whether queued work waits now.
    pub(super) fn now(&self) -> (u64, u64, bool) {
        let s = self.lock();
        (s.bytes, s.peak, must_wait(&s, self.mark))
    }

    #[cfg(test)]
    fn skipped(&self) -> (u64, u64) {
        let s = self.lock();
        (s.skipped_full, s.skipped_oversized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cap of a few bytes, so that the tests' blobs stay small.
    const CAP: u64 = 100;

    #[test]
    fn pace_waits_at_the_mark_goes_on_after_a_stall_and_opens_on_finish() {
        let stall = Duration::from_secs(2);
        let backlog = Backlog::with_pacing(CAP, stall);
        let t0 = Instant::now();
        assert_eq!(backlog.admit(60, CAP), Admitted::Queued);
        assert_eq!(backlog.pace_at(t0), WriterPace::Open);
        assert!(!backlog.now().2);

        // At the mark: a wait, bounded.
        assert_eq!(backlog.admit(40, CAP), Admitted::Queued);
        assert!(backlog.now().2);
        let t1 = Instant::now();
        match backlog.pace_at(t1) {
            WriterPace::Wait(rest) => assert!(rest > Duration::ZERO && rest <= stall),
            other => panic!("expected a wait at the mark, got {other:?}"),
        }
        // No room made for the stall's time: one at a time, never stuck.
        assert_eq!(backlog.pace_at(t1 + stall), WriterPace::Stalled);

        // One written: under the mark again, the workers woken once.
        let mut woke = 0usize;
        backlog.finish_with(60, || woke += 1);
        assert_eq!(woke, 1);
        assert_eq!(backlog.now(), (40, 100, false));
        assert_eq!(backlog.pace_at(Instant::now()), WriterPace::Open);
        // Already under it: no wake.
        backlog.finish_with(40, || woke += 1);
        assert_eq!(woke, 1);
        assert_eq!(backlog.now().0, 0);
    }

    #[test]
    fn past_the_cap_a_blob_is_refused_without_blocking_and_the_bytes_stay_bounded() {
        let backlog = Backlog::new();
        assert_eq!(backlog.admit(60, CAP), Admitted::Queued);
        assert_eq!(backlog.admit(50, CAP), Admitted::Full);
        assert_eq!(backlog.now().0, 60);
        // One that fits is still taken, up to the cap exactly.
        assert_eq!(backlog.admit(40, CAP), Admitted::Queued);
        assert_eq!(backlog.now().0, 100);
        assert_eq!(backlog.admit(1, CAP), Admitted::Full);
        assert_eq!(backlog.now().0, 100);
        assert_eq!(backlog.skipped(), (2, 0));
    }

    #[test]
    fn a_blob_larger_than_the_cap_is_refused_and_counts_no_bytes() {
        let backlog = Backlog::new();
        assert_eq!(backlog.admit(CAP + 1, CAP), Admitted::Oversized);
        assert_eq!(backlog.now().0, 0);
        assert_eq!(backlog.admit(40, CAP), Admitted::Queued);
        assert_eq!(backlog.admit(CAP + 5, CAP), Admitted::Oversized);
        assert_eq!(backlog.now().0, 40);
        assert_eq!(backlog.skipped(), (0, 2));
        // Recorded, said once each, then never again.
        assert_eq!(backlog.emit_pending_warnings(), 1);
        assert_eq!(backlog.admit(CAP + 1, CAP), Admitted::Oversized);
        assert_eq!(backlog.emit_pending_warnings(), 0);
    }

    #[test]
    fn the_end_lets_waiting_workers_go_on() {
        let backlog = Backlog::with_pacing(CAP, Duration::from_secs(60));
        assert_eq!(backlog.admit(CAP, CAP), Admitted::Queued);
        assert!(matches!(backlog.pace(), WriterPace::Wait(_)));
        let mut woke = 0usize;
        backlog.release_with(|| woke += 1);
        assert_eq!(woke, 1, "the end wakes waiting workers");
        assert_eq!(backlog.pace(), WriterPace::Open);
        // The cap still holds; no worker waits for it any more.
        assert_eq!(backlog.admit(1, CAP), Admitted::Full);
        backlog.finish_with(CAP, || {});
        assert_eq!(backlog.admit(CAP, CAP), Admitted::Queued);
        assert!(!backlog.now().2);
        assert_eq!(backlog.pace(), WriterPace::Open);
    }
}
