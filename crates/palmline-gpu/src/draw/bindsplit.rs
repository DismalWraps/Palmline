//! `PALMLINE_BIND_SPLIT`: where the bind path's time goes, in release
//! builds. With the switch on, the bind of every draw and dispatch counts
//! the processor ticks of its parts on the recording thread (two reads a
//! span, no shared write: a thread's sums join the totals every 512 binds),
//! and the meter prints one line per report with each part's calls and
//! milliseconds a frame, all recording threads together. `2` also counts,
//! for each list built, whether a list of the same layout and the same
//! records was built before on the thread: in the same host list, earlier
//! in the frame, or in an earlier frame (what a cache of built lists by
//! their content could find). Off (unset), every span is one load of a
//! flag.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The spans, a count and a time each (`what`, `what + 1`).
/// The draw's preparation (`State::prepare_for`), with the bind.
pub(crate) const PREP: usize = 0;
/// Every bind (draws, mesh dispatches, dispatches).
pub(crate) const BIND: usize = 2;
/// The bind's head: heaps, root signature, pipeline, its keeps.
pub(crate) const HEAD: usize = 4;
/// A stage's tables read through lists (`State::table_lists`).
pub(crate) const LISTS: usize = 6;
/// A list built (`State::stand`, the list does not stand).
pub(crate) const BUILD: usize = 8;
/// An entry found for a list (`State::list_entry`).
pub(crate) const ENTRY: usize = 10;
/// A staged view taken for an entry (`stage::take`).
pub(crate) const TAKE: usize = 12;
/// A view's memory made readable (`readable`).
pub(crate) const READ: usize = 14;
/// The work owed by a list's entries done at a bind.
pub(crate) const OWED: usize = 16;
/// A list's words written into the list's scratch memory.
pub(crate) const PUT: usize = 18;
/// Sampler tables of a stage without lists.
pub(crate) const SAMPLERS: usize = 20;
/// The stage's user data found and sent.
pub(crate) const USER: usize = 22;
/// The stage's root views found and set.
pub(crate) const ROOTS: usize = 24;
/// The draw's vertex and index buffers.
pub(crate) const INPUT: usize = 26;
/// A table's layout read (`tablefill::entries`).
pub(crate) const LAYOUT: usize = 28;
/// A record's slot read (`descriptor::read_slot`) in a build.
pub(crate) const SLOT: usize = 30;
/// A stage's own list (twins, views of bytes, entries past the table).
pub(crate) const OWN: usize = 32;
/// The start of a stage's lists: the live state, the counts.
pub(crate) const START: usize = 34;
/// Lists copied into the bind's scratch chunk.
pub(crate) const PLACE: usize = 36;
/// Counts alone: lists that stood with nothing owed, entries carried from
/// the list before, lists built from the list before.
pub(crate) const STOOD: usize = 38;
pub(crate) const CARRIED: usize = 39;
pub(crate) const FROM_BEFORE: usize = 40;
/// `2`: lists built whose layout and records a list built before on the
/// thread had: in the same host list, earlier in the same frame, in an
/// earlier frame; and the entries of those.
pub(crate) const SAME_LIST: usize = 41;
pub(crate) const SAME_FRAME: usize = 42;
pub(crate) const EARLIER: usize = 43;
pub(crate) const SAME_ENTRIES: usize = 44;
const N: usize = 45;

static MODE: OnceLock<u8> = OnceLock::new();

fn mode() -> u8 {
    *MODE.get_or_init(|| match std::env::var("PALMLINE_BIND_SPLIT").ok().as_deref().map(str::trim) {
        Some("2") => 2,
        _ => u8::from(palmline_core::switch::on("PALMLINE_BIND_SPLIT")),
    })
}

/// Whether the bind path counts its parts.
#[inline(always)]
pub(crate) fn on() -> bool {
    mode() != 0
}

/// Whether built lists are compared by their content too (`2`).
#[inline(always)]
pub(crate) fn repeats() -> bool {
    mode() == 2
}

static TOTAL: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static BASE: OnceLock<(std::time::Instant, u64)> = OnceLock::new();
thread_local! {
    static LOCAL: [Cell<u64>; N] = const { [const { Cell::new(0) }; N] };
}

/// The processor's tick count (elsewhere than on x86-64, nanoseconds since
/// the first look).
#[inline(always)]
fn ticks() -> u64 {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: reads the time stamp counter.
    unsafe {
        core::arch::x86_64::_rdtsc()
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        static START: OnceLock<std::time::Instant> = OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
    }
}

#[inline(always)]
pub(crate) fn add(what: usize, n: u64) {
    if on() {
        LOCAL.with(|l| l[what].set(l[what].get() + n));
    }
}

/// A span of the thread's time ([`span`]): counted once and its ticks
/// added when dropped.
pub(crate) struct Span(usize, u64);

#[inline(always)]
pub(crate) fn span(what: usize) -> Span {
    if on() { Span(what, ticks()) } else { Span(usize::MAX, 0) }
}

impl Drop for Span {
    #[inline(always)]
    fn drop(&mut self) {
        if self.0 == usize::MAX {
            return;
        }
        let t = ticks().wrapping_sub(self.1);
        let what = self.0;
        let flush_now = LOCAL.with(|l| {
            l[what].set(l[what].get() + 1);
            l[what + 1].set(l[what + 1].get() + t);
            what == BIND && l[BIND].get() >= 512
        });
        if flush_now {
            flush();
        }
    }
}

/// The thread's sums into the totals.
fn flush() {
    BASE.get_or_init(|| (std::time::Instant::now(), ticks()));
    LOCAL.with(|l| {
        for (cell, total) in l.iter().zip(&TOTAL) {
            let n = cell.replace(0);
            if n != 0 {
                total.fetch_add(n, Relaxed);
            }
        }
    });
}

/// A list built ([`State::stand`]) whose layout is `layout` and whose
/// records hash to `records` (`2`): counted by where a list of the same
/// content was built before on this thread.
pub(crate) fn built_content(layout: u64, records: u64, list: u64, entries: usize) {
    const SLOTS: usize = 1 << 13;
    thread_local! {
        static SEEN: std::cell::RefCell<Vec<(u64, u64, u64)>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let key = (layout ^ records.rotate_left(29)).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let frame = crate::frame::current();
    SEEN.with_borrow_mut(|seen| {
        if seen.is_empty() {
            seen.resize(SLOTS, (0, 0, 0));
        }
        let at = (key >> 51) as usize % SLOTS;
        let (k, l, f) = seen[at];
        if k == key {
            let what = if l == list {
                SAME_LIST
            } else if f == frame {
                SAME_FRAME
            } else {
                EARLIER
            };
            add(what, 1);
            add(SAME_ENTRIES, entries as u64);
        }
        seen[at] = (key, list, frame);
    });
}

/// A hash of a list's records (32 bytes each, `None` past the heap's
/// end), for [`built_content`].
pub(crate) fn records_hash(records: impl Iterator<Item = Option<[u64; 4]>>) -> u64 {
    let mut h = 0x243F_6A88_85A3_08D3u64;
    for r in records {
        let r = r.unwrap_or([u64::MAX; 4]);
        for w in r {
            h = (h ^ w).wrapping_mul(0x0000_0100_0000_01B3).rotate_left(23);
        }
    }
    h
}

/// The report's line, per frame.
pub(crate) fn line(frames: f64) {
    if !on() {
        return;
    }
    flush();
    let v: Vec<f64> = TOTAL.iter().map(|c| c.swap(0, Relaxed) as f64 / frames).collect();
    let per_tick = BASE.get().map_or(0.0, |(at, t)| {
        let ticks = ticks().wrapping_sub(*t).max(1) as f64;
        at.elapsed().as_secs_f64() * 1e3 / ticks
    });
    let ms = |i: usize| v[i + 1] * per_tick;
    tracing::info!(
        "bind split per frame, all recording threads: {:.0} draws prepared {:.2} ms (vertex and index buffers {:.2} ms); \
         {:.0} binds {:.2} ms: head {:.2} ms; {:.0} stages' lists {:.2} ms (start {:.2} ms; {:.0} built {:.2} ms, of them \
         {:.0} from the list before with {:.0} entries carried, layouts {:.2} ms, {:.0} slots read {:.2} ms, {:.0} entries \
         found {:.2} ms, {:.0} views taken {:.2} ms; {:.0} stood with nothing owed; {:.0} owed works {:.2} ms; {:.0} \
         written {:.2} ms; {:.0} own lists {:.2} ms; {:.0} placed {:.2} ms); {:.0} readable {:.2} ms; sampler tables \
         {:.2} ms; user data {:.2} ms; root views {:.2} ms; content repeats: {:.0} in the same list, {:.0} earlier in \
         the frame, {:.0} in an earlier frame ({:.0} entries)",
        v[PREP],
        ms(PREP),
        ms(INPUT),
        v[BIND],
        ms(BIND),
        ms(HEAD),
        v[LISTS],
        ms(LISTS),
        ms(START),
        v[BUILD],
        ms(BUILD),
        v[FROM_BEFORE],
        v[CARRIED],
        ms(LAYOUT),
        v[SLOT],
        ms(SLOT),
        v[ENTRY],
        ms(ENTRY),
        v[TAKE],
        ms(TAKE),
        v[STOOD],
        v[OWED],
        ms(OWED),
        v[PUT],
        ms(PUT),
        v[OWN],
        ms(OWN),
        v[PLACE],
        ms(PLACE),
        v[READ],
        ms(READ),
        ms(SAMPLERS),
        ms(USER),
        ms(ROOTS),
        v[SAME_LIST],
        v[SAME_FRAME],
        v[EARLIER],
        v[SAME_ENTRIES],
    );
}
