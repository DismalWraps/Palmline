//! The host GPU: one D3D12 device, two queues (`crate::queues`: the title's
//! graphics queue and the layer's own work on one, the title's compute
//! queues on the other), and a window to present on.
//!
//! Submissions are sent ahead and land on a thread of their own ([`late`]);
//! in the timing run every submission is waited for, so CPU and GPU never
//! overlap there.
//!
//! This file holds [`Host`] and what every part shares; the parts:
//!
//! - making the device: [`device`]; its window: [`host_window`]; presenting:
//!   [`present`], [`meter`]
//! - recording: [`host_list`] (a command list and what it keeps), [`deferred`]
//!   (work a list leaves to its submission), [`scratch`] (upload memory),
//!   [`plane`] (passes the host records itself), [`buffers`],
//!   [`target_views`] (the title's target views, checked)
//! - sending: [`send`] (the layer's uploads), [`submit`] (the title's lists),
//!   [`copies`], [`ready`] (lists opened ahead of their sends)
//! - landing: [`landing`] (submissions in the air), [`flights`] (what they
//!   touch), [`card_order`], [`card`] and [`relay`] (work on the card and its
//!   results), [`mapped`] (title memory mapped on the card)
//! - lifetimes and reports: [`retiring`], [`notes`], [`failure`],
//!   [`card_clock`], [`moments`], [`reuse`]

use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;
use crate::host::notes::d3d12_debug_on;

pub(crate) mod adapter;
mod buffers;
mod card;
mod card_clock;
mod card_order;
mod copies;
mod copy_stream;
mod deferred;
mod device;
mod failure;
mod flights;
mod host_list;
mod host_window;
mod landing;
mod mapped;
mod meter;
mod moments;
mod neutral;
mod notes;
mod pace;
mod plane;
mod present;
mod relay;
mod retiring;
mod ready;
mod reuse;
mod scopes;
mod scratch;
mod send;
mod submit;
mod target_views;

// What the rest of the crate takes from here (`crate::host::...`).
use card_order::{join_copy_ranges, join_ranges, touches, touches_other};
use deferred::Step;
use landing::{in_flight_lists, line};
pub(crate) use retiring::retire_release_many;
pub(crate) use copies::{COPY_WAIT_SETS, copy_wait_classes_name};
pub(crate) use buffers::legal_for;
#[cfg(feature = "diagnostics")]
pub(crate) use buffers::use_class;
pub(crate) use card::{root_param_constants, root_param_descriptor, root_signature_from_params};
pub(crate) use copies::{CopyClass, CopyRef, CopyUp};
pub(crate) use deferred::StepFrom;
#[cfg(test)]
pub(crate) use device::windows_pipeline_identity;
pub(crate) use device::{host_is_uma, is_uma_if_ready, native_16bit_ops, raytracing_tier, tier_text};
pub use device::{apply_host_native16, native16_env_override, probe_device_native16};
pub(crate) use failure::{creation_lost, fail, frame_thread, graphics_fence_look, lost, removal_queries, removal_seen, removed_reason};
pub use failure::{on_every_report, on_failure, on_frame_thread, on_report, priority_switch};
pub(crate) use host_list::{HostList, Repeat};
#[cfg(feature = "diagnostics")]
pub(crate) use host_list::STAMPS;
pub use host_window::{
    WindowMessageHandler, alt_enter, dispatch_presenter_message, erase_background, on_alt_enter,
    on_presenter_message, set_borderless, window_spot, WindowSpot,
};
pub(crate) use landing::{
    settle_for_suspend,
    card_constant, constant_in_place, flights_write, flights_write_only, late, late_met, late_signal,
    settle_for_fence,
};
#[cfg(test)]
pub(crate) use landing::set_line_landing;
pub(crate) use mapped::{copy_mapped, copy_mapped_unowned, read_into, read_title, write_mapped};
pub use mapped::on_wine;
pub(crate) use moments::{
    again_on_oom, available_physical_ram, long_ago, moment, note_used, now_ms, now_us, ram_idle_ms, relieving,
    thread_id, tick,
};
pub(crate) use notes::{
    d3d12_gbv_on, note_buffer, note_texture, submitting_now, trail,
};
pub use notes::{device_removed, log_removal_context};
#[cfg(feature = "diagnostics")]
pub(crate) use notes::{let_go_at_null, shown_after_let_go, watch_shown};
pub(crate) use plane::compile;
pub(crate) use present::{
    back_buffers, frames_generated, presented, shown_client_size, shown_dpi, swap_format,
};
pub use present::{is_title_window, on_window_gone, presentation_hwnd, title_window_made, window_destroyed};
pub(crate) use retiring::{
    host_ram_ok,
    bury_late_now, finished, late_bytes, reap_now, references, retire, retire_reference, retire_release, retire_title_texture,
    retired_waiting, started,
};
pub(crate) use reuse::{FastMap, FastSet, Reuse};

// What this file uses of its parts itself.
use device::create;
use present::Presenter;
use submit::{GraphicsTurn, WarmPipelineRelease};
pub(crate) use submit::release_warm_pipeline;
use retiring::{RETIRED_RELEASE, ReleaseEntry, Retired};
use device::{
    EXIT_UNSUPPORTED_GPU, note_native_16bit, refuse_unsupported_gpu, require_ray_queries, require_shader_caps, write_fatal,
};
#[cfg(test)]
use crate::hostmem::Pool;
#[cfg(test)]
pub(crate) use copies::{COPY_BEHIND_TILES, COPY_WAIT_TRUNCATED};
#[cfg(test)]
pub(crate) use mapped::constant_preview;
#[cfg(test)]
pub(crate) use submit::test_retirement_lock;

pub(crate) mod sendprep;

/// Intel's PCI vendor id (DXGI `VendorId`).
pub(crate) const INTEL: u32 = crate::arc::INTEL;

/// Whether the host adapter is an Intel Xe-HPG card (Alchemist, or the
/// integrated Arc of Meteor and Arrow Lake): set where the host is made.
static INTEL_XE_HPG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn is_intel_xe_hpg() -> bool {
    INTEL_XE_HPG.load(Ordering::Relaxed)
}

/// Whether the runtime's background shader work goes off: `PALMLINE_D3D12_BACKGROUND=0`
/// on any card, `1` never, unset on an Intel card under Windows.
fn background_work_off(env: Option<&str>, intel: bool) -> bool {
    match env.map(str::trim) {
        Some("0" | "off" | "false" | "no") => true,
        Some("1" | "on" | "true" | "yes") => false,
        _ => intel,
    }
}

#[cfg(test)]
#[test]
fn background_work_is_off_on_intel_unless_asked() {
    assert!(background_work_off(None, true));
    assert!(!background_work_off(None, false));
    assert!(!background_work_off(Some("1"), true));
    assert!(background_work_off(Some(" 0 "), false));
}

/// Whether the host adapter is an Intel Battlemage (Xe2) card under Windows.
static INTEL_BATTLEMAGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn is_intel_battlemage() -> bool {
    INTEL_BATTLEMAGE.load(Ordering::Relaxed)
}

fn is_battlemage_device(vendor: u32, device_id: u32) -> bool {
    vendor == INTEL && matches!(device_id & 0xff00, 0xe200 | 0x6400)
}

fn is_xe_hpg_device(vendor: u32, device_id: u32) -> bool {
    vendor == INTEL && matches!(device_id & 0xff00, 0x5600 | 0x7d00)
}

#[cfg(test)]
#[test]
fn intel_generations_by_device_id() {
    assert!(is_battlemage_device(INTEL, 0xe20b)); // B580
    assert!(is_battlemage_device(INTEL, 0x64a0)); // Arc 140V (Lunar Lake)
    assert!(!is_battlemage_device(INTEL, 0x56a1)); // A750
    assert!(!is_battlemage_device(0x10de, 0xe20b));
    assert!(is_xe_hpg_device(INTEL, 0x56a0)); // A770
    assert!(is_xe_hpg_device(INTEL, 0x7d55)); // Meteor Lake integrated Arc
    assert!(!is_xe_hpg_device(INTEL, 0xe20b)); // B580
    assert!(!is_xe_hpg_device(0x10de, 0x56a2));
}

/// The host adapter's PCI vendor id, 0 before the host device is made.
static HOST_VENDOR: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn record_host_vendor(vendor: u32) {
    if vendor != 0 {
        HOST_VENDOR.store(vendor, Ordering::Relaxed);
    }
}

/// Whether the host device is on an AMD card (`Host::is_amd`: AMD's vendor id and an AMD name,
/// so a card DXVK reports under AMD's id is not one), false before the host device is made.
static HOST_AMD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn record_host_amd(amd: bool) {
    HOST_AMD.store(amd, Ordering::Relaxed);
}

/// Whether the host device is on an AMD card ([`HOST_AMD`]): one atomic load.
pub(crate) fn is_amd_card() -> bool {
    HOST_AMD.load(Ordering::Relaxed)
}

pub(crate) fn host_vendor() -> u32 {
    HOST_VENDOR.load(Ordering::Relaxed)
}

/// An Intel card under Windows (the Intel driver's own workarounds).
pub(crate) fn is_intel() -> bool {
    let vendor = host_vendor();
    vendor == INTEL && intel_for(vendor, mapped::on_wine()).0
}

/// An Intel card, under Windows or Wine.
pub(crate) fn is_intel_vendor() -> bool {
    host_vendor() == INTEL
}

/// `(is_intel, is_intel_vendor)` for `vendor`, under Wine or not.
fn intel_for(vendor: u32, wine: bool) -> (bool, bool) {
    (vendor == INTEL && !wine, vendor == INTEL)
}

#[cfg(test)]
#[test]
fn intel_host_is_vendor_8086_and_windows_only_for_the_driver_flag() {
    assert_eq!(intel_for(0x8086, false), (true, true));
    assert_eq!(intel_for(0x8086, true), (false, true));
    for vendor in [0, 0x10de, 0x1002, 0x1414, 0x5143] {
        for wine in [false, true] {
            assert_eq!(intel_for(vendor, wine), (false, false), "{vendor:#06x} wine={wine}");
        }
    }
}


/// Resource states without the console's own bits (compression hints from
/// bit 25 up), which the host rejects.
pub(crate) fn pc_state(state: u32) -> u32 {
    state & 0x01ff_ffff
}

/// A console state as a host texture state: PC bits only, and none of the
/// buffer-only ones the console allows on textures (vertex, constant and
/// index buffer, stream out, indirect arguments, as in "generic read").
pub(crate) fn texture_state(state: u32) -> u32 {
    const BUFFER_ONLY: u32 = 0x1 | 0x2 | 0x100 | 0x200;
    pc_state(state) & !BUFFER_ONLY
}

/// Whether a host with this DXGI vendor uses the NVIDIA proprietary driver.
/// Under Wine, prove it with Vulkan's driver ID; DXGI vendor ID also matches Mesa NVK.
fn nvidia_driver_for_host(wine: bool, vendor: Option<u32>, driver_id: Option<u32>) -> bool {
    vendor == Some(0x10de)
        && (!wine || driver_id.is_some_and(crate::vkqueue::is_nvidia_proprietary_driver))
}

#[cfg(test)]
mod nvidia_driver_identity_tests {
    use super::nvidia_driver_for_host;
    use crate::vkqueue::{DRIVER_ID_MESA_NVK, DRIVER_ID_NVIDIA_PROPRIETARY};

    #[test]
    fn wine_nvidia_vendor_requires_the_proprietary_vulkan_driver() {
        assert!(nvidia_driver_for_host(false, Some(0x10de), None));
        assert!(nvidia_driver_for_host(
            true,
            Some(0x10de),
            Some(DRIVER_ID_NVIDIA_PROPRIETARY),
        ));
        assert!(!nvidia_driver_for_host(true, Some(0x10de), Some(DRIVER_ID_MESA_NVK)));
        assert!(!nvidia_driver_for_host(true, Some(0x10de), None));
        assert!(!nvidia_driver_for_host(
            true,
            Some(0x1002),
            Some(DRIVER_ID_NVIDIA_PROPRIETARY),
        ));
    }
}

/// The render target slots of a thread's own view heap ([`Host::rtv`]):
/// as many as a list binds at once.
const TARGET_SLOTS: u32 = D3D12_SIMULTANEOUS_RENDER_TARGET_COUNT;

/// A thread's own host target views ([`Host::rtv`], [`Host::dsv`]):
/// [`TARGET_SLOTS`] render target slots and one depth slot, in heaps made
/// at the thread's first view. A view lives only until the command that
/// names it is recorded (`OMSetRenderTargets` or a `Clear*View`: D3D12
/// copies the descriptors at that call), and only the thread that owns a
/// slot writes it, so no other thread's view can take its place between
/// the making and the recording. Every caller records before it makes
/// another view at the same slot: the targets of a draw take one slot each,
/// by their place; a clear and a layer pass make one view and record it at
/// once. The heaps are released when the thread ends; the host device,
/// static, outlives them.
struct TargetViews {
    rtvs: ID3D12DescriptorHeap,
    dsvs: ID3D12DescriptorHeap,
}

thread_local! {
    static TARGET_VIEWS: std::cell::OnceCell<TargetViews> = const { std::cell::OnceCell::new() };
}

pub(crate) struct Host {
    pub(crate) device: ID3D12Device,
    /// The host queues, by `crate::queues::GRAPHICS` and `COMPUTE`.
    queues: [ID3D12CommandQueue; 2],
    /// Serializes host `ExecuteCommandLists`, `Signal`, `Wait`,
    /// `UpdateTileMappings`, and swap-chain `Present` calls on `queues[GRAPHICS]`
    /// across the title submission thread and the frame-generation pacer thread
    /// (`dlssfg::Presenting::show`). Never held across CPU preparation.
    graphics_turn: GraphicsTurn,
    /// The turn of a warm pipeline's release against Present, on the
    /// one driver that needs it ([`WarmPipelineRelease`]).
    warm_pipeline_release: WarmPipelineRelease,
    /// Each queue's fence, signalled behind what goes to it.
    fences: [ID3D12Fence; 2],
    /// The last value signalled on each queue's fence, behind the
    /// submission lock.
    submitted: Mutex<[u64; 2]>,
    /// The same values as each submission's mark is committed alongside its
    /// flight (before `drop(submitted)`), for threads outside `submitted`
    /// (`has_flights`, `flights`, `order`); a cross-queue `Wait` for a
    /// committed `send_frame` mark queued before `Signal` runs is valid D3D12
    /// and deadlock-free because `send_frame` takes no submission/order lock
    /// afterwards and fails closed on signal failure.
    signalled: [std::sync::atomic::AtomicU64; 2],
    /// Per queue, the value of the other queue's fence it was told to wait
    /// for last ([`Host::order`]); held while a wait is put on a queue, so
    /// that what any thread sends after it is behind it.
    waited: Mutex<[u64; 2]>,
    /// Per host queue, the other queue's fence value the title's waits put
    /// its work behind, the highest so far ([`Host::title_ordered`]).
    ordered: [std::sync::atomic::AtomicU64; 2],
    /// A send of the layer's went to the graphics queue in the submission
    /// being prepared ([`Host::graphics_send`], [`Host::sends_signal`]).
    sends_made: std::sync::atomic::AtomicBool,
    /// The graphics queue's fence value signalled behind the layer's last
    /// sends ([`Host::sends_signal`]).
    sends_at: std::sync::atomic::AtomicU64,
    /// The copy queue: copies from upload memory into buffers in the
    /// card's memory, run beside the host queues ([`Host::copy_send`]); its
    /// fence, signalled behind each send.
    copy_queue: ID3D12CommandQueue,
    copy_fence: ID3D12Fence,
    /// The last value signalled on `copy_fence` (sent under the submission
    /// lock).
    copy_sent: std::sync::atomic::AtomicU64,
    /// Per host queue, the value of `copy_fence` it was told to wait for
    /// last, or found reached ([`Host::behind_copies`]).
    copy_waited: Mutex<[u64; 2]>,
    /// Signalled on the graphics queue behind each send that maps chunks
    /// of the pieces' buffers ([`Host::geometry_tiles_sent`]): the last
    /// value signalled, and the value the copy queue was told to wait for
    /// last ([`Host::copies_behind_tiles`]). Both under the submission lock.
    tiles_fence: ID3D12Fence,
    tiles_sent: std::sync::atomic::AtomicU64,
    tiles_waited: std::sync::atomic::AtomicU64,
    /// Waited on under the submission lock, for `fences[GRAPHICS]`.
    event: HANDLE,
    /// The size of a render target descriptor, for the slots of the
    /// threads' own view heaps ([`TargetViews`]; the depth heap has one).
    rtv_size: u32,
    /// With `PALMLINE_D3D12_DEBUG` on: the debug layer's messages.
    messages: Option<ID3D12InfoQueue>,
    presenter: Mutex<Option<Presenter>>,
    /// Per-host-queue stack of open PIX `BeginEvent` scopes tagged by
    /// originating title queue owner ID (`GRAPHICS` / `COMPUTE`).
    pix_queue_events: [Mutex<crate::pix::QueueEventStack>; 2],
    /// The adapter the device is on, for its memory budget
    /// ([`Host::video_memory`]); `None` if the system does not name it.
    adapter: Option<IDXGIAdapter3>,
    /// Whether to use proprietary NVIDIA workarounds: DXGI vendor natively,
    /// Vulkan driver ID under Wine.
    nvidia_driver: bool,
    /// Whether the adapter reports a Unified Memory Architecture (APU/iGPU).
    /// None if both architecture queries failed and no override resolved it.
    uma: Option<bool>,
    /// Whether the UMA adapter supports cache-coherent CPU/GPU access.
    cache_coherent_uma: bool,
    /// The 1x1 grey stand-in for waiting texture views (`neutral`), kept
    /// for the whole run.
    neutral: OnceLock<ID3D12Resource>,
    /// The Vulkan queues in the family behind `queues[GRAPHICS]`, or why
    /// the count is not known ([`Host::graphics_queues`]).
    graphics_queues: Result<crate::vkqueue::GraphicsQueues, String>,
}

// SAFETY: D3D12 devices, queues, fences and descriptor heaps are
// free-threaded; the event handle is only waited on under `submitted`.
unsafe impl Send for Host {}
// SAFETY: as above.
unsafe impl Sync for Host {}

/// Host objects the title let go of while a submission may still use them
/// (a texture its descriptors name, a descriptor slot's old resource), by
/// the submission count they wait for. The title's descriptor writes and
/// releases reach the host at once, from its own threads, while the host
/// runs a submission: freeing there is a GPU page fault on the freed
/// texture (a device hang).
static RETIRED: Mutex<Vec<(u64, Retired)>> = Mutex::new(Vec::new());
/// Count of objects currently stored in [`RETIRED`] and [`RETIRED_RELEASE`],
/// updated under their mutexes so [`retired_waiting`] can return `0` lock-free
/// when truly idle.
pub(crate) static RETIRED_QUEUED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Submissions started and finished (waited for).
static STARTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static FINISHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Packed pre-[`STARTED`] registration and idle retire-gate state:
/// - bits `0..40` (`& REG_TOKEN_MASK`): monotonic submit registration token issued atomically
///   with the active pre-[`STARTED`] submitter count increment on [`enter_submit_guard`] entry;
/// - bits `40..52` (`& REG_COUNT_MASK`, `>> REG_SHIFT`): count of [`Host::submit`],
///   [`Host::execute_own`] and [`Host::run_own`] calls currently between [`enter_submit_guard`] entry and post-stamp
///   completion;
/// - bits `52..64` (`& RETIRE_GATE_MASK`, `>> RETIRE_GATE_SHIFT`): re-entrant idle retire-gate
///   depth held across inline `drop(object)` in [`retire`] and [`retire_release`] (re-entrant so
///   completion drops such as `rt::Remake::drop` that recursively call [`retire`] stay lock-free
///   without self-deadlocking while keeping new submitters blocked until the outermost idle drop
///   finishes).
static REGISTERING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const REG_SHIFT: u32 = 40;
const REG_ONE: u64 = 1u64 << REG_SHIFT;
const REG_TOKEN_MASK: u64 = (1u64 << REG_SHIFT) - 1;
const REG_COUNT_MAX: u64 = (1u64 << 12) - 1;
const REG_COUNT_MASK: u64 = REG_COUNT_MAX << REG_SHIFT;
const RETIRE_GATE_SHIFT: u32 = 52;
const RETIRE_GATE_ONE: u64 = 1u64 << RETIRE_GATE_SHIFT;
const RETIRE_GATE_MAX: u64 = (1u64 << 12) - 1;
const RETIRE_GATE_MASK: u64 = RETIRE_GATE_MAX << RETIRE_GATE_SHIFT;
const _: () = {
    assert!((REG_TOKEN_MASK & REG_COUNT_MASK) == 0);
    assert!((REG_TOKEN_MASK & RETIRE_GATE_MASK) == 0);
    assert!((REG_COUNT_MASK & RETIRE_GATE_MASK) == 0);
    assert!((REG_TOKEN_MASK | REG_COUNT_MASK | RETIRE_GATE_MASK) == u64::MAX);
};

#[inline]
const fn reg_count(raw: u64) -> u64 {
    (raw & REG_COUNT_MASK) >> REG_SHIFT
}

#[inline]
const fn retire_gate_count(raw: u64) -> u64 {
    (raw & RETIRE_GATE_MASK) >> RETIRE_GATE_SHIFT
}

#[cfg(test)]
#[inline]
fn registering_count() -> usize {
    reg_count(REGISTERING.load(Ordering::SeqCst)) as usize
}

#[cfg(test)]
#[inline]
fn retire_gate_depth() -> usize {
    retire_gate_count(REGISTERING.load(Ordering::SeqCst)) as usize
}

/// Panic-safe RAII guard holding one unit of [`RETIRE_GATE_ONE`] in [`REGISTERING`]
/// until the inline idle `drop(object)` has finished.
struct IdleRetireGateGuard;

impl Drop for IdleRetireGateGuard {
    fn drop(&mut self) {
        REGISTERING.fetch_sub(RETIRE_GATE_ONE, Ordering::SeqCst);
    }
}

/// Lock-free idle retire gate acquisition.
///
/// Soundness under the `SeqCst` total order:
/// - `compare_exchange` increments `retire_gate_count` only when `reg_count == 0` (and below
///   [`RETIRE_GATE_MAX`]).
/// - Any submitter that exited `reg_count` earlier released [`DisarmRegisteringOnDrop`] strictly
///   after advancing [`STARTED`] in [`ActiveGuard::advance_started`] (or aborted in
///   [`ActiveGuard::drop`] under [`SUBMIT_WINDOW`] without submitting), so its [`STARTED`] update
///   is visible to the post-CAS `STARTED <= FINISHED` check.
/// - While `retire_gate_count > 0`, no new submitter can pass [`enter_submit_guard`]'s gate CAS,
///   so [`STARTED`] cannot advance and no new submission can begin using host resources until
///   [`IdleRetireGateGuard`] drops strictly after `drop(object)` completes.
#[inline]
fn try_enter_idle_retire_gate() -> Option<IdleRetireGateGuard> {
    if STARTED.load(Ordering::SeqCst) > FINISHED.load(Ordering::SeqCst) {
        return None;
    }
    let guard = loop {
        let cur = REGISTERING.load(Ordering::SeqCst);
        if reg_count(cur) != 0 || retire_gate_count(cur) >= RETIRE_GATE_MAX {
            return None;
        }
        #[cfg(test)]
        run_retire_after_zero_reg_hook();
        if REGISTERING
            .compare_exchange(cur, cur + RETIRE_GATE_ONE, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            break IdleRetireGateGuard;
        }
        std::hint::spin_loop();
    };
    if STARTED.load(Ordering::SeqCst) <= FINISHED.load(Ordering::SeqCst) {
        Some(guard)
    } else {
        drop(guard);
        None
    }
}

fn drain_ready_in_place<T>(
    list: &mut Vec<T>,
    keep: &mut Vec<T>,
    done: &mut Vec<T>,
    mut is_ready: impl FnMut(&T) -> bool,
) {
    if list.is_empty() || !list.iter().any(&mut is_ready) {
        return;
    }
    keep.clear();
    for item in list.drain(..) {
        if is_ready(&item) {
            done.push(item);
        } else {
            keep.push(item);
        }
    }
    list.extend(keep.drain(..));
}

struct SubmitWindow {
    active: Vec<u64>,
    retired_contiguous: u64,
    retired_out_of_order: Vec<u64>,
    pending_retired: Vec<(u64, Retired)>,
    pending_release: Vec<ReleaseEntry>,
    keep_retired: Vec<(u64, Retired)>,
    keep_release: Vec<ReleaseEntry>,
}

impl SubmitWindow {
    const fn new() -> Self {
        Self {
            active: Vec::new(),
            retired_contiguous: 0,
            retired_out_of_order: Vec::new(),
            pending_retired: Vec::new(),
            pending_release: Vec::new(),
            keep_retired: Vec::new(),
            keep_release: Vec::new(),
        }
    }

    fn complete_token(&mut self, token: u64) {
        if let Some(pos) = self.active.iter().position(|&t| t == token) {
            self.active.swap_remove(pos);
        }
        if token == self.retired_contiguous + 1 {
            self.retired_contiguous = token;
            while let Some(pos) = self
                .retired_out_of_order
                .iter()
                .position(|&t| t == self.retired_contiguous + 1)
            {
                self.retired_out_of_order.swap_remove(pos);
                self.retired_contiguous += 1;
            }
        } else if token > self.retired_contiguous + 1 {
            self.retired_out_of_order.push(token);
        }
    }

    fn drain_ready(&mut self) -> (Vec<Retired>, Vec<ReleaseEntry>) {
        let settled = self.retired_contiguous;
        let ready_retired = if self.pending_retired.is_empty() {
            Vec::new()
        } else {
            let mut ready = Vec::new();
            drain_ready_in_place(
                &mut self.pending_retired,
                &mut self.keep_retired,
                &mut ready,
                |(need, _)| *need <= settled,
            );
            ready.into_iter().map(|(_, obj)| obj).collect()
        };
        let mut ready_release = Vec::new();
        if !self.pending_release.is_empty() {
            drain_ready_in_place(
                &mut self.pending_release,
                &mut self.keep_release,
                &mut ready_release,
                |entry| entry.at <= settled,
            );
        }
        (ready_retired, ready_release)
    }
}

static SUBMIT_WINDOW: Mutex<SubmitWindow> = Mutex::new(SubmitWindow::new());

struct DisarmRegisteringOnDrop;

impl Drop for DisarmRegisteringOnDrop {
    fn drop(&mut self) {
        REGISTERING.fetch_sub(REG_ONE, Ordering::SeqCst);
    }
}

struct ActiveGuard {
    token: Option<u64>,
}

impl ActiveGuard {
    fn advance_started(mut self) -> u64 {
        let token = self.token.take().expect("active submit guard already consumed");
        let _disarm = DisarmRegisteringOnDrop;
        let (number, ready_retired, ready_release) = {
            let mut win = SUBMIT_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
            let number = STARTED.fetch_add(1, Ordering::SeqCst) + 1;
            win.complete_token(token);
            let (ready_retired, ready_release) = win.drain_ready();
            (number, ready_retired, ready_release)
        };
        stamp_ready_retirements(number, ready_retired, ready_release);
        number
    }
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        let Some(token) = self.token.take() else {
            return;
        };
        let _disarm = DisarmRegisteringOnDrop;
        let (stamp, ready_retired, ready_release) = {
            let mut win = SUBMIT_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
            win.complete_token(token);
            let stamp = STARTED.load(Ordering::SeqCst);
            let (ready_retired, ready_release) = win.drain_ready();
            (stamp, ready_retired, ready_release)
        };
        if ready_retired.is_empty() && ready_release.is_empty() {
            return;
        }
        if stamp <= FINISHED.load(Ordering::SeqCst) {
            drop((ready_retired, ready_release));
        } else {
            stamp_ready_retirements(stamp, ready_retired, ready_release);
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum GuardHookStage {
    BlockedOnRetireGate,
    BeforeLock,
    AfterLock,
    AfterActivePush,
}

#[cfg(test)]
thread_local! {
    static ENTER_SUBMIT_GUARD_HOOK: std::cell::Cell<Option<(GuardHookStage, Box<dyn FnOnce()>)>> =
        const { std::cell::Cell::new(None) };
    static RETIRE_ENTRY_HOOK: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
    static RETIRE_AFTER_ZERO_REG_HOOK: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn run_enter_submit_guard_hook(stage: GuardHookStage) {
    ENTER_SUBMIT_GUARD_HOOK.with(|slot| {
        if let Some((wanted, hook)) = slot.take() {
            if wanted == stage {
                hook();
            } else {
                slot.set(Some((wanted, hook)));
            }
        }
    });
}

#[cfg(test)]
fn run_retire_entry_hook() {
    if let Some(hook) = RETIRE_ENTRY_HOOK.with(|slot| slot.take()) {
        hook();
    }
}

#[cfg(test)]
fn run_retire_after_zero_reg_hook() {
    if let Some(hook) = RETIRE_AFTER_ZERO_REG_HOOK.with(|slot| slot.take()) {
        hook();
    }
}

fn enter_submit_guard() -> ActiveGuard {
    let mut spins = 0u32;
    let token = loop {
        let cur = REGISTERING.load(Ordering::SeqCst);
        if retire_gate_count(cur) != 0 || reg_count(cur) >= REG_COUNT_MAX {
            #[cfg(test)]
            if retire_gate_count(cur) != 0 {
                run_enter_submit_guard_hook(GuardHookStage::BlockedOnRetireGate);
            }
            if spins < 64 {
                spins += 1;
                std::hint::spin_loop();
            } else {
                std::thread::yield_now();
            }
            continue;
        }
        assert!((cur & REG_TOKEN_MASK) < REG_TOKEN_MASK, "REGISTERING token overflow");
        if REGISTERING
            .compare_exchange(cur, cur + REG_ONE + 1, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            break (cur & REG_TOKEN_MASK) + 1;
        }
        std::hint::spin_loop();
    };
    let guard = ActiveGuard { token: Some(token) };
    #[cfg(test)]
    run_enter_submit_guard_hook(GuardHookStage::BeforeLock);
    let mut win = SUBMIT_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(test)]
    run_enter_submit_guard_hook(GuardHookStage::AfterLock);
    win.active.push(token);
    #[cfg(test)]
    run_enter_submit_guard_hook(GuardHookStage::AfterActivePush);
    drop(win);
    guard
}

fn stamp_ready_retirements(
    stamp: u64,
    ready_retired: Vec<Retired>,
    ready_release: Vec<ReleaseEntry>,
) {
    if !ready_retired.is_empty() {
        let drop_now = {
            let mut retired = RETIRED.lock().unwrap_or_else(|e| e.into_inner());
            if stamp <= FINISHED.load(Ordering::SeqCst) {
                ready_retired
            } else {
                let count = ready_retired.len();
                retired.extend(ready_retired.into_iter().map(|obj| (stamp, obj)));
                RETIRED_QUEUED.fetch_add(count, Ordering::SeqCst);
                Vec::new()
            }
        };
        drop(drop_now);
    }
    if !ready_release.is_empty() {
        let drop_now = {
            let mut retired = RETIRED_RELEASE.lock().unwrap_or_else(|e| e.into_inner());
            if stamp <= FINISHED.load(Ordering::SeqCst) {
                ready_release
            } else {
                let count = ready_release.len();
                retired.extend(ready_release.into_iter().map(|mut entry| {
                    entry.at = stamp;
                    entry
                }));
                RETIRED_QUEUED.fetch_add(count, Ordering::SeqCst);
                Vec::new()
            }
        };
        drop(drop_now);
    }
}

/// Host submissions started so far, and the number up to which they have
/// finished: what is noted at the first is read by no list the card may
/// still run once the second has reached it.
pub(crate) fn submissions() -> (u64, u64) {
    (STARTED.load(Ordering::Acquire), FINISHED.load(Ordering::Acquire))
}

/// Of the preparing: title memory copies (nanoseconds, bytes), since the
/// last frame-rate line. Nanoseconds: most copies' refreshes find nothing
/// written and take well under a microsecond, so a sum of whole
/// microseconds read 0.0 ms on every line.
pub(crate) static PREPARING: [std::sync::atomic::AtomicU64; 2] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];

/// Adds a wide flush's wall time to `counter`. A wide flush's jobs do not
/// write this counter at all (their own nanoseconds go nowhere; only the
/// flush's wall time counts), so an overlapping flush's increments and a
/// frame-line swap to 0 in between are left alone: the flush adds
/// exactly `wall`, once.
pub(crate) fn count_wide_wall(counter: &std::sync::atomic::AtomicU64, wall: u64) {
    counter.fetch_add(wall, Ordering::Relaxed);
}

/// Host buffers made since the start, as (count, bytes): in the upload heap
/// (staging, list scratch), shared with the processor (host copies of title
/// memory) and the graphics card's own (indirect arguments, twins' copies).
/// For the memory line: against what is alive, they show what was let go.
pub(crate) static MADE: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];

/// What of that is alive now, for the memory line (`MADE` counts what was
/// ever made: 42,607 upload buffers, 77.9 GB, in five minutes of one run,
/// and nothing said how many were alive): host lists; the lists' scratch
/// chunks and their bytes; of those, the chunks no list holds (kept for the
/// next list, [`Spare`]) and their bytes; chunks taken from those kept
/// instead of made, since the start; and the lists' other upload buffers
/// (texture data copied from buffers, scratch too big for a chunk) and
/// their bytes.
pub(crate) static ALIVE: [std::sync::atomic::AtomicU64; 8] = [const { std::sync::atomic::AtomicU64::new(0) }; 8];

/// About host lists, for the memory line: lists made by the host since the
/// start; preludes made (a list's second list, for its prelude or its list
/// behind, made when it first needs one, [`HostList::prelude`]); and, in
/// diagnostics builds, the bytes the process's private memory grew by while
/// lists were being made
/// (what a list costs: host objects with the driver's command memory; 631
/// lists were alive in one run, each with a prelude it may never use).
/// Then the lists alive that were never reset since they were made: the
/// host sides of title lists the title made and has not used (a host list
/// cost 0.68 MB of private memory in one run: 431 MB for the 632 the title
/// makes at its start).
pub(crate) static LISTS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// The process's private bytes: its committed private memory
/// (`PagefileUsage` of the short form of the counters), one counter read
/// with no walk of the working set. Around the making of lists, and the
/// performance panel's Commit row, made on the frame's path: there
/// [`private_resident`] cost a walk of every page of the working set (the
/// system counts `PrivateWorkingSetSize` so), several ms at 30 GB and more,
/// a late present then an early one each time the panel was made (every
/// 250 ms).
pub(crate) fn private_bytes() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    c.PagefileUsage as u64
}

/// Snapshot of installed and available physical RAM on the host (bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PhysicalMemory {
    pub(crate) total_bytes: u64,
    pub(crate) available_bytes: u64,
}

/// Installed and available physical RAM on the host in bytes, from
/// `GlobalMemoryStatusEx`, or `None` if unavailable or zero total.
pub(crate) fn physical_memory() -> Option<PhysicalMemory> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: `MEMORYSTATUSEX` is plain Win32 data where zeroed bytes are valid.
    let mut mem: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    mem.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `dwLength` is initialized to the struct's exact size.
    if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0 && mem.ullTotalPhys > 0 {
        Some(PhysicalMemory {
            total_bytes: mem.ullTotalPhys,
            available_bytes: mem.ullAvailPhys,
        })
    } else {
        None
    }
}

/// The system's commit charge and its limit, in bytes
/// (`palmline_core::commit::system_commit`: the commit of every process
/// together, and what the physical memory and the page files can back).
/// `None` when the system does not answer. Said beside [`private_bytes`]
/// in the memory line, so the system's commit can be told from the
/// process's own.
///
/// Not `K32GetPerformanceInfo`: it gives the same two but also counts every
/// process, thread and handle, about 4 ms a call with 380 processes, and
/// pipeline creations read this under the commit guard's lock.
/// `GlobalMemoryStatusEx` gives them (outside a job that caps commit) in
/// about a microsecond.
pub(crate) fn system_commit() -> Option<(u64, u64)> {
    palmline_core::commit::system_commit().map(|c| (c.used, c.limit))
}

/// The memory line's commit fields, appended after its other fields (tools
/// read the line by its fields, so the earlier ones keep their words): the
/// process's commit (its private bytes), then the system's commit and
/// limit when the system said them.
pub(crate) fn commit_fields(process: u64, system: Option<(u64, u64)>) -> String {
    match system {
        Some((used, limit)) => {
            format!("; process commit {} MB; system commit {} of {} MB", process >> 20, used >> 20, limit >> 20)
        }
        None => format!("; process commit {} MB; system commit unknown", process >> 20),
    }
}

/// The process's private memory that is in the PC's physical memory (the
/// memory lines of the log; a walk of the working set, so off the frame's
/// path: [`private_bytes`]). The private bytes are not that on
/// Windows: they count every page committed, touched or not, and whatever
/// else the system charges to the process's commit. Windows reports the
/// private working set in the longer form of the counters
/// (`PROCESS_MEMORY_COUNTERS_EX2`, Windows 10 22H2 on); a system that
/// fills only the short form leaves the field 0, or refuses the longer
/// one, and the private bytes stand in: an older Windows, and Wine, whose
/// private bytes are the anonymous memory resident or swapped out, so the
/// same thing already.
pub(crate) fn private_resident() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    /// `PROCESS_MEMORY_COUNTERS_EX2`: `cb`, the page faults, six sizes
    /// (the working set's and the quotas'), `PagefileUsage`, its peak and
    /// `PrivateUsage`, `PrivateWorkingSetSize`, `SharedCommitUsage`.
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        cb: u32,
        _page_faults: u32,
        _before: [usize; 6],
        pagefile: usize,
        _between: [usize; 2],
        private_working_set: usize,
        _shared_commit: u64,
    }
    let mut c = Counters { cb: size_of::<Counters>() as u32, ..Default::default() };
    // SAFETY: our own process; the structure begins as the short form does
    // and `cb` says its whole size, which is what the call may fill.
    let filled = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut c).cast(), c.cb) } != 0;
    if filled && c.private_working_set != 0 {
        return c.private_working_set as u64;
    }
    // The short form, which every system fills.
    c = Counters { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: as above; the short form is the structure's beginning, up
    // to the peak of `PagefileUsage`.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut c).cast(), c.cb) };
    c.pagefile as u64
}

/// The host GPU, created on first use; `None` only in the test binary when
/// no usable device exists (a run stops with code 78: `device::stop_without_device`).
static HOST: OnceLock<Option<Host>> = OnceLock::new();

pub(crate) fn initialized<T>(cell: &OnceLock<Option<T>>) -> Option<&T> {
    cell.get().and_then(Option::as_ref)
}

/// The host, if another caller has already created it. Telemetry must not
/// initialize D3D12 just to read optional adapter counters.
pub(crate) fn host_if_initialized() -> Option<&'static Host> {
    initialized(&HOST)
}

pub(crate) fn host_cell() -> &'static OnceLock<Option<Host>> {
    &HOST
}

// Dedicated uploads are normally retired against a started submission. Early
// copies have none yet, so hold both endpoints through the copy fence instead.
type EarlyBuffers = (u64, Vec<ID3D12Resource>);
static EARLY_BUFFERS: Mutex<Vec<EarlyBuffers>> = Mutex::new(Vec::new());

pub(crate) fn release_early(host: &Host) {
    // A later append can safely wait for the next sweep if this snapshot
    // misses it. A removed device's fence lets nothing go.
    let completed = crate::completion::fence_progress(&host.copy_fence);
    let mut held = EARLY_BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
    let ready = held.partition_point(|(at, _)| *at <= completed);
    let expired: Vec<_> = held.drain(..ready).collect();
    drop(held);
    drop(expired);
}

// Only registration and the periodic report touch the shared list.
#[derive(Default)]
struct EarlySkips {
    busy: std::sync::atomic::AtomicU64,
    live: std::sync::atomic::AtomicU64,
}

static EARLY_SKIPS: Mutex<Vec<std::sync::Arc<EarlySkips>>> = Mutex::new(Vec::new());

thread_local! {
    static EARLY_FEED_SKIPS: std::sync::Arc<EarlySkips> = {
        let counts = std::sync::Arc::new(EarlySkips::default());
        EARLY_SKIPS.lock().unwrap_or_else(|e| e.into_inner()).push(counts.clone());
        counts
    };
}

pub(crate) fn take_early_skips() -> [u64; 2] {
    let mut total = [0; 2];
    EARLY_SKIPS.lock().unwrap_or_else(|e| e.into_inner()).retain(|counts| {
        let active = std::sync::Arc::strong_count(counts) > 1;
        total[0] += counts.busy.swap(0, Ordering::Relaxed);
        total[1] += counts.live.swap(0, Ordering::Relaxed);
        active
    });
    total
}

pub(crate) fn heap_early() {
    if let Some(host) = host_if_initialized() {
        host.try_feed_early(crate::heapfeed::take_for_send);
    }
}

impl Host {
    fn try_feed_early(
        &self,
        take: impl FnOnce(u64) -> Option<(Vec<crate::heapfeed::Queued>, ID3D12Resource)>,
    ) {
        // Most attempts end here, with a submission of the title's running:
        // asked without the lock first, which submissions want. A submitter
        // that has registered but not advanced STARTED yet (frame
        // generation's synchronous send) can still read title memory too.
        if started() > finished() || reg_count(REGISTERING.load(Ordering::SeqCst)) != 0 {
            EARLY_FEED_SKIPS.with(|c| c.live.fetch_add(1, Ordering::Relaxed));
            return;
        }
        let Ok(_lock) = self.submitted.try_lock() else {
            EARLY_FEED_SKIPS.with(|c| c.busy.fetch_add(1, Ordering::Relaxed));
            return;
        };
        // The copy queue waiting for graphics here can form a cycle. Leave
        // writes staged until normal submission if any older reader is live,
        // asked again under the lock: a synchronous submitter may have
        // registered since the first check.
        let prior = started();
        if prior > finished() || reg_count(REGISTERING.load(Ordering::SeqCst)) != 0 {
            EARLY_FEED_SKIPS.with(|c| c.live.fetch_add(1, Ordering::Relaxed));
            return;
        }
        let number = prior + 1;
        let Some((queued, buffer)) = take(number) else { return };
        let copies: Vec<_> = queued.iter().map(|q| CopyRef {
            class: CopyClass::Heap,
            to: &buffer,
            from: &q.buffer,
            offset: q.offset,
            at: q.at,
            len: q.len,
        }).collect();
        self.copy_send_refs(number, &copies);
        self.signal_copies();
        let value = self.copy_sent.load(Ordering::Acquire);
        let mut held = vec![buffer];
        held.extend(queued.into_iter().filter(|q| q.arena.is_none()).map(|q| q.buffer));
        EARLY_BUFFERS.lock().unwrap_or_else(|e| e.into_inner()).push((value, held));
        drop(_lock);
        release_early(self);
    }
}

#[cfg(test)]
fn check_feed_debug_layer(h: &Host) {
    if !d3d12_debug_on() {
        return;
    }
    let queue = h.messages.as_ref().expect("D3D12 Debug Layer unavailable");
    // SAFETY: the adapter and queue are live. Each message is read into
    // aligned storage sized by the queue, while the storage remains live.
    unsafe {
        let desc = h.adapter.as_ref().unwrap().GetDesc1().unwrap();
        let name = String::from_utf16_lossy(&desc.Description);
        assert_eq!(queue.GetNumMessagesDiscardedByMessageCountLimit(), 0);
        let count = queue.GetNumStoredMessages();
        for i in 0..count {
            let mut size = 0;
            queue.GetMessage(i, None, &mut size).unwrap();
            let mut buffer = vec![0u64; size.div_ceil(8)];
            let msg = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
            queue.GetMessage(i, Some(msg), &mut size).unwrap();
            let msg = &*msg;
            if msg.Severity.0 <= D3D12_MESSAGE_SEVERITY_WARNING.0 {
                let text = std::slice::from_raw_parts(msg.pDescription, msg.DescriptionByteLength);
                panic!("D3D12 {:?}: {}", msg.ID, String::from_utf8_lossy(text));
            }
        }
        eprintln!("{}: D3D12 Debug Layer, {count} messages, 0 warnings/errors", name.trim_end_matches('\0'));
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a D3D12 adapter and a fresh process for the global fed heap"]
fn written_triggers_early_feed_at_512_kib() {
    alone_in_process::alone(
        module_path!(),
        "written_triggers_early_feed_at_512_kib",
        &[],
        written_triggers_early_feed_at_512_kib_body,
    );
}

#[cfg(test)]
fn written_triggers_early_feed_at_512_kib_body() {
    use crate::heapfeed::{self, Event};
    let Some(h) = host() else {
        eprintln!("skipped: no host GPU here");
        return;
    };
    // The global fed heap retains the address for the rest of the process.
    let bytes = vec![0x5a; 512 << 10].leak();
    let start = bytes.as_ptr() as usize;
    heapfeed::hooked();
    assert!(heapfeed::fill(&crate::shadow::Shadow::test_fed(bytes)));
    // Discard the initial fill so only written() contributes to the trigger.
    drop(heapfeed::take_for_send(1).unwrap());
    let before = h.copy_sent.load(Ordering::Acquire);
    for round in 0..2 {
        // Stay above the wide-mode small-write cap so this isolates the 512 KiB trigger.
        let final_write = 64 << 10;
        let split = bytes.len() - final_write;
        heapfeed::written(start, split, Event::WriteBack);
        assert_eq!(heapfeed::queued_bytes(), split as u64);
        assert_eq!(h.copy_sent.load(Ordering::Acquire), before + round);
        heapfeed::written(start + split, final_write, Event::WriteBack);
        assert_eq!(heapfeed::queued_bytes(), 0);
        assert!(heapfeed::take_for_send(1).is_none());
        assert_eq!(h.copy_sent.load(Ordering::Acquire), before + round + 1);
    }
    let sent = h.copy_sent.load(Ordering::Acquire);
    assert_eq!(sent, before + 2);
    let start = std::time::Instant::now();
    // SAFETY: the host owns the copy fence throughout the wait.
    while unsafe { h.copy_fence.GetCompletedValue() } < sent {
        assert!(start.elapsed().as_secs() < 10);
        std::thread::yield_now();
    }
    release_early(h);
    check_feed_debug_layer(h);
}

#[cfg(test)]
#[test]
#[ignore = "requires a D3D12 adapter, run in isolation"]
fn early_feed_versions_survive_a_delayed_graphics_read() {
    alone_in_process::alone(
        module_path!(),
        "early_feed_versions_survive_a_delayed_graphics_read",
        &[],
        early_feed_versions_survive_a_delayed_graphics_read_body,
    );
}

#[cfg(test)]
fn early_feed_versions_survive_a_delayed_graphics_read_body() {
    let Some(h) = host() else {
        eprintln!("skipped: no host GPU here");
        return;
    };
    let queue = crate::queues::GRAPHICS;
    let size = crate::heapfeed::EARLY_BYTES;
    let dst = h.uav_buffer(Pool::FedHeap, size).unwrap();
    let gate: ID3D12Fence = unsafe { h.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap() };
    let done: ID3D12Fence = unsafe { h.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap() };
    let send = |byte: u8| {
        let (src, ptr) = h.upload_buffer(Pool::FedHeap, size).unwrap();
        // SAFETY: this new upload is mapped for the entire requested size.
        unsafe { ptr.write_bytes(byte, size as usize) };
        crate::heapfeed::try_early(size, || {
            h.try_feed_early(|_| Some((vec![crate::heapfeed::test_upload(src, size)], dst.clone())));
        });
    };
    crate::heapfeed::try_early(size - 1, || panic!("below threshold"));
    {
        let _busy = h.submitted.lock().unwrap();
        h.try_feed_early(|_| panic!("must not drain while locked"));
    }
    assert_eq!(take_early_skips(), [1, 0]);
    let mut reads = Vec::new();
    for version in 1..=2 {
        let prev = h.copy_sent.load(Ordering::Acquire);
        send(version as u8 * 0x11);
        assert!(h.copy_sent.load(Ordering::Acquire) > prev);
        let submitted = h.submitted.lock().unwrap();
        let read = h.read_back_buffer(Pool::FedHeap, size).unwrap();
        let (lease, list) = h.small_list().unwrap();
        // SAFETY: the gate delays execution, and all resources and command
        // allocators remain alive through the graphics completion signal.
        unsafe {
            list.CopyBufferRegion(&read, 0, &dst, 0, size);
            list.Close().unwrap();
            h.behind_copies(queue);
            h.with_queue(queue, |q| {
                q.Wait(&gate, version).unwrap();
                q.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
                q.Signal(&done, version).unwrap();
            });
            let stamp = STARTED.fetch_add(1, Ordering::SeqCst) + 1;
            drop(submitted);
            h.try_feed_early(|_| panic!("overwrote a live consumer"));
            assert!(done.GetCompletedValue() < version);
            gate.Signal(version).unwrap();
            let start = std::time::Instant::now();
            while done.GetCompletedValue() < version {
                assert!(start.elapsed().as_secs() < 10);
                std::thread::yield_now();
            }
            FINISHED.store(stamp, Ordering::SeqCst);
        }
        reads.push((read, lease, list));
    }
    for (i, (read, _, _)) in reads.iter().enumerate() {
        let mut ptr = std::ptr::null_mut();
        // SAFETY: both GPU writes have retired, and the mapping spans size.
        unsafe {
            read.Map(0, None, Some(&mut ptr)).unwrap();
            let data = std::slice::from_raw_parts(ptr.cast::<u8>(), size as usize);
            assert!(data.iter().all(|&b| b == (i as u8 + 1) * 0x11));
            read.Unmap(0, None);
        }
    }
    assert_eq!(take_early_skips(), [0, 2]);
    release_early(h);
    check_feed_debug_layer(h);
}

#[cfg(test)]
#[test]
fn early_feed_skips_without_host() {
    alone_in_process::alone(module_path!(), "early_feed_skips_without_host", &[], || {
        assert!(HOST.set(None).is_ok());
        written_triggers_early_feed_at_512_kib_body();
        early_feed_versions_survive_a_delayed_graphics_read_body();
    });
}

pub(crate) fn host() -> Option<&'static Host> {
    HOST.get_or_init(|| match create() {
        Ok(host) => {
            failure::remove_device_for_test();
            // Shader capabilities first: a card refused for them is not
            // told that `PALMLINE_ALLOW_NO_RT` bypasses the ray-tracing check.
            let verdict =
                require_shader_caps(&host.device).and_then(|()| require_ray_queries(&host.device));
            match verdict {
                Ok(()) => match note_native_16bit(&host) {
                    Ok(()) => Some(host),
                    Err(text) => {
                        write_fatal(&text);
                        if !cfg!(test) {
                            std::process::exit(EXIT_UNSUPPORTED_GPU);
                        }
                        None
                    }
                },
                Err(refusal) => {
                    refuse_unsupported_gpu(&refusal);
                    None
                }
            }
        }
        Err(e) => {
            // (a run stops there; only the test binary goes on with None)
            device::stop_without_device(&e);
            None
        }
    })
    .as_ref()
}

#[cfg(test)]
mod twin_copy_indices_tests {
    use crate::barriers::WHOLE;
    use crate::host::plane::{is_all_subresources, twin_copy_indices};

    /// What the copy named before the range was clamped, for a range whose
    /// sums do not overflow.
    fn unclamped(sub: [u32; 6], mips: u32, slices: u32) -> Vec<u32> {
        let mut indices = Vec::new();
        for slice in sub[2]..(sub[2] + sub[3]).min(slices) {
            for mip in sub[0]..(sub[0] + sub[1]).min(mips) {
                indices.push(mip + slice * mips);
            }
        }
        indices
    }

    #[test]
    fn a_range_inside_the_shape_names_what_it_named_before() {
        for sub in [[0, 1, 0, 1, 0, 1], [1, 2, 0, 3, 0, 1], [0, 4, 2, 1, 0, 1], [2, 5, 1, 9, 0, 1]] {
            assert_eq!(twin_copy_indices(sub, 4, 3), unclamped(sub, 4, 3), "{sub:?}");
        }
        assert_eq!(twin_copy_indices([1, 2, 1, 2, 0, 1], 4, 3), [5, 6, 9, 10]);
    }

    #[test]
    fn all_that_remain_after_a_first_mip_or_slice_is_clamped_to_the_shape() {
        assert_eq!(twin_copy_indices([1, u32::MAX, 0, 1, 0, 1], 4, 3), [1, 2, 3]);
        assert_eq!(twin_copy_indices([0, 1, 1, u32::MAX, 0, 1], 4, 3), [4, 8]);
        assert_eq!(twin_copy_indices([3, u32::MAX, 2, u32::MAX, 0, 1], 4, 3), [11]);
    }

    #[test]
    fn an_index_names_itself_inside_the_shape_and_none_outside_it() {
        assert_eq!(twin_copy_indices([11, 0, 0, 0, 0, 0], 4, 3), [11]);
        assert!(twin_copy_indices([12, 0, 0, 0, 0, 0], 4, 3).is_empty());
        assert_eq!(twin_copy_indices([u32::MAX, 0, 0, 0, 0, 0], 2, 2), [0, 1, 2, 3]);
    }

    #[test]
    fn a_range_starting_past_the_shape_or_of_no_slices_names_none() {
        assert!(twin_copy_indices([4, 1, 0, 1, 0, 1], 4, 3).is_empty());
        assert!(twin_copy_indices([0, 1, 3, 1, 0, 1], 4, 3).is_empty());
        assert!(twin_copy_indices([0, 1, 0, 0, 0, 1], 4, 3).is_empty());
        assert!(twin_copy_indices([0, 1, 0, 1, 0, 1], u32::MAX, u32::MAX).is_empty());
    }

    #[test]
    fn all_subresources_ignores_trailing_array_and_plane_fields() {
        assert!(is_all_subresources(WHOLE));
        assert!(is_all_subresources([u32::MAX, 0, 3, 1, 0, 1]));
        assert!(is_all_subresources([u32::MAX, 0, u32::MAX, u32::MAX, 1, 1]));
        assert_eq!(twin_copy_indices([u32::MAX, 0, 3, 1, 0, 1], 2, 2), [0, 1, 2, 3]);
    }

    #[test]
    fn explicit_single_subresource_and_plane_ranges_are_not_all_subresources() {
        for sub in [
            [0, 0, 0, 0, 0, 0],
            [1, 0, 0, 0, 0, 0],
            [1, 0, 3, 1, 0, 1],
            [1, 0, 0, 0, 1, 1],
            [0, 1, 0, 1, 0, 1],
            [0, 1, 0, 1, 1, 1],
            [0, 1, 0, 1, 0, 2],
            [0, u32::MAX, 0, u32::MAX, 0, 1],
            [0, u32::MAX, 0, u32::MAX, 1, 1],
            [0, u32::MAX, 0, u32::MAX, 0, 2],
        ] {
            assert!(!is_all_subresources(sub), "{sub:?}");
        }
    }

    #[test]
    fn invalid_or_out_of_bounds_ranges_are_not_all_subresources() {
        for sub in [
            [u32::MAX, 1, 0, 1, 0, 1],
            [u32::MAX, u32::MAX, 0, 1, 0, 1],
            [u32::MAX - 1, 0, 0, 0, 0, 0],
            [4, 1, 0, 1, 0, 1],
            [0, 1, 3, 1, 0, 0],
        ] {
            assert!(!is_all_subresources(sub), "{sub:?}");
        }
        assert!(twin_copy_indices([u32::MAX, 1, 0, 1, 0, 1], 4, 3).is_empty());
        assert!(twin_copy_indices([u32::MAX - 1, 0, 0, 0, 0, 0], 4, 3).is_empty());
    }
}

/// Whether device-removed data is on (`PALMLINE_D3D12_DRED`, in every
/// build): the runtime keeps each list's commands by kind and how far the
/// card came in it, and names what a faulting address lies in. A diagnostics
/// build notes every command for it ([`HostList::note_op`]); a build
/// without, the program of each of the title's draws and dispatches
/// ([`HostList::note_program`]), so the report of either names the programs
/// the card stood in. `PALMLINE_D3D12_DRED=hw` is the lighter mode
/// ([`dred_hw`]), not this one.
///
/// Safe Mode's value ([`DRED_SAFE_MODE`]) asks for it on any card but an
/// Intel one ([`safe_mode_dred_on`]); the card is the one the host device is
/// made on ([`adapter::chosen`]), asked here if it was not yet.
pub(crate) fn dred_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if is_safe_mode_dred(std::env::var("PALMLINE_D3D12_DRED").ok().as_deref()) {
            let vendor = adapter::chosen().map(|c| c.card().vendor);
            let on = safe_mode_dred_on(vendor);
            if !on {
                tracing::info!(
                    "device-removed data: off on this Intel card although Safe Mode asks for it (its breadcrumbs made \
                     the host lists' closes fail far more often on Arc cards); PALMLINE_D3D12_DRED=1 turns it on"
                );
            }
            return on;
        }
        !dred_hw() && palmline_core::switch::on("PALMLINE_D3D12_DRED")
    })
}

/// The value Safe Mode gives `PALMLINE_D3D12_DRED` where none is set
/// (`apps/palmline` `safe_mode`): breadcrumbs and page faults as `1` does,
/// except on an Intel card. Testers' Arc cards failed to close a host list
/// (`0x8007000E`) in 11 of 17 runs with breadcrumbs and in 3 of 29 without,
/// and the Safe Mode start after such a failure failed again; there Safe Mode
/// leaves them off. `1` still turns them on there.
pub(crate) const DRED_SAFE_MODE: &str = "safe";

/// Whether `PALMLINE_D3D12_DRED`'s `value` is Safe Mode's ([`DRED_SAFE_MODE`]).
fn is_safe_mode_dred(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim().eq_ignore_ascii_case(DRED_SAFE_MODE))
}

/// Safe Mode's breadcrumbs on the card of `vendor` (`None`: no card could be
/// chosen): on, except on an Intel card.
fn safe_mode_dred_on(vendor: Option<u32>) -> bool {
    vendor != Some(INTEL)
}

#[cfg(test)]
#[test]
fn safe_mode_dred_is_off_on_intel_cards_only() {
    for value in ["safe", "SAFE", " safe "] {
        assert!(is_safe_mode_dred(Some(value)), "{value:?}");
    }
    for value in [None, Some("1"), Some("on"), Some("hw"), Some("0"), Some("")] {
        assert!(!is_safe_mode_dred(value), "{value:?}");
    }
    assert!(!safe_mode_dred_on(Some(0x8086)));
    for vendor in [Some(0x10de), Some(0x1002), Some(0x1414), None] {
        assert!(safe_mode_dred_on(vendor), "{vendor:?}");
    }
}

/// `PALMLINE_D3D12_DRED=hw`: the runtime's page-fault data alone (the
/// faulting address and the named allocations it lies in), without
/// breadcrumbs, the lists' notes or their stamps ([`dred_on`] stays off).
/// The full mode changes the timing of every list it records; a removal
/// that comes after minutes of steady play may need its address without
/// that change.
pub(crate) fn dred_hw() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("PALMLINE_D3D12_DRED").is_ok_and(|v| v.trim().eq_ignore_ascii_case("hw")))
}

/// Either mode of device-removed data ([`dred_on`], [`dred_hw`]).
pub(crate) fn dred_any() -> bool {
    dred_on() || dred_hw()
}

/// Indirect mesh dispatches since the last frame line: the largest group
/// count a record asked for, and the groups asked in all (from the lists'
/// budget buffers, a run late).
static MESH_GROUPS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// The indirect budget the lists spent since the last frame line (a run
/// late, as [`MESH_GROUPS`]): the most one list's run spent, and the runs
/// that spent all of it (their later records ran empty).
static BUDGET_SPENT: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// What the clamp noted about the records it bounded (budget words 5 and
/// 6, taken as [`MESH_GROUPS`] is): those whose counts it changed, and
/// all.
static CLAMP_NOTES: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// `PALMLINE_GPU_TIMING`: whether the timing run is on. In every build a
/// queue's submissions then wait for the card one by one ([`late`] is off).
/// In a diagnostics build each list of a submission also runs and is timed
/// on its own, slow ones logged with their commands (the commands are noted
/// with `PALMLINE_D3D12_DRED` on). Read once per run.
fn timing_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| palmline_core::switch::on("PALMLINE_GPU_TIMING"))
}

/// [`timing_on`] for the other modules.
#[cfg(feature = "diagnostics")]
pub(crate) fn timing_run() -> bool {
    timing_on()
}

/// The heap a host resource was made in, as the device says
/// (diagnostics): its type, and for a custom heap its memory pool (L0 the
/// PC's memory, L1 the card's) and CPU page property.
#[cfg(feature = "diagnostics")]
pub(crate) fn heap_kind(resource: &ID3D12Resource) -> String {
    let mut heap = D3D12_HEAP_PROPERTIES::default();
    // SAFETY: a plain query of a live resource.
    if unsafe { resource.GetHeapProperties(Some(&mut heap), None) }.is_err() {
        return "heap unknown (reserved?)".into();
    }
    match heap.Type.0 {
        1 => "default".into(),
        2 => "upload (PC memory)".into(),
        3 => "readback (PC memory)".into(),
        5 => "gpu-upload (card memory)".into(),
        4 => format!(
            "custom {} cpu-page {}",
            match heap.MemoryPoolPreference.0 {
                1 => "L0 (PC memory)",
                2 => "L1 (card memory)",
                _ => "pool unknown",
            },
            match heap.CPUPageProperty.0 {
                1 => "not-available",
                2 => "write-combine",
                3 => "write-back",
                _ => "unknown",
            }
        ),
        t => format!("type {t}"),
    }
}

/// Whether host objects are named: with device-removed data on, whose
/// report names the allocations a page fault hit; with NVIDIA's Aftermath
/// on (`crate::aftermath`, a build with the `aftermath` feature), whose dump names the resource a faulting
/// address lay in, alive or destroyed; or with `PALMLINE_NAME_OBJECTS` on
/// (in every build), for a report taken outside the program: the same dump
/// through Nsight's crash-dump monitor (under vkd3d-proton the names reach
/// the driver only with `debug_utils` in `VKD3D_CONFIG`).
/// `crate::aftermath::wanted`, in a build with the `aftermath` feature.
fn aftermath_wanted() -> bool {
    #[cfg(feature = "aftermath")]
    return crate::aftermath::wanted();
    #[cfg(not(feature = "aftermath"))]
    false
}

pub(crate) fn names_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        // Read `PALMLINE_NAME_OBJECTS` first: behind `||` it was never read
        // (and never warned on an unknown word) when `dred_any` or Aftermath
        // already named objects.
        let named = palmline_core::switch::on("PALMLINE_NAME_OBJECTS");
        dred_any() || aftermath_wanted() || named
    })
}

/// Names a host object for such a report ([`names_on`]).
pub(crate) fn name(object: &impl Interface, text: impl FnOnce() -> String) {
    if names_on()
        && let Ok(object) = object.cast::<ID3D12Object>()
    {
        // SAFETY: a plain call on a live object.
        let _ = unsafe { object.SetName(&windows::core::HSTRING::from(text())) };
    }
}

impl Host {
    /// A new list, open for recording on one of this thread's allocators.
    #[track_caller]
    pub(crate) fn new_list(&self) -> windows::core::Result<HostList> {
        self.counted_list(true)
    }

    /// A new list, closed and on no allocator, as one given back is
    /// ([`HostList::release`]): [`HostList::reset`] opens it.
    #[track_caller]
    pub(crate) fn new_closed_list(&self) -> windows::core::Result<HostList> {
        self.counted_list(false)
    }

    /// Moves the debug layer's messages into our log; returns the first
    /// error among them.
    pub(crate) fn log_messages(&self) -> Option<String> {
        let Some(queue) = &self.messages else {
            return None;
        };
        let mut first_error = None;
        // SAFETY: each message is read into a buffer of the size the queue
        // reports, then the queue is emptied.
        unsafe {
            for i in 0..queue.GetNumStoredMessages() {
                let mut size = 0;
                if queue.GetMessage(i, None, &mut size).is_err() || size == 0 {
                    continue;
                }
                let mut buffer = vec![0u64; size.div_ceil(8)];
                let message = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
                if queue.GetMessage(i, Some(message), &mut size).is_ok() {
                    let m = &*message;
                    let text = std::slice::from_raw_parts(m.pDescription, m.DescriptionByteLength);
                    let text = String::from_utf8_lossy(text);
                    let text = text.trim_end_matches('\0');
                    tracing::warn!(id = m.ID.0, severity = m.Severity.0, "D3D12 debug layer: {text}");
                    if m.Severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0 && first_error.is_none() {
                        first_error = Some(text.to_owned());
                    }
                }
            }
            queue.ClearStoredMessages();
        }
        first_error
    }

    /// This thread's own view heaps ([`TargetViews`]): the start of each,
    /// render target and depth.
    fn target_views(&self) -> (D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_CPU_DESCRIPTOR_HANDLE) {
        TARGET_VIEWS.with(|views| {
            let views = views.get_or_init(|| {
                let heap = |kind, count| {
                    // SAFETY: a plain creation on our device.
                    unsafe {
                        self.device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&D3D12_DESCRIPTOR_HEAP_DESC {
                            Type: kind,
                            NumDescriptors: count,
                            ..Default::default()
                        })
                    }
                    .unwrap_or_else(|e| fail(format_args!("no heap for a thread's target views ({e})")))
                };
                TargetViews {
                    rtvs: heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, TARGET_SLOTS),
                    dsvs: heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 1),
                }
            });
            // SAFETY: plain queries of live heaps.
            unsafe { (views.rtvs.GetCPUDescriptorHandleForHeapStart(), views.dsvs.GetCPUDescriptorHandleForHeapStart()) }
        })
    }

    /// A host render target view of `resource` (a texture of the layer's
    /// own: a back buffer) in this thread's render target slot `slot` (below
    /// [`TARGET_SLOTS`]), valid until it is recorded or this thread makes
    /// another view at that slot ([`TargetViews`]). Not checked: the title's
    /// targets go through [`Host::target_view`].
    pub(crate) fn rtv(
        &self,
        slot: u32,
        resource: Option<&ID3D12Resource>,
        desc: Option<&D3D12_RENDER_TARGET_VIEW_DESC>,
    ) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        debug_assert!(slot < TARGET_SLOTS, "render target slot {slot}");
        // (A list binds no more targets than there are slots.)
        let slot = slot % TARGET_SLOTS;
        // SAFETY: a slot of this thread's heap and a live resource.
        unsafe {
            let mut handle = self.target_views().0;
            handle.ptr += (slot * self.rtv_size) as usize;
            self.device
                .CreateRenderTargetView(resource, desc.map(|d| d as *const _), handle);
            handle
        }
    }

    /// A host render target view of a title texture's host copy `resource`
    /// (none: a target without one) in this thread's render target slot
    /// `slot`, as [`Host::rtv`], and whether it is a view of it. A view the
    /// host would refuse (`target_views::rtv_desc`: no target flag, a
    /// format it cannot render or cast to, a dimension or a mip, slice or
    /// plane the texture does not have) is a typed null view instead, which
    /// keeps the slot: made, the host removed the device (0x887A0007).
    /// `casts`: the formats outside its family the host copy was made
    /// castable to.
    pub(crate) fn target_view(
        &self,
        slot: u32,
        resource: Option<&ID3D12Resource>,
        desc: Option<&D3D12_RENDER_TARGET_VIEW_DESC>,
        casts: &[u32],
    ) -> (D3D12_CPU_DESCRIPTOR_HANDLE, bool) {
        debug_assert!(slot < TARGET_SLOTS, "render target slot {slot}");
        let slot = slot % TARGET_SLOTS;
        // SAFETY: a live resource.
        let res = resource.map(|texture| unsafe { texture.GetDesc() });
        let live = match (resource, &res) {
            (Some(texture), Some(r)) => match target_views::rtv_desc(r, desc, casts, target_views::renders) {
                Ok(valid) => Some((texture, valid)),
                Err(why) => {
                    let (format, dimension) = desc.map_or((0, 0), |d| (d.Format.0, d.ViewDimension.0));
                    target_views::say(false, why, r, format, dimension);
                    None
                }
            },
            _ => None,
        };
        // SAFETY: a slot of this thread's heap and a live resource with a
        // description it takes, or a typed null view.
        unsafe {
            let mut handle = self.target_views().0;
            handle.ptr += (slot * self.rtv_size) as usize;
            match &live {
                Some((texture, valid)) => {
                    self.device.CreateRenderTargetView(*texture, valid.as_ref().map(std::ptr::from_ref), handle)
                }
                None => {
                    let null = target_views::null_rtv_desc(res.map(|r| r.Format), desc, target_views::renders);
                    self.device.CreateRenderTargetView(None::<&ID3D12Resource>, Some(&null), handle)
                }
            }
            (handle, live.is_some())
        }
    }

    /// A host depth view of `resource` in this thread's depth slot, valid
    /// until it is recorded or this thread makes another depth view
    /// ([`TargetViews`]); `None` (each kind said once) for a view the host
    /// would refuse (`target_views::dsv_desc`), which removed the device
    /// (0x887A0007): no depth view is bound then. `casts` as
    /// [`Host::target_view`]'s.
    pub(crate) fn dsv(
        &self,
        resource: &ID3D12Resource,
        desc: Option<&D3D12_DEPTH_STENCIL_VIEW_DESC>,
        casts: &[u32],
    ) -> Option<D3D12_CPU_DESCRIPTOR_HANDLE> {
        // SAFETY: a live resource.
        let res = unsafe { resource.GetDesc() };
        let valid = match target_views::dsv_desc(&res, desc, casts, target_views::takes_depth) {
            Ok(valid) => valid,
            Err(why) => {
                let (format, dimension) = desc.map_or((0, 0), |d| (d.Format.0, d.ViewDimension.0));
                target_views::say(true, why, &res, format, dimension);
                return None;
            }
        };
        // SAFETY: this thread's depth slot and a live resource with a
        // description it takes.
        unsafe {
            let handle = self.target_views().1;
            self.device
                .CreateDepthStencilView(resource, valid.as_ref().map(std::ptr::from_ref), handle);
            Some(handle)
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Simulate a single failed CreatePlacedResource on the calling thread.
    pub(crate) static FAIL_NEXT_PLACEMENT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}





/// For adapters without device-removed data (the software one): the last
/// commands each list of the failed submission noted (with
/// `PALMLINE_D3D12_DRED`).
fn last_notes(runs: &[&HostList]) -> String {
    let mut text = String::new();
    for (i, r) in runs.iter().enumerate() {
        let notes = r.notes.lock().unwrap_or_else(|e| e.into_inner());
        for (n, _) in notes.iter().rev().take(6).rev() {
            text.push_str(&format!("; list {i} of {}, of its {}: {n}", runs.len(), notes.len()));
        }
    }
    text
}

/// The address a device-removed page fault really was at, when the
/// runtime reports it cut to 48 bits: bit 47 set and nothing above it.
/// Intel's runtime gives `0xb80210040000` for an allocation it lists at
/// `0xffffb80210040000` (#2246). No host hands out GPU addresses past
/// 128 TiB without the sign-extended top bits, so such a value is always the
/// cut form; anything else is the address as it is (`None`).
fn sign_extended_fault(va: u64) -> Option<u64> {
    (va >> 47 == 1).then_some(va | 0xffff_0000_0000_0000)
}

pub(crate) fn breadcrumb_progress(progress: &[String], fault_va: Option<u64>) -> String {
    let note = if progress.is_empty() && fault_va.is_none() {
        "; DRED reported no breadcrumb nodes or fault address"
    } else {
        ""
    };
    format!("; breadcrumbs (done/count, list) {progress:?}{note}")
}

/// Where the faulting address `va` lies against a range `(start, bytes)` a
/// command reads.
fn fault_in(va: u64, (start, bytes): (u64, u64)) -> String {
    let end = start + bytes;
    if va < start {
        format!(" (fault {:#x} below its source)", start - va)
    } else if va < end {
        format!(" (fault at source +{:#x})", va - start)
    } else {
        format!(" (fault {:#x} past its source's end)", va - end)
    }
}

/// The commands that may have been running where a list stopped at
/// command `done`: those between the barriers around it (work between
/// barriers overlaps on the GPU), by kind, and what the markers just
/// before them say (`HostList::note_op`, `HostList::note_program`: with
/// device-removed data on). A barrier of either kind bounds them, because
/// the host lists record the newer one (`D3D12_AUTO_BREADCRUMB_OP_BARRIER`);
/// with the older one alone the range ran far past the barriers around the
/// stop.
fn in_flight(history: &[D3D12_AUTO_BREADCRUMB_OP], markers: &[(u32, String)], done: usize) -> String {
    let barrier = |op: &D3D12_AUTO_BREADCRUMB_OP| {
        *op == D3D12_AUTO_BREADCRUMB_OP_RESOURCEBARRIER || *op == D3D12_AUTO_BREADCRUMB_OP_BARRIER
    };
    // A list stopped at a barrier waits for the work recorded before it:
    // step back over the barriers (and markers) just before `done`, so the
    // window holds that work and not the barrier alone (stopped at a barrier
    // right behind another, the window was only the barrier itself).
    let mut stop = done;
    if history.get(done).is_some_and(barrier) {
        while stop > 0
            && (barrier(&history[stop - 1]) || history[stop - 1] == D3D12_AUTO_BREADCRUMB_OP_SETMARKER)
        {
            stop -= 1;
        }
    }
    let from = history[..stop].iter().rposition(barrier).map_or(0, |b| b + 1);
    let to = history[done..]
        .iter()
        .position(barrier)
        .map_or(history.len(), |b| (done + b).max(done + 1));
    let mut text = format!(", commands {from}..{to} between its barriers:");
    let mut shown = 0;
    // From just before the command the GPU had not finished: the first
    // twelve after the barrier named draws long done when a list of 79
    // mesh draws stopped at its 45th.
    for i in from.max(stop.saturating_sub(4))..to {
        let op = history[i];
        // The stopped command itself is always named, even past the cap of
        // twelve (a long run of back-to-back barriers before it).
        if op == D3D12_AUTO_BREADCRUMB_OP_SETMARKER || (shown >= 12 && i != done) {
            continue;
        }
        shown += 1;
        let marker = i
            .checked_sub(1)
            .filter(|&m| history[m] == D3D12_AUTO_BREADCRUMB_OP_SETMARKER)
            .and_then(|m| markers.iter().find(|(at, _)| *at as usize == m))
            .map_or("no marker", |(_, s)| s.as_str());
        text.push_str(&format!("; command {i} (op {}): {marker}", op.0));
    }
    text
}

pub(crate) fn transition(
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer; the barrier never releases it.
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

pub(crate) fn is_nvidia_blackwell_description(description: &str) -> bool {
    let upper = description.to_ascii_uppercase();
    if upper.contains("BLACKWELL") {
        return true;
    }
    if upper.contains("QUADRO")
        || upper.contains("RTX 5000")
        || upper
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| w == "ADA")
    {
        return false;
    }
    upper.contains("RTX 50")
}

#[cfg(test)]
mod borderless_tests {
    use super::host_window::Borderless;

    fn short(exact: bool, composed: bool, wine: bool) -> bool {
        Borderless {
            exact,
            composed,
            wine,
        }
        .stays_short()
    }

    #[test]
    fn windows_keeps_a_pixel_off_only_for_composed_flip() {
        assert!(short(false, true, false));
        assert!(!short(false, false, false));
        assert!(!short(true, true, false));
    }

    #[test]
    fn wine_covers_its_monitor_exactly() {
        // winex11 sets _NET_WM_STATE_FULLSCREEN only for a window that
        // covers its whole monitor.
        assert!(!short(false, true, true));
        assert!(!short(false, false, true));
        assert!(!short(true, true, true));
    }
}

#[cfg(test)]
pub(crate) fn touch_orders_lists(a: &HostList, b: &HostList) -> bool {
    use flights::{PreludeNotes, Touch, meet};
    let touch = |list: &HostList| Touch::of(&[list], None, &PreludeNotes::default(), 0);
    meet(&touch(a), &touch(b)).order
}

#[cfg(test)]
mod lazy_touch_and_submit_tests {
    use crate::host::flights::meet;
    use super::card_order::clone_step_shadow;
    use super::flights::{FlightTouch, PreludeNotes, Touch};
    use super::landing::push_declared_range;
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn sparse_tile_mappings_wait_only_before_unmaps() {
        let operations = |unmaps, maps_behind_copies| {
            let calls = std::cell::RefCell::new(Vec::new());
            let record = |name| calls.borrow_mut().push(name);
            Host::send_tile_mappings(
                unmaps,
                maps_behind_copies,
                || record("wait for copies"),
                || record("order graphics after compute"),
                || record("mark graphics send"),
                || record("update tile mappings"),
            );
            calls.into_inner()
        };
        for maps_behind_copies in [false, true] {
            assert_eq!(
                operations(true, maps_behind_copies),
                ["wait for copies", "order graphics after compute", "update tile mappings"]
            );
        }
        assert_eq!(
            operations(false, false),
            ["mark graphics send", "update tile mappings"]
        );
        // Off NVIDIA new mappings go behind the copy queue's writes too.
        assert_eq!(
            operations(false, true),
            ["wait for copies", "mark graphics send", "update tile mappings"]
        );
    }

    #[test]
    fn meet_orders_cross_queue_rt_writes_without_serializing_non_rt_work() {
        let none = Touch::default();
        let read = Touch { rt_read: true, ..Touch::default() };
        let write = Touch { rt_write: true, ..Touch::default() };
        let both = Touch { rt_read: true, rt_write: true, ..Touch::default() };

        // RT write meets RT read or RT write in either direction.
        assert!(meet(&write, &read).order);
        assert!(meet(&read, &write).order);
        assert!(meet(&write, &write).order);
        assert!(meet(&both, &read).order);
        assert!(meet(&read, &both).order);

        // Concurrent RT reads and non-RT compute still overlap freely.
        assert!(!meet(&read, &read).order);
        assert!(!meet(&write, &none).order);
        assert!(!meet(&none, &write).order);
        assert!(!meet(&read, &none).order);
        assert!(!meet(&none, &none).order);
    }

    /// The layer takes a texture the list only reads to another layout and
    /// back, inside the list (such as temporary upscaler transitions or inline
    /// guide conversion): the list's submission is ordered against another
    /// queue's read of the texture, as for a bracket ahead of it.
    #[test]
    fn touch_orders_a_bracket_inside_a_list_against_another_queues_read() {
        const COMPUTE_READ: u32 = 0x40;
        let texture = crate::resource::copyback_tests::host_texture();
        let key = std::sync::Arc::as_ptr(&texture) as usize;
        let touch = |list: &HostList| Touch::of(&[list], None, &PreludeNotes::default(), 0);
        let [(converts, _a), (reads, _b)] = std::array::from_fn(|_| pix_test_support::mock_host_list());
        for list in [&converts, &reads] {
            list.uses(std::ptr::null(), &texture, COMPUTE_READ);
        }
        // Read where it is, by both: nothing to order.
        let used = |list: &HostList| touch(list).textures.get(&key).map(|u| (u.write, u.bracket));
        assert_eq!(used(&converts), Some((false, false)));
        assert!(!meet(&touch(&converts), &touch(&reads)).order);

        converts.note_bracket(&texture);
        assert_eq!(used(&converts), Some((false, true)));
        assert_eq!(used(&reads), Some((false, false)));
        assert!(meet(&touch(&converts), &touch(&reads)).order);
        assert!(meet(&touch(&reads), &touch(&converts)).order);
        assert!(!converts.writes(&texture), "a conversion's read is no write of the list's");
        // A later use of the list's leaves it, whichever list is looked at first.
        converts.uses(std::ptr::null(), &texture, COMPUTE_READ);
        for lists in [[&converts, &reads], [&reads, &converts]] {
            let both = Touch::of(&lists, None, &PreludeNotes::default(), 0);
            assert!(both.textures[&key].bracket && !both.textures[&key].write);
        }
        // It goes with the recording.
        converts.clear();
        assert_eq!(used(&converts), None);
        converts.uses(std::ptr::null(), &texture, COMPUTE_READ);
        assert_eq!(used(&converts), Some((false, false)));
    }

    #[test]
    fn rr_interfered_before_now_tracks_writes_and_subresource0_barriers() {
        const COMPUTE_READ: u32 = 0x40;
        const RENDER_TARGET: u32 = 0x4;
        let (list, _log) = pix_test_support::mock_host_list();
        let read_only = crate::resource::copyback_tests::host_texture();
        let written = crate::resource::copyback_tests::host_texture();
        let transitioned = crate::resource::copyback_tests::host_texture();
        let post_eval = crate::resource::copyback_tests::host_texture();
        let key = |t: &std::sync::Arc<crate::resource::HostTexture>| std::sync::Arc::as_ptr(t) as usize;

        list.uses(std::ptr::null(), &read_only, COMPUTE_READ);
        list.uses(std::ptr::null(), &written, RENDER_TARGET);
        let barrier = crate::barriers::around(
            &transitioned.texture,
            crate::barriers::WHOLE,
            crate::barriers::LAYOUT_COMMON,
            crate::barriers::ACCESS_SHADER_RESOURCE,
        )[0];
        list.stated(&transitioned, &barrier, false, false);

        let before = list.rr_interfered_before_now();
        assert!(before.binary_search(&key(&read_only)).is_err(), "read-only use is not interference");
        assert!(before.binary_search(&key(&written)).is_ok(), "local write must be recorded");
        assert!(before.binary_search(&key(&transitioned)).is_ok(), "local barrier on subresource 0 must be recorded");
        assert!(before.binary_search(&key(&post_eval)).is_err());

        // A write recorded AFTER the snapshot must not appear in `before`.
        list.uses(std::ptr::null(), &post_eval, RENDER_TARGET);
        assert!(before.binary_search(&key(&post_eval)).is_err());
        assert!(list.rr_interfered_before_now().binary_search(&key(&post_eval)).is_ok());
    }

    fn linear_push_declared(out: &mut Vec<(usize, Vec<(usize, usize)>)>, key: usize, range: (usize, usize)) {
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some((_, ranges)) => {
                if !ranges.contains(&range) {
                    ranges.push(range);
                }
            }
            None => out.push((key, vec![range])),
        }
    }

    #[test]
    fn declared_writes_dedup_matches_linear_reference() {
        let fixed = [
            (0x100usize, (0usize, 64usize)),
            (0x200, (128, 256)),
            (0x100, (0, 64)),
            (0x100, (0, 128)),
            (0x300, (64, 96)),
            (0x200, (128, 256)),
            (0x200, (512, 640)),
            (0x100, (256, 512)),
        ];
        let mut fast: Vec<(usize, Vec<(usize, usize)>)> = Vec::new();
        let mut by_key: FastMap<usize, usize> = FastMap::default();
        let mut linear: Vec<(usize, Vec<(usize, usize)>)> = Vec::new();
        for &(key, range) in &fixed {
            push_declared_range(&mut fast, &mut by_key, key, || key, range);
            linear_push_declared(&mut linear, key, range);
        }
        assert_eq!(fast, linear);

        // Deterministic fuzz over interleaved keys and partially repeated ranges.
        let mut seed: u64 = 0x5EED_CAFE_BABE_1234;
        let mut next = || -> usize {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        let mut fast_fuzz: Vec<(usize, Vec<(usize, usize)>)> = Vec::new();
        let mut by_key_fuzz: FastMap<usize, usize> = FastMap::default();
        let mut linear_fuzz: Vec<(usize, Vec<(usize, usize)>)> = Vec::new();
        for _ in 0..300 {
            let key = 0x1000 + (next() % 17) * 8;
            let addr = (next() % 12) * 64;
            let len = ((next() % 4) + 1) * 64;
            let range = (addr, addr + len);
            push_declared_range(&mut fast_fuzz, &mut by_key_fuzz, key, || key, range);
            linear_push_declared(&mut linear_fuzz, key, range);
        }
        assert_eq!(fast_fuzz, linear_fuzz);
    }

    #[test]
    fn flight_touch_pending_materializes_lazily_and_caches() {
        let touch = FlightTouch::Pending {
            noted: PreludeNotes { moves: vec![11, 22], sampled: vec![22, 55], read: vec![33, 44] },
            from: 42,
            built: std::sync::OnceLock::new(),
        };
        match &touch {
            FlightTouch::Pending { built, .. } => assert!(built.get().is_none()),
            FlightTouch::Ready(_) => panic!("expected Pending"),
        }
        let calls = AtomicUsize::new(0);
        let first = touch.get_or_build(|noted, from| {
            calls.fetch_add(1, Ordering::Relaxed);
            Touch::of(&[], None, noted, from)
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(first.from, 42);
        assert!(first.textures.get(&11).is_some_and(|u| u.bracket && !u.write));
        assert!(first.textures.get(&22).is_some_and(|u| u.bracket && !u.write));
        assert!(first.textures.get(&55).is_some_and(|u| !u.bracket && !u.write));
        assert!(first.fills.contains(&33));
        assert!(first.fills.contains(&44));

        let second = touch.get_or_build(|_, _| panic!("builder must not run twice"));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(std::ptr::eq(first, second));
    }

    #[test]
    fn flight_touch_ready_returns_without_invoking_builder() {
        let touch = FlightTouch::Ready(Box::new(Touch { from: 99, ..Touch::default() }));
        let got = touch.get_or_build(|_, _| panic!("Ready touch must not invoke builder"));
        assert_eq!(got.from, 99);
    }

    #[test]
    fn clone_step_shadow_returns_none_for_out_of_bounds() {
        assert!(clone_step_shadow(&[], 0, 0).is_none());
    }
}

#[cfg(test)]
pub(crate) mod wait_test_support;

#[cfg(test)]
mod safe_stamp_tests;

#[cfg(test)]
mod compare_landing_tests;

#[cfg(test)]
mod switch_tests {
    /// Set in the process [`child`] starts, to what that process expects
    /// the switches to read as: `on` or `off`.
    const EXPECT: &str = "PALMLINE_SWITCH_TEST_EXPECT";

    /// The switches under test: read once per process, so each value is
    /// tried in a process of its own.
    const SWITCHES: [&str; 2] = ["PALMLINE_D3D12_DRED", "PALMLINE_NAME_OBJECTS"];

    /// Starts this test binary again for this test, with every switch set to
    /// `value`, and returns what it printed if it passed.
    fn child(value: &str, expect: &str) -> Result<(), String> {
        let mut command =
            std::process::Command::new(std::env::current_exe().expect("this test binary"));
        command
            .args([
                "--exact",
                "host::switch_tests::set_switches_read_by_their_words",
                "--test-threads=1",
            ])
            .env(EXPECT, expect);
        for name in SWITCHES {
            command.env(name, value);
        }
        let out = command.output().expect("the test binary started again");
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        // One test run: a name that matches none passes with 0.
        if out.status.success() && said.contains("1 passed;") {
            Ok(())
        } else {
            Err(said)
        }
    }

    /// `=0`, `off`, `false`, `no` and an empty value leave the switches
    /// off, as unset does, where they once turned them on for any value;
    /// `=1` and `on` turn them on.
    #[test]
    fn set_switches_read_by_their_words() {
        match std::env::var(EXPECT).as_deref() {
            Ok("on") => {
                assert!(super::dred_on(), "PALMLINE_D3D12_DRED");
                assert!(super::names_on(), "PALMLINE_NAME_OBJECTS");
            }
            Ok("off") => {
                assert!(!super::dred_on(), "PALMLINE_D3D12_DRED");
                assert!(!super::names_on(), "PALMLINE_NAME_OBJECTS");
            }
            Ok(other) => panic!("{EXPECT} is {other:?}"),
            Err(_) => {
                for value in ["0", "off", "false", "no", ""] {
                    child(value, "off")
                        .unwrap_or_else(|said| panic!("{value:?} did not read as off:\n{said}"));
                }
                for value in ["1", "on"] {
                    child(value, "on")
                        .unwrap_or_else(|said| panic!("{value:?} did not read as on:\n{said}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod timing_switch_tests {
    /// Set in the process [`child`] starts, to what that process expects
    /// `PALMLINE_GPU_TIMING` to read as: `on` or `off`.
    const EXPECT: &str = "PALMLINE_SWITCH_TEST_EXPECT";

    /// Starts this test binary again for this test, with `PALMLINE_GPU_TIMING`
    /// set to `value` (the switch is read once per process, so each value is
    /// tried in a process of its own), and returns what it printed if it
    /// did not pass.
    fn child(value: &str, expect: &str) -> Result<(), String> {
        let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
            .args([
                "--exact",
                "host::timing_switch_tests::timing_reads_its_words",
                "--test-threads=1",
            ])
            .env(EXPECT, expect)
            .env("PALMLINE_GPU_TIMING", value)
            .output()
            .expect("the test binary started again");
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        // One test run: a name that matches none passes with 0.
        if out.status.success() && said.contains("1 passed;") {
            Ok(())
        } else {
            Err(said)
        }
    }

    /// `PALMLINE_GPU_TIMING=0`, `off`, `false`, `no` and an empty value leave
    /// late submission on, as unset does, where they once turned it off in
    /// every build; `1` and `on` turn it off.
    #[test]
    fn timing_reads_its_words() {
        match std::env::var(EXPECT).as_deref() {
            Ok("on") => {
                assert!(super::timing_on(), "timing_on");
                assert!(!super::late(), "late");
            }
            Ok("off") => {
                assert!(!super::timing_on(), "timing_on");
                assert!(super::late(), "late");
            }
            Ok(other) => panic!("{EXPECT} is {other:?}"),
            Err(_) => {
                for value in ["0", "off", "false", "no", ""] {
                    child(value, "off")
                        .unwrap_or_else(|said| panic!("{value:?} did not read as off:\n{said}"));
                }
                for value in ["1", "on"] {
                    child(value, "on")
                        .unwrap_or_else(|said| panic!("{value:?} did not read as on:\n{said}"));
                }
            }
        }
    }
}

/// One test run alone in a process of its own: the test binary started again
/// for that test, for tests that read or change process-wide state other tests
/// of the binary also touch.
#[cfg(test)]
pub(crate) mod alone_in_process {
    /// Set, to the test's name, in the process [`start`] starts.
    const MARKER: &str = "PALMLINE_TEST_ALONE_OF";

    /// Where the process is the one [`start`] made for the test `name` of
    /// `module` (a `module_path!()`), runs `body`; where there is no marker,
    /// starts that process with `envs` set; a process with the marker set for
    /// another test (or by the caller) fails, so that isolation is never
    /// skipped.
    pub(crate) fn alone(module: &str, name: &str, envs: &[(&str, &str)], body: impl FnOnce()) {
        match std::env::var(MARKER) {
            Ok(of) if of == name => body(),
            Ok(of) => panic!("{MARKER} is {of:?} in the process of test {name:?}"),
            Err(_) => start(module, name, envs),
        }
    }

    /// Starts the test binary for the test `name` of `module` alone, with
    /// `envs` set, and checks it passed.
    pub(crate) fn start(module: &str, name: &str, envs: &[(&str, &str)]) {
        let path = module.split_once("::").map_or(module, |(_, rest)| rest);
        let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
            .args(["--exact", &format!("{path}::{name}"), "--test-threads=1"])
            .env(MARKER, name)
            .envs(envs.iter().copied())
            .output()
            .expect("the test binary started again");
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        // One test run: a name that matches none passes with 0.
        assert!(out.status.success() && said.contains("1 passed;"), "{said}");
    }
}

#[cfg(test)]
mod initialized_host_tests {
    use super::{HOST, initialized, late, settle_for_fence};
    use std::sync::OnceLock;

    #[test]
    fn early_fence_wait_does_not_create_a_host() {
        // `PALMLINE_GPU_TIMING=0` makes `late()` true in the process of its own, so
        // `settle_now` reaches its `host_if_initialized()` branch.
        super::alone_in_process::alone(
            module_path!(),
            "early_fence_wait_does_not_create_a_host",
            &[("PALMLINE_GPU_TIMING", "0")],
            || {
                assert!(late());
                assert!(HOST.get().is_none());
                settle_for_fence();
                assert!(HOST.get().is_none(), "a CPU fence wait initialized D3D12");
            },
        );
    }

    #[test]
    fn optional_lookup_does_not_initialize_the_cell() {
        let cell = OnceLock::<Option<u8>>::new();
        assert_eq!(initialized(&cell), None);
        assert!(cell.get().is_none());
        cell.set(Some(7)).expect("set test host");
        assert_eq!(initialized(&cell), Some(&7));
    }
}

#[cfg(test)]
pub(crate) mod pix_test_support {
    use crate::host::mapped::Batch;
    use std::sync::atomic::AtomicU32;

    use super::moments::fresh_id;
    use super::scratch::Counted;
    use super::*;
    use std::ffi::c_void;
    use std::mem::{offset_of, size_of};
    use std::sync::Arc;

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) enum MockListPixOp {
        SetMarker(String),
        BeginEvent(String),
        EndEvent,
        Close,
    }

    const VTBL_SLOTS: usize = size_of::<ID3D12GraphicsCommandList7_Vtbl>() / size_of::<*const ()>();
    const SLOT_ADD_REF: usize = 1;
    const SLOT_RELEASE: usize = 2;
    const SLOT_CLOSE: usize =
        offset_of!(ID3D12GraphicsCommandList_Vtbl, Close) / size_of::<*const ()>();
    const SLOT_OM_SET_RENDER_TARGETS: usize =
        offset_of!(ID3D12GraphicsCommandList_Vtbl, OMSetRenderTargets) / size_of::<*const ()>();
    const SLOT_SET_MARKER: usize =
        offset_of!(ID3D12GraphicsCommandList_Vtbl, SetMarker) / size_of::<*const ()>();
    const SLOT_BEGIN_EVENT: usize =
        offset_of!(ID3D12GraphicsCommandList_Vtbl, BeginEvent) / size_of::<*const ()>();
    const SLOT_END_EVENT: usize =
        offset_of!(ID3D12GraphicsCommandList_Vtbl, EndEvent) / size_of::<*const ()>();

    #[repr(C)]
    struct MockD3D12List {
        vtbl: *const [*const (); VTBL_SLOTS],
        refs: AtomicU32,
        ops: Arc<Mutex<Vec<MockListPixOp>>>,
        failures: Arc<Mutex<Vec<String>>>,
    }

    pub(crate) struct MockListLog {
        pub(crate) ops: Arc<Mutex<Vec<MockListPixOp>>>,
        pub(crate) failures: Arc<Mutex<Vec<String>>>,
    }

    static UNEXPECTED_MOCK_CALLS: AtomicU32 = AtomicU32::new(0);

    impl MockListLog {
        pub(crate) fn assert_no_failures(&self) {
            let failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
            assert!(
                failures.is_empty(),
                "mock D3D12 command list failures: {failures:?}"
            );
            assert_eq!(
                UNEXPECTED_MOCK_CALLS.load(Ordering::Relaxed),
                0,
                "unexpected D3D12 command list vtable call in unit test"
            );
        }
    }

    fn decode_wide_arg(metadata: u32, data: *const c_void, size: u32) -> Result<String, String> {
        if metadata != 0 {
            return Err(format!(
                "host list must forward UTF-16LE (metadata 0), got {metadata}"
            ));
        }
        if data.is_null() || size < 2 || !size.is_multiple_of(2) {
            return Err(format!(
                "invalid wide marker buffer: is_null={}, size={size}",
                data.is_null()
            ));
        }
        // SAFETY: checked non-null and even `size >= 2` matching UTF-16LE buffer.
        let units = unsafe { std::slice::from_raw_parts(data.cast::<u16>(), (size / 2) as usize) };
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        Ok(String::from_utf16_lossy(&units[..end]))
    }

    unsafe extern "system" fn mock_add_ref(this: *mut c_void) -> u32 {
        let obj = unsafe { &*this.cast::<MockD3D12List>() };
        obj.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn mock_release(this: *mut c_void) -> u32 {
        let obj = unsafe { &*this.cast::<MockD3D12List>() };
        let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(unsafe { Box::from_raw(this.cast::<MockD3D12List>()) });
        }
        prev - 1
    }

    unsafe extern "system" fn mock_close(this: *mut c_void) -> windows::core::HRESULT {
        let obj = unsafe { &*this.cast::<MockD3D12List>() };
        obj.ops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(MockListPixOp::Close);
        windows::core::HRESULT(0)
    }

    unsafe extern "system" fn mock_om_set_render_targets(
        _this: *mut c_void,
        _num: u32,
        _rtvs: *const D3D12_CPU_DESCRIPTOR_HANDLE,
        _single_handle: i32,
        _dsv: *const D3D12_CPU_DESCRIPTOR_HANDLE,
    ) {
    }

    unsafe extern "system" fn mock_set_marker(
        this: *mut c_void,
        metadata: u32,
        data: *const c_void,
        size: u32,
    ) {
        let obj = unsafe { &*this.cast::<MockD3D12List>() };
        match decode_wide_arg(metadata, data, size) {
            Ok(text) => obj
                .ops
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(MockListPixOp::SetMarker(text)),
            Err(err) => obj
                .failures
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(format!("SetMarker: {err}")),
        }
    }

    unsafe extern "system" fn mock_begin_event(
        this: *mut c_void,
        metadata: u32,
        data: *const c_void,
        size: u32,
    ) {
        let obj = unsafe { &*this.cast::<MockD3D12List>() };
        match decode_wide_arg(metadata, data, size) {
            Ok(text) => obj
                .ops
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(MockListPixOp::BeginEvent(text)),
            Err(err) => obj
                .failures
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(format!("BeginEvent: {err}")),
        }
    }

    unsafe extern "system" fn mock_end_event(this: *mut c_void) {
        let obj = unsafe { &*this.cast::<MockD3D12List>() };
        obj.ops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(MockListPixOp::EndEvent);
    }

    unsafe extern "system" fn mock_unexpected(this: *mut c_void) -> usize {
        UNEXPECTED_MOCK_CALLS.fetch_add(1, Ordering::Relaxed);
        if !this.is_null() {
            let obj = unsafe { &*this.cast::<MockD3D12List>() };
            obj.failures
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push("unexpected D3D12 command list vtable call in unit test".to_owned());
        }
        0
    }

    const fn build_mock_vtbl() -> [*const (); VTBL_SLOTS] {
        let mut t = [mock_unexpected as *const (); VTBL_SLOTS];
        t[SLOT_ADD_REF] = mock_add_ref as *const ();
        t[SLOT_RELEASE] = mock_release as *const ();
        t[SLOT_CLOSE] = mock_close as *const ();
        t[SLOT_OM_SET_RENDER_TARGETS] = mock_om_set_render_targets as *const ();
        t[SLOT_SET_MARKER] = mock_set_marker as *const ();
        t[SLOT_BEGIN_EVENT] = mock_begin_event as *const ();
        t[SLOT_END_EVENT] = mock_end_event as *const ();
        t
    }

    #[repr(C)]
    struct SyncVtbl([*const (); VTBL_SLOTS]);
    unsafe impl Sync for SyncVtbl {}

    static MOCK_VTBL: SyncVtbl = SyncVtbl(build_mock_vtbl());

    /// Runs the mock list's CPU steps through the normal submission path.
    pub(crate) fn submit_deferred(list: &HostList) {
        assert!(list.run_deferred(&mut Batch::default()));
    }

    /// Builds a standalone [`HostList`] backed by an in-memory COM vtable so
    /// list PIX marker/depth/close unit tests never create a hardware D3D12 device.
    pub(crate) fn mock_host_list() -> (HostList, MockListLog) {
        let ops = Arc::new(Mutex::new(Vec::new()));
        let failures = Arc::new(Mutex::new(Vec::new()));
        let raw = Box::into_raw(Box::new(MockD3D12List {
            vtbl: &raw const MOCK_VTBL.0,
            refs: AtomicU32::new(2),
            ops: Arc::clone(&ops),
            failures: Arc::clone(&failures),
        }));
        let list = unsafe { ID3D12GraphicsCommandList::from_raw(raw.cast()) };
        let list7 = unsafe { ID3D12GraphicsCommandList7::from_raw(raw.cast()) };
        let host_list = HostList {
            list,
            list7,
            deferred: Mutex::default(),
            held_lately: host_list::no_held_lately(),
            scratch: Mutex::default(),
            named: Mutex::default(),
            entries: Mutex::default(),
            away: Mutex::default(),
            has_away: std::sync::atomic::AtomicBool::new(false),
            has_barrier: std::sync::atomic::AtomicBool::new(false),
            has_wrote_textures: std::sync::atomic::AtomicBool::new(false),
            has_readback_writes: std::sync::atomic::AtomicBool::new(false),
            has_open_uses: std::sync::atomic::AtomicBool::new(false),
            title: false,
            dirty: std::sync::atomic::AtomicBool::new(false),
            twins: Mutex::default(),
            pass_state: std::sync::atomic::AtomicBool::new(false),
            uses_changed: std::sync::atomic::AtomicU64::new(0),
            texture_writes: std::sync::atomic::AtomicU64::new(0),
            prelude: OnceLock::new(),
            behind: OnceLock::new(),
            rr_prelude: OnceLock::new(),
            leases: Mutex::new([None, None, None, None]),
            behind_ready: Mutex::default(),
            pipelines: Mutex::default(),
            budget: OnceLock::new(),
            card_budget: OnceLock::new(),
            indirect_args: Mutex::default(),
            card_constants: Mutex::default(),
            card_group: std::sync::atomic::AtomicU8::new(0),
            card_reads: Mutex::default(),
            rt_read: std::sync::atomic::AtomicBool::new(false),
            rt_write: std::sync::atomic::AtomicBool::new(false),
            repeat: std::sync::atomic::AtomicU8::new(0),
            hudless: std::sync::atomic::AtomicU64::new(0),
            rr: crate::rr::OnList::default(),
            card_fills: Mutex::default(),
            card_declared: Mutex::default(),
            card_closed: Mutex::default(),
            id: std::sync::atomic::AtomicU64::new(fresh_id()),
            refresh_epoch: std::sync::atomic::AtomicU64::new(0),
            _alive: Counted::new(),
            queries: crate::query::OnList::default(),
            zones: crate::cardzones::OnList::default(),
            draw_counts: crate::draw::ListDrawCounts::new(),
            notes: Mutex::default(),
            pix_depth: AtomicU32::new(0),
            arc: crate::arc::OnList::default(),
            #[cfg(feature = "diagnostics")]
            stamps: OnceLock::new(),
            #[cfg(feature = "diagnostics")]
            barrier_marks: Mutex::default(),
        };
        (host_list, MockListLog { ops, failures })
    }

    #[test]
    fn host_list_pix_depth_tracks_scopes_and_balances_unclosed_begins_on_close() {
        let (host_list, log) = mock_host_list();
        assert_eq!(host_list.pix_depth(), 0);

        // Unmatched EndEvent at depth 0 is a no-op and never underflows.
        host_list.pix_end_event();
        assert_eq!(host_list.pix_depth(), 0);
        assert!(log.ops.lock().unwrap().is_empty());

        host_list.pix_begin_event("Frame");
        host_list.pix_set_marker("Checkpoint");
        host_list.pix_begin_event("GBuffer");
        host_list.pix_begin_event("Opaque");
        assert_eq!(host_list.pix_depth(), 3);

        // Close one inner scope explicitly, leaving 2 unclosed BeginEvents.
        host_list.pix_end_event();
        assert_eq!(host_list.pix_depth(), 2);

        // Closing the HostList emits 2 matching EndEvents right before Close
        // and resets pix_depth to 0.
        host_list.close();
        assert_eq!(host_list.pix_depth(), 0);
        log.assert_no_failures();
        assert_eq!(
            *log.ops.lock().unwrap(),
            vec![
                MockListPixOp::BeginEvent("Frame".to_owned()),
                MockListPixOp::SetMarker("Checkpoint".to_owned()),
                MockListPixOp::BeginEvent("GBuffer".to_owned()),
                MockListPixOp::BeginEvent("Opaque".to_owned()),
                MockListPixOp::EndEvent,
                MockListPixOp::EndEvent,
                MockListPixOp::EndEvent,
                MockListPixOp::Close,
            ]
        );
    }

    #[test]
    fn skippable_after_steps_guards_barriers_queries_and_preserves_untouched() {
        let (mut host_list, _log) = mock_host_list();
        assert!(!host_list.is_title());
        assert!(host_list.untouched());
        assert!(host_list.skippable_after_steps());

        host_list.mark_title();
        assert!(host_list.is_title());

        // Buffer/global barriers guard `skippable_after_steps()` without altering
        // `untouched()` (so `list.rs` cut/end_at_write/taking keep main's semantics).
        host_list.noted_barrier();
        assert!(host_list.untouched());
        assert!(!host_list.skippable_after_steps());

        host_list.clear();
        assert!(host_list.skippable_after_steps());

        // Occlusion query activity guards `skippable_after_steps()` without altering
        // `untouched()`, and clears on query reset.
        host_list.queries().mark_touched_for_test();
        assert!(host_list.untouched());
        assert!(!host_list.skippable_after_steps());

        crate::query::reset(&host_list);
        assert!(host_list.skippable_after_steps());

        // A G-buffer pass noted for ray reconstruction goes with the list to the
        // card: left out, every later list would miss it.
        host_list.rr.records_for(0);
        assert!(host_list.skippable_after_steps());
        host_list.rr.note_gbuffer(crate::rr::gbuffer::candidate_for_test([64, 64]), 1, host_list.id());
        assert!(host_list.untouched());
        assert!(!host_list.skippable_after_steps());
        host_list.clear();
        assert!(host_list.skippable_after_steps());
    }

    #[repr(C)]
    struct MockUnknown {
        vtbl: *const [*const (); 3],
        refs: Arc<AtomicU32>,
    }

    unsafe extern "system" fn mock_unk_qi(
        this: *mut c_void,
        iid: *const windows::core::GUID,
        ppv: *mut *mut c_void,
    ) -> windows::core::HRESULT {
        if !iid.is_null() && unsafe { *iid == windows::core::IUnknown::IID } {
            let obj = unsafe { &*this.cast::<MockUnknown>() };
            obj.refs.fetch_add(1, Ordering::Relaxed);
            unsafe { *ppv = this };
            windows::core::HRESULT(0)
        } else {
            unsafe { *ppv = std::ptr::null_mut() };
            windows::Win32::Foundation::E_NOINTERFACE
        }
    }

    unsafe extern "system" fn mock_unk_add_ref(this: *mut c_void) -> u32 {
        let obj = unsafe { &*this.cast::<MockUnknown>() };
        obj.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn mock_unk_release(this: *mut c_void) -> u32 {
        let obj = unsafe { &*this.cast::<MockUnknown>() };
        let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(unsafe { Box::from_raw(this.cast::<MockUnknown>()) });
        }
        prev - 1
    }

    #[repr(C)]
    struct SyncUnkVtbl([*const (); 3]);
    unsafe impl Sync for SyncUnkVtbl {}

    static MOCK_UNK_VTBL: SyncUnkVtbl = SyncUnkVtbl([
        mock_unk_qi as *const (),
        mock_unk_add_ref as *const (),
        mock_unk_release as *const (),
    ]);

    fn mock_unknown() -> (windows::core::IUnknown, Arc<AtomicU32>) {
        let refs = Arc::new(AtomicU32::new(1));
        let raw = Box::into_raw(Box::new(MockUnknown {
            vtbl: &raw const MOCK_UNK_VTBL.0,
            refs: Arc::clone(&refs),
        }));
        let unk = unsafe { windows::core::IUnknown::from_raw(raw.cast()) };
        (unk, refs)
    }

    #[test]
    fn keep_pipeline_holds_both_objects_and_tracks_first_bind_independently_of_keep() {
        let (host_list, _log) = mock_host_list();
        let (pso1, pso1_refs) = mock_unknown();
        let (root1, root1_refs) = mock_unknown();
        let (pso2, pso2_refs) = mock_unknown();
        let (root2, root2_refs) = mock_unknown();
        let (root3, root3_refs) = mock_unknown();

        // First bind holds both PSO and root signature and returns true.
        assert!(host_list.keep_pipeline(&pso1, &root1));
        assert!(host_list.kept_for_test(&pso1));
        assert!(host_list.kept_for_test(&root1));
        assert_eq!(pso1_refs.load(Ordering::Relaxed), 2);
        assert_eq!(root1_refs.load(Ordering::Relaxed), 2);

        // Repeat bind returns false and adds no extra COM references.
        assert!(!host_list.keep_pipeline(&pso1, &root1));
        assert_eq!(pso1_refs.load(Ordering::Relaxed), 2);
        assert_eq!(root1_refs.load(Ordering::Relaxed), 2);

        // An earlier `keep(&pso2)` must NOT hide `pso2` from first-bind
        // tracking (`used_pipeline`), nor double-retain `pso2`, and still
        // retains `root2`.
        host_list.keep(&pso2);
        assert_eq!(pso2_refs.load(Ordering::Relaxed), 2);
        assert!(host_list.keep_pipeline(&pso2, &root2));
        assert_eq!(pso2_refs.load(Ordering::Relaxed), 2);
        assert_eq!(root2_refs.load(Ordering::Relaxed), 2);
        assert!(!host_list.keep_pipeline(&pso2, &root2));

        // Even when `pso1` was already bound, a new `root3` is still held.
        assert!(!host_list.keep_pipeline(&pso1, &root3));
        assert!(host_list.kept_for_test(&root3));
        assert_eq!(root3_refs.load(Ordering::Relaxed), 2);

        // Reset releases all held refs and clears first-bind state.
        host_list.clear();
        assert_eq!(pso1_refs.load(Ordering::Relaxed), 1);
        assert_eq!(root1_refs.load(Ordering::Relaxed), 1);
        assert_eq!(pso2_refs.load(Ordering::Relaxed), 1);
        assert_eq!(root2_refs.load(Ordering::Relaxed), 1);
        assert_eq!(root3_refs.load(Ordering::Relaxed), 1);
        assert!(!host_list.kept_for_test(&pso1));

        assert!(host_list.keep_pipeline(&pso1, &root1));
        assert_eq!(pso1_refs.load(Ordering::Relaxed), 2);
        assert_eq!(root1_refs.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn sent_objects_dedupes_reuses_handles_reentrancy_panic_and_reuse_bound() {
        // Unused guard never allocates or borrows TLS.
        {
            let _empty = crate::host::deferred::SentObjects::new();
        }

        // Dedupe across multiple lists in one submission.
        let list_a = [0x1000usize, 0x2000, 0x1000];
        let list_b = [0x2000usize, 0x3000];
        let mut seen = Vec::new();
        {
            let mut sent = crate::host::deferred::SentObjects::new();
            for &id in list_a.iter().chain(list_b.iter()) {
                if sent.insert(id) {
                    seen.push(id);
                }
            }
        }
        assert_eq!(seen, vec![0x1000, 0x2000, 0x3000]);

        // Capacity is retained in TLS (zero realloc on steady-state reuse) and cleared.
        let tls_cap = crate::host::deferred::SENT_OBJECTS.with(|c| {
            let s = c.borrow();
            assert!(s.is_empty());
            s.capacity()
        });
        assert!(tls_cap >= 3, "expected retained capacity across submissions, got {tls_cap}");

        // Re-entrancy inside callbacks never panics on RefCell borrow and isolates sets.
        {
            let mut outer = crate::host::deferred::SentObjects::new();
            assert!(outer.insert(0x4000));
            {
                let mut inner = crate::host::deferred::SentObjects::new();
                assert!(inner.insert(0x4000));
            }
            assert!(!outer.insert(0x4000));
        }

        // Panic while guard is live drops the dirty set instead of polluting TLS.
        let panicked = std::panic::catch_unwind(|| {
            let mut sent = crate::host::deferred::SentObjects::new();
            assert!(sent.insert(0xDEAD));
            panic!("simulated callback panic");
        });
        assert!(panicked.is_err());
        {
            let mut sent = crate::host::deferred::SentObjects::new();
            assert!(sent.insert(0xDEAD));
        }

        // Oversized capacity above KEEP_BYTES is dropped by `Reuse::reuse()`.
        let over_limit = (crate::host::reuse::KEEP_BYTES / std::mem::size_of::<usize>()) + 1024;
        {
            let mut sent = crate::host::deferred::SentObjects::new();
            assert!(sent.insert(0x1));
            sent.0.as_mut().unwrap().reserve(over_limit);
            assert!(sent.0.as_ref().unwrap().capacity() * std::mem::size_of::<usize>() > crate::host::reuse::KEEP_BYTES);
        }
        let trimmed_cap = crate::host::deferred::SENT_OBJECTS.with(|c| c.borrow().capacity());
        assert_eq!(trimmed_cap, 0, "expected Reuse::reuse() to drop allocation > KEEP_BYTES");
    }
}

#[cfg(test)]
mod swap_buffer_tests {
    use crate::host::present::asked_buffers;
    use crate::host::present::frame_generation_wanted;
    use crate::host::present::generation_wanted;
    use crate::host::present::swap_buffers;

    /// Frame generation turned on in the settings (`settings.ini` or the
    /// menu), with no `PALMLINE_FRAME_GENERATION` in the environment, counts
    /// before its first generated picture; turned off, it does not. No
    /// other test in this crate asks for frame generation or reads what was
    /// asked; this one puts back what it found.
    #[test]
    fn frame_generation_counts_as_the_settings_ask_for_it() {
        assert_eq!(crate::dlssfg::generated_each(), 0);
        let before = crate::dlssfg::asked_count();
        crate::dlssfg::ask(1);
        let asked = frame_generation_wanted();
        crate::dlssfg::ask(0);
        let not_asked = frame_generation_wanted();
        crate::dlssfg::ask(before);
        assert!(asked);
        assert!(!not_asked);
    }

    #[test]
    fn frame_generation_counts_while_it_runs_or_is_asked_for() {
        assert!(generation_wanted(1, 0));
        assert!(generation_wanted(0, 1));
        assert!(generation_wanted(2, 2));
        assert!(!generation_wanted(0, 0));
    }

    #[test]
    fn three_back_buffers_on_a_wine_uma_host_with_frame_generation() {
        assert_eq!(swap_buffers(None, true, true), 3);
        assert_eq!(swap_buffers(None, true, false), 2);
        assert_eq!(swap_buffers(None, false, true), 2);
        assert_eq!(swap_buffers(Some(4), false, false), 4);
        assert_eq!(swap_buffers(Some(2), true, true), 2);
    }

    #[test]
    fn swap_buffer_counts_out_of_range_or_unread_are_told_apart() {
        use crate::host::present::AskedBuffers::{Count, NotANumber, OutOfRange, Unset};
        use crate::host::present::AskedBuffers;
        assert_eq!(asked_buffers(None), Unset);
        assert_eq!(asked_buffers(Some(" ")), Unset);
        assert_eq!(asked_buffers(Some(" 3 ")), Count(3));
        assert_eq!(asked_buffers(Some("2")), Count(2));
        assert_eq!(asked_buffers(Some("4")), Count(4));
        for (text, asked, used) in [("0", 0, 2), ("1", 1, 2), ("9", 9, 4)] {
            assert_eq!(asked_buffers(Some(text)), OutOfRange(asked));
            assert_eq!(asked_buffers(Some(text)).count(), Some(used));
        }
        assert_eq!(asked_buffers(Some("three")), NotANumber("three".to_owned()));
        assert_eq!(asked_buffers(Some("three")).count(), None);
        assert_eq!(
            asked_buffers(Some("99999999999")),
            NotANumber("99999999999".to_owned())
        );
        assert_eq!(Count(3).count(), Some(3));
        assert_eq!(Unset.count(), None);
    }
}

#[cfg(test)]
mod nvidia_driver_version_tests {
    use super::Host;

    #[test]
    fn decodes_the_public_version_from_the_umd_build_components() {
        // UMD 32.0.15.7628 is NVIDIA public driver version 576.28.
        assert_eq!(
            Host::nvidia_driver_version_from_umd(0x0020_0000_000f_1dcc),
            57_628
        );
        // UMD 31.0.15.4617 is NVIDIA public driver version 546.17.
        assert_eq!(
            Host::nvidia_driver_version_from_umd(0x001f_0000_000f_1209),
            54_617
        );
        // UMD 32.0.16.1664 is NVIDIA public driver version 616.64 (pins the build digit).
        assert_eq!(
            Host::nvidia_driver_version_from_umd(0x0020_0000_0010_0680),
            61_664
        );
    }
}

#[cfg(test)]
mod fault_address_tests {
    use super::*;

    #[test]
    fn empty_dred_output_reports_only_the_available_evidence() {
        let empty = "; breadcrumbs (done/count, list) []";
        assert_eq!(
            breadcrumb_progress(&[], None),
            format!("{empty}; DRED reported no breadcrumb nodes or fault address")
        );
        assert_eq!(breadcrumb_progress(&[], Some(0x1000)), empty);
        assert_eq!(
            breadcrumb_progress(&["1/2 Some(0)".into()], None),
            "; breadcrumbs (done/count, list) [\"1/2 Some(0)\"]"
        );
    }

    #[test]
    fn a_fault_cut_to_48_bits_reads_as_the_sign_extended_address() {
        // The B580 report in #2246: DRED lists the allocation at the full
        // address and gives the fault without its top 16 bits.
        assert_eq!(
            sign_extended_fault(0xb802_1004_0000),
            Some(0xffff_b802_1004_0000)
        );
        assert_eq!(
            sign_extended_fault(0x8000_0000_0000),
            Some(0xffff_8000_0000_0000)
        );
        assert_eq!(sign_extended_fault(0xffff_ffff_ffff), Some(u64::MAX));
    }

    #[test]
    fn other_faults_are_taken_as_they_are() {
        // Below bit 47 (NVIDIA, AMD), already sign-extended, or past
        // 48 bits without the extension: nothing to undo.
        for va in [
            0x1_2345_6000,
            0x7fff_ffff_ffff,
            0xffff_b802_1004_0000,
            0x1_8000_0000_0000,
        ] {
            assert_eq!(sign_extended_fault(va), None, "{va:#x}");
        }
    }

    #[test]
    fn the_extended_fault_lands_inside_the_source_it_was_cut_from() {
        let source = (0xffff_b802_1000_0000, 0x10_0000);
        let raw = 0xb802_1004_0000;
        assert!(fault_in(raw, source).ends_with("below its source)"));
        let va = sign_extended_fault(raw).unwrap_or(raw);
        assert_eq!(fault_in(va, source), " (fault at source +0x40000)");
    }
}

#[cfg(test)]
mod in_flight_tests {
    use super::*;

    /// A compute list as the host records one: a marker, the command, a
    /// barrier of the newer kind.
    #[test]
    fn the_newer_barrier_bounds_the_commands_in_flight() {
        const MARKER: D3D12_AUTO_BREADCRUMB_OP = D3D12_AUTO_BREADCRUMB_OP_SETMARKER;
        const BARRIER: D3D12_AUTO_BREADCRUMB_OP = D3D12_AUTO_BREADCRUMB_OP_BARRIER;
        let history = [
            MARKER,
            D3D12_AUTO_BREADCRUMB_OP_DISPATCH,
            BARRIER,
            MARKER,
            D3D12_AUTO_BREADCRUMB_OP_EXECUTEINDIRECT,
            BARRIER,
            MARKER,
            D3D12_AUTO_BREADCRUMB_OP_DISPATCH,
            BARRIER,
        ];
        let markers = [(0, "first".to_owned()), (3, "second".to_owned()), (6, "third".to_owned())];
        // Stopped at the barrier behind the indirect execution.
        let text = in_flight(&history, &markers, 5);
        assert!(text.starts_with(", commands 3..6 between its barriers:"), "{text}");
        assert!(text.contains("command 4 (op 5): second"), "{text}");
        assert!(!text.contains("first") && !text.contains("third"), "{text}");
    }

    #[test]
    fn a_stop_at_back_to_back_barriers_shows_the_work_before_them() {
        let op = D3D12_AUTO_BREADCRUMB_OP;
        // Barrier, marker, indirect, marker, indirect, barrier, marker,
        // barrier (stopped), dispatch.
        let history = [op(15), op(0), op(5), op(0), op(5), op(15), op(0), op(15), op(6)];
        let markers = [(1, "first".to_owned()), (3, "second".to_owned())];
        let text = in_flight(&history, &markers, 7);
        assert!(text.starts_with(", commands 1..8 between its barriers:"), "{text}");
        assert!(text.contains("; command 2 (op 5): first"), "{text}");
        assert!(text.contains("; command 4 (op 5): second"), "{text}");
        assert!(text.contains("; command 7 (op 15)"), "{text}");
        assert!(!text.contains("command 8"), "{text}");
        // A stop at work keeps its own window.
        let text = in_flight(&history, &markers, 4);
        assert!(text.starts_with(", commands 1..5 between its barriers:"), "{text}");
    }

    #[test]
    fn a_stop_after_a_long_barrier_run_still_names_the_stopped_command() {
        let op = D3D12_AUTO_BREADCRUMB_OP;
        // Work, then 14 barriers; the list stopped at the last one.
        let mut history = vec![op(15), op(5), op(5)];
        history.extend(std::iter::repeat(op(15)).take(14));
        history.push(op(6));
        let done = history.len() - 2;
        let text = in_flight(&history, &[], done);
        assert!(text.contains(&format!("; command {done} (op 15)")), "{text}");
    }
}
