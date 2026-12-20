//! Small announcements of the fed graphics heap taken on the announcing
//! thread's own lane (`PALMLINE_HEAP_LANES`, on unless 0), where every
//! announcement took the feed's lock ([`super::written`]) and the title's
//! recording threads, announcing cache write-backs and draw records at once,
//! met on it and woke one another.
//!
//! Every copy of the feed takes a number from one counter ([`Lanes::number`]):
//! an announcement on a lane takes its numbers first and reads the title's
//! bytes after, into the lane's own cached memory, with no lock but its
//! lane's. Whatever takes the feed's lock and orders copies (an announcement
//! that does not fit a lane, a submission's send) takes a number too and
//! first moves every lane's writes numbered below it into the feed's pending
//! small writes ([`Lanes::take_below`]), in number order, waiting for a lane
//! still reading bytes for a number below it. So the feed's pending writes
//! stay in number order, and the copy numbered last wins on the card, as the
//! one under the lock last did: its bytes were read after its number was
//! taken, so after every announcement numbered before it.
//!
//! A lane's busy word says what it is doing: 0 idle, [`PENDING`] while it
//! takes its numbers, its first number and one while it reads the bytes.
//!
//! The card's own ranges ([`super::cards_own`]) are read by the lanes from a
//! copy published with a generation, odd while it changes: an announcement
//! that finds it changing, or changed after it took its numbers, takes the
//! lock or tries again. A lane full of writes no send took yet
//! ([`LANE_BYTES`], [`LANE_WRITES`]) sends its announcement to the lock,
//! which empties every lane.

use std::cell::{Cell, RefCell};
use std::sync::atomic::Ordering::{Acquire, Release, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, MutexGuard};

/// The most bytes a lane holds before its announcements take the lock.
pub(super) const LANE_BYTES: usize = 256 << 10;

/// The most writes a lane holds before its announcements take the lock.
pub(super) const LANE_WRITES: usize = 1024;

/// The most pieces outside the card's own ranges one announcement on a
/// lane may have (those ranges are the title's frame heaps 4 and 5).
const MAX_PIECES: usize = 8;

/// A lane's busy word while it takes its numbers.
const PENDING: u64 = u64::MAX;

/// The times an announcement tries again where the card's own ranges
/// changed while it took its numbers, before it takes the lock.
const ATTEMPTS: usize = 4;

/// The looks at a busy lane before a send yields between looks.
const SPINS: u32 = 256;

/// A write a lane took: its copy's number, its place in the heap (from the
/// heap's start), and where its bytes lie in its batch's `bytes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LaneWrite {
    pub(super) number: u64,
    pub(super) at: u64,
    pub(super) off: u32,
    pub(super) len: u32,
}

/// Writes and their bytes, in number order.
#[derive(Debug, Default)]
pub(super) struct Batch {
    pub(super) writes: Vec<LaneWrite>,
    pub(super) bytes: Vec<u8>,
}

impl Batch {
    /// The bytes of `write`, one of this batch's.
    pub(super) fn bytes_of(&self, write: &LaneWrite) -> &[u8] {
        &self.bytes[write.off as usize..write.off as usize + write.len as usize]
    }
}

/// A thread's lane, on lines of memory of its own.
#[derive(Debug)]
#[repr(align(128))]
pub(super) struct Lane {
    /// 0 idle, [`PENDING`] while taking its numbers, else its first number
    /// and one while it reads the bytes.
    busy: AtomicU64,
    /// Whether its thread ended (a new thread may take it once it is empty).
    gone: AtomicBool,
    /// Its writes no send took yet.
    state: Mutex<Batch>,
}

impl Lane {
    const fn new() -> Self {
        Self { busy: AtomicU64::new(0), gone: AtomicBool::new(false), state: Mutex::new(Batch { writes: Vec::new(), bytes: Vec::new() }) }
    }
}

/// Sets a lane's busy word back to idle when dropped, so a lane is never
/// left busy, whatever ends the announcement.
struct Idle<'a>(&'a Lane);

impl Drop for Idle<'_> {
    fn drop(&mut self) {
        self.0.busy.store(0, SeqCst);
    }
}

/// The copies' counter, on lines of memory of its own: every announcement
/// adds to it.
#[derive(Debug)]
#[repr(align(128))]
struct Counter(AtomicU64);

/// The card's own ranges as the lanes read them.
type Owned = Arc<[(usize, usize)]>;

/// The lanes of one feed.
#[derive(Debug)]
pub(super) struct Lanes {
    /// The next copy's number.
    next: Counter,
    /// Every lane made; one whose thread ended is taken again by a new
    /// thread once it is idle and empty.
    lanes: Mutex<Vec<&'static Lane>>,
    /// The generation of `own`, raised as a change begins and as it ends:
    /// odd while it changes.
    generation: AtomicU64,
    /// The card's own ranges, sorted and apart; none while there are none.
    own: Mutex<Option<Owned>>,
    /// Emptied batches, to be swapped into lanes a send takes whole.
    spare: Mutex<Vec<Batch>>,
}

/// What a thread holds of its lane: the lane, and the card's own ranges it
/// last read with their generation.
#[derive(Debug)]
pub(super) struct Hold {
    lane: &'static Lane,
    generation: u64,
    own: Option<Owned>,
}

impl Drop for Hold {
    /// Leaves the lane to a new thread; its writes stay for the next send.
    fn drop(&mut self) {
        self.lane.gone.store(true, Release);
    }
}

/// What an announcement on a lane came to: copies taken, their bytes, and
/// the bytes refused in the card's own ranges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Told {
    pub(super) copies: usize,
    pub(super) kept: usize,
    pub(super) refused: usize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether a lane whose busy word holds `busy` may still read bytes for a
/// number below `until`.
const fn blocks(busy: u64, until: u64) -> bool {
    busy == PENDING || (busy != 0 && busy - 1 < until)
}

impl Lanes {
    pub(super) const fn new() -> Self {
        Self {
            next: Counter(AtomicU64::new(1)),
            lanes: Mutex::new(Vec::new()),
            generation: AtomicU64::new(0),
            own: Mutex::new(None),
            spare: Mutex::new(Vec::new()),
        }
    }

    /// A lane for this thread: a gone one, idle and empty, else a new one.
    pub(super) fn join(&self) -> Hold {
        let mut lanes = lock(&self.lanes);
        let free = lanes.iter().copied().find(|lane| {
            lane.gone.load(Acquire)
                && lane.busy.load(SeqCst) == 0
                && lane.state.try_lock().is_ok_and(|state| state.writes.is_empty())
        });
        let lane = free.unwrap_or_else(|| {
            let lane: &'static Lane = Box::leak(Box::new(Lane::new()));
            lanes.push(lane);
            lane
        });
        lane.gone.store(false, Release);
        Hold { lane, generation: u64::MAX, own: None }
    }

    /// A number for a copy ordered under the feed's lock.
    pub(super) fn number(&self) -> u64 {
        self.next.0.fetch_add(1, SeqCst)
    }

    /// The card's own ranges are now `ranges` (sorted and apart). Called
    /// under the feed's lock.
    pub(super) fn own_set(&self, ranges: &[(usize, usize)]) {
        self.generation.fetch_add(1, SeqCst);
        *lock(&self.own) = (!ranges.is_empty()).then(|| Arc::from(ranges));
        self.generation.fetch_add(1, SeqCst);
    }

    /// Takes the announcement of title bytes `[from, to)` of the heap that
    /// starts at `start` on `hold`'s lane, `read(address, into)` reading the
    /// title's bytes at `address`: what it came to, or `None` where it is to
    /// take the feed's lock (the card's own ranges changing, the lane full,
    /// too many pieces).
    pub(super) fn announce(
        &self,
        hold: &mut Hold,
        start: usize,
        from: usize,
        to: usize,
        mut read: impl FnMut(usize, &mut [u8]),
    ) -> Option<Told> {
        for _ in 0..ATTEMPTS {
            let generation = self.generation.load(SeqCst);
            if generation % 2 == 1 {
                return None;
            }
            if hold.generation != generation {
                hold.own.clone_from(&lock(&self.own));
                hold.generation = generation;
            }
            let mut list = [(0usize, 0usize); MAX_PIECES];
            let mut n = 0;
            for piece in super::outside(from, to, hold.own.as_deref().unwrap_or(&[])) {
                if n == MAX_PIECES {
                    return None;
                }
                list[n] = piece;
                n += 1;
            }
            let list = &list[..n];
            let kept: usize = list.iter().map(|&(a, b)| b - a).sum();
            let refused = (to - from) - kept;
            if n == 0 {
                return Some(Told { copies: 0, kept: 0, refused });
            }
            let lane = hold.lane;
            // SeqCst on the busy word, the counter and the generation: the
            // four are in one order with a send's own number and its looks at
            // the busy word, so a send whose number is above this lane's sees
            // it busy ([`blocks`]) or sees its writes, and a change of the
            // card's own ranges that began before the numbers were taken is
            // seen below.
            lane.busy.store(PENDING, SeqCst);
            let first = self.next.0.fetch_add(n as u64, SeqCst);
            let idle = Idle(lane);
            lane.busy.store(first + 1, SeqCst);
            if self.generation.load(SeqCst) != generation {
                drop(idle);
                continue;
            }
            #[cfg(test)]
            if let Some(pause) = tests::NUMBERED.take() {
                pause();
            }
            // The lane's lock hands the writes to the send that takes them
            // (its release and acquire), and a send sees none half written.
            let mut state = lock(&lane.state);
            if state.writes.len() + n > LANE_WRITES || state.bytes.len() + kept > LANE_BYTES {
                return None;
            }
            for (&(a, b), number) in list.iter().zip(first..) {
                let off = state.bytes.len();
                state.bytes.resize(off + (b - a), 0);
                read(a, &mut state.bytes[off..]);
                state.writes.push(LaneWrite { number, at: (a - start) as u64, off: off as u32, len: (b - a) as u32 });
            }
            drop(state);
            drop(idle);
            return Some(Told { copies: n, kept, refused });
        }
        None
    }

    /// Waits until `lane` reads bytes for no number below `until`: spinning,
    /// then yielding. A lane busy never takes the feed's lock, so it ends.
    fn wait_for(lane: &Lane, until: u64) {
        let mut spun = 0;
        while blocks(lane.busy.load(SeqCst), until) {
            if spun < SPINS {
                spun += 1;
                std::hint::spin_loop();
            } else {
                std::thread::yield_now();
            }
        }
    }

    /// Every lane's writes numbered below `until` into `out`, a batch a lane,
    /// once no lane reads bytes for a number below it; `skip`, this thread's
    /// own lane while an announcement of its is under way, is not waited for.
    /// Whether writes at or above `until` stay in lanes.
    pub(super) fn take_below(&self, until: u64, skip: *const Lane, out: &mut Vec<Batch>) -> bool {
        let lanes = lock(&self.lanes);
        let mut left = false;
        for &lane in lanes.iter() {
            if !std::ptr::eq(lane, skip) {
                Self::wait_for(lane, until);
            }
            let mut state = lock(&lane.state);
            if state.writes.is_empty() {
                continue;
            }
            let below = state.writes.partition_point(|w| w.number < until);
            if below == 0 {
                left = true;
            } else if below == state.writes.len() {
                let spare = lock(&self.spare).pop().unwrap_or_default();
                out.push(std::mem::replace(&mut *state, spare));
            } else {
                let mut batch = lock(&self.spare).pop().unwrap_or_default();
                let cut = state.writes[below].off;
                batch.bytes.extend_from_slice(&state.bytes[..cut as usize]);
                batch.writes.extend_from_slice(&state.writes[..below]);
                state.bytes.drain(..cut as usize);
                state.writes.drain(..below);
                for w in &mut state.writes {
                    w.off -= cut;
                }
                out.push(batch);
                left = true;
            }
        }
        left
    }

    /// Gives `batches` back emptied, for lanes a later send takes whole.
    pub(super) fn give_back(&self, batches: &mut Vec<Batch>) {
        let mut spare = lock(&self.spare);
        for mut batch in batches.drain(..) {
            if spare.len() >= 64 {
                continue;
            }
            batch.writes.clear();
            batch.bytes.clear();
            if batch.bytes.capacity() > LANE_BYTES {
                batch.bytes.shrink_to(LANE_BYTES);
            }
            spare.push(batch);
        }
    }

    /// Whether every lane is idle and holds no write (tests).
    #[cfg(test)]
    pub(super) fn all_empty(&self) -> bool {
        lock(&self.lanes).iter().all(|lane| lane.busy.load(SeqCst) == 0 && lock(&lane.state).writes.is_empty())
    }

    /// The lanes made (tests).
    #[cfg(test)]
    pub(super) fn made(&self) -> usize {
        lock(&self.lanes).len()
    }
}

/// `batches`' writes as (number, batch, write) in number order, into `order`.
pub(super) fn order(batches: &[Batch], order: &mut Vec<(u64, u32, u32)>) {
    order.clear();
    for (b, batch) in batches.iter().enumerate() {
        for (w, write) in batch.writes.iter().enumerate() {
            order.push((write.number, b as u32, w as u32));
        }
    }
    order.sort_unstable_by_key(|&(number, _, _)| number);
}

/// The feed's lanes.
pub(super) static LANES: Lanes = Lanes::new();

thread_local! {
    /// This thread's lane of [`LANES`], once it announced on one.
    static MINE: RefCell<Option<Hold>> = const { RefCell::new(None) };
    /// This thread's lane while an announcement of its is under way on it.
    static BUSY_HERE: Cell<*const Lane> = const { Cell::new(std::ptr::null()) };
}

/// [`Lanes::announce`] on this thread's lane of [`LANES`]; `None` to take
/// the feed's lock (also while this thread is in an announcement already, or
/// as it ends).
pub(super) fn on_lane(start: usize, from: usize, to: usize, read: impl FnMut(usize, &mut [u8])) -> Option<Told> {
    MINE.try_with(|mine| {
        let mut mine = mine.try_borrow_mut().ok()?;
        let hold = mine.get_or_insert_with(|| LANES.join());
        struct Here;
        impl Drop for Here {
            fn drop(&mut self) {
                let _ = BUSY_HERE.try_with(|here| here.set(std::ptr::null()));
            }
        }
        BUSY_HERE.try_with(|here| here.set(hold.lane)).ok()?;
        let _here = Here;
        LANES.announce(hold, start, from, to, read)
    })
    .ok()
    .flatten()
}

/// This thread's lane while an announcement of its is under way on it, for
/// [`Lanes::take_below`]'s `skip`.
pub(super) fn busy_here() -> *const Lane {
    BUSY_HERE.try_with(Cell::get).unwrap_or(std::ptr::null())
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Run once by this thread's next announcement after it took its
        /// numbers, before it takes its lane's lock.
        pub(super) static NUMBERED: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
    }

    fn lanes() -> &'static Lanes {
        Box::leak(Box::new(Lanes::new()))
    }

    fn fill(at: usize, into: &mut [u8]) {
        for (i, b) in into.iter_mut().enumerate() {
            *b = (at + i) as u8;
        }
    }

    #[test]
    fn a_send_takes_the_writes_below_its_number_and_leaves_the_rest() {
        let lanes = lanes();
        let mut hold = lanes.join();
        assert_eq!(lanes.announce(&mut hold, 0, 100, 164, fill), Some(Told { copies: 1, kept: 64, refused: 0 }));
        let cut = lanes.number();
        assert_eq!(lanes.announce(&mut hold, 0, 300, 316, fill).map(|t| t.copies), Some(1));
        let mut out = Vec::new();
        assert!(lanes.take_below(cut, std::ptr::null(), &mut out), "the write after the cut stays");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].writes.len(), 1);
        assert_eq!(out[0].writes[0].at, 100);
        let mut want = vec![0; 64];
        fill(100, &mut want);
        assert_eq!(out[0].bytes_of(&out[0].writes[0]), &want[..]);
        lanes.give_back(&mut out);
        // The one left keeps its bytes, moved to the front.
        let mut out = Vec::new();
        assert!(!lanes.take_below(lanes.number(), std::ptr::null(), &mut out));
        let w = out[0].writes[0];
        assert_eq!((w.at, w.off, w.len), (300, 0, 16));
        let mut want = vec![0; 16];
        fill(300, &mut want);
        assert_eq!(out[0].bytes_of(&w), &want[..]);
        assert!(lanes.all_empty());
    }

    #[test]
    fn writes_of_many_lanes_come_in_number_order() {
        let lanes = lanes();
        let mut a = lanes.join();
        let mut b = lanes.join();
        for i in 0..10 {
            let hold = if i % 3 == 0 { &mut a } else { &mut b };
            lanes.announce(hold, 0, i * 8, i * 8 + 8, fill).unwrap();
        }
        let mut out = Vec::new();
        lanes.take_below(lanes.number(), std::ptr::null(), &mut out);
        let mut sorted = Vec::new();
        order(&out, &mut sorted);
        let ats: Vec<u64> = sorted.iter().map(|&(_, bi, wi)| out[bi as usize].writes[wi as usize].at).collect();
        assert_eq!(ats, (0..10).map(|i| i * 8).collect::<Vec<u64>>());
    }

    #[test]
    fn the_cards_own_ranges_are_refused_and_a_change_sends_to_the_lock() {
        let lanes = lanes();
        let mut hold = lanes.join();
        lanes.own_set(&[(200, 300)]);
        let told = lanes.announce(&mut hold, 0, 150, 350, fill).unwrap();
        assert_eq!(told, Told { copies: 2, kept: 100, refused: 100 });
        assert_eq!(lanes.announce(&mut hold, 0, 220, 280, fill), Some(Told { copies: 0, kept: 0, refused: 60 }));
        // While the ranges change, the lock.
        lanes.generation.fetch_add(1, SeqCst);
        assert_eq!(lanes.announce(&mut hold, 0, 0, 8, fill), None);
        lanes.generation.fetch_add(1, SeqCst);
        lanes.own_set(&[]);
        assert_eq!(lanes.announce(&mut hold, 0, 220, 280, fill).map(|t| t.kept), Some(60));
    }

    #[test]
    fn a_full_lane_sends_to_the_lock_and_is_empty_once_taken() {
        let lanes = lanes();
        let mut hold = lanes.join();
        let mut taken = 0;
        while lanes.announce(&mut hold, 0, 0, 4096, fill).is_some() {
            taken += 1;
        }
        assert_eq!(taken, LANE_BYTES / 4096);
        let mut out = Vec::new();
        lanes.take_below(lanes.number(), std::ptr::null(), &mut out);
        assert_eq!(out[0].writes.len(), taken);
        assert!(lanes.announce(&mut hold, 0, 0, 4096, fill).is_some());
    }

    #[test]
    fn an_ended_threads_lane_is_taken_again_only_once_empty() {
        let lanes = lanes();
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut hold = lanes.join();
                lanes.announce(&mut hold, 0, 0, 8, fill).unwrap();
            });
        });
        assert_eq!(lanes.made(), 1);
        // Its write is still there: a new thread gets a lane of its own.
        let second = lanes.join();
        assert_eq!(lanes.made(), 2);
        drop(second);
        let mut out = Vec::new();
        lanes.take_below(lanes.number(), std::ptr::null(), &mut out);
        assert_eq!(out.len(), 1);
        let _third = lanes.join();
        let _fourth = lanes.join();
        assert_eq!(lanes.made(), 2, "both empty lanes of ended holds are taken again");
    }

    #[test]
    fn a_send_waits_for_a_lane_reading_bytes_below_its_number() {
        let lanes = lanes();
        let numbered = std::sync::Arc::new(std::sync::Barrier::new(2));
        std::thread::scope(|s| {
            let at_number = numbered.clone();
            s.spawn(move || {
                let mut hold = lanes.join();
                // Between its numbers and its lane's lock, where only the busy
                // word tells a send of it.
                NUMBERED.set(Some(Box::new(move || {
                    at_number.wait();
                    std::thread::sleep(std::time::Duration::from_millis(30));
                })));
                lanes.announce(&mut hold, 0, 0, 64, fill).unwrap();
            });
            numbered.wait();
            // The lane has its number and reads: a send numbered after it
            // must find its write.
            let mut out = Vec::new();
            lanes.take_below(lanes.number(), std::ptr::null(), &mut out);
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].writes[0].len, 64);
            let mut want = vec![0; 64];
            fill(0, &mut want);
            assert_eq!(out[0].bytes_of(&out[0].writes[0]), &want[..]);
        });
    }

    /// `cargo test -p palmline-gpu --release -- --ignored lanes_cost --nocapture`:
    /// eight threads each announcing 20,000 writes of up to 4 KiB, on lanes
    /// and under one lock, with a send taking them every 64 announcements.
    #[test]
    #[ignore = "a bench"]
    fn lanes_cost() {
        const THREADS: usize = 8;
        const EACH: usize = 20_000;
        let title: Vec<u8> = (0..1 << 20).map(|i| i as u8).collect();
        let read = |at: usize, into: &mut [u8]| into.copy_from_slice(&title[at..at + into.len()]);
        let size = |i: usize| 64 + (i * 2_654_435_761) % 4033;
        for round in 0..3 {
            // Under one lock: the bytes taken into one buffer.
            let locked = Mutex::new((Vec::<u8>::new(), 0usize));
            let began = std::time::Instant::now();
            std::thread::scope(|s| {
                for t in 0..THREADS {
                    let locked = &locked;
                    s.spawn(move || {
                        for i in 0..EACH {
                            let at = (t * 7919 + i * 131) % ((1 << 20) - 4096);
                            let len = size(i);
                            let mut held = locked.lock().unwrap();
                            let off = held.0.len();
                            held.0.resize(off + len, 0);
                            read(at, &mut held.0[off..]);
                            held.1 += 1;
                            if held.1 % (64 * THREADS) == 0 {
                                held.0.clear();
                            }
                        }
                    });
                }
            });
            let lock_ns = began.elapsed().as_nanos() as f64 / (THREADS * EACH) as f64;
            let lanes = lanes();
            let sends = Mutex::new(Vec::new());
            let began = std::time::Instant::now();
            std::thread::scope(|s| {
                for t in 0..THREADS {
                    let sends = &sends;
                    s.spawn(move || {
                        let mut hold = lanes.join();
                        for i in 0..EACH {
                            let at = (t * 7919 + i * 131) % ((1 << 20) - 4096);
                            if lanes.announce(&mut hold, 0, at, at + size(i), read).is_none() || i % 64 == 63 {
                                let mut out = sends.lock().unwrap();
                                lanes.take_below(lanes.number(), std::ptr::null(), &mut out);
                                lanes.give_back(&mut out);
                            }
                        }
                    });
                }
            });
            let lane_ns = began.elapsed().as_nanos() as f64 / (THREADS * EACH) as f64;
            println!("round {round}: {lock_ns:.0} ns an announcement under one lock, {lane_ns:.0} ns on lanes");
        }
    }
}
