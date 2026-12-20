//! How long the card worked on submissions, and how far presents run ahead of the card.

use std::sync::Mutex;
use std::sync::atomic::Ordering;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

use super::moments::now_us;

/// Time spent in submissions since the last frame-rate line, in
/// microseconds: preparing them on the CPU (title memory copies, texture
/// detiling), then waiting for the GPU.
pub(super) static SUBMISSION_US: [std::sync::atomic::AtomicU64; 2] =
    [std::sync::atomic::AtomicU64::new(0), std::sync::atomic::AtomicU64::new(0)];

/// After submissions: shader-written ranges compared and copied back into
/// title memory (microseconds, bytes that differed), since the last
/// frame-rate line.
pub(super) static COPY_BACK: [std::sync::atomic::AtomicU64; 2] =
    [std::sync::atomic::AtomicU64::new(0), std::sync::atomic::AtomicU64::new(0)];

/// The card's clock, for the frame line of every run, in microseconds since
/// the last one: how long the card had nothing of ours queued on either
/// host queue; how much of that while the thread that holds the submission
/// lock was working (the card idle behind us: preparing and copying back
/// are done with the card standing); how long that thread stood waiting for
/// the card; how long both host queues had something of ours to run with
/// neither standing at a wait for the other (the card could run both); and
/// per queue how long it stood at a wait for the other ([`card_clock_held`]).
///
/// Every send of lists to a queue is followed by a signal, on the host's own
/// fence for that queue ([`Host::signal`]) or, for the few sends made
/// without the submission lock, on a fence of the send's own
/// ([`Host::card_sent_own`]): the clock is told of each and adds none. A
/// thread of the clock per queue waits for the newest of them and notes the
/// moment the card reached it with nothing newer sent; the next send to that
/// queue ends that queue's idle stretch. Lists sent with their signal still
/// to come count from that signal, which follows within the submission.
pub(super) static CARD_CLOCK_US: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];

/// Of the thread that holds the submission lock: the microseconds it has
/// worked so far (preparing, copying back; not its waits for the card), and
/// since when it works now ([`now_us`] plus one; 0: it does not).
static WORKING: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// The thread that holds the submission lock starts (`on`) or stops
/// working; whether it worked until now.
pub(super) fn working(on: bool) -> bool {
    let now = now_us() + 1;
    let since = WORKING[1].swap(if on { now } else { 0 }, Ordering::Relaxed);
    if since != 0 {
        WORKING[0].fetch_add(now.saturating_sub(since), Ordering::Relaxed);
    }
    since != 0
}

/// [`WORKING`] as of now: microseconds worked so far.
pub(super) fn worked() -> u64 {
    let since = WORKING[1].load(Ordering::Relaxed);
    let now = if since != 0 { (now_us() + 1).saturating_sub(since) } else { 0 };
    WORKING[0].load(Ordering::Relaxed) + now
}

/// The thread that holds the submission lock stood waiting for the card
/// from `since` until now ([`CARD_CLOCK_US`]).
pub(super) fn stood(since: std::time::Instant) {
    CARD_CLOCK_US[2].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
}

/// What [`CARD_CLOCK_US`] is measured with.
pub(super) struct CardClock {
    /// The host's own fence per host queue ([`Host::fences`]): what its
    /// sends are followed by, and what a queue's wait for the other names.
    pub(super) host: [ID3D12Fence; 2],
    pub(super) state: Mutex<ClockState>,
    /// Per queue: something was sent to it while it was idle.
    pub(super) sent: [std::sync::Condvar; 2],
    /// Per queue: a wait for the other queue was put on it.
    pub(super) waits: [std::sync::Condvar; 2],
}

/// [`CardClock`]'s state.
pub(super) struct ClockState {
    /// The highest value of each queue's host fence the clock was told of.
    pub(super) sent: [u64; 2],
    /// Per queue, the fences of their own that sends were followed by, with
    /// their values, until the watching thread takes them.
    pub(super) own: [Vec<(ID3D12Fence, u64)>; 2],
    /// Per queue, true if its watching thread or event could not be created,
    /// so `own[queue]` is never drained and must not accumulate fences.
    pub(super) unwatched: [bool; 2],
    /// Sends told of so far, of either sort, per queue.
    pub(super) sends: [u64; 2],
    /// Per queue, since when the card has reached its last signal (`None`
    /// while something sent to it is not run).
    pub(super) idle: [Option<std::time::Instant>; 2],
    /// While both are idle: since when, and what [`worked`] said then.
    pub(super) none: Option<(std::time::Instant, u64)>,
    /// Per queue, the waits for the other queue put on it and not yet
    /// watched, oldest first: the value of its own host fence sent before
    /// the wait, and the value of the other queue's it waits for.
    pub(super) waits: [std::collections::VecDeque<(u64, u64)>; 2],
    /// Per queue, while it stands at a wait for the other queue (what was
    /// sent to it before the wait has run, the other has not reached the
    /// wait's value): since when.
    pub(super) held: [Option<std::time::Instant>; 2],
    /// While both have something sent and not run and neither stands at a
    /// wait for the other: since when.
    pub(super) both: Option<std::time::Instant>,
    /// Where the time goes: [`CARD_CLOCK_US`].
    pub(super) us: &'static [std::sync::atomic::AtomicU64; 6],
}

impl ClockState {
    /// Both queues idle since now, with nothing sent.
    pub(super) fn new(us: &'static [std::sync::atomic::AtomicU64; 6]) -> Self {
        Self {
            sent: [0; 2],
            own: Default::default(),
            unwatched: [false; 2],
            sends: [0; 2],
            idle: [Some(std::time::Instant::now()); 2],
            none: None,
            waits: Default::default(),
            held: [None; 2],
            both: None,
            us,
        }
    }

    /// After a change of a queue's idle or held time: starts or ends the
    /// stretch in which both queues run something ([`ClockState::both`]).
    pub(super) fn note_both(&mut self) {
        let on = (0..2).all(|q| self.idle[q].is_none() && self.held[q].is_none());
        if on {
            self.both.get_or_insert_with(std::time::Instant::now);
        } else if let Some(since) = self.both.take() {
            self.us[3].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
    }

    /// Lists went to `queue` with `value` signalled on its host fence behind
    /// them. As [`ClockState::sent_more`]; a value below one told of already
    /// (two threads that signalled one after the other tell of it in either
    /// order) says nothing new.
    pub(super) fn sent_at(&mut self, queue: usize, value: u64) -> bool {
        if value <= self.sent[queue] {
            return false;
        }
        self.sent[queue] = value;
        self.sent_more(queue)
    }

    /// Something went to `queue`: its idle stretch, if one was under way,
    /// ends, with the card's if the other queue was idle too. Whether one
    /// was: only then can the queue's watching thread be asleep
    /// ([`ClockState::reached`]), and has to be woken.
    pub(super) fn sent_more(&mut self, queue: usize) -> bool {
        self.sends[queue] += 1;
        if self.idle[queue].take().is_none() {
            return false;
        }
        if let Some((since, worked_then)) = self.none.take() {
            self.us[0].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
            self.us[1].fetch_add(worked().saturating_sub(worked_then), Ordering::Relaxed);
        }
        self.note_both();
        true
    }

    /// Marks `queue` unwatched (watcher thread or event creation failed) and
    /// drops any already-queued own fences so they cannot pile up.
    pub(super) fn mark_unwatched(&mut self, queue: usize) {
        self.unwatched[queue] = true;
        self.own[queue].clear();
    }

    /// The card has run the first `seen` sends to `queue`: with no later one
    /// the queue is idle from now on, which the watching thread thus always
    /// notes before it sleeps.
    pub(super) fn reached(&mut self, queue: usize, seen: u64) {
        if self.sends[queue] != seen || self.idle[queue].is_some() {
            return;
        }
        let now = std::time::Instant::now();
        self.idle[queue] = Some(now);
        self.note_both();
        if self.idle[crate::queues::other(queue)].is_some() {
            self.none = Some((now, worked()));
        }
    }
}

#[cfg(test)]
mod clock_state_tests {
    use super::ClockState;
    use crate::queues::{COMPUTE, GRAPHICS};
    use std::sync::atomic::AtomicU64;

    fn state() -> ClockState {
        static US: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
        ClockState::new(&US)
    }

    #[test]
    fn only_a_send_to_an_idle_queue_wakes_its_watcher() {
        let mut s = state();
        assert!(s.sent_at(GRAPHICS, 1), "idle from the start");
        assert!(!s.sent_at(GRAPHICS, 2), "still running the first");
        assert!(s.sent_at(COMPUTE, 1), "each queue on its own");
        // A send with a fence of its own is one like any other.
        assert!(!s.sent_more(GRAPHICS));
        assert_eq!((s.sent, s.sends), ([2, 1], [3, 1]));
    }

    #[test]
    fn a_queue_is_idle_only_once_its_newest_send_has_run() {
        let mut s = state();
        s.sent_at(GRAPHICS, 1);
        let seen = s.sends[GRAPHICS];
        s.sent_at(GRAPHICS, 2);
        s.reached(GRAPHICS, seen);
        assert!(s.idle[GRAPHICS].is_none(), "the second is still to run");
        s.reached(GRAPHICS, s.sends[GRAPHICS]);
        // Asleep now: the next send has to say so, and ends the stretch.
        assert!(s.idle[GRAPHICS].is_some());
        assert!(s.sent_at(GRAPHICS, 3));
        assert!(s.idle[GRAPHICS].is_none());
    }

    #[test]
    fn a_value_told_of_late_changes_nothing() {
        let mut s = state();
        assert!(s.sent_at(GRAPHICS, 5));
        assert!(!s.sent_at(GRAPHICS, 4));
        assert_eq!((s.sent[GRAPHICS], s.sends[GRAPHICS]), (5, 1));
        // Nor does it end an idle stretch: its work ran before the newer.
        s.reached(GRAPHICS, 1);
        assert!(!s.sent_at(GRAPHICS, 4));
        assert!(s.idle[GRAPHICS].is_some());
    }

    #[test]
    fn the_card_is_idle_while_both_queues_are_and_both_run_while_neither_is() {
        let mut s = state();
        s.sent_at(GRAPHICS, 1);
        assert!(s.both.is_none() && s.none.is_none());
        s.sent_at(COMPUTE, 1);
        assert!(s.both.is_some());
        s.reached(GRAPHICS, 1);
        assert!(s.both.is_none() && s.none.is_none(), "compute still runs");
        s.reached(COMPUTE, 1);
        assert!(s.none.is_some());
        assert!(s.sent_at(COMPUTE, 2));
        assert!(s.none.is_none() && s.both.is_none(), "graphics still idle");
    }

    #[test]
    fn an_unwatched_queue_stops_accepting_own_fences() {
        let mut s = state();
        s.mark_unwatched(GRAPHICS);
        assert!(s.unwatched[GRAPHICS]);
        assert!(!s.unwatched[COMPUTE]);
    }
}

/// The clock's second thread for host queue `queue`: for each wait for the
/// other queue put on it, in order, notes from when the queue stands at
/// the wait (what was sent before it has run) until the other queue has
/// reached the wait's value.
pub(super) fn card_clock_held(clock: &'static CardClock, queue: usize) {
    // SAFETY: a plain event of our own.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        return;
    };
    let reached = |fence: &ID3D12Fence, value: u64| {
        // SAFETY: a plain query; the fence and this thread's event.
        unsafe {
            if !crate::completion::fence_reached(fence, value) && fence.SetEventOnCompletion(value, event).is_ok() {
                WaitForSingleObject(event, INFINITE);
            }
        }
    };
    let other = crate::queues::other(queue);
    loop {
        let (before, value) = {
            let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
            let _noted = crate::stall::doing(crate::stall::Doing::Idle, 0);
            loop {
                if let Some(wait) = state.waits[queue].pop_front() {
                    break wait;
                }
                state = clock.waits[queue].wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        reached(&clock.host[queue], before);
        if crate::completion::fence_reached(&clock.host[other], value) {
            continue;
        }
        {
            let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
            state.held[queue] = Some(std::time::Instant::now());
            state.note_both();
        }
        reached(&clock.host[other], value);
        let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(since) = state.held[queue].take() {
            CARD_CLOCK_US[4 + queue].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
        state.note_both();
    }
}

// SAFETY: fences (free-threaded) behind a lock.
unsafe impl Send for CardClock {}
// SAFETY: as above.
unsafe impl Sync for CardClock {}

/// The clock's thread for host queue `queue`: waits for the newest signal
/// sent to it and notes when the card got there with nothing newer behind
/// it.
pub(super) fn card_clock_watch(clock: &'static CardClock, queue: usize) {
    // SAFETY: a plain event of our own.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        tracing::warn!("card's clock: no event to wait on; its idle times stay 0");
        clock.state.lock().unwrap_or_else(|e| e.into_inner()).mark_unwatched(queue);
        return;
    };
    CARD_CLOCK_WATCHED[queue].store(true, Ordering::Relaxed);
    let mut seen = 0;
    loop {
        let (target, own) = {
            let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
            let _noted = crate::stall::doing(crate::stall::Doing::Idle, 0);
            while state.sends[queue] == seen {
                state = clock.sent[queue].wait(state).unwrap_or_else(|e| e.into_inner());
            }
            seen = state.sends[queue];
            (state.sent[queue], std::mem::take(&mut state.own[queue]))
        };
        // (The order does not matter: all of them are waited for.)
        for (fence, value) in own.iter().map(|(f, v)| (f, *v)).chain([(&clock.host[queue], target)]) {
            // SAFETY: live fences, each at a value signalled on the queue,
            // and this thread's event.
            unsafe {
                if fence.SetEventOnCompletion(value, event).is_ok() {
                    WaitForSingleObject(event, INFINITE);
                }
            }
        }
        clock.state.lock().unwrap_or_else(|e| e.into_inner()).reached(queue, seen);
    }
}

/// Presents sent ahead ([`late`]), since the last frame-rate line: how many
/// earlier ones the card had not finished at each, how long the swap
/// chain's `Present` took, and how long after that call the present's own
/// flight landed (the card had copied the frame to the back buffer). For
/// the question of how far the title's frames run ahead of the picture.
#[derive(Default)]
struct PresentsAhead {
    /// Presents in the air by the submission they flew as, and when their
    /// `Present` returned.
    flying: std::collections::VecDeque<(u64, std::time::Instant)>,
    presents: u64,
    /// Earlier presents in the air at a present: summed, the most.
    air: (u64, u64),
    /// `Present` calls, microseconds: summed, the longest.
    call: (u64, u64),
    /// From `Present` returning to the flight landing, microseconds:
    /// landings, summed, the longest.
    land: (u64, u64, u64),
}

static PRESENTS_AHEAD: Mutex<Option<PresentsAhead>> = Mutex::new(None);

fn presents_ahead() -> std::sync::MutexGuard<'static, Option<PresentsAhead>> {
    PRESENTS_AHEAD.lock().unwrap_or_else(|e| e.into_inner())
}

/// A present sent ahead as submission `flown`, with `air` earlier ones not
/// finished, whose `Present` took `call`.
pub(super) fn present_ahead(flown: u64, air: u64, call: std::time::Duration) {
    let mut p = presents_ahead();
    let p = p.get_or_insert_with(PresentsAhead::default);
    let us = call.as_micros() as u64;
    p.presents += 1;
    p.air = (p.air.0 + air, p.air.1.max(air));
    p.call = (p.call.0 + us, p.call.1.max(us));
    p.flying.push_back((flown, std::time::Instant::now()));
}

/// Submissions up to `last` have landed: the presents among them.
pub(super) fn presents_landed(last: u64) {
    let mut p = presents_ahead();
    let Some(p) = p.as_mut() else { return };
    while let Some(&(flown, since)) = p.flying.front() {
        if flown > last {
            break;
        }
        p.flying.pop_front();
        let us = since.elapsed().as_micros() as u64;
        p.land = (p.land.0 + 1, p.land.1 + us, p.land.2.max(us));
    }
}

/// For the logged frame-rate line: [`PresentsAhead`].
pub(super) fn presents_ahead_line() {
    let mut p = presents_ahead();
    let Some(p) = p.as_mut() else { return };
    if p.presents == 0 {
        return;
    }
    let n = p.presents as f64;
    let text = format!(
        "presents sent ahead: {} since the last line; earlier presents the card had not finished at each: {:.2} on \
         average, {} at most; the swap chain's Present call {:.2} ms on average, {:.1} ms the longest; from that call \
         to the present's flight landing {:.1} ms on average, {:.1} ms the longest ({} landed)",
        p.presents,
        p.air.0 as f64 / n,
        p.air.1,
        p.call.0 as f64 / n / 1000.0,
        p.call.1 as f64 / 1000.0,
        if p.land.0 == 0 { 0.0 } else { p.land.1 as f64 / p.land.0 as f64 / 1000.0 },
        p.land.2 as f64 / 1000.0,
        p.land.0,
    );
    // At info, beside the card's clock line: the time the swap chain's
    // Present holds the thread that presents is time the title sends
    // nothing, which the clock line counts as the card's idle time while the
    // title had not submitted. A release build drops debug lines.
    // (Palmline presents outside the submission lock, so no send waits
    // behind a Present here; only the call's own time is counted.)
    tracing::info!("{text}");
    (p.presents, p.air, p.call, p.land) = (0, (0, 0), (0, 0), (0, 0, 0));
}

/// Whether the clock's thread for each host queue watches it
/// ([`card_clock_watch`]), which is what counts the idle time in
/// [`CARD_CLOCK_US`]. The threads say so themselves: that the clock was made
/// does not say that both started and got their event. Until both watch
/// (before the first send, or for the whole run where one could not), the
/// idle time stays 0, which is not a card that was never idle.
pub(super) static CARD_CLOCK_WATCHED: [std::sync::atomic::AtomicBool; 2] =
    [const { std::sync::atomic::AtomicBool::new(false) }; 2];

/// For the frame-rate line: [`CARD_CLOCK_US`] per frame, `ms` being the
/// frame's time. Returns the card's busy share by this count, in percent;
/// `None`, with no line, while the clock's threads do not watch both queues
/// ([`CARD_CLOCK_WATCHED`]).
///
/// The line is at debug, which a release build does not log, except with
/// `PALMLINE_CARD_TIMES` set ([`crate::cardzones::times`]): asked for, it is at
/// info, so a release play.log can tell the card idle behind the submitting
/// thread from a queue standing at a wait for the other.
pub(super) fn card_clock_line(frames: f64, ms: f64) -> Option<f64> {
    let figures = CARD_CLOCK_US.each_ref().map(|c| c.swap(0, Ordering::Relaxed) as f64 / 1000.0 / frames);
    if !CARD_CLOCK_WATCHED.iter().all(|w| w.load(Ordering::Relaxed)) {
        return None;
    }
    let busy = if ms > 0.0 { (100.0 * (1.0 - figures[0] / ms)).clamp(0.0, 100.0) } else { 0.0 };
    // Asked for with `PALMLINE_CARD_TIMES`: at info, so that a release
    // build, which drops debug lines, still says it.
    if crate::cardzones::times() {
        tracing::info!("{}", card_clock_text(figures, busy));
    } else {
        tracing::debug!("{}", card_clock_text(figures, busy));
    }
    Some(busy)
}

/// [`card_clock_line`]'s words: [`CARD_CLOCK_US`]'s figures in ms per frame
/// and the busy share they give.
pub(super) fn card_clock_text([idle, behind, stood, both, graphics, compute]: [f64; 6], busy: f64) -> String {
    format!(
        "the card's clock per frame: nothing of ours queued {idle:.1} ms (the card about {busy:.0}% busy by this count), \
         {behind:.1} ms of that while the submitting thread was working (the card idle behind us), the rest while the title \
         had not submitted; the submitting thread stood waiting for the card {stood:.1} ms; both host queues had \
         something of ours to run, neither standing at a wait for the other, {both:.1} ms; standing at a wait for \
         the other queue: the graphics queue {graphics:.1} ms, the compute queue {compute:.1} ms"
    )
}

/// The line after the frame line, indented as its continuation: the
/// card's memory as the system counts it for this process
/// ([`Host::video_memory_groups`]), in the words of the memory account's
/// line (`crate::hostmem`).
pub(super) fn card_memory_line([own, shared]: [[u64; 4]; 2]) -> String {
    let reserved = own[3] >> 20;
    format!(
        "  card memory, the system's count: the card's own in use {} MB of a budget of {} MB, the PC's shared with the \
         card in use {} MB of {} MB{}",
        own[1] >> 20,
        own[0] >> 20,
        shared[1] >> 20,
        shared[0] >> 20,
        if reserved == 0 { String::new() } else { format!("; {reserved} MB of the card's own reserved") },
    )
}

/// The line after the frame line, indented as its continuation, while
/// there is anything to say (`crate::pipeline::since_report`): the host
/// pipelines made (loaded or compiled) and the title threads' waits for one
/// that ended since the last line, their milliseconds and the longest; then
/// what is under way at this line: title threads waiting for a pipeline (the
/// title stalled on one), those of them making it themselves, the workers
/// making one, and pipelines queued. A wait or a make that spans
/// a line is counted when it ends and shows as under way until then. The
/// counts are of the stretch since the last line and do not say which
/// frame a wait made long. When creations a title thread waited for were
/// made in the stretch, the line ends with them split by whether the driver
/// made them from their blob or compiled them, with the milliseconds in its
/// creation call for each. They are counted when the creation is made, not
/// when the wait ends: a wait that ran out of its budget ends in one line
/// and its creation may be counted in a later one, beside no ended wait.
pub(crate) fn pipelines_line(s: crate::pipeline::SinceReport) -> Option<String> {
    (s != crate::pipeline::SinceReport::default()).then(|| {
        let mut line = format!(
            "  pipelines since the last line: {} made, {} waits for one ended, {:.1} ms waited, \
             the longest {:.1} ms; under way now: {} title threads waiting, {} of them making it, \
             {} workers making one, {} queued",
            s.made,
            s.waits,
            s.waited_us as f64 / 1e3,
            s.longest_us as f64 / 1e3,
            s.waiting_now,
            s.making_now,
            s.workers_making,
            s.queued,
        );
        if s.in_play_from_blob > 0
            || s.in_play_from_blob_us > 0
            || s.in_play_compiled > 0
            || s.in_play_compiled_us > 0
        {
            line.push_str(&format!(
                "; in play: {} from their blob ({:.1} ms), {} compiled ({:.1} ms)",
                s.in_play_from_blob,
                s.in_play_from_blob_us as f64 / 1e3,
                s.in_play_compiled,
                s.in_play_compiled_us as f64 / 1e3,
            ));
        }
        line
    })
}

/// A diagnostics-only line after the frame line, indented as its continuation, while the
/// drains (`Host::mips_send`, `crate::texevents::take`, `Host::texture_drain`)
/// did anything since the last line (`d`: [`crate::texevents::DrainStats::since`]
/// the totals it last printed): what the submitting thread waited for ahead of
/// its submissions. The host textures they made, in every build; before them,
/// in diagnostics builds (the others time nothing there), how many submissions
/// had a drain ahead and the time those took. Then the mip handles' textures
/// made ahead of the drains, and those left to them: what says whether the
/// thread that makes them ahead kept up. Nothing while the drains made
/// nothing, none took counted time, and none was made ahead or left to them
/// (idle menus stay quiet).
#[cfg(feature = "diagnostics")]
fn drain_line(d: crate::texevents::DrainStats) -> Option<String> {
    let made = d.made.saturating_add(d.made_handles);
    let timed = d.drains > 0 && d.drain_ns > 0;
    let left = d.ahead_no_place.saturating_add(d.ahead_no_memory);
    (timed || made > 0 || d.made_ahead > 0 || left > 0).then(|| {
        let mut line = String::from("  texture drains since the last line: ");
        if d.drains > 0 {
            line.push_str(&format!("{} ahead of submissions, {:.1} ms; ", d.drains, d.drain_ns as f64 / 1e6));
        }
        line.push_str(&format!("{made} host textures made by them"));
        if d.made_handles > 0 {
            line.push_str(&format!(" ({} of them for mip handles)", d.made_handles));
        }
        if d.made_ahead > 0 || left > 0 {
            line.push_str(&format!("; {} made ahead for mip handles", d.made_ahead));
        }
        if left > 0 {
            line.push_str(&format!(
                ", {left} left to the drains ({} with no place in the queue, {} the host had no memory for)",
                d.ahead_no_place, d.ahead_no_memory
            ));
        }
        line
    })
}

/// The frame line's words for the card's busy share ([`card_clock_line`]).
pub(super) fn busy_text(busy: Option<f64>) -> String {
    match busy {
        Some(busy) => format!("the card about {busy:.0}% busy"),
        None => "the card's busy share unknown (no card clock)".to_owned(),
    }
}
