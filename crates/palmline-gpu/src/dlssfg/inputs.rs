//! A frame's depth and motion vectors copied at the title's upscaler
//! dispatch, its camera read there, kept by list until a present takes them.

use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC,
    D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATE_COPY_DEST,
    ID3D12Resource,
};

use crate::host::{HostList, transition};
use crate::object::This;

use super::{COPIED, COPIES_MADE, INPUT_REST, UNSUBMITTED};
use super::asking::{asked, generated_each, held};

/// The title's camera for the frame it is drawing: its camera matrix (rows
/// right, up, back and position in the world; a point of the camera's
/// space times the matrix is the point in the world) and its projection's
/// near and far distance, vertical field of view in degrees and aspect.
#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub matrix: [[f32; 4]; 4],
    pub near: f32,
    pub far: f32,
    pub fov_degrees: f32,
    pub aspect: f32,
}

pub(super) static CAMERA_SOURCE: OnceLock<fn() -> Option<Camera>> = OnceLock::new();

/// Sets what reads the title's camera on the thread that records its
/// upscaler dispatch. Without one no frame is generated.
pub fn set_camera_source(source: fn() -> Option<Camera>) {
    let _ = CAMERA_SOURCE.set(source);
}

/// The title's camera now, read by what [`set_camera_source`] set; call on
/// a thread that records the title's frame (`crate::gps_line`).
pub(crate) fn camera_now() -> Option<Camera> {
    CAMERA_SOURCE.get().and_then(|read| read())
}

/// What the layer's answer to the title's upscaler dispatch (DLSS's or
/// FSR's) knows of the frame.
pub(crate) struct Dispatched {
    /// The title's depth and motion vector textures.
    pub depth: This,
    pub vectors: This,
    pub render: [u32; 2],
    pub upscale: [u32; 2],
    pub vectors_scale: [f32; 2],
    /// As passed to the upscaler, in render pixels.
    pub jitter: [f32; 2],
    pub reset: bool,
    /// The two plane distances of the description (the title swaps them
    /// when its depth is inverted) and its vertical field of view, radians.
    pub planes: [f32; 2],
    pub fov: f32,
    pub depth_inverted: bool,
    pub vectors_jittered: bool,
    pub vectors_at_output: bool,
}

/// Our copies of a frame's depth and motion vectors. Whoever names them in
/// a list holds a share until the list has run.
pub(super) struct InputCopies {
    pub(super) depth: ID3D12Resource,
    pub(super) vectors: ID3D12Resource,
    /// Width, height and format of the title's two textures.
    pub(super) made_for: [(u64, u32, i32); 2],
}

/// Whether the render size and the motion vectors' size, neither empty, fit
/// in our copies of the title's depth and motion vectors made for
/// `made_for` ([`InputCopies::made_for`]).
pub(super) fn input_sizes_fit(render: [u32; 2], vectors: [u32; 2], made_for: [(u64, u32, i32); 2]) -> bool {
    [render, vectors]
        .into_iter()
        .zip(made_for)
        .all(|(size, (width, height, _))| !size.contains(&0) && u64::from(size[0]) <= width && size[1] <= height)
}

#[cfg(test)]
#[test]
fn mvfg_context_matches_the_motion_grid_for_both_vector_resolutions() {
    use super::Generator;
    let render = [1280, 720];
    let display = [1920, 1080];
    assert_eq!(Generator::Mvfg.input_size(render, render), render);
    assert_eq!(Generator::Mvfg.input_size(render, display), display);
    for generator in [Generator::Dlss, Generator::Fsr, Generator::Ditto] {
        assert_eq!(generator.input_size(render, display), render);
    }
    let copies = [(1280, 720, 0), (1920, 1080, 0)];
    assert!(input_sizes_fit(render, display, copies));
    assert!(!input_sizes_fit(display, display, copies));
    assert!(!input_sizes_fit(render, [1920, 1081], copies));
    assert!(!input_sizes_fit(render, [0, 1080], copies));
}

/// A frame's inputs, from its dispatch to its present.
pub(super) struct Inputs {
    pub(super) copies: Arc<InputCopies>,
    pub(super) render: [u32; 2],
    /// The part of the motion vector texture the frame uses.
    pub(super) vectors_size: [u32; 2],
    pub(super) vectors_scale: [f32; 2],
    pub(super) jitter: [f32; 2],
    pub(super) reset: bool,
    pub(super) planes: [f32; 2],
    pub(super) fov: f32,
    pub(super) depth_inverted: bool,
    pub(super) vectors_jittered: bool,
    pub(super) vectors_at_output: bool,
    pub(super) camera: Option<Camera>,
}

/// The copies, by frame: the set used last, and the sets. With a present
/// queue of its own (`crate::slfg::present_queue`) Streamline's frame
/// generation reads a frame's copies on that queue while the next frame is
/// drawn on ours, so frames take the two sets in turn and the next frame
/// writes the set frame generation is not reading. Otherwise the first set
/// alone, as before.
static COPIES: Mutex<(usize, [Option<Arc<InputCopies>>; 2])> = Mutex::new((0, [None, None]));

/// How many sets of copies frames take in turn ([`COPIES`]).
fn copy_sets() -> usize {
    if crate::slfg::present_queue().is_some() { 2 } else { 1 }
}

/// Inputs by the title list their dispatch was recorded into, until that
/// list is submitted; and whether there are any.
static PENDING: Mutex<Vec<(usize, Inputs)>> = Mutex::new(Vec::new());

static PENDING_ANY: AtomicBool = AtomicBool::new(false);

/// The inputs of the dispatch last submitted, until a present takes them.
pub(super) static SUBMITTED: Mutex<Option<Inputs>> = Mutex::new(None);

pub(super) fn describe(texture: &ID3D12Resource) -> (D3D12_RESOURCE_DESC, (u64, u32, i32)) {
    // SAFETY: a live resource.
    let desc = unsafe { texture.GetDesc() };
    (desc, (desc.Width, desc.Height, desc.Format.0))
}

/// A texture of ours like `desc`, in `state`.
pub(crate) fn texture(desc: &D3D12_RESOURCE_DESC, state: D3D12_RESOURCE_STATES) -> Option<ID3D12Resource> {
    let host = crate::host::host()?;
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a texture.
    match unsafe { host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made) } {
        Ok(()) => made.inspect(|t| {
            crate::hostmem::committed(crate::hostmem::Pool::FrameGen, &heap, t);
            crate::residency::set_resource(&host.device, t, crate::residency::Priority::Critical);
        }),
        Err(e) => {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::warn!(
                    error = %e,
                    width = desc.Width,
                    height = desc.Height,
                    format = desc.Format.0,
                    "frame generation: a texture of ours could not be made (said once)"
                );
            }
            None
        }
    }
}

/// Our copies for a depth and a motion vector texture of the title: the
/// ones there are if they fit, else new ones.
fn input_copies(depth: &ID3D12Resource, vectors: &ID3D12Resource) -> Option<Arc<InputCopies>> {
    let (depth_desc, depth_key) = describe(depth);
    let (vectors_desc, vectors_key) = describe(vectors);
    if crate::xefg::active() {
        return ring_copies(depth_desc, depth_key, vectors_desc, vectors_key);
    }
    let mut sets = held(&COPIES);
    let at = (sets.0 + 1) % copy_sets();
    sets.0 = at;
    let slot = &mut sets.1[at];
    if let Some(copies) = slot.as_ref().filter(|c| c.made_for == [depth_key, vectors_key]) {
        return Some(copies.clone());
    }
    // As the title's, less what only its own use needs: a copy is written
    // by copies and read by the feature.
    let like = |mut desc: D3D12_RESOURCE_DESC| {
        desc.Alignment = 0;
        desc.Flags &= D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL;
        desc
    };
    let made = Arc::new(InputCopies {
        depth: texture(&like(depth_desc), INPUT_REST)?,
        vectors: texture(&like(vectors_desc), INPUT_REST)?,
        made_for: [depth_key, vectors_key],
    });
    COPIES_MADE.fetch_add(1, Relaxed);
    tracing::debug!(
        depth = format_args!("{}x{} format {}", depth_key.0, depth_key.1, depth_key.2),
        motion_vectors = format_args!("{}x{} format {}", vectors_key.0, vectors_key.1, vectors_key.2),
        "frame generation: copies of the frame's depth and motion vectors made"
    );
    *slot = Some(made.clone());
    Some(made)
}

/// With Intel's frame generation (`crate::xefg`): copies written again only
/// once nothing holds them but this ring. Every list that names a pair (the
/// title's that writes it, the present's that Intel's tag reads it in) holds
/// a share until it has run, so a free pair has no write or read left on
/// either queue.
static RING: Mutex<Vec<Arc<InputCopies>>> = Mutex::new(Vec::new());

/// The most pairs in [`RING`].
const RING_MOST: usize = 4;

/// Frames whose copies found the whole ring in flight (since the start).
pub(crate) static RING_BUSY: AtomicU64 = AtomicU64::new(0);

/// A free pair of [`RING`] for textures of these sizes, else a new one while
/// the ring has room; `None` with every pair in flight (the frame is then
/// presented as it is).
fn ring_copies(
    depth_desc: D3D12_RESOURCE_DESC,
    depth_key: (u64, u32, i32),
    vectors_desc: D3D12_RESOURCE_DESC,
    vectors_key: (u64, u32, i32),
) -> Option<Arc<InputCopies>> {
    let made_for = [depth_key, vectors_key];
    let mut ring = held(&RING);
    // Pairs of another size go once nothing holds them.
    ring.retain(|c| c.made_for == made_for || Arc::strong_count(c) > 1);
    if let Some(free) = ring.iter().find(|c| c.made_for == made_for && Arc::strong_count(c) == 1) {
        return Some(free.clone());
    }
    if ring.len() >= RING_MOST {
        RING_BUSY.fetch_add(1, Relaxed);
        return None;
    }
    let like = |mut desc: D3D12_RESOURCE_DESC| {
        desc.Alignment = 0;
        desc.Flags &= D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL;
        desc
    };
    let made = Arc::new(InputCopies {
        depth: texture(&like(depth_desc), INPUT_REST)?,
        vectors: texture(&like(vectors_desc), INPUT_REST)?,
        made_for,
    });
    COPIES_MADE.fetch_add(1, Relaxed);
    ring.push(made.clone());
    Some(made)
}

/// What the card's time in [`dispatched`]'s copies goes under
/// (`crate::cardzones`).
pub(crate) const CARD_INPUTS: &str = "layer: frame generation's copies of depth and motion vectors";

/// The title's upscaler dispatch was answered on `list`, the host side of
/// `title_list`: the frame's depth and motion vectors are copied where the
/// dispatch stands, and its camera is read.
pub(crate) fn dispatched(list: &HostList, title_list: This, d: &Dispatched) {
    // Streamline's frame generation (`crate::slfg`) and Intel's
    // (`crate::xefg`) tag the same copies.
    if generated_each() == 0 && !(crate::slfg::live() && asked() != 0) && !crate::xefg::active() {
        return;
    }
    let _zone = palmline_tracy::zone!("frame generation: copy the frame's inputs");
    let (Some(depth), Some(vectors)) = (crate::resource::host_resource(d.depth), crate::resource::host_resource(d.vectors)) else {
        return;
    };
    let Some(copies) = input_copies(depth, vectors) else { return };
    const COPY_SOURCE: u32 = 0x800;
    crate::list::uses(list, d.depth, COPY_SOURCE);
    crate::list::uses(list, d.vectors, COPY_SOURCE);
    crate::cardzones::own(list, CARD_INPUTS);
    // SAFETY: an open host list; the title's two textures in the layouts
    // it hands them to its upscaler in, which shaders read and so a copy
    // may (`crate::barriers`); our two, which every list leaves in their
    // state of rest.
    unsafe {
        list.list.ResourceBarrier(&[
            transition(&copies.depth, INPUT_REST, D3D12_RESOURCE_STATE_COPY_DEST),
            transition(&copies.vectors, INPUT_REST, D3D12_RESOURCE_STATE_COPY_DEST),
        ]);
        list.list.CopyResource(&copies.depth, depth);
        list.list.CopyResource(&copies.vectors, vectors);
        list.list.ResourceBarrier(&[
            transition(&copies.depth, D3D12_RESOURCE_STATE_COPY_DEST, INPUT_REST),
            transition(&copies.vectors, D3D12_RESOURCE_STATE_COPY_DEST, INPUT_REST),
        ]);
    }
    list.hold(Box::new(copies.clone()));
    COPIED.fetch_add(1, Relaxed);
    let inputs = Inputs {
        copies,
        render: d.render,
        vectors_size: if d.vectors_at_output { d.upscale } else { d.render },
        vectors_scale: d.vectors_scale,
        jitter: d.jitter,
        reset: d.reset,
        planes: d.planes,
        fov: d.fov,
        depth_inverted: d.depth_inverted,
        vectors_jittered: d.vectors_jittered,
        vectors_at_output: d.vectors_at_output,
        camera: CAMERA_SOURCE.get().and_then(|read| read()),
    };
    // (The list the submission will name: with calls written down, not the
    // title's, `crate::list`'s `thin`.)
    let key = crate::list::submitted_as(title_list) as usize;
    let mut pending = held(&PENDING);
    // A list may record another upscaler dispatch before it is submitted:
    // the later is kept with the earlier's reset (a change of size's), so
    // no frame is generated across the change.
    if replace_pending(&mut pending, key, inputs, |later, earlier| later.reset |= earlier.reset) {
        UNSUBMITTED.fetch_add(1, Relaxed);
    }
    PENDING_ANY.store(true, Relaxed);
}

/// `later` as `list`'s inputs in place of any it had, `carry` taking over
/// what of the earlier still counts; true where the oldest of eight lists
/// never submitted was dropped for it.
fn replace_pending<T>(pending: &mut Vec<(usize, T)>, list: usize, mut later: T, carry: impl FnOnce(&mut T, T)) -> bool {
    if let Some(earlier) = take_pending(pending, list) {
        carry(&mut later, earlier);
    }
    let dropped = pending.len() >= 8;
    if dropped {
        pending.remove(0);
    }
    pending.push((list, later));
    dropped
}

fn take_pending<T>(pending: &mut Vec<(usize, T)>, list: usize) -> Option<T> {
    let index = pending.iter().position(|(key, _)| *key == list)?;
    Some(pending.remove(index).1)
}

/// The title discards this recording on list reset or destruction. Inputs
/// already moved to SUBMITTED still belong to the upcoming present.
pub(crate) fn discard_recording(list: This) {
    if !PENDING_ANY.load(Relaxed) {
        return;
    }
    let mut pending = held(&PENDING);
    let _ = take_pending(&mut pending, list as usize);
    PENDING_ANY.store(!pending.is_empty(), Relaxed);
}

/// The title submits `lists`, in this order, on the thread that presents:
/// on the card's queue now, or held by their queue until its waits are met
/// or, at the latest, by the next present (on the presenting queue alone
/// with `PALMLINE_PRESENT_OWN_WAITS=1`; `crate::queue::release_held`).
pub(crate) fn submitted(lists: &[This]) {
    if !PENDING_ANY.load(Relaxed) {
        return;
    }
    let mut pending = held(&PENDING);
    for &list in lists {
        if let Some(mut inputs) = take_pending(&mut pending, list as usize) {
            let mut submitted = held(&SUBMITTED);
            // A dispatch no present took: its reset still counts.
            inputs.reset |= submitted.as_ref().is_some_and(|earlier| earlier.reset);
            *submitted = Some(inputs);
        }
    }
    PENDING_ANY.store(!pending.is_empty(), Relaxed);
}

#[cfg(test)]
#[test]
fn a_discarded_recording_has_no_inputs_when_its_list_is_reused() {
    let mut pending = vec![(1, "discarded recording"), (2, "another list")];
    assert_eq!(take_pending(&mut pending, 1), Some("discarded recording"));
    assert_eq!(take_pending(&mut pending, 1), None);
    assert_eq!(take_pending(&mut pending, 2), Some("another list"));
}

#[cfg(test)]
#[test]
fn a_second_dispatch_on_a_list_keeps_the_first_ones_reset() {
    let carry = |later: &mut (bool, u32), earlier: (bool, u32)| later.0 |= earlier.0;
    let mut pending = vec![(2, (false, 20))];
    // The change of size's dispatch (reset), then another on the same list before it is submitted.
    assert!(!replace_pending(&mut pending, 1, (true, 10), carry));
    assert!(!replace_pending(&mut pending, 1, (false, 11), carry));
    assert_eq!(take_pending(&mut pending, 1), Some((true, 11)));
    assert_eq!(take_pending(&mut pending, 2), Some((false, 20)));
    // Eight lists never submitted: the oldest goes.
    let mut full: Vec<(usize, (bool, u32))> = (0..8).map(|k| (k, (false, 0))).collect();
    assert!(replace_pending(&mut full, 9, (false, 9), carry));
    assert_eq!(full.len(), 8);
    assert_eq!(take_pending(&mut full, 0), None);
}

/// Inputs gathered so far are let go: no present takes them.
pub(super) fn forget_inputs() {
    {
        let mut pending = held(&PENDING);
        pending.clear();
        PENDING_ANY.store(false, Relaxed);
    }
    *held(&SUBMITTED) = None;
    *held(&COPIES) = (0, [None, None]);
    held(&RING).clear();
}
