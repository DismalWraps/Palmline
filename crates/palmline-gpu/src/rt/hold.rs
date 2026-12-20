//! Holding back the first frames that trace ([`held`]): the dispatches that trace rays are
//! dropped for a number of frames from the first one that traces, and with
//! `PALMLINE_RT_HOLD_FILL` (off by default) again after each loading screen, their outputs
//! filled with fallbacks ([`take_fill`]).

use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::*;

use crate::host::{HostList, host};

use super::passes::{FILL_ROOT, MOST_GROUPS, Pass, pass, uav_barrier_for};

/// Frames held back on an AMD card when `PALMLINE_RT_HOLD_FRAMES` is unset.
const AMD_FRAMES: u64 = 60;

/// `PALMLINE_RT_HOLD_FRAMES`: a number of frames (`0` turns it off); unset or not a number,
/// [`AMD_FRAMES`] on an AMD card and 0 on every other.
fn frames_wanted(set: Option<&str>, amd: bool) -> u64 {
    set.and_then(|v| v.trim().parse().ok()).unwrap_or(if amd { AMD_FRAMES } else { 0 })
}

/// From the frame of the run's first dispatch that traced (`first`, `None` before it), at
/// frame `now`: the frame the hold starts (`now` for the first), and whether `now` is within
/// `frames` of it. Once a run: a stretch without tracing (a pause, the map, a loading screen)
/// starts no new hold. Without `PALMLINE_RT_HOLD_FILL`.
fn hold_at(first: Option<u64>, now: u64, frames: u64) -> (u64, bool) {
    let start = first.unwrap_or(now);
    (start, now < start.saturating_add(frames))
}

/// Frames without a dispatch that traces after which the hold may start again
/// ([`rearm`]).
const HOLD_GAP: u64 = 30;

/// Bottom levels built or rehydrated during such a gap from which it is a world being loaded
/// (and the next tracing frames are held back), not a menu over the same world.
const HOLD_WORLD_BUILDS: u64 = 256;

/// Bottom levels built or rehydrated, for the process's life (`super::record`): read by
/// [`held`].
static WORLD_BUILDS: AtomicU64 = AtomicU64::new(0);

/// A bottom level was built or rehydrated (`super::record`).
pub(super) fn world_built() {
    WORLD_BUILDS.fetch_add(1, Ordering::Relaxed);
}

/// Whether the hold starts again at frame `now`, the last dispatch that traced having been at
/// frame `last` (`u64::MAX`: none yet), with `builds` bottom levels built or rehydrated since:
/// at the first, and after a gap of more than [`HOLD_GAP`] frames in which the title loaded a
/// world ([`HOLD_WORLD_BUILDS`]). The pause menu, the map, the phone or a minimized window
/// build next to nothing: the world is the one already traced, and no hold starts.
fn rearm(now: u64, last: u64, builds: u64) -> bool {
    last == u64::MAX || (now > last.saturating_add(HOLD_GAP) && builds >= HOLD_WORLD_BUILDS)
}

/// `PALMLINE_RT_HOLD_FILL` (off unless set on, until an AMD run has shown it; the fill writes
/// into the title's buffers, up to 16 MiB an output, and is then copied back to title memory): held dispatches fill the outputs the title
/// bound them as root views with fallbacks ([`take_fill`]) instead of leaving them as they
/// were, and the hold starts again after a loading screen ([`rearm`]). Off, it is held once a
/// run and dropped whole.
pub(super) fn fill_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| palmline_core::switch::asked("PALMLINE_RT_HOLD_FILL").unwrap_or(false))
}

/// Whether the dispatches that trace are held back now: dropped, as before the host side is
/// ready, for `PALMLINE_RT_HOLD_FRAMES` frames (60 on an AMD card, else none) from the first
/// frame that traces, and with `PALMLINE_RT_HOLD_FILL` on, again from the first after
/// a loading screen ([`rearm`]). Asked by a dispatch that traces, with ray tracing on (a host
/// structure or the empty top level bound) and off alike (the empty top level bound to every
/// view).
///
/// On an RX 7600 the device hung (`DXGI_ERROR_DEVICE_HUNG`) at the first frames that traced
/// on entering the world, with built structures and with every program tracing an empty top
/// level alike, so dropping the dispatches over unbuilt structures (`PALMLINE_DROP_UNBUILT_RT`)
/// does not cover it: it is the first tracing frames meeting the world's loading, not what
/// they trace. Held back, 8 boots of 8 kept the device, and the lighting was the same once
/// they ran. The hold used to start again after every 30 frames without a trace (a pause, the
/// map, the phone, a loading screen: 8 times in 7 minutes of one run); the dropped traces then
/// left the ray-traced light's buffers unwritten mid-game, and the title's temporal
/// accumulation kept them as coloured grain over the whole picture after unpausing (RX 6750
/// XT). Without `PALMLINE_RT_HOLD_FILL` it holds at the first trace only; with it, only a gap
/// in which a world was loaded holds again, and the held dispatches write fallbacks.
pub(super) fn held() -> bool {
    static FRAMES: OnceLock<u64> = OnceLock::new();
    let frames = *FRAMES.get_or_init(|| {
        let amd = host().is_some_and(|h| h.is_amd());
        let n = frames_wanted(std::env::var("PALMLINE_RT_HOLD_FRAMES").ok().as_deref(), amd);
        if n > 0 {
            if fill_on() {
                tracing::info!(
                    frames = n,
                    "host ray tracing: the first frames that trace, and those after a loading screen, are held back; \
                     held dispatches fill their root view outputs with fallbacks (PALMLINE_RT_HOLD_FRAMES; \
                     PALMLINE_RT_HOLD_FILL=0 holds once a run and drops them whole)"
                );
            } else {
                tracing::info!(
                    frames = n,
                    "host ray tracing: the first frames that trace are held back, once a run \
                     (PALMLINE_RT_HOLD_FRAMES; 0 turns it off)"
                );
            }
        }
        n
    });
    if frames == 0 {
        return false;
    }
    let now = crate::frame::current();
    if fill_on() {
        static START: AtomicU64 = AtomicU64::new(0);
        static LAST: AtomicU64 = AtomicU64::new(u64::MAX);
        static LAST_BUILDS: AtomicU64 = AtomicU64::new(0);
        let builds = WORLD_BUILDS.load(Ordering::Relaxed);
        let last = LAST.swap(now, Ordering::Relaxed);
        let last_builds = LAST_BUILDS.swap(builds, Ordering::Relaxed);
        if rearm(now, last, builds.wrapping_sub(last_builds)) {
            START.store(now, Ordering::Relaxed);
            tracing::info!(
                frame = now,
                frames,
                after_load = last != u64::MAX,
                "host ray tracing: the dispatches that trace are held back (PALMLINE_RT_HOLD_FRAMES)"
            );
        }
        return now < START.load(Ordering::Relaxed).saturating_add(frames);
    }
    static FIRST: AtomicU64 = AtomicU64::new(u64::MAX);
    let first = match FIRST.compare_exchange(u64::MAX, now, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => {
            tracing::info!(frame = now, frames, "host ray tracing: the dispatches that trace are held back (PALMLINE_RT_HOLD_FRAMES)");
            None
        }
        Err(first) => Some(first),
    };
    hold_at(first, now, frames).1
}

// ---- held dispatches' fallbacks ----

thread_local! {
    /// The bind on this thread is of a held dispatch that goes on to fill its outputs
    /// ([`mark_held`]): the draw or dispatch itself must not run.
    static HELD: Cell<bool> = const { Cell::new(false) };
    /// The fallback dword of the held program's outputs ([`fill_value`]).
    static VALUE: Cell<u32> = const { Cell::new(0) };
    /// The root view outputs that bind recorded ([`hold_record`]).
    static TARGETS: RefCell<Vec<Target>> = const { RefCell::new(Vec::new()) };
}

/// An output of a held dispatch: `words` dwords of `buffer` from host address `gpu` on, filled
/// with `value`.
struct Target {
    buffer: ID3D12Resource,
    gpu: u64,
    words: u32,
    value: u32,
}

/// The ray-traced shadow programs whose held outputs read as lit (1.0); every other held
/// output reads as all ones (a miss, the far end).
const LIT: [&str; 8] = [
    "0873f80dd84a3c5c", // RaytraceShadows_Mixed
    "17829ac71aab4e8d", // RTDistantShadowTraceTemporalUpsample4X32_Tiled
    "32ed072b9f845048", // LaserLightShadowRaytracing
    "559d9f0184e15fe3", // TraceShadowRays_Checkerboard
    "a1b20bc47e3c9597", // RTDistantShadowTrace32_Tiled
    "afeea48bbb9913ad", // RTDistantShadowTraceLeakPlugTemporalUpsample4X32_Tiled
    "e8c962358d862e3f", // RTDistantShadowTraceLeakPlug32_Tiled
    "f607780aa8e502d0", // IrradianceCache_ShadowTrace_WithFar
];

/// The fallback dword of an output of program `hash`.
fn fill_value(hash: &str) -> u32 {
    if LIT.contains(&hash) { 0x3F80_0000 } else { 0xFFFF_FFFF }
}

/// Dwords filled of one output at most: one dispatch of [`MOST_GROUPS`] groups of 64 threads
/// (16 MiB). A root view has no size: what is left of the title's buffer from its address on
/// is bound, and the program's output lies at its start.
const MOST_WORDS: u64 = MOST_GROUPS as u64 * 64;

/// The dwords of an output of `bytes` bytes at host address `gpu` that are filled, if any: whole
/// dwords from a dword-aligned address, at most [`MOST_WORDS`].
fn fill_words(gpu: u64, bytes: u64) -> Option<u32> {
    if gpu == 0 || gpu % 4 != 0 {
        return None;
    }
    let words = (bytes / 4).min(MOST_WORDS);
    (words > 0).then_some(words as u32)
}

/// At the start of a bind: no dispatch held, nothing recorded.
pub(crate) fn hold_reset() {
    HELD.with(|h| h.set(false));
    TARGETS.with(|t| t.borrow_mut().clear());
}

/// The bind on this thread is of a held dispatch that fills its outputs: the caller does not
/// run it ([`take_fill`]) and drops a draw.
pub(crate) fn hold_marked() -> bool {
    HELD.with(Cell::get)
}

/// A held dispatch of program `hash` goes on with its bind so that its outputs are recorded
/// (`super::structure`, `super::heap_structures`).
pub(super) fn mark_held(hash: &str) {
    HELD.with(|h| h.set(true));
    VALUE.with(|v| v.set(fill_value(hash)));
}

/// Records an output of the held dispatch being bound, if one is: the title buffer's host copy
/// `buffer`, `bytes` bytes from host address `gpu` on (`crate::draw`, at a root view the
/// program writes).
pub(crate) fn hold_record(buffer: &ID3D12Resource, gpu: u64, bytes: u64) {
    if !hold_marked() {
        return;
    }
    let Some(words) = fill_words(gpu, bytes) else { return };
    let value = VALUE.with(Cell::get);
    TARGETS.with(|t| t.borrow_mut().push(Target { buffer: buffer.clone(), gpu, words, value }));
}

/// Whether the dispatch just bound on this thread is held: if so its recorded outputs are
/// filled with their fallbacks on `list` (our pass: the caller sets the title's compute
/// pipeline again) and it is not run. Takes the mark.
pub(crate) fn take_fill(list: &HostList) -> bool {
    if !HELD.with(|h| h.replace(false)) {
        return false;
    }
    let targets = TARGETS.with(|t| std::mem::take(&mut *t.borrow_mut()));
    if !targets.is_empty() {
        fill(list, &targets);
    }
    true
}

/// Our pass that writes `value` into the first `words` dwords at `u0`, the threads stepping by
/// the threads dispatched.
const FILL: &str = r"
cbuffer C : register(b0) { uint words; uint value; uint step; };
RWByteAddressBuffer outb : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    for (uint i = id.x; i < words; i += step) outb.Store(i * 4u, value);
}
";

fn fill_pass() -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| pass(&host()?.device, "held outputs' fallbacks", FILL, &FILL_ROOT)).as_ref()
}

/// Fills `targets` on `list`, behind and before a UAV barrier on each buffer.
fn fill(list: &HostList, targets: &[Target]) {
    let Some(p) = fill_pass() else { return };
    p.bind(list);
    for t in targets {
        let groups = t.words.div_ceil(64).clamp(1, MOST_GROUPS);
        let constants = [t.words, t.value, groups * 64];
        // SAFETY: an open list; the buffer lives while the list holds its host copy (the bind
        // that recorded it kept it).
        unsafe {
            list.list.ResourceBarrier(&[uav_barrier_for(&t.buffer)]);
            list.list.SetComputeRoot32BitConstants(0, 3, constants.as_ptr().cast(), 0);
            list.list.SetComputeRootUnorderedAccessView(1, t.gpu);
            list.list.Dispatch(groups, 1, 1);
            list.list.ResourceBarrier(&[uav_barrier_for(&t.buffer)]);
        }
        list.keep(&t.buffer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hold_switch() {
        assert_eq!(frames_wanted(None, true), 60);
        assert_eq!(frames_wanted(None, false), 0);
        assert_eq!(frames_wanted(Some("0"), true), 0);
        assert_eq!(frames_wanted(Some(" 90 "), false), 90);
        assert_eq!(frames_wanted(Some("x"), true), 60);
    }

    #[test]
    fn held_from_the_first_frame_and_never_again() {
        // The first dispatch that traces, at frame 100: held until 160.
        assert_eq!(hold_at(None, 100, 60), (100, true));
        assert_eq!(hold_at(Some(100), 159, 60), (100, true));
        assert_eq!(hold_at(Some(100), 160, 60), (100, false));
        // A pause, the map or a loading screen (frames without a trace) holds nothing.
        assert_eq!(hold_at(Some(100), 221, 60), (100, false));
        assert_eq!(hold_at(Some(100), 5000, 60), (100, false));
        // Off.
        assert_eq!(hold_at(None, 5, 0), (5, false));
    }

    #[test]
    fn the_hold_starts_again_after_a_loading_screen_but_not_after_a_menu() {
        // The first frame that traces.
        assert!(rearm(100, u64::MAX, 0));
        // Tracing every frame, or a short gap.
        assert!(!rearm(101, 100, 0));
        assert!(!rearm(130, 100, 5_000));
        // A long pause menu, map or minimized window: no world was loaded.
        assert!(!rearm(2_000, 100, 0));
        assert!(!rearm(2_000, 100, HOLD_WORLD_BUILDS - 1));
        // A loading screen.
        assert!(rearm(2_000, 100, HOLD_WORLD_BUILDS));
    }

    #[test]
    fn the_fallbacks() {
        // The shadow programs read as lit, every other output as all ones.
        assert_eq!(fill_value("559d9f0184e15fe3"), 0x3F80_0000);
        assert_eq!(fill_value("f607780aa8e502d0"), 0x3F80_0000);
        assert_eq!(fill_value("07c93bfb77fecebb"), 0xFFFF_FFFF);
        // Whole dwords from a dword-aligned address, 16 MiB at most.
        assert_eq!(fill_words(0x1000, 10), Some(2));
        assert_eq!(fill_words(0x1000, 3), None);
        assert_eq!(fill_words(0x1002, 64), None);
        assert_eq!(fill_words(0, 64), None);
        assert_eq!(fill_words(0x1000, 1 << 40), Some(MOST_WORDS as u32));
    }

    /// The fill compiles as the host compiles our passes, with as many root constants as its
    /// cbuffer has.
    #[test]
    fn the_fill_compiles_with_its_root_constants() {
        use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
        use windows::Win32::Graphics::Direct3D::ID3DBlob;
        use windows::core::{PCSTR, s};
        let line = FILL.lines().find(|l| l.starts_with("cbuffer C")).expect("a cbuffer C");
        assert_eq!(line.matches("uint ").count() as u32, FILL_ROOT.constants());
        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        // SAFETY: a static source and literals live for the call; out pointers ours.
        let res = unsafe {
            D3DCompile(
                FILL.as_ptr().cast(),
                FILL.len(),
                PCSTR::null(),
                None,
                None,
                s!("main"),
                s!("cs_5_1"),
                0,
                0,
                &mut code,
                Some(&mut errors),
            )
        };
        let text = errors.map(|e| {
            // SAFETY: the blob's own bytes.
            let b = unsafe { std::slice::from_raw_parts(e.GetBufferPointer().cast::<u8>(), e.GetBufferSize()) };
            String::from_utf8_lossy(b).into_owned()
        });
        assert!(res.is_ok(), "the fill does not compile: {res:?} {text:?}");
    }

    #[test]
    fn a_bind_that_is_not_held_records_nothing() {
        hold_reset();
        assert!(!hold_marked());
        mark_held("559d9f0184e15fe3");
        assert!(hold_marked());
        assert_eq!(VALUE.with(Cell::get), 0x3F80_0000);
        hold_reset();
        assert!(!hold_marked());
        assert!(TARGETS.with(|t| t.borrow().is_empty()));
    }
}
