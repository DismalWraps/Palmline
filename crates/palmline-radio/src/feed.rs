//! The radio heard through the game: a queue that the game's own audio
//! mixer drains, a block of frames at a time, from its own threads
//! (`apps/palmline` `radio_menu`, `docs/radio.md`).
//!
//! The mixer (`crate::engine`) is the only writer and one block taker at a
//! time the only reader, so the queue is a ring of plain atomics with no
//! lock: the game's mixer never waits on the radio. Frames are interleaved
//! stereo at 48 kHz, the game's own rate.
//!
//! - Taking starts once [`PREROLL`] is queued (at a tune-in, after the
//!   queue ran dry), so the first blocks are not cut up; a block with too
//!   little is silence, and the queue waits for [`PREROLL`] again.
//! - A station tuned in marks where its frames begin ([`GameFeed::mark`]):
//!   what was queued before that (the fade out of the last time) is
//!   dropped, never heard at the next tune-in.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::output::Queue;

/// Room in the ring, in frames (a power of two, far more than the mixer
/// keeps queued).
pub const CAPACITY: usize = 1 << 14;
/// Frames queued before taking starts (again): 60 ms.
pub const PREROLL: u64 = 2880;

/// The queue between the radio's mixer and the game's.
pub struct GameFeed {
    /// Interleaved stereo, the bits of each `f32`.
    frames: Box<[AtomicU32]>,
    /// Frames written and taken since the start (never wrap in practice).
    written: AtomicU64,
    taken: AtomicU64,
    /// Where the last tuned-in station's frames begin (0 none asked).
    mark: AtomicU64,
    /// Taking runs (enough was queued since it last ran dry).
    primed: AtomicBool,
    /// Blocks that found too little queued while taking ran.
    pub underruns: AtomicU64,
    /// Blocks handed out with sound of ours.
    pub blocks: AtomicU64,
}

impl Default for GameFeed {
    fn default() -> GameFeed {
        GameFeed {
            frames: (0..CAPACITY * 2).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicU64::new(0),
            taken: AtomicU64::new(0),
            mark: AtomicU64::new(0),
            primed: AtomicBool::new(false),
            underruns: AtomicU64::new(0),
            blocks: AtomicU64::new(0),
        }
    }
}

impl GameFeed {
    /// Frames queued and not yet taken.
    pub fn queued(&self) -> usize {
        let w = self.written.load(Ordering::Acquire);
        w.saturating_sub(self.taken.load(Ordering::Acquire)) as usize
    }

    /// Takes `left.len()` frames (`right` as long) into the two channels,
    /// or fills both with silence and says `false` when not enough is
    /// queued. Never blocks, never allocates; one caller at a time.
    pub fn take(&self, left: &mut [f32], right: &mut [f32]) -> bool {
        let n = left.len().min(right.len());
        let w = self.written.load(Ordering::Acquire);
        let mut r = self.taken.load(Ordering::Relaxed);
        let mark = self.mark.load(Ordering::Acquire);
        if mark > r && mark <= w {
            r = mark;
        }
        let queued = w.saturating_sub(r);
        if !self.primed.load(Ordering::Relaxed) && queued >= PREROLL.max(n as u64) {
            self.primed.store(true, Ordering::Relaxed);
        }
        let ok = self.primed.load(Ordering::Relaxed) && queued >= n as u64;
        if ok {
            for k in 0..n {
                let at = ((r as usize + k) & (CAPACITY - 1)) * 2;
                left[k] = f32::from_bits(self.frames[at].load(Ordering::Relaxed));
                right[k] = f32::from_bits(self.frames[at + 1].load(Ordering::Relaxed));
            }
            r += n as u64;
            self.blocks.fetch_add(1, Ordering::Relaxed);
        } else {
            left[..n].fill(0.0);
            right[..n].fill(0.0);
            if self.primed.swap(false, Ordering::Relaxed) {
                self.underruns.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.taken.store(r, Ordering::Release);
        ok
    }
}

impl Queue for GameFeed {
    fn len(&self) -> usize {
        self.queued()
    }

    /// The mixer only: past the room there is, the rest of the block is
    /// dropped (the mixer keeps far less queued).
    fn push(&self, block: &[[f32; 2]]) {
        let w = self.written.load(Ordering::Relaxed);
        let room = CAPACITY.saturating_sub(w.saturating_sub(self.taken.load(Ordering::Acquire)) as usize);
        let n = block.len().min(room);
        for (k, f) in block[..n].iter().enumerate() {
            let at = ((w as usize + k) & (CAPACITY - 1)) * 2;
            self.frames[at].store(f[0].to_bits(), Ordering::Relaxed);
            self.frames[at + 1].store(f[1].to_bits(), Ordering::Relaxed);
        }
        self.written.store(w + n as u64, Ordering::Release);
    }

    fn set_active(&self, _on: bool) {}

    fn tuned(&self) {
        self.mark.store(self.written.load(Ordering::Relaxed), Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(from: f32, n: usize) -> Vec<[f32; 2]> {
        (0..n).map(|i| [from + i as f32, -(from + i as f32)]).collect()
    }

    #[test]
    fn blocks_come_out_in_order_after_the_preroll() {
        let q = GameFeed::default();
        let (mut l, mut r) = ([9.0f32; 256], [9.0f32; 256]);
        q.push(&frames(1.0, 1000));
        assert!(!q.take(&mut l, &mut r), "less than the preroll: silence");
        assert!(l.iter().chain(&r).all(|&x| x == 0.0));
        assert_eq!(q.queued(), 1000, "nothing taken");
        q.push(&frames(1001.0, PREROLL as usize));
        assert!(q.take(&mut l, &mut r));
        assert_eq!((l[0], r[0], l[255]), (1.0, -1.0, 256.0));
        assert!(q.take(&mut l, &mut r));
        assert_eq!(l[0], 257.0);
        assert_eq!(q.blocks.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn running_dry_waits_for_the_preroll_again() {
        let q = GameFeed::default();
        let (mut l, mut r) = ([0.0f32; 256], [0.0f32; 256]);
        q.push(&frames(0.0, PREROLL as usize + 100));
        let mut taken = 0;
        while q.take(&mut l, &mut r) {
            taken += 1;
        }
        assert_eq!(taken, (PREROLL as usize + 100) / 256);
        assert_eq!(q.underruns.load(Ordering::Relaxed), 1);
        q.push(&frames(0.0, 300));
        assert!(!q.take(&mut l, &mut r), "a block's worth is there, the preroll is not");
        q.push(&frames(0.0, PREROLL as usize));
        assert!(q.take(&mut l, &mut r));
    }

    /// At a tune-in what was queued before is dropped; what follows plays.
    #[test]
    fn a_tune_in_drops_the_old_fade() {
        let q = GameFeed::default();
        let (mut l, mut r) = ([0.0f32; 256], [0.0f32; 256]);
        q.push(&frames(-5000.0, 4000));
        q.tuned();
        q.push(&frames(1.0, PREROLL as usize));
        assert!(q.take(&mut l, &mut r));
        assert_eq!(l[0], 1.0, "the new station's first frame");
        assert_eq!(q.queued(), PREROLL as usize - 256);
    }

    #[test]
    fn the_ring_never_overruns() {
        let q = GameFeed::default();
        q.push(&frames(0.0, CAPACITY + 500));
        assert_eq!(q.queued(), CAPACITY);
        let (mut l, mut r) = ([0.0f32; 256], [0.0f32; 256]);
        assert!(q.take(&mut l, &mut r));
        assert_eq!(l[0], 0.0);
        assert_eq!(l[1], 1.0);
        q.push(&frames(0.0, 1000));
        assert_eq!(q.queued(), CAPACITY, "only the room that was freed");
    }
}
