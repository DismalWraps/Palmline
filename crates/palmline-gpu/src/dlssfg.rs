//! Frame generation between the title's presented frames, by one of two
//! generators: NVIDIA's DLSS frame generation, or AMD's FSR frame
//! generation ([`crate::fsrfg`]). How many frames are generated to each of
//! the title's (none, or one to five: 2x to 6x) and by which
//! generator are asked for at any time ([`ask`], [`ask_generator`], from the
//! layer's settings: at the start and from its menu), within what the
//! generator offers ([`offered`]: DLSS up to five, FSR one); off until
//! asked. Unless one is named, DLSS generates where NGX offers frame
//! generation, else FSR where AMD's runtime does. Either generator works
//! with either of the layer's upscalers: both answer the title's upscaler
//! dispatch, which gives frame generation its inputs.
//!
//! DittoSR's generator ([`Generator::Ditto`]) is the FSR path
//! ([`crate::fsrfg`]) on DittoSR's runtime ([`crate::ffx::Library::Ditto`]),
//! one frame to each of the title's. It is named, never the default.
//!
//! DLSS's feature is NGX's frame generation, made and evaluated through the
//! same core the upscaler uses ([`crate::dlss`]); nothing of NVIDIA's is
//! linked. FSR's context is made and driven through AMD's runtime
//! ([`crate::ffx`]). Both write into the same pictures of ours, and need
//! the same three things of each of the title's frames:
//!
//! - its depth and motion vectors, which the title names in its upscaler
//!   dispatch and may write again before its present: [`dispatched`] copies
//!   them, in the title's list where the dispatch stands, into textures of
//!   ours;
//! - its camera, read from the title's viewport record at the same point
//!   (through what `apps/palmline` set with [`set_camera_source`]);
//! - its final picture, which is what the title presents: [`present`].
//!
//! The title records a frame's dispatch, submits its lists and presents on
//! different threads, and it records the next frame while this one is still
//! to be presented; so what [`dispatched`] gathers waits by title list until
//! that list is submitted ([`submitted`], on the thread that also presents).
//!
//! At a present the frames between the last picture and this one are
//! generated on a list of ours and the first is shown at once; the others
//! and the title's own picture, kept in a texture of ours, are shown at
//! even steps of the title's frame time by a thread of ours ([`pacer`]).
//! The title's present call never waits for any of it.
//!
//! Where the title presents more planes than its picture (`crate::planes`:
//! its interface, of another size), frames are generated from the picture
//! alone, at its own size. The other planes are copied into textures of
//! ours at the present, since the title draws into its own again before
//! the last of the frame's pictures is shown, and every picture shown is
//! drawn over the window with those copies blended over it: the generated
//! ones carry the interface of the frame they lead up to, and no interface
//! goes through the generation.
//!
//! A count asked for is taken at the title's next present ([`switch`]),
//! the one point where nothing of ours is between two of its frames but
//! what still waits to be shown of the last, which every present catches
//! up with:
//!
//! - on: the presenting side ([`Presenting`]) is made there and the pacer
//!   started; inputs gathered before are let go, so the first frame
//!   generated to is one whose dispatch was copied after; the feature is
//!   made at the first frame with inputs;
//! - off: what waits of the last frame is caught up with, our lists are
//!   waited for, and the presenting side, the feature, our pictures and
//!   input copies are released; the title's presents go the plain way, as
//!   in a run that never had frame generation;
//! - from one count to another: the feature stays, since the count is
//!   given to it with each evaluation (`DLSSG.MultiFrameCount`), not at its
//!   making; our pictures are made again for the new count and its next
//!   evaluation starts anew;
//! - from one generator to the other: the other's feature is made at the
//!   next frame with inputs, and the one before goes once the lists that
//!   named it have run; the generation starts anew.
//!
//! A generator given up after failures ([`give_up`]) goes off at the next
//! present and stays off: a count asked of it later is not taken, and
//! [`offered`] says why; unless one is named, the other generates if it
//! can. A feature a generator refuses to make is not asked of it again
//! for the same picture, render size and flags; it steps aside meanwhile,
//! and the other does not take over.
//!
//! This file holds the generators ([`Generator`]), what was asked and
//! given up, and the counts; the parts:
//!
//! - what is asked: [`asking`] (the count and generator asked for, within
//!   what is offered), [`availability`] (each generator asked whether it is
//!   there, DLSS frame generation's model and its version)
//! - a frame's inputs: [`inputs`] (the copies made at the upscaler dispatch,
//!   until a present takes them), [`camera`] (the title's camera as the
//!   feature wants it)
//! - the presenting side: [`presenting`] (our lists and pictures under one
//!   lock), [`features`] (NGX's feature made and evaluated), [`give_up`]
//!   (a generator that keeps failing), [`frames`] (the title's present and
//!   the switch between generators), [`pacing`] (the thread that shows the
//!   pictures at their times, and its meter)
//! - [`streamline`]: a frame's inputs for Streamline's frame generation;
//!   [`report`]: the report's line

use std::sync::atomic::{AtomicU32, AtomicU64};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATE_COPY_SOURCE,
    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

mod asking;
mod availability;
mod camera;
mod features;
mod frames;
mod give_up;
mod inputs;
mod intel;
mod midframe;
mod pacing;
mod presenting;
mod report;
mod streamline;

// What the rest of the crate takes from here (`crate::dlssfg::...`).
pub use asking::{ask, ask_generator, generated_each, running, status, unavailable};
pub(crate) use asking::{asked_count, display_most};
pub use availability::prepare;
pub(crate) use frames::{before_resize, before_swap_chain_recreate, present};
pub(crate) use midframe::graphics_submitted;
pub use inputs::{Camera, set_camera_source};
pub(crate) use camera::{DispatchView, dispatch_view};

/// Test seam: whether `d`'s forwarded camera planes, field of view and depth
/// direction match `camera` under [`camera::View::of_dispatch`].
#[cfg(test)]
pub(crate) fn dispatched_matches_camera(camera: &Camera, d: &Dispatched) -> bool {
    camera::View::of_dispatch(camera, d.planes, d.fov, d.depth_inverted).is_some()
}
pub(crate) use inputs::camera_now;
pub(crate) use inputs::{Dispatched, discard_recording, dispatched, submitted, texture};
#[cfg(test)]
pub(crate) use inputs::CARD_INPUTS;
#[cfg(feature = "diagnostics")]
pub(crate) use report::report;
pub(crate) use streamline::{discard_skipped_present, for_streamline};
pub(crate) use intel::{XEFG_INPUT_STATE, XefgInputs, take_for_xefg};

/// `NVSDK_NGX_Feature_FrameGeneration`.
const NGX_FEATURE_FRAME_GENERATION: i32 = 11;

/// `NVSDK_NGX_Result_FAIL_InvalidParameter`.
pub(crate) const NGX_INVALID_PARAMETER: u32 = 0xBAD0_0005;

/// The most frames generated to one of the title's (a 6x rate).
const MOST_GENERATED: u32 = 5;

/// The state our input copies are in between the lists that use them.
const INPUT_REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

/// The state our pictures (the kept frame and the generated ones) are in
/// between the lists that use them: the two they are shown from, a copy
/// where a picture has the window's size and nothing lies over it, a draw
/// where not.
const PICTURE_REST: D3D12_RESOURCE_STATES =
    D3D12_RESOURCE_STATES(D3D12_RESOURCE_STATE_COPY_SOURCE.0 | D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0);

/// The state our copies of the planes over the picture are in between the
/// lists that use them: the one they are drawn from.
const OVER_REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;

/// Resting state of the separate UI target registered with AMD's proxy swap
/// chain (`ffx::STATE_PIXEL_COMPUTE_READ`, matching AMD's FidelityFX SDK
/// sample so `uiResourceCopyList` and our command list agree on both 3.1.x
/// and 4.0.x providers).
pub(crate) const PROXY_UI_REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATES(
    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 | D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0,
);

/// Evaluations that fail in a row before a generator is given up for the
/// run.
const FAILURES_TO_GIVE_UP: u32 = 8;

/// The frames FSR generates to one of the title's: the one between two of
/// them (`frame-interpolation.md`).
const FSR_MOST: u32 = 1;

/// What generates the frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Generator {
    /// NVIDIA's, through NGX.
    Dlss,
    /// AMD's, through its FidelityFX runtime ([`crate::fsrfg`]).
    Fsr,
    /// The layer's own, from the title's motion vectors ([`crate::mvfg`]).
    Mvfg,
    /// DittoSR's, through its runtime, on the same path as AMD's.
    Ditto,
}

impl Generator {
    const ALL: [Generator; 4] = [Generator::Dlss, Generator::Fsr, Generator::Mvfg, Generator::Ditto];

    /// The size the generator's context is made for: MVFG scatters one key
    /// per texel of the motion vectors, so it takes their grid; the vendors'
    /// contexts take the depth's (the render size).
    fn input_size(self, render: [u32; 2], vectors_size: [u32; 2]) -> [u32; 2] {
        match self {
            Generator::Mvfg => vectors_size,
            Generator::Dlss | Generator::Fsr | Generator::Ditto => render,
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    pub fn name(self) -> &'static str {
        match self {
            Generator::Dlss => "DLSS",
            Generator::Fsr => "FSR",
            Generator::Mvfg => "MVFG",
            Generator::Ditto => "DittoSR",
        }
    }

    /// What the card's time in its generation goes under
    /// (`crate::cardzones`).
    fn card_name(self) -> &'static str {
        match self {
            Generator::Dlss => "layer: DLSS frame generation",
            Generator::Fsr => "layer: FSR frame generation",
            Generator::Mvfg => "layer: MVFG frame generation",
            Generator::Ditto => "layer: DittoSR frame generation",
        }
    }

    /// The FidelityFX runtime of a generator on the FSR path.
    fn library(self) -> crate::ffx::Library {
        match self {
            Generator::Ditto => crate::ffx::Library::Ditto,
            _ => crate::ffx::Library::Amd,
        }
    }
}

/// The count last given to [`ask`].
static ASKED: AtomicU32 = AtomicU32::new(0);

/// The generator last given to [`ask_generator`]: 1 DLSS, 2 FSR, 3 MVFG,
/// 4 DittoSR, 0 the default.
static ASKED_GENERATOR: AtomicU32 = AtomicU32::new(0);

/// [`prepare`]'s findings by generator: the raw hardware/driver most frames
/// each generates to one of the title's, or why it is not there.
/// (`crate::mfg::effective_max_generated` is applied dynamically so late
/// `nvngx_dlssg.dll` loads on Ada/Blackwell are never frozen at 2x.)
static OFFERED: [OnceLock<Result<u32, String>>; 4] = [const { OnceLock::new() }; 4];

/// The versions of FSR frame generation AMD's runtime offers on the card,
/// newest first; and the one it runs for the last context made.
static FSR_VERSIONS: OnceLock<Vec<String>> = OnceLock::new();
pub(crate) static FSR_RUNS: Mutex<Option<String>> = Mutex::new(None);

/// Why a generator was given up for the run, once it was.
static GAVE_UP: [OnceLock<String>; 4] = [const { OnceLock::new() }; 4];

/// Frame generation does without [`prepare`] only where the layer does not
/// answer the title's upscaler.
const NO_UPSCALER: &str =
    "the layer does not answer the title's upscaler, and the frame's depth and motion vectors come from its dispatch";

const NO_CAMERA_HOOK: &str = "no hook for this build (the title's viewport records): no camera";

// Since the last report.
/// By generator ([`Generator::index`]).
static GENERATED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
pub(crate) static PRESENTED: AtomicU64 = AtomicU64::new(0);
static TITLE_FRAMES: AtomicU64 = AtomicU64::new(0);
/// By generator.
static FAILED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static NO_INPUTS: AtomicU64 = AtomicU64::new(0);
static NO_CAMERA: AtomicU64 = AtomicU64::new(0);
static STEPPED_ASIDE: AtomicU64 = AtomicU64::new(0);
static RESETS: AtomicU64 = AtomicU64::new(0);
static LATE: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static COPIED: AtomicU64 = AtomicU64::new(0);
static UNSUBMITTED: AtomicU64 = AtomicU64::new(0);
/// Since the start; by generator.
static FEATURES: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static COPIES_MADE: AtomicU64 = AtomicU64::new(0);

/// A plane the title lays over its picture (a title texture's host copy)
/// and the format it is read in.
pub(crate) type Over<'a> = (&'a crate::resource::HostTexture, DXGI_FORMAT);
