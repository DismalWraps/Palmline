//! The host's command allocators, shared by the lists a thread records one
//! after another in a frame.
//!
//! D3D12's rules: an allocator backs any number of lists, but only one of
//! them may be recording at a time; it may be reset only once the card
//! runs no list recorded from it; a list may be reset onto any allocator of
//! its type once it is closed, its earlier submission still running or
//! not. Its memory grows with what is recorded and is reused, not given
//! back, at its reset.
//!
//! So an allocator is taken by a thread for the frame (`crate::queue`'s
//! presents) it is taken in, and every list that thread opens in that frame
//! records from it while no other list is recording from it (a second list
//! the thread has open at the same time takes a second allocator). Each
//! list opened on it holds a [`Lease`] until its recording is done with:
//! the list is opened again (its submission has finished by then), given
//! back once its flight has landed, or dropped. When the frame has moved on
//! and every lease is back, the allocator is reset and returned to the
//! thread that created it (or dropped if that thread has ended). Keeping
//! reset allocators affine to their thread prevents a thread that records
//! dozens of lists a frame from rotating its allocators into lighter
//! threads' pools and inflating every pool's command-buffer high-water
//! mark. The lists the card may still run hold their
//! leases, and only those: that is what keeps an allocator from being reset
//! under them, whichever thread recorded, submitted or landed them.
//!
//! A reset allocator goes back to its thread's pool while that pool keeps
//! fewer than [`home_most`] of its kind; past that it is released (a burst
//! of lists at the start is not kept for the run). Otherwise no allocator is
//! released or taken anew in its place. An Intel Arc B-series card loses its device when
//! command allocators are released while lists run (Darner's
//! `DARNER_ALLOCATOR_TRIM`, which renews them after a while to give their
//! memory back, takes none anew on such a card for it; `crate::arc`). A trim
//! of [`FREE`] would need that guard.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use windows::Win32::Graphics::Direct3D12::*;

/// Whether each opened host list takes its own dedicated allocator instead of
/// sharing one per thread/frame (`PALMLINE_ALLOCATOR_PER_LIST`; on by default on an Intel
/// card under Windows, `crate::host::is_intel`, off on every other host, whose lists
/// take their allocators as before). From MaxiMaster3557's cnf-palmline-arc-b580
/// (`ed0a635e`, #2246).
///
/// On Intel Arc Battlemage (`32.0.101.9175`), sharing one allocator across many
/// lists grows its command memory past the first 64 KiB piece (`0x8000_xxxx_f000`),
/// triggering `DXGI_ERROR_DEVICE_HUNG` GPU page faults; paired with
/// `PALMLINE_LIST_CUT`, one allocator per list keeps every allocator within its
/// first piece and `FREE` keeps all allocators alive for reuse.
/// [`per_list`] from `PALMLINE_ALLOCATOR_PER_LIST` and the host: a set value wins; else on on a
/// native-Windows Intel card that is not Alchemist. On an A750 one allocator a list made the
/// driver make and free memory in each list's `Reset`, half the title's render and recording
/// threads' time: shared, 96 -> 83 ms a frame with ray tracing, 80 -> 55 ms without (Arc VI's
/// palmline-on-arc `34bdc9b`, no device loss).
fn per_list_for(env: Option<&str>, intel: bool, xe_hpg: bool) -> bool {
    match env.map(str::trim) {
        Some("0" | "off" | "false") => false,
        Some("1" | "on" | "true") => true,
        _ => intel && !xe_hpg,
    }
}

#[cfg(test)]
#[test]
fn alchemist_shares_allocators_battlemage_does_not_and_the_switch_wins() {
    assert!(!per_list_for(None, true, true), "Alchemist: shared");
    assert!(per_list_for(None, true, false), "other Intel (Battlemage): one a list");
    assert!(!per_list_for(None, false, false), "not Intel: shared");
    assert!(per_list_for(Some("1"), true, true));
    assert!(!per_list_for(Some(" 0 "), true, false));
}

/// [`per_list_reuses`] from `PALMLINE_ALLOCATOR_PER_LIST_REUSE`: on unless an off word. On, a list
/// opened on an allocator of its own takes it from its thread's [`Home`] pool and [`free`] resets it
/// back there; off, as up to 2026.12.22, each such list made an allocator and released it once the
/// card had run the list. That was a kernel allocation and its release for every list (with
/// `PALMLINE_LIST_CUT`, hundreds a frame), and it broke this file's rule that an Arc B-series card
/// never sees allocators released while lists run. The tester logs of Arc B570/B580 under Windows
/// showed 0.2-0.9 ms a draw against 0.035 ms for the same card under Linux, whose lists share theirs.
fn per_list_reuses_for(env: Option<&str>) -> bool {
    !matches!(env.map(str::trim), Some("0" | "off" | "false"))
}

#[cfg(test)]
#[test]
fn one_allocator_a_list_comes_from_the_pool_unless_switched_off() {
    assert!(per_list_reuses_for(None));
    assert!(per_list_reuses_for(Some("1")));
    assert!(!per_list_reuses_for(Some("0")));
    assert!(!per_list_reuses_for(Some(" off ")));
}

fn per_list_reuses() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| per_list_reuses_for(std::env::var("PALMLINE_ALLOCATOR_PER_LIST_REUSE").ok().as_deref()))
}

fn per_list() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = per_list_for(
            std::env::var("PALMLINE_ALLOCATOR_PER_LIST").ok().as_deref(),
            crate::host::is_intel(),
            crate::host::is_intel_xe_hpg(),
        );
        if on {
            tracing::info!(
                "command allocators: one allocator per host list (PALMLINE_ALLOCATOR_PER_LIST=0: share per thread/frame)"
            );
        }
        on
    })
}

/// The most reset allocators of one kind a thread's [`Home`] keeps by
/// default: above what a thread opens at once in a frame times the frames
/// whose lists are still on the card, so steady recording takes them all
/// back from its pool; a burst (hundreds of lists open at the start) is not
/// kept for the run. A dropped allocator is made again at the next need.
const HOME_MOST: usize = 16;

/// `PALMLINE_ALLOCATOR_HOME_MOST` (a count; `0` or `off`: keep every one, as
/// before 2026-12-16), else [`HOME_MOST`]; on an Intel card under Windows
/// every one is kept whatever is set, as no allocator may be released while
/// lists run there (the module's notes, `crate::arc`).
fn home_most_for(env: Option<&str>, intel: bool) -> usize {
    if intel {
        return usize::MAX;
    }
    match env.map(str::trim) {
        Some("0" | "off" | "false") => usize::MAX,
        Some(v) => v.parse().ok().filter(|&n: &usize| n > 0).unwrap_or(HOME_MOST),
        None => HOME_MOST,
    }
}

#[cfg(test)]
#[test]
fn a_home_keeps_sixteen_unless_asked_and_intel_keeps_all() {
    assert_eq!(home_most_for(None, false), 16);
    assert_eq!(home_most_for(Some(" 32 "), false), 32);
    assert_eq!(home_most_for(Some("0"), false), usize::MAX);
    assert_eq!(home_most_for(Some("off"), false), usize::MAX);
    assert_eq!(home_most_for(Some("many"), false), 16);
    assert_eq!(home_most_for(Some("4"), true), usize::MAX);
}

/// [`home_most_for`] of this host, read once.
fn home_most() -> usize {
    static MOST: OnceLock<usize> = OnceLock::new();
    *MOST.get_or_init(|| {
        home_most_for(
            std::env::var("PALMLINE_ALLOCATOR_HOME_MOST").ok().as_deref(),
            crate::arc::intel_windows() || crate::arc::command_memory_kept(),
        )
    })
}

/// The kinds of allocator: for direct lists (both host queues run them,
/// `crate::queues::COMPUTE_TYPE`) and for the copy queue's.
pub(crate) const DIRECT: usize = 0;
pub(crate) const COPY: usize = 1;
const KINDS: [D3D12_COMMAND_LIST_TYPE; 2] = [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COPY];

/// One thread's reset-and-free allocators, by kind (LIFO for hot reuse).
struct Home<T> {
    by_kind: Mutex<[Vec<T>; 2]>,
}

impl<T> Home<T> {
    fn new() -> Self {
        Self { by_kind: Mutex::new([Vec::new(), Vec::new()]) }
    }

    #[cfg(test)]
    fn push(&self, kind: usize, item: T, free_count: &AtomicUsize) {
        assert!(self.keep(kind, item, usize::MAX, free_count).is_none());
    }

    /// Keeps `item` for a later [`Home::pop`] while fewer than `most` of its
    /// kind are kept, else gives it back: the caller drops it once the pool
    /// is unlocked.
    fn keep(&self, kind: usize, item: T, most: usize, free_count: &AtomicUsize) -> Option<T> {
        let mut by_kind = self.by_kind.lock().unwrap_or_else(|e| e.into_inner());
        if by_kind[kind].len() >= most {
            return Some(item);
        }
        by_kind[kind].push(item);
        free_count.fetch_add(1, Relaxed);
        None
    }

    fn pop(&self, kind: usize, free_count: &AtomicUsize) -> Option<T> {
        let item = self.by_kind.lock().unwrap_or_else(|e| e.into_inner())[kind].pop();
        if item.is_some() {
            free_count.fetch_sub(1, Relaxed);
        }
        item
    }

    fn drain_all(&self, free_count: &AtomicUsize) -> Vec<T> {
        let mut by_kind = self.by_kind.lock().unwrap_or_else(|e| e.into_inner());
        let mut drained = Vec::with_capacity(by_kind[DIRECT].len() + by_kind[COPY].len());
        for q in &mut *by_kind {
            free_count.fetch_sub(q.len(), Relaxed);
            drained.append(q);
        }
        drained
    }
}

/// Reset allocators currently held across all threads' [`Home`] pools.
static FREE_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Every thread's [`Home`] pool, for [`relieve`] to empty when the host is
/// short of memory. Taken alone, or before a home's own lock: never under it.
static HOMES: Mutex<Vec<Weak<Home<Arc<Pooled>>>>> = Mutex::new(Vec::new());

/// A new thread's [`Home`] pool, listed for [`relieve`].
fn new_home() -> Arc<Home<Arc<Pooled>>> {
    let home = Arc::new(Home::new());
    let mut homes = HOMES.lock().unwrap_or_else(|e| e.into_inner());
    homes.retain(|h| h.strong_count() > 0);
    homes.push(Arc::downgrade(&home));
    home
}

/// One allocator and what it is used for.
struct Pooled {
    allocator: ID3D12CommandAllocator,
    kind: usize,
    home: Weak<Home<Arc<Pooled>>>,
    state: Mutex<State>,
}

// SAFETY: D3D12 allocators may be used from any thread; every use of this
// one (a list opened on it, its reset) is claimed under `state` first, so
// two threads never use it at once.
unsafe impl Send for Pooled {}
// SAFETY: as above.
unsafe impl Sync for Pooled {}

#[derive(Default)]
struct State {
    /// Leases out: lists recorded from it since its reset whose recording
    /// is not done with.
    leases: u32,
    /// One of those lists is recording.
    recording: bool,
    /// In a thread's allocators for the frame ([`Taken`]): lists may still
    /// be opened on it.
    taken: bool,
    /// The last frame a list was opened on it, for the counts.
    frame: u64,
}

impl Drop for Pooled {
    fn drop(&mut self) {
        COUNTS[ALIVE].fetch_sub(1, Relaxed);
    }
}

/// What a list holds of the allocator it was opened on, until its recording
/// is done with: dropped, it gives the allocator back.
pub(crate) struct Lease {
    pooled: Arc<Pooled>,
    /// The list is recording (opened and not closed yet).
    recording: AtomicBool,
}

impl Lease {
    /// The list was closed: the allocator may take another list.
    pub(crate) fn closed(&self) {
        if self.recording.swap(false, Relaxed) {
            lock(&self.pooled).recording = false;
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = lock(&self.pooled);
        if *self.recording.get_mut() {
            state.recording = false;
        }
        state.leases -= 1;
        if state.leases == 0 && !state.taken {
            drop(state);
            free(self.pooled.clone());
        }
    }
}

fn lock(pooled: &Pooled) -> std::sync::MutexGuard<'_, State> {
    pooled.state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Resets an allocator no lease and no thread holds and returns it to its
/// owning thread's [`Home`] pool, or drops it if that thread has ended.
/// (Nothing else can reach it: no thread takes it, no list is on it.)
fn free(pooled: Arc<Pooled>) {
    let Some(home) = pooled.home.upgrade() else {
        return;
    };
    // SAFETY: every list recorded from it since its reset gave its lease
    // back: none is recording, and none the card may still run.
    if let Err(e) = unsafe { pooled.allocator.Reset() } {
        crate::host::fail(format_args!("a command allocator did not reset ({e})"));
    }
    COUNTS[RESET].fetch_add(1, Relaxed);
    let kind = pooled.kind;
    if let Some(over) = home.keep(kind, pooled, home_most(), &FREE_COUNT) {
        // Let go with the pool unlocked. Reset, with no lease and no list
        // on it: the card runs nothing recorded from it.
        COUNTS[DROPPED].fetch_add(1, Relaxed);
        drop(over);
    }
}

/// A thread's allocators for the frame, by kind, and its affine free pool.
struct Taken {
    frame: u64,
    by_kind: [Vec<Arc<Pooled>>; 2],
    home: Option<Arc<Home<Arc<Pooled>>>>,
}

fn drain_preserving_capacity<T>(items: &mut Vec<T>, mut consume: impl FnMut(T)) {
    for item in items.drain(..) {
        consume(item);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    use super::{COPY, DIRECT, Home, drain_preserving_capacity};

    #[test]
    fn draining_allocators_keeps_the_per_kind_vector_allocation() {
        let mut allocators = Vec::with_capacity(8);
        allocators.extend([1, 2, 3]);
        let allocation = allocators.as_ptr();
        let capacity = allocators.capacity();
        let mut released = Vec::new();

        drain_preserving_capacity(&mut allocators, |allocator| released.push(allocator));

        assert_eq!(released, [1, 2, 3]);
        assert!(allocators.is_empty());
        assert_eq!(allocators.as_ptr(), allocation);
        assert_eq!(allocators.capacity(), capacity);
    }

    #[test]
    fn home_keeps_allocators_affine_per_thread_and_tracks_free_count() {
        let free_count = AtomicUsize::new(0);
        let heavy = Arc::new(Home::new());
        let light = Arc::new(Home::new());

        heavy.push(DIRECT, "heavy-1", &free_count);
        heavy.push(DIRECT, "heavy-2", &free_count);
        light.push(DIRECT, "light-1", &free_count);
        light.push(COPY, "light-copy", &free_count);
        assert_eq!(free_count.load(Relaxed), 4);

        assert_eq!(light.pop(DIRECT, &free_count), Some("light-1"));
        assert_eq!(light.pop(DIRECT, &free_count), None);
        assert_eq!(heavy.pop(DIRECT, &free_count), Some("heavy-2"));
        assert_eq!(heavy.pop(DIRECT, &free_count), Some("heavy-1"));
        assert_eq!(light.pop(COPY, &free_count), Some("light-copy"));
        assert_eq!(free_count.load(Relaxed), 0);
    }

    #[test]
    fn a_home_gives_back_what_it_has_no_room_for_per_kind() {
        let free_count = AtomicUsize::new(0);
        let home = Home::new();
        assert_eq!(home.keep(DIRECT, 1, 2, &free_count), None);
        assert_eq!(home.keep(DIRECT, 2, 2, &free_count), None);
        assert_eq!(home.keep(DIRECT, 3, 2, &free_count), Some(3));
        // The other kind has its own room.
        assert_eq!(home.keep(COPY, 4, 2, &free_count), None);
        assert_eq!(free_count.load(Relaxed), 3);
        assert_eq!(home.pop(DIRECT, &free_count), Some(2));
        assert_eq!(home.keep(DIRECT, 5, 2, &free_count), None);
        assert_eq!(free_count.load(Relaxed), 3);
    }

    #[test]
    fn dropping_home_drains_buffered_items_and_invalidates_weak_return() {
        let free_count = AtomicUsize::new(0);
        let home = Arc::new(Home::new());
        let weak = Arc::downgrade(&home);

        home.push(DIRECT, 10u32, &free_count);
        home.push(COPY, 20u32, &free_count);
        assert_eq!(free_count.load(Relaxed), 2);

        let drained = home.drain_all(&free_count);
        assert_eq!(drained, [10, 20]);
        assert_eq!(free_count.load(Relaxed), 0);

        drop(home);
        assert!(weak.upgrade().is_none());
    }
}

impl Taken {
    /// The frame moved on (or the thread ends): its allocators take no
    /// more lists, and those with no lease out are reset.
    fn let_go(&mut self) {
        for kind in &mut self.by_kind {
            drain_preserving_capacity(kind, |pooled| {
                let mut state = lock(&pooled);
                state.taken = false;
                if state.leases == 0 {
                    drop(state);
                    free(pooled);
                }
            });
        }
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        self.let_go();
        if let Some(home) = self.home.take() {
            drop(home.drain_all(&FREE_COUNT));
        }
    }
}

thread_local! {
    static TAKEN: RefCell<Taken> = const {
        RefCell::new(Taken { frame: 0, by_kind: [Vec::new(), Vec::new()], home: None })
    };
}

/// Opens a list on an allocator of `kind` of this thread's (`with` resets a
/// list onto it, or makes one on it): the lease it holds, and what `with`
/// gave.
fn open_with<T>(
    kind: usize,
    mut with: impl FnMut(&ID3D12CommandAllocator) -> windows::core::Result<T>,
) -> windows::core::Result<(Lease, T)> {
    let frame = crate::queue::presented();
    let pooled = if per_list() {
        // The thread's pool, unless switched off or the thread is ending: then one made for this list.
        let home = if per_list_reuses() {
            TAKEN.try_with(|taken| taken.borrow_mut().home.get_or_insert_with(new_home).clone()).ok()
        } else {
            None
        };
        let p = take(kind, false, home.as_ref())?;
        claim(&p, frame);
        p
    } else {
        TAKEN
            .try_with(|taken| -> windows::core::Result<Arc<Pooled>> {
                let mut taken = taken.borrow_mut();
                if taken.frame != frame {
                    taken.let_go();
                    taken.frame = frame;
                }
                let found = taken.by_kind[kind].iter().find(|p| claim(p, frame)).cloned();
                match found {
                    Some(p) => Ok(p),
                    None => {
                        let home = taken.home.get_or_insert_with(new_home).clone();
                        let p = take(kind, true, Some(&home))?;
                        claim(&p, frame);
                        taken.by_kind[kind].push(p.clone());
                        Ok(p)
                    }
                }
            })
            .unwrap_or_else(|_| {
                // The thread is ending: one allocator for this list alone.
                let p = take(kind, false, None)?;
                claim(&p, frame);
                Ok(p)
            })?
    };
    let lease = Lease { pooled, recording: AtomicBool::new(true) };
    COUNTS[LISTS].fetch_add(1, Relaxed);
    let made = crate::host::again_on_oom(|| with(&lease.pooled.allocator))?;
    Ok((lease, made))
}

/// Claims `pooled` for a list to record on, if none is recording on it.
fn claim(pooled: &Pooled, frame: u64) -> bool {
    let mut state = lock(pooled);
    if state.recording {
        return false;
    }
    state.recording = true;
    state.leases += 1;
    if state.frame != frame {
        state.frame = frame;
        COUNTS[USED].fetch_add(1, Relaxed);
    }
    true
}

/// A reset allocator of `kind`, kept in this thread's [`Home`] pool or made,
/// taken by a thread (`taken`) or by one list alone.
fn take(kind: usize, taken: bool, home: Option<&Arc<Home<Arc<Pooled>>>>) -> windows::core::Result<Arc<Pooled>> {
    let kept = home.and_then(|h| h.pop(kind, &FREE_COUNT));
    let pooled = match kept {
        Some(p) => p,
        None => {
            let Some(host) = crate::host::host() else {
                return Err(windows::core::Error::empty());
            };
            crate::made::at(if kind == COPY { "copy command allocator" } else { "command allocator" }, 0);
            // SAFETY: plain object creation.
            let allocator: ID3D12CommandAllocator =
                crate::host::again_on_oom(|| unsafe { host.device.CreateCommandAllocator(KINDS[kind]) })?;
            COUNTS[ALIVE].fetch_add(1, Relaxed);
            Arc::new(Pooled {
                allocator,
                kind,
                home: home.map(Arc::downgrade).unwrap_or_default(),
                state: Mutex::default(),
            })
        }
    };
    lock(&pooled).taken = taken;
    Ok(pooled)
}

/// Opens the closed list `list`, of `kind`, for recording on one of this
/// thread's allocators: the lease it holds until its recording is done
/// with. The list's earlier submission need not have finished.
pub(crate) fn open(kind: usize, list: &ID3D12GraphicsCommandList) -> windows::core::Result<Lease> {
    // SAFETY: a closed list of ours, onto an allocator of its type no other
    // list is recording on.
    open_with(kind, |allocator| unsafe { list.Reset(allocator, None) }).map(|(lease, ())| lease)
}

/// A new list of `kind`, open for recording on one of this thread's
/// allocators, and its lease.
pub(crate) fn create(kind: usize, device: &ID3D12Device) -> windows::core::Result<(Lease, ID3D12GraphicsCommandList)> {
    // SAFETY: plain object creation, on an allocator of its type no other
    // list is recording on.
    open_with(kind, |allocator| unsafe { device.CreateCommandList(0, KINDS[kind], allocator, None) })
}

/// A new list of `kind`, closed, on no allocator ([`open`] opens it).
pub(crate) fn closed_list(kind: usize, device: &ID3D12Device) -> windows::core::Result<ID3D12GraphicsCommandList> {
    use windows::core::Interface;
    let device = device.cast::<ID3D12Device4>()?;
    // SAFETY: plain object creation.
    crate::host::again_on_oom(|| unsafe { device.CreateCommandList1(0, KINDS[kind], D3D12_COMMAND_LIST_FLAG_NONE) })
}

/// The host is short of memory (`crate::host::again_on_oom`): the
/// allocators kept reset for reuse go, with the memory their recordings
/// grew to (a reset keeps it). Only those: no list is on them and no thread
/// holds them. How many went. (The homes are copied out of [`HOMES`]
/// first and each home's lock is taken last wherever it is taken, so this
/// may be called with any other lock held.)
pub(crate) fn relieve() -> usize {
    let homes: Vec<_> = HOMES.lock().unwrap_or_else(|e| e.into_inner()).iter().filter_map(Weak::upgrade).collect();
    homes.iter().map(|home| home.drain_all(&FREE_COUNT).len()).sum()
}

const USED: usize = 0;
const RESET: usize = 1;
const LISTS: usize = 2;
const SKIPPED: usize = 3;
const ALIVE: usize = 4;
const DROPPED: usize = 5;
/// Since the last report: allocators a list was opened on in a frame
/// (counted once a frame each), allocator resets, lists opened on them,
/// host lists a submission did not send as they held nothing
/// ([`skipped`]); allocators alive; and reset allocators let go as their
/// thread kept enough ([`home_most`]).
static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// A submission did not send a host list: it was given back with nothing
/// recorded since (a title list submitted again with no reset).
pub(crate) fn skipped() {
    COUNTS[SKIPPED].fetch_add(1, Relaxed);
}

/// Since the last report (diagnostics): untouched host lists skipped without
/// submission (`crate::host::HostList::untouched`: no draw, dispatch, copy,
/// clear, texture state, barrier, or bottom-of-pipe write).
#[cfg(feature = "diagnostics")]
static UNTOUCHED: AtomicU64 = AtomicU64::new(0);

/// An untouched host list with no work was skipped without submission (diagnostics).
#[cfg(feature = "diagnostics")]
pub(crate) fn skipped_untouched() {
    UNTOUCHED.fetch_add(1, Relaxed);
}

/// The report's line, per frame (every build, beside the host objects
/// made).
pub(crate) fn log(frames: f64) {
    let [used, reset, lists, skipped, dropped] =
        [USED, RESET, LISTS, SKIPPED, DROPPED].map(|i| COUNTS[i].swap(0, Relaxed));
    let free = FREE_COUNT.load(Relaxed);
    #[cfg(feature = "diagnostics")]
    let untouched = format!(
        "; host lists skipped as untouched (no work or barriers) {:.1}",
        UNTOUCHED.swap(0, Relaxed) as f64 / frames
    );
    #[cfg(not(feature = "diagnostics"))]
    let untouched = "";
    let arc = match crate::arc::counts() {
        [0, 0] => String::new(),
        [kept, left] => format!(
            "; since the start, D3D12 lists kept unreleased (PALMLINE_COMMAND_MEMORY) {kept}, \
             mesh draws with no colour target left out (PALMLINE_DEPTH_MESH) {left}"
        ),
    };
    tracing::info!(
        "command allocators a frame: {:.1} recorded into, {:.1} lists opened on them ({:.1} an allocator), {:.1} reset; \
         {} alive, {free} of them reset and free, {:.1} let go past PALMLINE_ALLOCATOR_HOME_MOST; \
         host lists not sent as they held nothing {:.1}{untouched}{arc}",
        used as f64 / frames,
        lists as f64 / frames,
        lists as f64 / used.max(1) as f64,
        reset as f64 / frames,
        COUNTS[ALIVE].load(Relaxed),
        dropped as f64 / frames,
        skipped as f64 / frames,
    );
}
