//! Queued uploads: their bytes read and detiled late ([`Late`]) by the
//! texture thread or a drain, and the upload memory they are cut from.

use crate::texevents::hosted::view_age;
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
/// title's call: the texture thread reads and detiles them ([`read_late`]),
/// or the drain that reaches the upload first. A release of the memory
/// marks the upload ([`release`], before the memory goes): a read that ends
/// after the mark is thrown away, and none starts.
pub(super) struct Late {
    pub(super) hosted: Arc<Hosted>,
    pub(super) shape: Arc<Shape>,
    pub(super) address: u64,
    pub(super) state: Mutex<Bytes>,
    /// Told when a read ends or the upload is dropped (a drain waits for a
    /// read the texture thread is in).
    pub(super) settled: std::sync::Condvar,
}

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
        Arc::new(Late { hosted, shape, address, state: Mutex::new(Bytes::Waiting), settled: std::sync::Condvar::new() })
    }

    pub(super) fn state(&self) -> std::sync::MutexGuard<'_, Bytes> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A release drops an upload ([`super::releases`]): the bytes it counted
/// against [`BOUND`] if it was read (0 if it was waiting or being read:
/// the reader gives back what it reserved, [`settle_reading`]), or `None`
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

/// Ends a read: `to` if the upload is still being read (`true`); else a
/// release dropped it meanwhile, and the texture thread's reader (not a
/// drain, which reserves nothing) gives the `reserved` bytes back through
/// `release_bytes`.
fn settle_reading(
    state: &Mutex<Bytes>,
    settled: &std::sync::Condvar,
    to: Bytes,
    reserved: u64,
    by_drain: bool,
    release_bytes: impl FnOnce(u64),
) -> bool {
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    let kept = matches!(*guard, Bytes::Reading);
    if kept {
        *guard = to;
    }
    drop(guard);
    settled.notify_all();
    if !kept && !by_drain {
        release_bytes(reserved);
    }
    kept
}

/// Reads and detiles `late`'s bytes unless that is done, being done by the
/// other reader (a drain then waits for it) or of no use any more.
/// `by_drain`: a drain reads what the texture thread has not reached; the
/// texture thread leaves an upload over the upload bound to the drain.
pub(super) fn read_late(late: &Late, by_drain: bool) {
    {
        let mut state = late.state();
        while by_drain && matches!(*state, Bytes::Reading) {
            state = late.settled.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        if !matches!(*state, Bytes::Waiting) {
            return;
        }
        *state = Bytes::Reading;
    }
    let _zone = palmline_tracy::zone!("texture events: detile");
    #[cfg(feature = "diagnostics")]
    let began = std::time::Instant::now();
    // No lock is held over the read: a release marks the upload and goes on.
    // Before upload memory is cut nothing is reserved: nothing to give back.
    let settle = |to: Bytes| settle_reading(&late.state, &late.settled, to, 0, true, |_| {});
    // The host texture, if no slot needed it yet: here, on the texture
    // thread, for nearly every one. One the host has no memory for has no
    // copy, and its entry leaves: its views read null.
    // Its event's view is made with it, long before a slot shows it
    // ([`view_age`]).
    if view_age()
        && let Some(words) = late.hosted.first_view.get()
    {
        crate::descriptor::host::preview(&late.hosted, words, if by_drain { Maker::Drain } else { Maker::Thread });
    }
    if late.hosted.texture(if by_drain { Maker::Drain } else { Maker::Thread }).is_none() {
        if settle(Bytes::Read(None, 0)) {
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
        }
        return;
    }
    let footprints = late.shape.footprints(&late.hosted.desc);
    let memory = footprints.and_then(|f| {
        upload_then(
            f.total,
            // A release may have dropped it while the host texture was made
            // (no lock held): no memory is cut and nothing reserved then.
            |q| q.may_reserve(matches!(*late.state(), Bytes::Reading), by_drain, f.total),
            |q, cut| {
                if !by_drain {
                    q.bytes += f.total;
                }
                (cut, q.epoch)
            },
        )
    });
    let (Some(f), Some(((buffer, offset, at), epoch))) = (footprints, memory) else {
        // No upload memory: the drain's turn, which goes without the copy.
        settle(if by_drain { Bytes::Read(None, 0) } else { Bytes::Waiting });
        return;
    };
    let mut hash = None;
    let reader = if by_drain { Reader::Drain } else { Reader::Thread };
    let (detiled, _missing) = with_runs(late.address, late.shape.size, &late.shape.runs, reader, |tiled| {
        if check_on() {
            hash = Some(hash_runs(tiled, &late.shape.runs));
        }
        crate::texture::detile_into(&late.shape.layout, tiled, at, &f.parts)
    });
    let counted = if by_drain { 0 } else { f.total };
    if !settle_reading(
        &late.state,
        &late.settled,
        Bytes::Read(detiled.then_some((buffer, offset)), counted),
        f.total,
        by_drain,
        |n| with_queue(|q| q.unreserve(epoch, n)),
    ) {
        // Released while it was read: the bytes may be anything, and the
        // bytes it reserved were given back above.
        add(READ_RELEASED, 1);
        return;
    }
    #[cfg(feature = "diagnostics")]
    add(if by_drain { DRAIN_READ_US } else { LATE_US }, began.elapsed().as_micros() as u64);
    if !detiled {
        add(NOT_DETILED, 1);
        return;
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
}

/// Hands `late` to the texture thread, started at the first one. Without
/// the thread the drain reads it.
pub(super) fn send_late(late: &Arc<Late>) {
    static THREAD: OnceLock<Option<Mutex<std::sync::mpsc::Sender<Arc<Late>>>>> = OnceLock::new();
    let thread = THREAD.get_or_init(|| {
        let (send, receive) = std::sync::mpsc::channel::<Arc<Late>>();
        let work = move || {
            crate::host::frame_thread();
            for late in receive {
                read_late(&late, false);
            }
        };
        match std::thread::Builder::new().name("palmline-textures".into()).spawn(work) {
            Ok(_) => Some(Mutex::new(send)),
            Err(e) => {
                tracing::warn!("texture events: no texture thread, the drains read the textures' bytes: {e}");
                None
            }
        }
    });
    if let Some(send) = thread {
        let _ = send.lock().unwrap_or_else(|e| e.into_inner()).send(late.clone());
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

impl Queue {
    /// Whether a read of `total` bytes may cut upload memory now: only while
    /// its entry is still being read (`reading`: a release has not dropped
    /// it, so its memory is still the title's), and for the texture thread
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
/// are not there): an entry's read by the texture thread, by a drain (one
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
    use std::sync::{Condvar, Mutex};

    use super::{BOUND, Bytes, Queue, drop_for_release, settle_reading};

    /// A read released after it reserved, across a drain and a new
    /// reservation (`release -> drain -> reserve -> settle_reading`): its
    /// undo belongs to the taken epoch and leaves the new bytes alone.
    #[test]
    fn a_release_across_a_drain_does_not_take_a_newer_reservation() {
        let (f_total, newer) = (16384u64, 4096u64);
        let mut q = Queue::default();
        q.bytes += f_total;
        let reserved_in = q.epoch;
        let state = Mutex::new(Bytes::Reading);
        let settled = Condvar::new();
        assert_eq!(drop_for_release(&state, &settled), Some(0));
        q.taken();
        assert_eq!(q.bytes, 0);
        q.bytes += newer;
        let kept = settle_reading(&state, &settled, Bytes::Read(None, f_total), f_total, false, |n| {
            q.unreserve(reserved_in, n)
        });
        assert!(!kept);
        assert_eq!(q.bytes, newer);

        // In the same epoch the undo takes back exactly the read's bytes.
        q.bytes += f_total;
        let now = q.epoch;
        q.unreserve(now, f_total);
        assert_eq!(q.bytes, newer);
    }

    /// A read released while its host texture was made
    /// (`release -> upload_then`): no upload memory is cut for it and
    /// nothing is reserved, by the texture thread or a drain.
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
        let unrelated = 4096u64;
        let f_total = 16384u64;

        let mut q_bytes = unrelated + f_total;
        let state = Mutex::new(Bytes::Reading);
        let settled = Condvar::new();
        assert_eq!(drop_for_release(&state, &settled), Some(0));
        assert!(matches!(*state.lock().unwrap(), Bytes::Dropped));
        assert_eq!(q_bytes, unrelated + f_total);
        let kept = settle_reading(&state, &settled, Bytes::Read(None, f_total), f_total, false, |n| {
            q_bytes = q_bytes.saturating_sub(n);
        });
        assert!(!kept);
        assert_eq!(q_bytes, unrelated);

        let drain_state = Mutex::new(Bytes::Reading);
        let drain_settled = Condvar::new();
        assert_eq!(drop_for_release(&drain_state, &drain_settled), Some(0));
        let mut drain_q_bytes = unrelated;
        let kept_drain = settle_reading(&drain_state, &drain_settled, Bytes::Read(None, 0), f_total, true, |n| {
            drain_q_bytes = drain_q_bytes.saturating_sub(n);
        });
        assert!(!kept_drain);
        assert_eq!(drain_q_bytes, unrelated);

        let mut normal_q_bytes = unrelated + f_total;
        let normal_state = Mutex::new(Bytes::Reading);
        let normal_settled = Condvar::new();
        let kept_normal =
            settle_reading(&normal_state, &normal_settled, Bytes::Read(None, f_total), f_total, false, |n| {
                normal_q_bytes = normal_q_bytes.saturating_sub(n);
            });
        assert!(kept_normal);
        assert_eq!(normal_q_bytes, unrelated + f_total);
        let freed = drop_for_release(&normal_state, &normal_settled).expect("a read upload is dropped");
        normal_q_bytes = normal_q_bytes.saturating_sub(freed);
        assert_eq!(normal_q_bytes, unrelated);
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
