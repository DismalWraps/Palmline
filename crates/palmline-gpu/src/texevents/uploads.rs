//! Queued uploads: their bytes read and detiled late ([`Late`]) by the
//! texture thread or a drain, and the upload memory they are cut from.

use crate::texevents::hosted::view_age;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Acquire;
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

use super::at::*;

use super::{ARENA, BOUND, OWN_UPLOAD, PLACEMENT, add, with_registry};
use super::doubts::check_on;
use super::hosted::{Hosted, Maker};
use super::objects::ObjectUpload;
use super::placed::told;
#[cfg(feature = "diagnostics")]
use super::placed::not_there;
use super::shapes::{Shape, hash_runs};

/// An upload waiting for a drain.
pub(super) struct Pending {
    pub(super) late: Arc<Late>,
    /// The frame its event came in.
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    pub(super) frame: u64,
}

/// A queued upload's bytes. The title leaves the memory a view names as it
/// is from the view's write to the memory's release (on the console the GPU
/// reads it there at every draw), so the bytes need not be read inside the
/// title's call: the texture workers read and detile them ([`read_late`]),
/// or the drain that reaches the upload first. A release of the memory
/// marks the upload ([`release`], before the memory goes): a read that ends
/// after the mark is thrown away, and none starts.
pub(super) struct Late {
    pub(super) hosted: Arc<Hosted>,
    pub(super) shape: Arc<Shape>,
    pub(super) address: u64,
    pub(super) state: Mutex<Bytes>,
    /// Told when a read ends or the upload is dropped (a drain waits for a
    /// read a texture worker is in).
    pub(super) settled: std::sync::Condvar,
    /// The submission whose drain last left it for a later one, its host
    /// texture not to be made yet ([`settle_miss`]); [`NEVER_LEFT`]: none did.
    pub(super) left_by: AtomicU64,
}

/// [`Late::left_by`] of an upload no drain left.
const NEVER_LEFT: u64 = u64::MAX;

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Late {}

// SAFETY: as above.
unsafe impl Sync for Late {}

pub(super) enum Bytes {
    /// Not read yet.
    Waiting,
    /// One thread is reading them.
    Reading,
    /// In upload memory (the buffer and the offset in it; none: they could
    /// not be detiled, no copy), with the bytes counted against [`BOUND`].
    Read(Option<(ID3D12Resource, u64)>, u64),
    /// Their memory was released first: no copy, only the move to the
    /// shader-read state.
    Dropped,
}

impl Late {
    pub(super) fn new(hosted: Arc<Hosted>, shape: Arc<Shape>, address: u64) -> Arc<Late> {
        Arc::new(Late {
            hosted,
            shape,
            address,
            state: Mutex::new(Bytes::Waiting),
            settled: std::sync::Condvar::new(),
            left_by: AtomicU64::new(NEVER_LEFT),
        })
    }

    /// Whether the drain of submission `number` left it for a later one.
    fn left_in(&self, number: u64) -> bool {
        self.left_by.load(Acquire) == number
    }

    /// Whether the drain of submission `number` has still to read it, or to
    /// wait for the read a texture worker is in.
    fn unread(&self, number: u64) -> bool {
        match *self.state() {
            Bytes::Reading => true,
            Bytes::Waiting => !self.left_in(number),
            Bytes::Read(..) | Bytes::Dropped => false,
        }
    }

    pub(super) fn state(&self) -> std::sync::MutexGuard<'_, Bytes> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes the turn to read it (a drain waits for a read a texture worker
    /// is in): `None` if it is read, dropped or, for a worker, being read.
    /// `unreserve` gives back the bytes a worker reserved if its read ends
    /// without handing them to the queue ([`Reading`]).
    fn begin_read<F: Fn(u64, u64)>(&self, by_drain: bool, unreserve: F) -> Option<Reading<'_, F>> {
        let mut state = self.state();
        while by_drain && matches!(*state, Bytes::Reading) {
            state = self.settled.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        if !matches!(*state, Bytes::Waiting) {
            return None;
        }
        *state = Bytes::Reading;
        Some(Reading { late: self, by_drain, active: true, reserved: 0, epoch: 0, unreserve })
    }
}

/// Owns the turn to read an upload until it publishes a result. A worker
/// that unwinds leaves the read to the drain, unless a release already
/// dropped it, and gives back the bytes it reserved in that queue epoch.
struct Reading<'a, F: Fn(u64, u64)> {
    late: &'a Late,
    by_drain: bool,
    active: bool,
    reserved: u64,
    epoch: u64,
    unreserve: F,
}

impl<F: Fn(u64, u64)> Reading<'_, F> {
    /// Counts `bytes` against the upload bound for a worker's read (a drain
    /// reserves nothing). Called under `QUEUE`.
    fn reserve(&mut self, q: &mut Queue, bytes: u64) {
        if self.by_drain {
            return;
        }
        q.bytes += bytes;
        self.reserved = bytes;
        self.epoch = q.epoch;
    }

    /// Ends the read with `to` if no release dropped it meanwhile (`true`).
    fn settle(mut self, to: Bytes) -> bool {
        let kept = self.publish(to);
        if kept {
            // The queue now owns the reservation until release or drain.
            self.reserved = 0;
        }
        kept
    }

    fn publish(&mut self, to: Bytes) -> bool {
        let mut state = self.late.state();
        let kept = matches!(*state, Bytes::Reading);
        if kept {
            *state = to;
        }
        self.active = false;
        drop(state);
        self.late.settled.notify_all();
        kept
    }
}

impl<F: Fn(u64, u64)> Drop for Reading<'_, F> {
    fn drop(&mut self) {
        if self.active {
            self.publish(Bytes::Waiting);
        }
        // A release takes QUEUE before the state lock: never hold the latter here.
        if self.reserved != 0 {
            (self.unreserve)(self.epoch, self.reserved);
        }
    }
}

/// A release drops an upload ([`super::releases`]): the bytes it counted
/// against [`BOUND`] if it was read (0 if it was waiting or being read:
/// the reader gives back what it reserved, [`Reading`]), or `None`
/// if it was dropped before.
pub(super) fn drop_for_release(state: &Mutex<Bytes>, settled: &std::sync::Condvar) -> Option<u64> {
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    let freed = match std::mem::replace(&mut *guard, Bytes::Dropped) {
        Bytes::Dropped => return None,
        Bytes::Read(_, bytes) => bytes,
        Bytes::Waiting | Bytes::Reading => 0,
    };
    drop(guard);
    settled.notify_all();
    Some(freed)
}

/// Ends a read of `late` whose host texture was not made. One the host had no
/// memory for has no copy, and its entry leaves: its views read null. One that
/// could not be made yet (the allocator is not there) waits again and keeps its
/// entry. Whether it waits again.
fn settle_miss(reading: Reading<'_, impl Fn(u64, u64)>) -> bool {
    let late = reading.late;
    let unmade = late.hosted.unmade();
    let to = if unmade { Bytes::Read(None, 0) } else { Bytes::Waiting };
    if !reading.settle(to) {
        return false;
    }
    if !unmade {
        return true;
    }
    add(REFUSED, 1);
    let gone = with_registry(|r| {
        let its = r.entries.get(&late.address).is_some_and(|e| Arc::ptr_eq(&e.hosted, &late.hosted));
        if its {
            r.unplace(late.address);
        }
        its
    });
    if gone {
        told(late.address);
    }
    false
}

/// Reads and detiles `late`'s bytes unless that is done, being done by the
/// other reader (a drain then waits for it) or of no use any more.
/// `by_drain`: a drain reads what the texture workers have not reached; a
/// texture worker leaves an upload over the upload bound to the drain.
/// Whether it waits again because its host texture could not be made yet
/// ([`settle_miss`]): asking again at once would find no more.
pub(super) fn read_late(late: &Late, by_drain: bool) -> bool {
    // The turn is guarded from here on: a worker that unwinds hands the read
    // back (a drain waiting for it retries) and gives back what it reserved.
    let Some(mut reading) = late.begin_read(by_drain, |epoch, n| with_queue(|q| q.unreserve(epoch, n))) else {
        return false;
    };
    let _zone = palmline_tracy::zone!("texture events: detile");
    #[cfg(feature = "diagnostics")]
    let began = std::time::Instant::now();
    // No lock is held over the read: a release marks the upload and goes on.
    // The host texture, if no slot needed it yet: here, on a texture
    // worker, for nearly every one.
    // Its event's view is made with it, long before a slot shows it
    // ([`view_age`]).
    if view_age()
        && let Some(words) = late.hosted.first_view.get()
    {
        crate::descriptor::host::preview(&late.hosted, words, if by_drain { Maker::Drain } else { Maker::Thread });
    }
    if late.hosted.texture(if by_drain { Maker::Drain } else { Maker::Thread }).is_none() {
        return settle_miss(reading);
    }
    let footprints = late.shape.footprints(&late.hosted.desc);
    let memory = footprints.and_then(|f| {
        upload_then(
            f.total,
            // A release may have dropped it while the host texture was made
            // (no lock held): no memory is cut and nothing reserved then.
            |q| q.may_reserve(matches!(*late.state(), Bytes::Reading), by_drain, f.total),
            |q, cut| {
                reading.reserve(q, f.total);
                cut
            },
        )
    });
    let (Some(f), Some((buffer, offset, at))) = (footprints, memory) else {
        // No upload memory: the drain's turn, which goes without the copy.
        reading.settle(if by_drain { Bytes::Read(None, 0) } else { Bytes::Waiting });
        return false;
    };
    let mut hash = None;
    let reader = if by_drain { Reader::Drain } else { Reader::Thread };
    let (detiled, _missing) = with_runs(late.address, late.shape.size, &late.shape.runs, reader, |tiled| {
        if check_on() {
            hash = Some(hash_runs(tiled, &late.shape.runs));
        }
        crate::texture::detile_into(&late.shape.layout, tiled, at, &f.parts)
    });
    let counted = reading.reserved;
    if !reading.settle(Bytes::Read(detiled.then_some((buffer, offset)), counted)) {
        // Released while it was read: the bytes may be anything, and the
        // bytes it reserved were given back above.
        add(READ_RELEASED, 1);
        return false;
    }
    #[cfg(feature = "diagnostics")]
    add(if by_drain { DRAIN_READ_US } else { LATE_US }, began.elapsed().as_micros() as u64);
    if !detiled {
        add(NOT_DETILED, 1);
        return false;
    }
    add(if by_drain { BYTES_AT_DRAIN } else { BYTES_AT_EVENT }, f.total);
    if by_drain {
        add(DEFERRED, 1);
    }
    #[cfg(feature = "diagnostics")]
    late.hosted.read_for_copy(late.address, &late.shape, _missing);
    // (Bytes not there are counted in diagnostics builds only.)
    if hash.is_some() || _missing > 0 {
        with_registry(|r| {
            if let Some(e) = r.entries.get_mut(&late.address)
                && Arc::ptr_eq(&e.hosted, &late.hosted)
            {
                if hash.is_some() {
                    e.hash = hash;
                }
                #[cfg(feature = "diagnostics")]
                {
                    let serial = e.serial;
                    not_there(r, (late.address, serial), &late.shape, _missing, by_drain, crate::frame::current());
                }
            }
        });
    }
    false
}

/// Maximum workers in the [`send_late`] texture detiling pool (capped to keep
/// per-worker TLS read buffers bounded).
const LATE_MAX_WORKERS: usize = 3;
/// Uploads each of the pool's workers awake is left with before another is
/// woken: none, an upload is long enough to be worth a worker of its own.
const LATE_BACKLOG: usize = 0;

/// Ensures the `palmline-textures` detiling pool is initialized outside locks.
pub(super) fn late_pool() -> Option<&'static Arc<crate::work_queue::WorkQueue<Arc<Late>>>> {
    static POOL: OnceLock<Option<Arc<crate::work_queue::WorkQueue<Arc<Late>>>>> = OnceLock::new();
    POOL.get_or_init(|| {
        let workers = crate::work_queue::pool_workers(
            crate::work_queue::available_parallelism(),
            LATE_MAX_WORKERS,
        );
        crate::work_queue::spawn_pool(
            "palmline-textures",
            workers,
            None,
            LATE_BACKLOG,
            crate::host::frame_thread,
            |late: Arc<Late>| {
                read_late(&late, false);
            },
        )
    })
    .as_ref()
}

/// Hands `late` to the texture worker pool, initialized ahead of `REGISTRY`.
/// Without workers, the drain reads it.
pub(super) fn send_late(late: &Arc<Late>) {
    if let Some(pool) = late_pool() {
        let _ = pool.push(late.clone());
    }
}

pub(super) struct Arena {
    buffer: ID3D12Resource,
    data: *mut u8,
    pub(super) used: u64,
}

#[derive(Default)]
pub(super) struct Queue {
    pub(super) uploads: Vec<Pending>,
    /// Title slots the events wrote, to make at the drain.
    pub(super) mirrors: Vec<u64>,
    /// Title slots to make null at the drain if their host slot still shows
    /// that texture (its memory was released).
    pub(super) unbind: Vec<(u64, Arc<Hosted>)>,
    /// Upload bytes waiting.
    pub(super) bytes: u64,
    /// Raised each time a drain takes the queue and sets `bytes` to 0
    /// ([`Queue::taken`]): bytes a read reserved in an earlier epoch are no
    /// longer in `bytes`, so its undo leaves `bytes` alone ([`Queue::unreserve`]).
    epoch: u64,
    arena: Option<Arena>,
    /// Uploads into title texture objects' host copies (the video planes),
    /// in event order, their bytes taken at the event ([`take_objects`]).
    pub(super) objects: Vec<ObjectUpload>,
}

// SAFETY: D3D12 objects are free-threaded; the arena's mapping is written
// only by the thread that cut the piece.
unsafe impl Send for Queue {}

/// Upload memory a cut lacks ([`Queue::cut`]): a buffer of its own of
/// that many bytes, or a new arena.
enum Want {
    Own(u64),
    Arena,
}

/// Upload memory made for a [`Want`], with no lock held ([`make_upload`]).
pub(super) enum Made {
    Own(ID3D12Resource, *mut u8),
    Arena(Arena),
}

/// A cut of upload memory: the buffer, the offset in it, where the CPU
/// writes the bytes.
pub(super) type Cut = (ID3D12Resource, u64, *mut u8);

/// The upload memory `want` asks for. Called with no lock held: a creation
/// is a driver call.
fn make_upload(want: Want) -> Option<Made> {
    let host = crate::host::host()?;
    Some(match want {
        Want::Own(len) => {
            let (buffer, data) = host.upload_buffer(crate::hostmem::Pool::Upload, len)?;
            Made::Own(buffer, data)
        }
        Want::Arena => {
            let (buffer, data) = host.upload_buffer(crate::hostmem::Pool::Upload, ARENA)?;
            crate::host::name(&buffer, || "texture events' upload memory".into());
            Made::Arena(Arena { buffer, data, used: 0 })
        }
    })
}

/// What a drain finds in the queue ([`Queue::take_read`]).
pub(super) enum Taken {
    /// Uploads whose bytes are still to be read: the queue is as it was.
    Unread,
    /// Nothing for this drain.
    Nothing,
    /// What the drain sends.
    Drain(Ready),
}

/// The queue's uploads that have their bytes, and its slots.
pub(super) struct Ready {
    pub(super) pending: Vec<Pending>,
    pub(super) mirrors: Vec<u64>,
    pub(super) unbind: Vec<(u64, Arc<Hosted>)>,
    /// The addresses of the uploads left in the queue for a later drain.
    pub(super) later: Vec<u64>,
}

impl Queue {
    /// The uploads the drain of submission `number` has still to read.
    pub(super) fn unread(&self, number: u64) -> Vec<Arc<Late>> {
        self.uploads.iter().filter(|p| p.late.unread(number)).map(|p| p.late.clone()).collect()
    }

    /// Takes what waits for the drain of submission `number`, once every upload
    /// has its bytes but those that drain left for a later one
    /// ([`Late::left_by`]), which stay queued.
    pub(super) fn take_read(&mut self, number: u64) -> Taken {
        let mut left = false;
        for p in &self.uploads {
            if p.late.unread(number) {
                return Taken::Unread;
            }
            left |= p.late.left_in(number);
        }
        let later: Vec<Pending> = if left {
            // (A texture worker may begin to read one meanwhile. It reserves
            // its bytes under the lock held here, so in the next epoch.)
            self.uploads.extract_if(.., |p| matches!(*p.late.state(), Bytes::Waiting | Bytes::Reading)).collect()
        } else {
            Vec::new()
        };
        let pending = std::mem::replace(&mut self.uploads, later);
        if pending.is_empty() && self.mirrors.is_empty() && self.unbind.is_empty() {
            return Taken::Nothing;
        }
        self.taken();
        Taken::Drain(Ready {
            pending,
            mirrors: std::mem::take(&mut self.mirrors),
            unbind: std::mem::take(&mut self.unbind),
            later: self.uploads.iter().map(|p| p.late.address).collect(),
        })
    }

    /// Whether a read of `total` bytes may cut upload memory now: only while
    /// its entry is still being read (`reading`: a release has not dropped
    /// it, so its memory is still the title's), and for the texture workers
    /// only within the upload bound. Decided under `QUEUE`, which a release
    /// also holds while it drops entries, so none drops it between this and
    /// the reservation.
    fn may_reserve(&self, reading: bool, by_drain: bool, total: u64) -> bool {
        reading && (by_drain || self.bytes == 0 || self.bytes + total <= BOUND)
    }

    /// Takes back `n` bytes reserved in `epoch`, unless a drain has taken
    /// the queue since (and with it every byte reserved before).
    fn unreserve(&mut self, epoch: u64, n: u64) {
        if self.epoch == epoch {
            self.bytes = self.bytes.saturating_sub(n);
        }
    }

    /// A drain took the queue: no byte reserved so far is waiting any more.
    pub(super) fn taken(&mut self) {
        self.bytes = 0;
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// `len` bytes of upload memory on [`PLACEMENT`], cut from the arena, or
    /// what must be made first. `made`, memory made for an earlier `Want` of
    /// the same `len`: a buffer of its own is taken; an arena replaces the
    /// current one only if that still lacks room. What is not used any more
    /// (the made arena, or the one it replaced) is handed back, to be let go
    /// after the lock.
    fn cut(&mut self, len: u64, made: Option<Made>) -> Result<(Cut, Option<Made>), Want> {
        if len > OWN_UPLOAD {
            return match made {
                Some(Made::Own(buffer, data)) => Ok(((buffer, 0, data), None)),
                _ => Err(Want::Own(len)),
            };
        }
        let len = len.next_multiple_of(PLACEMENT);
        let spare = if self.arena.as_ref().is_none_or(|a| a.used + len > ARENA) {
            match made {
                Some(Made::Arena(a)) => self.arena.replace(a).map(Made::Arena),
                _ => return Err(Want::Arena),
            }
        } else {
            made
        };
        let a = self.arena.as_mut().ok_or(Want::Arena)?;
        let at = a.used;
        a.used += len;
        // SAFETY: inside the arena's mapping (`ARENA` bytes).
        Ok(((a.buffer.clone(), at, unsafe { a.data.add(at as usize) }), spare))
    }
}

/// `len` bytes of upload memory cut under `QUEUE`, and `then` run on the
/// queue with the cut in the same lock section. `may` decides under the
/// lock whether to cut at all (`None` if not).
///
/// `QUEUE` protects the queue only: memory to be made (a new arena, or a
/// buffer of its own over [`OWN_UPLOAD`]) is made with the lock let go
/// ([`make_upload`]), so that the drains are not held up by a creation;
/// then the lock is taken again, `may` decided again, and the cut made
/// with the new memory, which replaces the arena only if it still lacks
/// room (another cut may have made one meanwhile; the spare is let go after
/// the lock).
pub(super) fn upload_then<R>(len: u64, may: impl Fn(&Queue) -> bool, then: impl FnOnce(&mut Queue, Cut) -> R) -> Option<R> {
    let want = {
        let mut g = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        let q = g.get_or_insert_with(Queue::default);
        if !may(q) {
            return None;
        }
        match q.cut(len, None) {
            Ok((cut, _)) => return Some(then(q, cut)),
            Err(want) => want,
        }
    };
    let made = make_upload(want)?;
    let mut g = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    let q = g.get_or_insert_with(Queue::default);
    if !may(q) {
        drop(g);
        drop(made);
        return None;
    }
    let (cut, spare) = q.cut(len, Some(made)).ok()?;
    let r = then(q, cut);
    drop(g);
    drop(spare);
    Some(r)
}

static QUEUE: Mutex<Option<Queue>> = Mutex::new(None);

pub(super) fn with_queue<R>(f: impl FnOnce(&mut Queue) -> R) -> R {
    let mut g = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Queue::default))
}

thread_local! {
    static READ: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Who reads title memory through [`with_runs`] (counted apart where pages
/// are not there): an entry's read by a texture worker, by a drain (one
/// it reached first, over the upload bound, or again after a write of
/// ours), a texture object's host copy at its event or making, the check's
/// hash.
#[derive(Clone, Copy)]
pub(super) enum Reader {
    Thread,
    Drain,
    Object,
    #[cfg(feature = "diagnostics")]
    Check,
}

/// `f` with `size` bytes from `address` of which only the pieces `runs`
/// (offset, length) are read from title memory (pages not there read as
/// zeros; counted by `reader`); the bytes between them are whatever this
/// thread's buffer held, and nothing may look at them. Also returns, in
/// diagnostics builds, the bytes of the runs that were not there (by
/// 64 KiB block, `crate::texture::mapped_bytes`; 0 in other builds).
pub(super) fn with_runs<R>(address: u64, size: usize, runs: &[(u64, u64)], reader: Reader, f: impl FnOnce(&[u8]) -> R) -> (R, u64) {
    READ.with(|read| {
        let mut read = read.borrow_mut();
        if read.len() < size {
            read.resize(size, 0);
        }
        let bytes = &mut read[..size];
        #[cfg_attr(not(feature = "diagnostics"), allow(unused_mut))]
        let mut missing = 0;
        for &(at, len) in runs {
            let (at, len) = (at as usize, len as usize);
            let Some(piece) = bytes.get_mut(at..at + len) else { continue };
            let from = address + at as u64;
            if !crate::host::read_title(from as *const u8, piece) {
                add(UNREADABLE + reader as usize, 1);
                #[cfg(feature = "diagnostics")]
                {
                    missing += (len as u64).saturating_sub(crate::texture::mapped_bytes(from as *const u8, len));
                }
                // The piecewise copy skips what is not there: zeros first,
                // not the bytes of an earlier read of this thread's.
                piece.fill(0);
                crate::host::copy_mapped(piece.as_mut_ptr(), from as *const u8, len, false);
            }
        }
        (f(bytes), missing)
    })
}

/// `len` bytes of the upload memory the registry's copies are cut from: the
/// buffer, the offset in it, where the CPU writes them (`crate::mips`).
pub(crate) fn upload_memory(len: u64) -> Option<(ID3D12Resource, u64, *mut u8)> {
    upload_then(len, |_| true, |_, cut| cut)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::Ordering::Relaxed;
    use std::sync::{Arc, Condvar, Mutex, mpsc};

    use super::super::shapes::shape;
    use super::super::hosted::NEW;
    use super::super::{Entry, with_registry};
    use super::{BOUND, Bytes, Hosted, Late, Pending, Queue, Ready, Taken, drop_for_release, settle_miss};

    /// An upload at `address`, in `state`, of a texture that is not made:
    /// settled as one the host had no memory for if `unmade`.
    fn upload(address: u64, unmade: bool, state: Bytes) -> Arc<Late> {
        let hosted = Hosted::never_made();
        if unmade {
            hosted.test_unmade();
        }
        // A 2D texture, 256x256, one slice, one level, RGBA8.
        let key = [3, 0, 0, 0, 256, 0, 256, 0x1_0001, 28, 1, 0, 0, 0, 0];
        let shape = shape(&key, 0, false).expect("a plain texture has a layout");
        let late = Late::new(hosted, shape, address);
        *late.state() = state;
        late
    }

    fn panic_during_read(reading: super::Reading<'_, impl Fn(u64, u64)>) {
        let panic = catch_unwind(AssertUnwindSafe(move || {
            let _reading = reading;
            panic!("simulated texture read failure");
        }));
        assert!(panic.is_err());
    }

    /// A texture worker that unwinds in its read hands the read back: the
    /// drain that waits for it reads it, and the worker's reservation is
    /// given back.
    #[test]
    fn a_worker_panic_wakes_the_drain_to_retry_the_read() {
        use std::time::Duration;

        const LIMIT: Duration = Duration::from_secs(10);
        // A settled host miss lets the drain finish without a device.
        let late = upload(0x7E57_0003_0000, true, Bytes::Waiting);
        let q = RefCell::new(Queue { bytes: 4096, ..Queue::default() });
        q.borrow_mut().uploads.push(Pending { late: late.clone(), frame: 0 });
        let mut reading = late.begin_read(false, |epoch, n| q.borrow_mut().unreserve(epoch, n)).unwrap();
        reading.reserve(&mut q.borrow_mut(), 16384);
        assert_eq!(q.borrow().bytes, 20480);
        assert!(matches!(q.borrow_mut().take_read(1), Taken::Unread));
        let (waiting_tx, waiting) = mpsc::channel();
        let (done_tx, done) = mpsc::channel();
        let drain = Arc::clone(&late);
        let thread = std::thread::spawn(move || {
            // Signal under the state lock so the worker cannot notify before the wait.
            let state = drain.state();
            assert!(matches!(*state, Bytes::Reading));
            waiting_tx.send(()).unwrap();
            let state = drain.settled.wait_while(state, |s| matches!(s, Bytes::Reading)).unwrap();
            assert!(matches!(*state, Bytes::Waiting));
            drop(state);
            let _ = done_tx.send(super::read_late(&drain, true));
        });
        waiting.recv_timeout(LIMIT).expect("the drain waits for the worker");
        panic_during_read(reading);
        assert_eq!(done.recv_timeout(LIMIT), Ok(false), "the drain finishes the read");
        thread.join().unwrap();
        assert!(matches!(*late.state(), Bytes::Read(None, 0)));
        assert_eq!(q.borrow().bytes, 4096);
        assert!(matches!(q.borrow_mut().take_read(1), Taken::Drain(_)));
    }

    /// A read that finds no host texture: one the host had no memory for goes
    /// without a copy and its entry leaves the registry; one that could not be
    /// made yet waits again and keeps its entry.
    #[test]
    fn a_read_with_no_host_texture_waits_again_unless_the_host_had_no_memory() {
        // Addresses no other test places a texture at.
        for (address, unmade) in [(0x7E57_0000_0000, false), (0x7E57_0001_0000, true)] {
            let late = upload(address, unmade, Bytes::Waiting);
            let reading = late.begin_read(false, |_, _| unreachable!()).unwrap();
            late.hosted.enter();
            let entry = Entry {
                key: late.shape.desc,
                first: 0,
                serial: 1,
                kind: NEW,
                shape: late.shape.clone(),
                hosted: late.hosted.clone(),
                hash: None,
                frame: 0,
                #[cfg(feature = "diagnostics")]
                chain: Default::default(),
            };
            let before = with_registry(|r| r.entries.insert(address, entry));
            assert!(before.is_none());

            let again = settle_miss(reading);
            let state = std::mem::replace(&mut *late.state(), Bytes::Dropped);
            let placed = with_registry(|r| {
                let placed = r.entries.contains_key(&address);
                r.remove_entry(address);
                placed
            });
            assert_eq!(again, !unmade);
            assert_eq!(placed, !unmade, "the entry stays only with an upload that waits");
            if unmade {
                assert!(matches!(state, Bytes::Read(None, 0)));
            } else {
                assert!(matches!(state, Bytes::Waiting));
            }
        }
    }

    /// A release during the read wins over a miss: the upload stays dropped.
    #[test]
    fn a_miss_does_not_bring_back_a_released_upload() {
        let late = upload(0x7E57_0002_0000, false, Bytes::Waiting);
        let reading = late.begin_read(false, |_, _| unreachable!()).unwrap();
        drop_for_release(&late.state, &late.settled);
        assert!(!settle_miss(reading));
        assert!(matches!(*late.state(), Bytes::Dropped));
    }

    /// A drain goes without the uploads it left for a later one, and that one
    /// asks for them again; any other unread upload keeps the drain waiting.
    #[test]
    fn a_drain_leaves_what_it_could_not_make_to_the_next() {
        let queued = |late: &Arc<Late>| Pending { late: late.clone(), frame: 0 };
        let addresses = |pending: &[Pending]| pending.iter().map(|p| p.late.address).collect::<Vec<_>>();
        let ready = upload(0x1000, false, Bytes::Read(None, 0));
        let left = upload(0x2000, false, Bytes::Waiting);
        let mut q = Queue::default();
        q.uploads.extend([queued(&left), queued(&ready)]);
        q.mirrors.push(7);
        assert!(matches!(q.take_read(5), Taken::Unread), "nobody has tried it yet");
        assert_eq!(addresses(&q.uploads), [0x2000, 0x1000]);

        left.left_by.store(5, Relaxed);
        assert!(q.unread(5).is_empty());
        let Taken::Drain(Ready { pending, mirrors, unbind, later }) = q.take_read(5) else {
            panic!("the drain has the ready upload to send");
        };
        assert_eq!(addresses(&pending), [0x1000]);
        assert_eq!(mirrors, [7]);
        assert!(unbind.is_empty());
        assert_eq!(later, [0x2000]);
        assert_eq!(addresses(&q.uploads), [0x2000]);
        // Nothing else for that drain, which ends.
        assert!(matches!(q.take_read(5), Taken::Nothing));

        // The next submission's drain asks again, waits for a texture worker
        // that is in it, and takes it once it is read.
        assert_eq!(q.unread(6).len(), 1);
        assert!(matches!(q.take_read(6), Taken::Unread));
        *left.state() = Bytes::Reading;
        assert!(matches!(q.take_read(5), Taken::Unread), "left by 5, but being read");
        *left.state() = Bytes::Read(None, 0);
        let Taken::Drain(Ready { pending, later, .. }) = q.take_read(6) else {
            panic!("the upload is read");
        };
        assert_eq!(addresses(&pending), [0x2000]);
        assert!(later.is_empty() && q.uploads.is_empty());
    }

    /// A release during a read wins even if the worker unwinds. A drain
    /// between the release and the unwinding owns the old reservation.
    #[test]
    fn a_release_across_a_drain_does_not_take_a_newer_reservation() {
        for (taken, panics) in [(false, true), (true, false), (true, true)] {
            let late = upload(0x1000, false, Bytes::Waiting);
            let q = RefCell::new(Queue { bytes: 4096, epoch: 7, ..Queue::default() });
            let mut reading = late.begin_read(false, |epoch, n| q.borrow_mut().unreserve(epoch, n)).unwrap();
            reading.reserve(&mut q.borrow_mut(), 16384);
            assert_eq!(drop_for_release(&late.state, &late.settled), Some(0));
            if taken {
                q.borrow_mut().taken();
                assert_eq!(q.borrow().bytes, 0);
                q.borrow_mut().bytes = 8192;
            }
            if panics {
                panic_during_read(reading);
            } else {
                assert!(!reading.settle(Bytes::Read(None, 16384)));
            }
            assert!(matches!(*late.state(), Bytes::Dropped));
            assert_eq!(q.borrow().bytes, if taken { 8192 } else { 4096 });
        }
    }

    /// A read released while its host texture was made
    /// (`release -> upload_then`): no upload memory is cut for it and
    /// nothing is reserved, by a texture worker or a drain.
    #[test]
    fn a_dropped_read_reserves_nothing() {
        let q = Queue { bytes: 0, ..Queue::default() };
        for by_drain in [false, true] {
            assert!(!q.may_reserve(false, by_drain, 16384));
            assert!(q.may_reserve(true, by_drain, 16384));
        }
        let full = Queue { bytes: BOUND, ..Queue::default() };
        assert!(!full.may_reserve(true, false, 1));
        assert!(full.may_reserve(true, true, 1));
    }

    /// A read released mid-read gives back exactly its own reservation; a
    /// drain's read reserved nothing and gives nothing back; a read that
    /// ends first keeps its bytes until its release frees them.
    #[test]
    fn a_release_during_a_read_gives_back_only_its_bytes() {
        for (by_drain, released) in [(false, true), (true, true), (false, false)] {
            let late = upload(0x1000, false, Bytes::Waiting);
            let q = RefCell::new(Queue { bytes: 4096, ..Queue::default() });
            let mut reading = late.begin_read(by_drain, |epoch, n| q.borrow_mut().unreserve(epoch, n)).unwrap();
            reading.reserve(&mut q.borrow_mut(), 16384);
            if released {
                assert_eq!(drop_for_release(&late.state, &late.settled), Some(0));
            }
            assert_eq!(q.borrow().bytes, if by_drain { 4096 } else { 20480 });
            let counted = reading.reserved;
            assert_eq!(reading.settle(Bytes::Read(None, counted)), !released);
            if !released {
                assert_eq!(q.borrow().bytes, 20480, "the published read keeps its bytes");
                let freed = drop_for_release(&late.state, &late.settled).unwrap();
                assert_eq!(freed, 16384);
                q.borrow_mut().bytes -= freed;
            }
            assert!(matches!(*late.state(), Bytes::Dropped));
            assert_eq!(q.borrow().bytes, 4096);
        }
    }

    #[test]
    fn a_second_release_of_a_dropped_upload_frees_nothing() {
        let state = Mutex::new(Bytes::Waiting);
        let settled = Condvar::new();
        assert_eq!(drop_for_release(&state, &settled), Some(0));
        assert!(matches!(*state.lock().unwrap(), Bytes::Dropped));
        assert_eq!(drop_for_release(&state, &settled), None);
    }
}
