//! The slot-upkeep worker's makings ([`super::ahead`]) beside the drain's:
//! what a making ahead leaves, what it ends, and that it holds neither
//! `SHADER_HEAPS` nor the slot's stripe over its host calls. Most need a host
//! GPU and are skipped without one.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R32_TYPELESS, DXGI_SAMPLE_DESC};

use crate::descriptor::View;
use crate::host::host;
use crate::shadow::Shadow;
use crate::texevents::Hosted;

use super::*;
use super::ahead::AheadSlot;
use super::buffer_views::BufferWatch;
use super::mirror::Again;
use super::rebind::Pending;
use super::buffer_views::srv_desc;
use super::texture_views::{event_view_fits, fits, in_texture, view_words};

/// A buffer view's rebind, queued (as `rebind`'s tests make one).
fn retry_view() -> Pending {
    Pending {
        key: 42,
        watch: BufferWatch { read: (0x1020, 8), extent: Some((0x1000, 64)), watch: (0x1000, 0x1040) },
    }
}

/// Slots of a view heap that show textures of mip handles, as the title's
/// streaming writes them. The registry and the holds are the run's, so the
/// tests that use them take turns.
struct Streamed {
    heap: Box<HostHeap>,
    /// The records' memory, 32 bytes a slot, and its address.
    _records: Vec<u128>,
    start: u64,
    handles: Vec<u64>,
    _holds: std::sync::MutexGuard<'static, ()>,
    _retire: std::sync::MutexGuard<'static, ()>,
}

const STREAMED_SLOTS: u32 = 8;

impl Streamed {
    /// `None`, said, without a host GPU, and where a slot waits for the age
    /// of its view too (under Wine), which these tests do not arrange.
    fn new() -> Option<Self> {
        if host().is_none() || crate::texevents::view_age() {
            eprintln!("no host GPU, or view ages are held; skipped");
            return None;
        }
        let retire = crate::host::test_retirement_lock();
        let holds = crate::texevents::HOLDS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut records = vec![0u128; 2 * STREAMED_SLOTS as usize];
        Some(Self {
            heap: Box::new(HostHeap::new(false, 64).expect("a host view heap")),
            start: records.as_mut_ptr() as u64,
            _records: records,
            handles: Vec::new(),
            _holds: holds,
            _retire: retire,
        })
    }

    fn slot(&self, index: u32) -> u64 {
        self.start + u64::from(index) * 32
    }

    /// A handle that shows `hosted`.
    fn handle(&mut self, hosted: &Arc<Hosted>) -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        // Of a generation no other test uses.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let handle = crate::mips::HANDLE | 0xfff0 << 24 | NEXT.fetch_add(1, Relaxed);
        shows(handle, hosted);
        self.handles.push(handle);
        handle
    }

    /// Writes the record of `view` at slot `index`, as an event does
    /// (`super::super::event_record`) if it is the slot's `own`, else as a
    /// copy of another slot's. Its key.
    fn write(&self, index: u32, view: View, own: bool) -> u64 {
        let [i, generation] = super::super::words_for(view);
        let key = u64::from(generation) << 32 | u64::from(i);
        if own {
            crate::texevents::slot_writing(self.slot(index), key);
        }
        super::super::write_words(self.slot(index), i, generation, Some([0; 5]));
        key
    }

    /// A making of the slot; false if it was left.
    fn make(&self, index: u32, by: By) -> bool {
        self.heap.make_from(index, self.slot(index), by, Again::No).is_some()
    }

    /// What a making changes: the record the slot is made from, the
    /// resource it shows, and whether it is held, and due.
    fn state(&self, index: u32) -> (u64, usize, Option<bool>) {
        (
            self.heap.made[index as usize].load(std::sync::atomic::Ordering::Relaxed),
            self.heap.kept_by(index).map_or(0, |kept| raw(&kept)),
            crate::texevents::test_hold(self.slot(index)),
        )
    }
}

impl Drop for Streamed {
    fn drop(&mut self) {
        for index in 0..STREAMED_SLOTS {
            crate::texevents::test_forget(self.slot(index));
        }
        for &handle in &self.handles {
            crate::texevents::handle_released(handle);
        }
    }
}

/// 2D, 256x256, one slice, one level, RGBA8.
const STREAMED_KEY: [u32; 14] = [3, 0, 0, 0, 256, 0, 256, 0x1_0001, 28, 1, 0, 0, 0, 0];

fn raw(resource: &ID3D12Resource) -> usize {
    windows::core::Interface::as_raw(resource) as usize
}

fn shows(handle: u64, hosted: &Arc<Hosted>) {
    let shape = crate::texevents::handle_shape(&STREAMED_KEY, 0).expect("a plain texture has a layout");
    crate::texevents::handle_shows(handle, STREAMED_KEY, 0, shape, hosted.clone());
}

/// The whole-level view of the handle's texture.
fn streamed_view(handle: u64) -> View {
    let mut desc = [0; 16];
    desc[..8].copy_from_slice(&[28, 4, 0x1688, 0, 0, 1, 0, 0]);
    (desc[10], desc[11]) = (handle as u32, (handle >> 32) as u32);
    View::Placed(false, STREAMED_KEY, desc)
}

/// A texture of [`STREAMED_KEY`] on the card.
fn streamed_texture() -> ID3D12Resource {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 256,
        Height: 256,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain object creation from live descriptions.
    unsafe {
        host().expect("asked before").device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut made,
        )
    }
    .expect("a texture on the card");
    made.expect("a texture on the card")
}

/// A made texture of the registry, its copy sent and run if `copied`, else
/// not sent yet; and its resource.
fn streamed(copied: bool) -> (Arc<Hosted>, usize) {
    let texture = streamed_texture();
    let at = raw(&texture);
    let hosted = Hosted::with_test_texture(texture, 1 << 18);
    if copied {
        hosted.set_sent(1);
    }
    (hosted, at)
}

/// Ahead of the drain a slot whose texture is not copied is left with its
/// hold as they are, held or not; copied, it is made, its hold ends, and
/// the drain finds it made.
#[test]
#[ignore = "requires a D3D12 device"]
fn ahead_makes_a_slot_once_its_texture_is_copied_and_the_drain_finds_it_made() {
    let Some(mut s) = Streamed::new() else { return };
    let (hosted, at) = streamed(false);
    let handle = s.handle(&hosted);
    let key = s.write(0, streamed_view(handle), true);
    assert!(!s.make(0, By::Ahead));
    assert_eq!(s.state(0), (0, 0, None), "no hold is begun");
    // The control: the drain's making of the same record begins one.
    assert!(s.make(0, By::Drain));
    assert_eq!(s.state(0), (0, 0, Some(false)));
    assert!(!s.make(0, By::Ahead));
    assert_eq!(s.state(0), (0, 0, Some(false)), "the hold stands");

    hosted.set_sent(1);
    assert!(s.make(0, By::Ahead));
    assert_eq!(s.state(0), (key, at, None));
    assert!(!s.make(0, By::Ahead), "made already");
    // The drain: not due, and its making of the written slot changes
    // nothing.
    assert!(crate::texevents::due().is_empty());
    assert!(s.make(0, By::Drain));
    assert_eq!(s.state(0), (key, at, None));
}

/// The worker comes to a slot written again since it was handed over: the
/// slot shows what its record names now, and a record the worker may not
/// judge leaves it as it was: a title texture's, whose object the title can
/// release meanwhile (there is none at this address), and one that is not
/// the slot's own.
#[test]
#[ignore = "requires a D3D12 device"]
fn ahead_makes_the_newest_record_and_none_of_a_title_texture() {
    let Some(mut s) = Streamed::new() else { return };
    let ((first, first_at), (second, second_at)) = (streamed(true), streamed(true));
    let (first, second) = (s.handle(&first), s.handle(&second));
    s.write(0, streamed_view(first), true);
    let key = s.write(0, streamed_view(second), true);
    assert!(s.make(0, By::Ahead));
    assert_eq!(s.state(0), (key, second_at, None));

    s.write(0, View::Shader(0x10, None), false);
    assert!(!s.make(0, By::Ahead));
    assert_eq!(s.state(0), (key, second_at, None), "a title texture's record");

    let key = s.write(1, streamed_view(first), false);
    assert!(!s.make(1, By::Ahead));
    assert_eq!(s.state(1), (0, 0, None), "a copied record");
    // The control: the drain makes the copied record's slot.
    assert!(s.make(1, By::Drain));
    assert_eq!(s.state(1), (key, first_at, None));
}

/// A newer texture of the handle waits for the drain that sends it: the
/// slot is left to that drain, and made of the newer one after it.
#[test]
#[ignore = "requires a D3D12 device"]
fn ahead_leaves_a_slot_whose_handle_has_a_newer_texture_waiting() {
    let Some(mut s) = Streamed::new() else { return };
    let ((old, _), (new, new_at)) = (streamed(true), streamed(false));
    let handle = s.handle(&old);
    let key = s.write(0, streamed_view(handle), true);
    shows(handle, &new);
    assert!(!s.make(0, By::Ahead));
    assert_eq!(s.state(0), (0, 0, None));
    new.set_sent(1);
    crate::texevents::handle_sent_batch(&[(handle, &new)]);
    assert!(s.make(0, By::Ahead));
    assert_eq!(s.state(0), (key, new_at, None));
}

/// A slot the title freed keeps what it showed for the lists that run: the
/// worker ends no such hold, whether its record names no view or one the
/// title wrote there since.
#[test]
#[ignore = "requires a D3D12 device"]
fn ahead_leaves_a_freed_slot_as_it_is() {
    let Some(mut s) = Streamed::new() else { return };
    let ((old, old_at), (new, new_at)) = (streamed(true), streamed(true));
    let (old, new) = (s.handle(&old), s.handle(&new));
    let key = s.write(0, streamed_view(old), true);
    assert!(s.make(0, By::Ahead));
    crate::texevents::slot_freed(s.slot(0));
    // SAFETY: the record's first word, the tag, of a live array.
    unsafe { (s.slot(0) as *mut u32).write_volatile(0) };
    assert!(!s.make(0, By::Ahead));
    assert_eq!(s.state(0), (key, old_at, None));
    assert!(crate::texevents::test_freed(s.slot(0)));

    let written = s.write(0, streamed_view(new), true);
    assert!(!s.make(0, By::Ahead));
    assert_eq!(s.state(0), (key, old_at, None));
    assert!(crate::texevents::test_freed(s.slot(0)), "the hold is the drain's to end");
    // The control.
    assert!(s.make(0, By::Drain));
    assert_eq!(s.state(0), (written, new_at, None));
    assert!(!crate::texevents::test_freed(s.slot(0)));
}

/// A placed view of a title buffer.
fn streamed_buffer_view() -> View {
    let mut resource = [0; 14];
    (resource[0], resource[4]) = (1, 64);
    let mut desc = [0; 16];
    (desc[0], desc[1], desc[6], desc[10]) = (DXGI_FORMAT_R32_TYPELESS.0 as u32, 1, 1, 0x1000);
    View::Placed(false, resource, desc)
}

/// A buffer view slot the title freed keeps its place among the buffer
/// slots until it goes back to the pool: the worker makes no texture there
/// before that, whatever its record names.
#[test]
#[ignore = "requires a D3D12 device"]
fn ahead_leaves_a_freed_buffer_slot_until_it_goes_back() {
    let Some(mut s) = Streamed::new() else { return };
    let (hosted, at) = streamed(true);
    let handle = s.handle(&hosted);
    s.heap.note_buffer(0, Some(&streamed_buffer_view()));
    s.heap.buffer_slot_freeing(0);
    let key = s.write(0, streamed_view(handle), true);
    assert!(!s.make(0, By::Ahead));
    assert_eq!(s.state(0), (0, 0, None));
    assert!(s.heap.is_buffer_bit(0) && s.heap.buffer_slot_held(0));
    // The control.
    s.heap.buffer_slot_returning(0);
    assert!(s.make(0, By::Ahead));
    assert_eq!(s.state(0), (key, at, None));
    assert!(!s.heap.is_buffer_bit(0));
}

/// What the buffer views' rebinds know of a slot (the copy it shows, its
/// swap for an older list, a refusal) stands while the worker leaves the
/// slot, and ends once it makes a texture there, as with a title write; a
/// rebind still queued for the buffer then leaves the texture alone.
#[test]
#[ignore = "requires a D3D12 device"]
fn ahead_ends_a_buffer_slots_rebinds_only_by_making_the_slot() {
    static BYTES: [u8; 64] = [0; 64];
    let Some(mut s) = Streamed::new() else { return };
    let copy = Shadow::test_fed(&BYTES);
    let (hosted, at) = streamed(false);
    let handle = s.handle(&hosted);
    let users = s.heap.buffer_users.clone();
    let older_list = users.read();
    let stripe = s.heap.stripes.at(0);
    let installed = |heap: &HostHeap| {
        let slot = heap.made_locks[stripe].0.lock().unwrap();
        (slot.shown.get(&0).map(Arc::as_ptr), slot.refused.contains_key(&0))
    };
    let replayed = || {
        let mut refreshes = Vec::new();
        older_list.refreshes(&mut refreshes);
        refreshes.len()
    };
    let mut batch = Vec::new();
    {
        let mut slot = s.heap.made_locks[stripe].0.lock().unwrap();
        users.publish(&mut slot, 0, Some(copy.clone()), Some(&mut batch), Some((0x1000, 8)));
        slot.refused.insert(0, (retry_view().key, Arc::downgrade(&copy)));
    }
    s.heap.note_buffer(0, Some(&streamed_buffer_view()));
    users.queue(0, retry_view(), &AtomicBool::new(false));
    assert_eq!(s.heap.buffer_changes(), [0]);

    let key = s.write(0, streamed_view(handle), true);
    assert!(!s.make(0, By::Ahead), "the texture is not copied yet");
    assert_eq!(installed(&s.heap), (Some(Arc::as_ptr(&copy)), true));
    assert_eq!(replayed(), 1);
    assert!(s.heap.is_buffer_bit(0) && s.heap.buffer_changes().is_empty());

    hosted.set_sent(1);
    assert!(s.make(0, By::Ahead));
    assert_eq!(s.state(0), (key, at, None));
    assert_eq!(installed(&s.heap), (None, false));
    assert_eq!(replayed(), 0);
    assert!(!s.heap.is_buffer_bit(0));
    assert_eq!(s.heap.buffer_changes(), [0], "the next pass looks at the slot again");

    batch.clear();
    let pending = users.pending().remove(&0).expect("queued above");
    assert!(s.heap.make_from(0, s.slot(0), By::Drain, Again::Rebind(pending, &mut batch)).is_none());
    assert!(batch.is_empty());
    assert_eq!(s.state(0), (key, at, None));
}

/// The drain has a held slot due, the worker makes it first, and the title
/// writes the slot again, which is held anew: the drain, coming to the slot
/// it found due, does not end the new hold.
#[test]
#[ignore = "requires a D3D12 device"]
fn a_due_slot_made_ahead_and_held_again_keeps_its_new_hold() {
    let Some(mut s) = Streamed::new() else { return };
    let ((first, first_at), (second, second_at)) = (streamed(false), streamed(false));
    let (first_handle, second_handle) = (s.handle(&first), s.handle(&second));
    let first_key = s.write(0, streamed_view(first_handle), true);
    assert!(s.make(0, By::Drain));
    first.set_sent(1);
    assert_eq!(crate::texevents::due(), [s.slot(0)]);
    assert_eq!(s.state(0), (0, 0, Some(true)));
    assert!(s.make(0, By::Ahead));
    assert_eq!(s.state(0), (first_key, first_at, None));

    let second_key = s.write(0, streamed_view(second_handle), true);
    assert!(s.make(0, By::Drain));
    crate::texevents::tried(s.slot(0));
    assert_eq!(s.state(0), (first_key, first_at, Some(false)), "held for the second texture");
    second.set_sent(1);
    assert!(s.make(0, By::Ahead));
    assert_eq!(s.state(0), (second_key, second_at, None));
}

/// The worker and the drain go over the same held slots at once: every slot
/// shows its texture after, whoever made it, and none is still held.
#[test]
#[ignore = "requires a D3D12 device"]
fn worker_and_drain_at_once_lose_no_held_slot() {
    const ROUNDS: usize = 100;
    let Some(mut s) = Streamed::new() else { return };
    let texture = streamed_texture();
    let at = raw(&texture);
    for round in 0..ROUNDS {
        let hosted = Hosted::with_test_texture(texture.clone(), 1 << 18);
        let handle = s.handle(&hosted);
        let keys: Vec<u64> = (0..STREAMED_SLOTS).map(|i| s.write(i, streamed_view(handle), true)).collect();
        for i in 0..STREAMED_SLOTS {
            assert!(s.make(i, By::Drain));
            assert_eq!(s.state(i).2, Some(false), "round {round}: slot {i} is held for its copy");
        }
        hosted.set_sent(1);
        let begin = std::sync::Barrier::new(2);
        let (heap, start) = (&*s.heap, s.start);
        let index = |slot: u64| ((slot - start) / 32) as u32;
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut slots = Vec::new();
                begin.wait();
                crate::texevents::held_copied(&mut slots);
                for &slot in &slots {
                    heap.make_from(index(slot), slot, By::Ahead, Again::No);
                }
            });
            begin.wait();
            for slot in crate::texevents::due() {
                heap.make_from(index(slot), slot, By::Drain, Again::No);
                crate::texevents::tried(slot);
            }
        });
        for (i, &key) in (0..).zip(&keys) {
            assert_eq!(s.state(i), (key, at, None), "round {round}: slot {i}");
        }
    }
}

/// The running worker makes a slot handed to it, and a held one once its
/// copy has run and a submission lands; a slot of a heap the title dropped
/// since is skipped.
#[test]
#[ignore = "requires a D3D12 device"]
fn the_worker_makes_written_and_held_slots_and_skips_a_dropped_heap() {
    use super::super::{FUNCTIONS, Heap, HeapDesc, make_ahead, shader_heaps_change, upkeep};
    let Some(mut s) = Streamed::new() else { return };
    // (The heap's own host heap: the records are those of `s`.)
    let heap = Box::new(Heap {
        object: crate::object::Object::new(&FUNCTIONS),
        desc: HeapDesc::views(STREAMED_SLOTS),
        start: s.start,
        memory: None,
        host: std::sync::OnceLock::from(HostHeap::new(false, 64).map(Arc::new)),
        pending: Default::default(),
        failed_ms: Default::default(),
    });
    let entry = (heap.start, heap.end(), std::ptr::from_ref::<Heap>(&heap) as usize);
    shader_heaps_change(|heaps| heaps.push(entry));
    let made = |index: u32| {
        let host = heap.host.get().and_then(Option::as_ref).expect("a host view heap");
        host.made[index as usize].load(std::sync::atomic::Ordering::Relaxed)
    };
    // (Bounds a failure only.)
    let reaches = |index: u32, key: u64| {
        let began = std::time::Instant::now();
        while made(index) != key {
            assert!(began.elapsed().as_secs() < 60, "the worker did not make slot {index}");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    let ((copied, _), (late, _)) = (streamed(true), streamed(false));
    let (copied, late_handle) = (s.handle(&copied), s.handle(&late));
    let key = s.write(0, streamed_view(copied), true);
    upkeep::written(s.slot(0));
    reaches(0, key);

    let key = s.write(1, streamed_view(late_handle), true);
    super::super::mirror_now(s.slot(1));
    assert_eq!(crate::texevents::test_hold(s.slot(1)), Some(false));
    late.set_sent(1);
    super::super::wake_slot_upkeep_after_landing();
    reaches(1, key);

    s.write(2, streamed_view(copied), true);
    s.write(3, streamed_view(copied), true);
    assert!(make_ahead(s.slot(2)), "the control: the heap is there");
    drop(heap);
    assert!(!make_ahead(s.slot(3)));
}

/// One description asked of the texture accepts and refuses the views that
/// one asked for each question did, and gives them the same format.
#[test]
#[ignore = "requires a D3D12 device"]
fn an_event_view_is_judged_the_same_from_one_description() {
    if host().is_none() {
        eprintln!("no host GPU; skipped");
        return;
    }
    let texture = streamed_texture();
    // Format, dimension, mapping, padding, first level, levels: levels in
    // and past the texture, formats of its family, of another and none.
    let (mut fit, mut unfit) = (0, 0);
    for format in [28, 29, 87, 71, 2, 41, 0] {
        for [first, levels] in [[0, 1], [0, u32::MAX], [0, 2], [1, 1], [0, 0]] {
            for dimension in [4, 5, 8] {
                let words = [format, dimension, 0x1688, 0, first, levels, 0, 1, 0, 0];
                let (mut once, mut each) = (srv_desc(&words), srv_desc(&words));
                let took = event_view_fits(&texture, &mut once);
                let takes = fits(&texture, Some(&mut each.Format), false, &[])
                    && in_texture(&texture, &view_words(&each), 4, false);
                assert_eq!((took, once.Format), (takes, each.Format), "{words:?}");
                *(if took { &mut fit } else { &mut unfit }) += 1;
            }
        }
    }
    assert!(fit > 0 && unfit > 0, "{fit} fit, {unfit} do not");
}

/// `u32::MAX`, the idle value, neither waits nor reserves; a real slot
/// still does.
#[test]
fn ahead_slot_rejects_idle_sentinel_without_waiting() {
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let ahead = AheadSlot::new();
        ahead.wait_not(u32::MAX);
        assert!(!ahead.is_reserved(u32::MAX));
        assert!(!ahead.try_reserve_raw(u32::MAX));
        let _guard = ahead.try_reserve(0).expect("slot zero is valid");
        assert!(ahead.is_reserved(0));
        tx.send(()).unwrap();
    });
    rx.recv_timeout(std::time::Duration::from_secs(5)).expect("idle sentinel must not park");
    worker.join().unwrap();
}

/// A reservation that fails leaves the owner's in place.
#[test]
fn ahead_slot_failed_reservations_preserve_the_owner() {
    let ahead = Arc::new(AheadSlot::new());
    let guard = ahead.try_reserve(3).expect("initial reservation");
    let other = Arc::clone(&ahead);
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        for index in [4, 3] {
            assert!(other.try_reserve(index).is_none());
            assert!(other.is_reserved(3));
        }
        tx.send(()).unwrap();
    });
    rx.recv_timeout(std::time::Duration::from_secs(5)).expect("contender must return");
    worker.join().unwrap();
    drop(guard);
    assert!(ahead.try_reserve(4).is_some());
}

/// Slots outside the heap (`u32::MAX`, the count) take no stripe: with every
/// stripe held they return at once, and `apart` still runs its write.
#[test]
fn ahead_slot_out_of_range_skips_locked_stripes() {
    if host().is_none() {
        eprintln!("no host GPU; skipped");
        return;
    }
    let heap = Arc::new(HostHeap::new(false, 64).expect("a host view heap"));
    let last = heap.count - 1;
    heap.apart(last, || {
        assert!(heap.made_locks[heap.stripes.at(last)].0.try_lock().is_err());
    });
    #[cfg(feature = "diagnostics")]
    assert_eq!(heap.describe_slot(last).as_deref(), Some("null"));

    let texture = streamed_texture();
    let other = Arc::clone(&heap);
    let locks: Vec<_> = heap.made_locks.iter().map(|stripe| stripe.0.lock().unwrap()).collect();
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        for index in [u32::MAX, other.count] {
            #[cfg(feature = "diagnostics")]
            assert!(other.describe_slot(index).is_none());
            assert!(!other.unmake_shown(index, 0, &texture));
            assert_eq!(other.apart(index, || index), index);
        }
        tx.send(()).unwrap();
    });
    let result = rx.recv_timeout(std::time::Duration::from_secs(5));
    drop(locks);
    result.expect("invalid indices must bypass all stripes");
    worker.join().unwrap();
}

/// `AheadSlot` reservation lets sibling slots on the same stripe lock the
/// stripe mutex without blocking, while a colliding caller on the reserved
/// slot releases the stripe mutex before parking so it never stalls
/// siblings either. Unwinding clears the reservation cleanly.
#[test]
fn ahead_slot_unblocks_sibling_slots_and_serializes_same_slot_without_holding_stripe() {
    let ahead = AheadSlot::new();
    let stripe = Mutex::new(0usize);

    let guard = {
        let _lock = stripe.lock().unwrap();
        ahead.try_reserve(0).expect("idle ahead slot reserves cleanly")
    };
    assert!(ahead.is_reserved(0));
    assert!(!ahead.is_reserved(64));

    // Sibling slot on the same stripe acquires immediately while slot 0 is reserved.
    {
        let mut n = stripe.try_lock().expect("stripe must be free during off-lock D3D12 work");
        *n += 1;
    }

    // A caller colliding on slot 0 drops the stripe before parking, leaving
    // the stripe free for sibling slots while it waits.
    let entered = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let collider = scope.spawn(|| {
            loop {
                let mut n = stripe.lock().unwrap();
                if ahead.is_reserved(0) {
                    drop(n);
                    ahead.wait_not(0);
                    continue;
                }
                *n += 10;
                entered.store(true, std::sync::atomic::Ordering::Release);
                break;
            }
        });
        let mut parked = false;
        for _ in 0..100_000 {
            if ahead.waiters.load(std::sync::atomic::Ordering::Acquire) != 0 {
                parked = true;
                break;
            }
            std::thread::yield_now();
        }
        assert!(parked, "same-slot caller never parked on AheadSlot");
        assert!(!entered.load(std::sync::atomic::Ordering::Acquire));
        {
            let mut n = stripe.try_lock().expect("collider must drop stripe before waiting");
            *n += 100;
        }
        drop(guard);
        collider.join().unwrap();
    });
    assert!(entered.load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(*stripe.lock().unwrap(), 111);

    // Unwinding while holding an AheadGuard releases the reservation.
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = ahead.try_reserve(3).expect("idle after release");
        panic!("simulated D3D12 unwind");
    }));
    assert!(unwound.is_err());
    assert!(!ahead.is_reserved(3));
    assert!(ahead.try_reserve(3).is_some());
}

/// Contention regression on live D3D12: while `make_ahead` is in its D3D12
/// phase for slot 0, neither `SHADER_HEAPS` nor slot 0's `made_locks`
/// stripe is held. Heap teardown (`SHADER_HEAPS.write()`), sibling work on
/// the same stripe, and a colliding `apart(0)` (which yields the stripe
/// before parking) all proceed without blocking each other.
#[test]
#[ignore = "requires a D3D12 device"]
fn ahead_releases_shader_heaps_and_stripe_across_d3d12_create_srv() {
    use super::super::{
        FUNCTIONS, Heap, HeapDesc, SHADER_HEAPS, clear_returning_slot_alive, make_ahead, shader_heaps_change,
    };

    let Some(mut s) = Streamed::new() else { return };
    let count = 256u32;
    let Some(host_heap) = HostHeap::new(false, count) else {
        return;
    };
    let host_arc = Arc::new(host_heap);
    let mut records = Some(vec![0u128; 2 * count as usize]);
    let start = records.as_mut().unwrap().as_mut_ptr() as u64;
    let slot_addr = |i: u32| start + u64::from(i) * 32;

    let heap = Box::new(Heap {
        object: crate::object::Object::new(&FUNCTIONS),
        desc: HeapDesc::views(count),
        start,
        memory: None,
        host: std::sync::OnceLock::from(Some(Arc::clone(&host_arc))),
        pending: Default::default(),
        failed_ms: Default::default(),
    });
    let entry = (heap.start, heap.end(), std::ptr::from_ref::<Heap>(&heap) as usize);
    shader_heaps_change(|heaps| heaps.push(entry));

    let (hosted_a, at_a) = streamed(true);
    let (hosted_b, at_b) = streamed(true);
    let handle_a = s.handle(&hosted_a);
    let handle_b = s.handle(&hosted_b);

    let write_slot = |index: u32, handle: u64| {
        let [i, generation] = super::super::words_for(streamed_view(handle));
        let key = u64::from(generation) << 32 | u64::from(i);
        crate::texevents::slot_writing(slot_addr(index), key);
        super::super::write_words(slot_addr(index), i, generation, Some([0; 5]));
        key
    };
    let key_a = write_slot(0, handle_a);
    let stripe_idx = host_arc.stripes.at(0);
    let sibling = (1..count).find(|&i| host_arc.stripes.at(i) == stripe_idx);
    let key_b = sibling.map(|b| write_slot(b, handle_b));

    let entered = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    {
        let entered = Arc::clone(&entered);
        let release = Arc::clone(&release);
        *host_arc.ahead_slot.hook.lock().unwrap() = Some(Arc::new(move |idx| {
            if idx == 0 {
                *entered.0.lock().unwrap() = true;
                entered.1.notify_all();
                let mut go = release.0.lock().unwrap();
                while !*go {
                    go = release.1.wait(go).unwrap();
                }
            }
        }));
    }

    let apart_ran = std::sync::atomic::AtomicBool::new(false);
    struct ReleaseOnDrop(Arc<(Mutex<bool>, std::sync::Condvar)>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            *self.0.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
            self.0.1.notify_all();
        }
    }
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| make_ahead(slot_addr(0)));
        let _release_guard = ReleaseOnDrop(Arc::clone(&release));

        // Wait until `make_ahead` is in its off-lock D3D12 phase.
        {
            let mut hit = entered.0.lock().unwrap();
            while !*hit {
                hit = entered.1.wait(hit).unwrap();
            }
        }

        // 1. `SHADER_HEAPS` is not held: a write lock (heap drop) succeeds immediately.
        assert!(
            SHADER_HEAPS.try_write().is_ok(),
            "SHADER_HEAPS must not be held across By::Ahead D3D12 calls"
        );

        // 2. Slot 0's stripe is not held: sibling slot on the exact same stripe
        //    runs `apart` and `mirror_by` without blocking.
        assert!(
            host_arc.made_locks[stripe_idx].0.try_lock().is_ok(),
            "made_locks stripe must not be held across By::Ahead D3D12 calls"
        );
        if let (Some(b), Some(kb)) = (sibling, key_b) {
            host_arc.apart(b, || {});
            assert!(host_arc.mirror_by(b, slot_addr(b), By::Drain).is_some());
            assert_eq!(host_arc.made[b as usize].load(std::sync::atomic::Ordering::Relaxed), kb);
            assert_eq!(host_arc.kept_by(b).map(|r| raw(&r)), Some(at_b));
        }

        // 3. A colliding `apart(0)` waits on AheadSlot without holding the stripe.
        let collider = scope.spawn(|| {
            host_arc.apart(0, || {
                apart_ran.store(true, std::sync::atomic::Ordering::Release);
            });
        });
        let mut parked = false;
        for _ in 0..100_000 {
            if host_arc.ahead_slot.waiters.load(std::sync::atomic::Ordering::Acquire) != 0 {
                parked = true;
                break;
            }
            std::thread::yield_now();
        }
        assert!(parked, "colliding apart(0) never parked on AheadSlot");
        assert!(!apart_ran.load(std::sync::atomic::Ordering::Acquire));
        assert!(
            host_arc.made_locks[stripe_idx].0.try_lock().is_ok(),
            "colliding apart(0) must release stripe before parking on AheadSlot"
        );

        // 4. Dropping BOTH `Heap` and its source descriptor storage while
        //    the worker is in Phase 2 does not deadlock or dereference freed
        //    source memory: Phase 1 already snapshotted the record under
        //    `SHADER_HEAPS` + stripe, and `Arc<HostHeap>` pins the D3D12 heap.
        drop(heap);
        drop(records.take());

        // Release the D3D12 phase; both worker and collider complete cleanly.
        drop(_release_guard);
        assert!(worker.join().unwrap());
        collider.join().unwrap();
    });

    *host_arc.ahead_slot.hook.lock().unwrap() = None;
    assert!(apart_ran.load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(host_arc.made[0].load(std::sync::atomic::Ordering::Relaxed), key_a);
    assert_eq!(host_arc.kept_by(0).map(|r| raw(&r)), Some(at_a));
    // A call after `Heap::drop` + freeing source memory must skip without reading it.
    assert!(!make_ahead(slot_addr(0)));

    // 5. `clear_returning_slot_alive` reads the cleared record under
    //    `SHADER_HEAPS` + stripe, then drops both before `null_view`, and
    //    never touches source memory after Phase 1.
    let mut ret_records = Some(vec![0u128; 2 * count as usize]);
    let ret_start = ret_records.as_mut().unwrap().as_mut_ptr() as u64;
    let ret_heap = Box::new(Heap {
        object: crate::object::Object::new(&FUNCTIONS),
        desc: HeapDesc::views(count),
        start: ret_start,
        memory: None,
        host: std::sync::OnceLock::from(Some(Arc::clone(&host_arc))),
        pending: Default::default(),
        failed_ms: Default::default(),
    });
    let ret_entry = (ret_heap.start, ret_heap.end(), std::ptr::from_ref::<Heap>(&ret_heap) as usize);
    shader_heaps_change(|heaps| heaps.push(ret_entry));
    let null_saw_unlocked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ret_entered = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let ret_release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    {
        let host_for_hook = Arc::clone(&host_arc);
        let null_saw_unlocked = Arc::clone(&null_saw_unlocked);
        let ret_entered = Arc::clone(&ret_entered);
        let ret_release = Arc::clone(&ret_release);
        *host_arc.ahead_slot.hook.lock().unwrap() = Some(Arc::new(move |idx| {
            if idx == 0 {
                let locks_free = SHADER_HEAPS.try_write().is_ok()
                    && host_for_hook.made_locks[stripe_idx].0.try_lock().is_ok();
                null_saw_unlocked.store(locks_free, std::sync::atomic::Ordering::Release);
                *ret_entered.0.lock().unwrap() = true;
                ret_entered.1.notify_all();
                let mut go = ret_release.0.lock().unwrap();
                while !*go {
                    go = ret_release.1.wait(go).unwrap();
                }
            }
        }));
    }
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| clear_returning_slot_alive(ret_start, true));
        let _release_guard = ReleaseOnDrop(Arc::clone(&ret_release));
        {
            let mut hit = ret_entered.0.lock().unwrap();
            while !*hit {
                hit = ret_entered.1.wait(hit).unwrap();
            }
        }
        drop(ret_heap);
        drop(ret_records.take());
        drop(_release_guard);
        worker.join().unwrap();
    });
    *host_arc.ahead_slot.hook.lock().unwrap() = None;
    assert!(
        null_saw_unlocked.load(std::sync::atomic::Ordering::Acquire),
        "clear_returning_slot_alive must not hold SHADER_HEAPS or made_locks across null_view"
    );
    assert_eq!(host_arc.made[0].load(std::sync::atomic::Ordering::Relaxed), 0);
    assert!(host_arc.kept_by(0).is_none());

    crate::texevents::test_forget(slot_addr(0));
    if let Some(b) = sibling {
        crate::texevents::test_forget(slot_addr(b));
    }
    crate::texevents::test_forget(ret_start);
}
