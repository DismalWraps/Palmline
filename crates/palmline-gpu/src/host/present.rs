//! Presenting: the swap chain, the title's window and its size, and what a present returned.

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::Interface;

use super::{FINISHED, Host, transition};
use super::card_clock::present_ahead;
use super::host_list::HostList;
use super::host_window::{apply_startup_display_mode, window};
use super::landing::{WHY_SYNC, late, settle_now};
use super::meter::Meter;
use super::pace;
use super::mapped::on_wine;
use super::device::is_uma_if_ready;
use super::retiring::retire;

/// The swap chain formats a presented texture can be copied into: its own
/// family's.
pub(crate) fn swap_format(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format.0 {
        27..=32 => DXGI_FORMAT_R8G8B8A8_UNORM,
        87 | 90 | 91 => DXGI_FORMAT_B8G8R8A8_UNORM,
        23..=25 => DXGI_FORMAT_R10G10B10A2_UNORM,
        9..=14 => DXGI_FORMAT_R16G16B16A16_FLOAT,
        _ => return None,
    })
}

const BUFFERS: u32 = 2;

/// The swap chain's back buffers: Streamline's count when it owns the swap
/// chain, else [`swap_buffers`] of `PALMLINE_SWAP_BUFFERS` and of frame
/// generation as the settings ask for it (`settings.ini`, the menu or
/// `PALMLINE_FRAME_GENERATION`) or run it.
fn buffers() -> u32 {
    if crate::slfg::ready() {
        return crate::slfg::buffers();
    }
    static ASKED: OnceLock<Option<u32>> = OnceLock::new();
    let asked = *ASKED.get_or_init(|| {
        let asked = asked_buffers(std::env::var("PALMLINE_SWAP_BUFFERS").ok().as_deref());
        let (least, most) = (SWAP_BUFFERS.start(), SWAP_BUFFERS.end());
        match &asked {
            AskedBuffers::OutOfRange(n) => tracing::warn!(
                "PALMLINE_SWAP_BUFFERS: {n} is outside {least} to {most}, {} back buffers are used",
                asked.count().unwrap_or(BUFFERS)
            ),
            AskedBuffers::NotANumber(text) => tracing::warn!(
                "PALMLINE_SWAP_BUFFERS: {text:?} is not a number of back buffers from {least} to {most}, \
                 ignored"
            ),
            AskedBuffers::Unset | AskedBuffers::Count(_) => {}
        }
        asked.count()
    });
    swap_buffers(
        asked,
        on_wine() && is_uma_if_ready(),
        frame_generation_wanted(),
    )
}

/// The swap chain's back buffers as it is made now ([`buffers`]), for how far
/// the title's frames run ahead of the card (`crate::slotfree`).
pub(crate) fn back_buffers() -> u32 {
    buffers()
}

/// Whether frame generation runs or the settings ask for it.
pub(crate) fn frame_generation_wanted() -> bool {
    generation_wanted(
        crate::dlssfg::generated_each(),
        crate::dlssfg::asked_count(),
    )
}

/// Whether frame generation counts for the back buffers: `running` frames
/// generated to each of the title's now, `asked` asked for by the settings.
pub(crate) fn generation_wanted(running: u32, asked: u32) -> bool {
    running > 0 || asked > 0
}

/// The back buffers for a swap chain palmline owns: the count `PALMLINE_SWAP_BUFFERS`
/// asked for, else 3 on a Wine UMA host with frame generation
/// ([`frame_generation_wanted`]), which avoids waits to acquire a back buffer
/// there, else 2.
pub(crate) fn swap_buffers(asked: Option<u32>, wine_uma: bool, generating: bool) -> u32 {
    asked.unwrap_or(if wine_uma && generating { 3 } else { BUFFERS })
}

/// The back buffers `PALMLINE_SWAP_BUFFERS` can ask for.
const SWAP_BUFFERS: std::ops::RangeInclusive<u32> = 2..=4;

/// What `PALMLINE_SWAP_BUFFERS` says ([`asked_buffers`]).
#[derive(Debug, PartialEq)]
pub(crate) enum AskedBuffers {
    /// Unset or empty.
    Unset,
    /// A count in [`SWAP_BUFFERS`].
    Count(u32),
    /// A number outside [`SWAP_BUFFERS`]: the nearest count in it is used.
    OutOfRange(u32),
    /// Text that is no number: ignored.
    NotANumber(String),
}

impl AskedBuffers {
    /// The back buffers to make, if the variable gives a count.
    pub(crate) fn count(&self) -> Option<u32> {
        match *self {
            AskedBuffers::Count(n) => Some(n),
            AskedBuffers::OutOfRange(n) => {
                Some(n.clamp(*SWAP_BUFFERS.start(), *SWAP_BUFFERS.end()))
            }
            AskedBuffers::Unset | AskedBuffers::NotANumber(_) => None,
        }
    }
}

/// What the `PALMLINE_SWAP_BUFFERS` value `text` says.
pub(crate) fn asked_buffers(text: Option<&str>) -> AskedBuffers {
    let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) else {
        return AskedBuffers::Unset;
    };
    match text.parse::<u32>() {
        Ok(n) if SWAP_BUFFERS.contains(&n) => AskedBuffers::Count(n),
        Ok(n) => AskedBuffers::OutOfRange(n),
        Err(_) => AskedBuffers::NotANumber(text.to_owned()),
    }
}

/// Whether the swap chain was made to present without waiting for the
/// screen's refresh and with tearing allowed (the system says it can:
/// `DXGI_FEATURE_PRESENT_ALLOW_TEARING`). A present that names it goes to the
/// screen when it is made, which a screen of variable refresh follows
/// (G-SYNC, FreeSync); one that does not is held to the fixed refresh, in a
/// window as on the whole screen. Set where the swap chain is made, and
/// where it is made again or resized ([`SwapChainPolicy::publish`]); each
/// presenter keeps the flag its own swap chain was made with
/// (`Presenter::tearing`), which its resizes and presents name.
pub(super) static TEARING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Whether the swap chain is larger than its window's monitor (then it is
/// made without tearing).
static OVERSIZED_SWAPCHAIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The window shown in was moved or the display changed (`alt_enter`): the
/// next present compares the swap chain with its monitor again.
pub(super) static MONITOR_CHANGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The swap chain's window (its `HWND`), 0 before the swap chain is made.
static PRESENT_WINDOW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// The swap chain's size now, `w << 32 | h`: set where it is made and at
/// every resize.
pub(super) static OUTPUT_SIZE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How an `output`-sized picture is shown in a `client`-sized window, if it
/// is scaled down there along either axis: the scale of each axis (at most
/// 1, what is kept of its samples) and the share of the picture's pixels
/// beyond what the window shows, 1 - kept width x kept height. The swap
/// chain resamples its whole picture into the client area
/// (`DXGI_SCALING_STRETCH`, the default), each axis by itself: nothing is cut
/// off, but along an axis it scales down, fewer samples are shown than were
/// made. A 3840x2160 picture in a 5120x1440 window is scaled up across and
/// to two thirds down: a third more pixels made than shown.
pub(super) fn downscaled(output: (u32, u32), client: (u32, u32)) -> Option<(f64, f64, f64)> {
    let (ow, oh) = output;
    let (cw, ch) = client;
    if ow == 0 || oh == 0 || cw == 0 || ch == 0 || (ow <= cw && oh <= ch) {
        return None;
    }
    let kept = |c: u32, o: u32| (f64::from(c) / f64::from(o)).min(1.0);
    let (kw, kh) = (kept(cw, ow), kept(ch, oh));
    Some((kw, kh, 1.0 - kw * kh))
}

/// The largest of the `offered` output sizes (by pixels) that a `client`-sized
/// window shows whole, if one does.
pub(crate) fn fitting_size(offered: &[(u32, u32)], client: (u32, u32)) -> Option<(u32, u32)> {
    offered
        .iter()
        .copied()
        .filter(|&(w, h)| w > 0 && h > 0 && w <= client.0 && h <= client.1)
        .max_by_key(|&(w, h)| u64::from(w) * u64::from(h))
}

/// The warning for frame generation making `output`-sized frames shown in a
/// `client`-sized window, if it scales them down (#2445). Its advice names
/// a size the resolution setting takes (`offered`, its choices): the
/// largest the window shows whole, or that none does. A window's client
/// area is seldom one of them (a framed window is the screen less its
/// title bar), and `PALMLINE_RESOLUTION` refuses other sizes.
pub(crate) fn oversized_generation_warning(output: (u32, u32), client: (u32, u32), offered: &[(u32, u32)]) -> Option<String> {
    let (kw, kh, surplus) = downscaled(output, client)?;
    let advice = match fitting_size(offered, client) {
        Some((w, h)) => format!("Set the output to a size the window shows whole: PALMLINE_RESOLUTION={w}x{h} or the F1 Resolution row"),
        None if offered.is_empty() => "Set the output to a size no larger than the window: PALMLINE_RESOLUTION or the F1 Resolution row".to_owned(),
        None => "No output size the title offers fits in this window: make the window larger, or use borderless or fullscreen".to_owned(),
    };
    Some(format!(
        "frame generation is making {}x{} frames shown in a {}x{} window, which scales them down (to {:.0}% of their width and {:.0}% of their height): {:.0}% of each generated frame's pixels are made beyond what the window shows, and generating them can lower the frame rate instead of raising it. {advice} (#2445)",
        output.0,
        output.1,
        client.0,
        client.1,
        kw * 100.0,
        kh * 100.0,
        surplus * 100.0,
    ))
}

/// `f` run with this thread aware of each monitor's DPI, so that what it
/// reads and sets of windows and monitors is in their own pixels (as the
/// swap chain's are, whatever the process declared of itself: one that
/// declared nothing is told a monitor scaled by its DPI). The thread's
/// earlier awareness is put back after.
pub(super) fn with_per_monitor_dpi<T>(f: impl FnOnce() -> T) -> T {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetThreadDpiAwarenessContext(context: isize) -> isize;
    }
    /// `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
    const PER_MONITOR: isize = -4;
    struct Restore(isize);
    impl Drop for Restore {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: the calling thread's earlier DPI awareness.
                unsafe { SetThreadDpiAwarenessContext(self.0) };
            }
        }
    }
    // SAFETY: the documented pseudo-handle; it applies to this thread only.
    let _restore = Restore(unsafe { SetThreadDpiAwarenessContext(PER_MONITOR) });
    f()
}

/// The rectangle of the monitor nearest to window `hwnd`, in its own
/// pixels, if it can be read.
pub(super) fn monitor_rect_pixels(hwnd: HWND) -> Option<RECT> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    with_per_monitor_dpi(|| {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: the system checks the handle and fills the monitor's information.
        unsafe { GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) }
            .as_bool()
            .then_some(info.rcMonitor)
    })
}

/// The width and height of `rect`.
pub(super) fn pixel_size(rect: RECT) -> (u32, u32) {
    (rect.right.abs_diff(rect.left), rect.bottom.abs_diff(rect.top))
}

/// The client area of window `hwnd` in its own pixels (as the swap chain's
/// are, whatever DPI awareness the process declared), if it can be read.
fn client_size(hwnd: isize) -> Option<(u32, u32)> {
    let mut rect = RECT::default();
    // SAFETY: a plain query; the window may be gone, which only fails it.
    let read = with_per_monitor_dpi(|| unsafe { GetClientRect(HWND(hwnd as *mut std::ffi::c_void), &mut rect).is_ok() });
    read.then(|| {
        (
            (rect.right - rect.left).max(0) as u32,
            (rect.bottom - rect.top).max(0) as u32,
        )
    })
}

/// The decision [`frames_generated`] acts on, with every input explicit so
/// it can be tested without the statics or a window: `hwnd` is
/// `PRESENT_WINDOW` (0 before the swap chain is made), `size` is
/// `OUTPUT_SIZE` (`w << 32 | h`, 0 before the swap chain has a size),
/// `client` is that window's client area as read by [`client_size`]
/// (`None` when it cannot be read), and `offered` is the resolution
/// setting's choices. No window, no size, or no client: nothing to say.
/// Otherwise [`oversized_generation_warning`] decides, and it too says
/// nothing when the window shows the output whole (the supported case).
pub(crate) fn generation_warning(
    hwnd: isize,
    size: u64,
    client: Option<(u32, u32)>,
    offered: &[(u32, u32)],
) -> Option<String> {
    if hwnd == 0 || size == 0 {
        return None;
    }
    let output = ((size >> 32) as u32, size as u32);
    client.and_then(|client| oversized_generation_warning(output, client, offered))
}

/// Called when frame generation made a frame: once a run, warns if the
/// swap chain is larger than the window it is shown in
/// ([`generation_warning`]), the window read every 256th frame
/// (it may be resized, or made the whole screen, while frames are made).
pub(crate) fn frames_generated() {
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if SAID.load(Ordering::Relaxed) || !CALLS.fetch_add(1, Ordering::Relaxed).is_multiple_of(256) {
        return;
    }
    let (hwnd, size) = (
        PRESENT_WINDOW.load(Ordering::Relaxed),
        OUTPUT_SIZE.load(Ordering::Relaxed),
    );
    let client = (hwnd != 0 && size != 0).then(|| client_size(hwnd)).flatten();
    if let Some(warning) = generation_warning(hwnd, size, client, crate::output_mode::output_sizes())
        && !SAID.swap(true, Ordering::Relaxed)
    {
        tracing::warn!("{warning}");
    }
}

/// Whether an `output`-sized swap chain is larger than a `monitor`-sized
/// monitor along either axis.
pub(super) fn is_oversized(output: (u32, u32), monitor: (u32, u32)) -> bool {
    output.0 > monitor.0 || output.1 > monitor.1
}

/// Whether a swap chain is larger than its monitor, and so whether it is
/// made with tearing: a swap chain larger than its monitor never is (a
/// 3840x2160 one on a 2560x1440 monitor at 240 Hz over DSC showed no
/// signal at Alt+Enter with it).
#[derive(Clone, Copy)]
struct SwapChainPolicy {
    oversized: bool,
    tearing: bool,
}

impl SwapChainPolicy {
    /// For an `output`-sized swap chain on a `monitor`-sized monitor (if it
    /// is known), where the system and the setting allow tearing
    /// (`allow_tearing`).
    fn new(output: (u32, u32), monitor: Option<(u32, u32)>, allow_tearing: bool) -> Self {
        let oversized = monitor.is_some_and(|size| is_oversized(output, size));
        Self { oversized, tearing: allow_tearing && !oversized }
    }

    /// What becomes of a swap chain made with tearing or not
    /// (`created_with_tearing`, which a resize cannot change) whose buffers
    /// change or not (`buffers_changed`).
    fn resize_action(self, created_with_tearing: bool, buffers_changed: bool) -> ResizeAction {
        if self.tearing != created_with_tearing {
            ResizeAction::Recreate
        } else if buffers_changed {
            ResizeAction::Resize
        } else {
            ResizeAction::Keep
        }
    }

    /// Made known to the rest of the layer, once the swap chain it is for
    /// was made or resized.
    fn publish(self) {
        OVERSIZED_SWAPCHAIN.store(self.oversized, Ordering::Relaxed);
        TEARING.store(self.tearing, Ordering::Relaxed);
    }
}

/// What a present does with the swap chain it has ([`SwapChainPolicy::resize_action`]).
#[derive(Debug, PartialEq, Eq)]
enum ResizeAction {
    Keep,
    Resize,
    Recreate,
}

#[cfg(test)]
mod swap_chain_policy_tests {
    use super::{ResizeAction, SwapChainPolicy, is_oversized};

    #[test]
    fn creation_resize_and_present_agree_on_tearing() {
        use super::{DXGI_PRESENT_ALLOW_TEARING, DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING, present_flags, swap_chain_flags};
        for tearing in [true, false] {
            assert_eq!(swap_chain_flags(tearing).0, if tearing { DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 } else { 0 });
            assert_eq!(present_flags(tearing).0, if tearing { DXGI_PRESENT_ALLOW_TEARING.0 } else { 0 });
        }
    }

    #[test]
    fn resolution_crossings_recreate_in_both_directions() {
        let monitor = Some((2560, 1440));
        let native = SwapChainPolicy::new((2560, 1440), monitor, true);
        let larger = SwapChainPolicy::new((3840, 2160), monitor, true);
        assert_eq!(larger.resize_action(native.tearing, true), ResizeAction::Recreate);
        assert_eq!(native.resize_action(larger.tearing, true), ResizeAction::Recreate);
        assert_eq!(native.resize_action(true, true), ResizeAction::Resize);
    }

    #[test]
    fn moving_the_same_buffers_to_another_monitor_can_require_recreation() {
        let output = (2560, 1440);
        for smaller in [(1920, 1440), (2560, 1080)] {
            assert!(is_oversized(output, smaller));
            let policy = SwapChainPolicy::new(output, Some(smaller), true);
            assert_eq!(policy.resize_action(true, false), ResizeAction::Recreate);
        }
        assert!(!is_oversized(output, output));
        let native = SwapChainPolicy::new(output, Some(output), true);
        assert_eq!(native.resize_action(false, false), ResizeAction::Recreate);
        assert_eq!(native.resize_action(true, false), ResizeAction::Keep);
    }

    #[test]
    fn disabled_tearing_stays_disabled_across_monitor_bounds() {
        for (monitor, oversized) in [(Some((1920, 1080)), true), (Some((3840, 2160)), false), (None, false)] {
            let policy = SwapChainPolicy::new((2560, 1440), monitor, false);
            assert_eq!(policy.oversized, oversized);
            assert!(!policy.tearing);
            assert_eq!(policy.resize_action(false, true), ResizeAction::Resize);
            assert_eq!(policy.resize_action(false, false), ResizeAction::Keep);
        }
    }
}

/// The swap chain's flags, at its making and at every resize (which must
/// name them again): those it was made with.
fn swap_chain_flags(tearing: bool) -> DXGI_SWAP_CHAIN_FLAG {
    if tearing { DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING } else { DXGI_SWAP_CHAIN_FLAG(0) }
}

/// The flags of a present at interval 0 to a swap chain made with tearing
/// or not ([`TEARING`]).
pub(super) fn present_flags(tearing: bool) -> DXGI_PRESENT {
    if tearing { DXGI_PRESENT_ALLOW_TEARING } else { DXGI_PRESENT(0) }
}

pub(super) struct Presenter {
    /// Declared before `swap_chain` so AMD's proxy context disables and drains
    /// before the underlying swap-chain COM reference is released.
    fsr_proxy: Option<crate::fsrfg::Proxy>,
    swap_chain: IDXGISwapChain3,
    /// Whether the system has tearing and the setting allows it, whatever
    /// the monitor's size.
    allow_tearing: bool,
    /// Whether the swap chain was made with tearing (a resize cannot change it).
    tearing: bool,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    copy: HostList,
    /// With presents sent ahead ([`late`]): a list for each
    /// present in the air, and the submission it last flew as (it is used
    /// again once that one has finished).
    ahead: Vec<(HostList, u64)>,
    hwnd: HWND,
    meter: Meter,
    /// Intel's proxy (`crate::xefg`) is the swap chain.
    intel: bool,
    /// What Intel's tags in lists sent ahead read (`crate::xefg::tag`), each
    /// with the submission of the list: let go once that one has finished,
    /// not when the list is used again, so the input copies come free for
    /// the next frames.
    kept: Vec<(u64, crate::xefg::Keep)>,
    /// Presents shown at an even pace ([`pace`], `PALMLINE_PRESENT_PACE=1`).
    pace: pace::Pace,
}

impl Presenter {
    /// Shows the present held back for an even pace ([`pace`]): its copy
    /// was sent in the frame's place among the submissions, and the back
    /// buffer holds it. Counted by the frame meter now. `release` is the
    /// turn Present takes against a warm pipeline's release.
    fn show_held(&mut self, held: pace::Held, release: &super::submit::WarmPipelineRelease) {
        let _zone = palmline_tracy::zone!("swap chain Present (held for the pace)");
        let called = std::time::Instant::now();
        // SAFETY: our own live swap chain, under the presenter's lock.
        let result = release.present(|| unsafe { self.swap_chain.Present(0, present_flags(self.tearing)) });
        presented(result);
        if held.flown != 0 {
            present_ahead(held.flown, held.air, called.elapsed());
        }
        self.pace.shown(std::time::Instant::now());
        self.meter.frame(self.hwnd, None);
    }
}

/// How long a retirement or resize of Intel's swap chain waits for the
/// graphics queue at most.
const XEFG_IDLE: std::time::Duration = std::time::Duration::from_secs(2);

/// A visible top-level window of this process: the one the title made, if
/// it made one.
/// Whether `hwnd` still names a window (`IsWindow`).
pub(crate) fn window_alive(hwnd: HWND) -> bool {
    // SAFETY: `IsWindow` takes any handle and only asks whether it is a window.
    unsafe { IsWindow(Some(hwnd)) }.as_bool()
}

///
/// Native mods run in this process too and can make top-level windows of
/// their own: a trainer's overlay, or a warning dialog left open while the
/// swap chain is made, which then got the picture while the title's window
/// stayed white. The title's top-level windows are the ones its
/// `CreateWindowEx` made ([`title_window_made`]), and those win. Another
/// window is taken only while the title has made none at all, and only one
/// that can be a game's window (not a tool, no-activate or click-through
/// window, not a standard dialog, at least 320x200). While the title's
/// window exists but is not shown yet, no other window is taken: the layer
/// makes its own, as it does without mods.
fn title_window() -> Option<HWND> {
    #[derive(Default)]
    struct Found {
        title: Option<HWND>,
        other: Option<HWND>,
        title_hidden: bool,
    }
    extern "system" fn visit(hwnd: HWND, found: LPARAM) -> windows::core::BOOL {
        let mut process = 0;
        // SAFETY: a window handle from the enumeration; `found` is ours.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut process));
            if process != windows::Win32::System::Threading::GetCurrentProcessId() {
                return true.into();
            }
            let found = &mut *(found.0 as *mut Found);
            let made = made_by_title(hwnd);
            if !IsWindowVisible(hwnd).as_bool() {
                found.title_hidden |= made;
                return true.into();
            }
            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let mut class = [0u16; 16];
            let len = GetClassNameW(hwnd, &mut class).max(0) as usize;
            let dialog = is_dialog_class(&class[..len.min(class.len())]);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            match window_candidate(made, ex_style, dialog, client.right - client.left, client.bottom - client.top) {
                WindowCandidate::Title => {
                    found.title = Some(hwnd);
                    return false.into();
                }
                WindowCandidate::Other if found.other.is_none() => found.other = Some(hwnd),
                _ => {}
            }
        }
        true.into()
    }
    let mut found = Found::default();
    // SAFETY: the callback only writes `found`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut found as isize)) };
    let chosen = pick_window(found.title, found.other, found.title_hidden);
    if found.title.is_none() && found.other.is_some() {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            if chosen.is_some() {
                tracing::info!("swap chain: the title made no window yet; using another window of this process");
            } else {
                tracing::info!("swap chain: the title's window is not shown yet; not using another window of this process");
            }
        });
    }
    chosen
}

/// The top-level windows the title made, by handle, until they are gone.
static TITLE_MADE: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// Called by the title's `CreateWindowEx` for each top-level window it made:
/// the swap chain goes into such a window before any other of the process.
pub fn title_window_made(hwnd: *mut std::ffi::c_void) {
    if hwnd.is_null() {
        return;
    }
    let mut made = TITLE_MADE.lock().unwrap_or_else(|e| e.into_inner());
    if !made.contains(&(hwnd as usize)) {
        made.push(hwnd as usize);
    }
}

fn made_by_title(hwnd: HWND) -> bool {
    TITLE_MADE.lock().unwrap_or_else(|e| e.into_inner()).contains(&(hwnd.0 as usize))
}

/// The title's shown window, else another plausible window of this process,
/// but only while the title has no window at all (`title_hidden`: it has one
/// that is not shown yet).
fn pick_window<T>(title: Option<T>, other: Option<T>, title_hidden: bool) -> Option<T> {
    title.or(if title_hidden { None } else { other })
}

#[derive(Debug, PartialEq, Eq)]
enum WindowCandidate {
    /// Made by the title.
    Title,
    /// Not the title's, but could be a game's window.
    Other,
    /// A tool, overlay or dialog window (a mod's): never presented to.
    No,
}

/// The smallest client area a window the title did not make must have to be
/// presented to.
const MIN_FOREIGN_WINDOW: (i32, i32) = (320, 200);

/// The class of a standard Win32 dialog (`MessageBox`, `DialogBox`): `#32770`.
fn is_dialog_class(class: &[u16]) -> bool {
    class.iter().copied().eq("#32770".encode_utf16())
}

fn window_candidate(made: bool, ex_style: u32, dialog: bool, width: i32, height: i32) -> WindowCandidate {
    if made {
        WindowCandidate::Title
    } else if dialog
        || ex_style & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0) != 0
        || width < MIN_FOREIGN_WINDOW.0
        || height < MIN_FOREIGN_WINDOW.1
    {
        WindowCandidate::No
    } else {
        WindowCandidate::Other
    }
}

#[cfg(test)]
mod title_window_tests {
    use super::*;

    #[test]
    fn a_mod_window_is_never_presented_to() {
        // A trainer's hidden 1x1 menu and 64x64 overlay windows.
        assert_eq!(window_candidate(false, 0, false, 1, 1), WindowCandidate::No);
        assert_eq!(window_candidate(false, 0, false, 64, 64), WindowCandidate::No);
        assert_eq!(window_candidate(false, WS_EX_TOOLWINDOW.0, false, 2560, 1440), WindowCandidate::No);
        assert_eq!(
            window_candidate(false, WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0, false, 2560, 1440),
            WindowCandidate::No
        );
        // A mod's 720x420 warning dialog, larger than the size floor.
        assert_eq!(window_candidate(false, 0, true, 720, 420), WindowCandidate::No);
        assert_eq!(window_candidate(false, 0, false, 2458, 1353), WindowCandidate::Other);
    }

    #[test]
    fn a_mod_window_never_beats_a_title_window_not_shown_yet() {
        assert_eq!(pick_window(None, Some(2), true), None);
        assert_eq!(pick_window(None, Some(2), false), Some(2));
        assert_eq!(pick_window(Some(1), Some(2), true), Some(1));
        assert_eq!(pick_window::<u8>(None, None, false), None);
    }

    #[test]
    fn the_titles_window_wins_whatever_its_shape() {
        assert_eq!(window_candidate(true, 0, false, 2458, 1353), WindowCandidate::Title);
        assert_eq!(window_candidate(true, WS_EX_TOOLWINDOW.0, true, 1, 1), WindowCandidate::Title);
    }

    #[test]
    fn only_the_dialog_class_counts_as_a_dialog() {
        let utf16 = |s: &str| s.encode_utf16().collect::<Vec<_>>();
        assert!(is_dialog_class(&utf16("#32770")));
        assert!(!is_dialog_class(&utf16("#3277")));
        assert!(!is_dialog_class(&utf16("#327700")));
        assert!(!is_dialog_class(&utf16("PalmlineWindow")));
        assert!(!is_dialog_class(&[]));
    }

    #[test]
    fn a_window_the_title_made_is_known_until_it_is_gone() {
        let hwnd = 0x5eed_0001usize as *mut std::ffi::c_void;
        assert!(!made_by_title(HWND(hwnd)));
        title_window_made(hwnd);
        title_window_made(hwnd);
        assert!(made_by_title(HWND(hwnd)));
        window_destroyed(hwnd);
        assert!(!made_by_title(HWND(hwnd)));
    }
}

/// The window the swap chain shows the picture in; 0 before there is one.
pub(super) static SHOWN_IN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The window the swap chain presents into, or null before there is one.
pub fn presentation_hwnd() -> *mut std::ffi::c_void {
    SHOWN_IN.load(Ordering::Acquire) as *mut _
}

/// Retire a presentation window on `WM_NCDESTROY`, before the next Present.
/// A helper's destruction or a late notification for the previous window
/// must leave the current presentation window alone.
pub fn window_destroyed(hwnd: *mut std::ffi::c_void) {
    clear_if_shown(&SHOWN_IN, HWND(hwnd));
    TITLE_MADE.lock().unwrap_or_else(|e| e.into_inner()).retain(|&made| made != hwnd as usize);
}

fn clear_if_shown(shown: &std::sync::atomic::AtomicUsize, hwnd: HWND) {
    let _ = shown.compare_exchange(hwnd.0 as usize, 0, Ordering::Release, Ordering::Relaxed);
}

/// Whether a close request targets the swap chain's window. During startup
/// or replacement, use the same visible window the presenter would pick.
pub fn is_title_window(hwnd: *mut std::ffi::c_void) -> bool {
    matches_title_window(HWND(hwnd), &SHOWN_IN, title_window)
}

fn matches_title_window(
    hwnd: HWND,
    shown: &std::sync::atomic::AtomicUsize,
    startup_window: impl FnOnce() -> Option<HWND>,
) -> bool {
    let recorded = || {
        let raw = shown.load(Ordering::Acquire);
        (raw != 0).then_some(HWND(raw as *mut _))
    };
    let target = recorded().or_else(|| {
        let candidate = startup_window();
        // The renderer can publish a swap chain while EnumWindows runs.
        recorded().or(candidate)
    });
    target == Some(hwnd)
}

#[test]
fn a_replacement_can_close_before_the_next_present() {
    use std::sync::atomic::AtomicUsize;

    let old = HWND(std::ptr::without_provenance_mut(1));
    let new = HWND(std::ptr::without_provenance_mut(2));
    let shown = AtomicUsize::new(old.0 as usize);

    // A close can arrive after destruction and before Present records the replacement.
    clear_if_shown(&shown, old);
    assert!(matches_title_window(new, &shown, || Some(new)));
    assert!(!matches_title_window(old, &shown, || Some(new)));

    // A late cleanup of the old window cannot erase a newer publication.
    shown.store(new.0 as usize, Ordering::Release);
    clear_if_shown(&shown, old);
    assert!(matches_title_window(new, &shown, || None));
}

#[test]
fn close_follows_the_presenter_during_startup_and_window_changes() {
    use std::sync::atomic::AtomicUsize;

    // Opaque handle values. No window hierarchy or global presenter is needed.
    let title = HWND(std::ptr::without_provenance_mut(1));
    let other = HWND(std::ptr::without_provenance_mut(2));
    let shown = AtomicUsize::new(0);
    assert!(!matches_title_window(title, &shown, || None));
    assert!(matches_title_window(title, &shown, || Some(title)));
    assert!(!matches_title_window(other, &shown, || Some(title)));

    // A newly recorded window takes priority over the startup candidate.
    assert!(!matches_title_window(other, &shown, || {
        shown.store(title.0 as usize, Ordering::Release);
        Some(other)
    }));
    let unexpected = || panic!("a recorded HWND should skip enumeration");
    assert!(matches_title_window(title, &shown, unexpected));
    assert!(!matches_title_window(other, &shown, unexpected));
    shown.store(other.0 as usize, Ordering::Release);
    assert!(!matches_title_window(title, &shown, unexpected));
    assert!(matches_title_window(other, &shown, unexpected));
    shown.store(0, Ordering::Release);
    assert!(matches_title_window(title, &shown, || Some(title)));
}

/// What ends the run when the window the picture is shown in is gone and no
/// other window of the process takes its place ([`on_window_gone`]): the
/// runtime's (`palmline-hle` lifecycle: the title suspended as the console
/// ends it, the pipeline cache saved, the process ended). None: such a run
/// goes on in a window of the layer's own, as before.
static ON_WINDOW_GONE: OnceLock<fn()> = OnceLock::new();

/// Sets what ends the run when the window the picture is shown in is gone
/// for good.
pub fn on_window_gone(end: fn()) {
    let _ = ON_WINDOW_GONE.set(end);
}

/// Since when the window the picture was shown in is destroyed with no other
/// window of the process to show it in (None: it is not, or one came).
static LOST_SINCE: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// How long the presents wait, after the window shown in was destroyed, for
/// the title to make another before the run ends. The title replaces its
/// first window early in a run (#1325, at frame 3), and the new one may not
/// be visible yet when the old one is found gone.
const WINDOW_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

/// The frames after which a window lost is no longer the title replacing its
/// first one ([`WINDOW_GRACE`]).
const SETTLED_FRAMES: u64 = 300;

/// What a present does about its swap chain once the window it was made for
/// is gone ([`after_loss`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterLoss {
    /// Make the swap chain (no window was lost, or the title has one again).
    Make,
    /// Show nothing yet: the title may still make its next window.
    Wait,
    /// The window is gone for good: the run ends.
    End,
}

/// What a present does with no swap chain: `since`, when the window shown
/// in was found destroyed with none to take its place (cleared once the
/// title has a window again, `has_window`), and `now`.
fn after_loss(
    since: &mut Option<std::time::Instant>,
    has_window: bool,
    now: std::time::Instant,
) -> AfterLoss {
    let Some(lost) = *since else {
        return AfterLoss::Make;
    };
    if has_window {
        *since = None;
        return AfterLoss::Make;
    }
    if now.duration_since(lost) < WINDOW_GRACE {
        AfterLoss::Wait
    } else {
        AfterLoss::End
    }
}

/// The window the picture was shown in was destroyed and none of the process
/// took its place within [`WINDOW_GRACE`] (a session change, a close that
/// reached the title's own procedure, the layer's own window closed): the run
/// ends through the runtime's ending ([`on_window_gone`]) rather than going on
/// with a fresh window nobody asked for, or none at all, with the launcher
/// still saying the game is open. Not through `std::process::exit`, whose DLL
/// teardown would run while frame generation's threads still use what it tears
/// down. Asked once; the ending returns at once, and the presents meanwhile
/// show nothing.
fn window_gone(end: fn()) {
    static ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if ASKED.swap(true, Ordering::AcqRel) {
        return;
    }
    tracing::error!(
        seconds = WINDOW_GRACE.as_secs(),
        "present: the game window is gone and no other took its place; ending the title"
    );
    end();
}

/// Client-area dimensions (`[width, height]`) of the window the swap chain presents into.
pub(crate) fn shown_client_size() -> Option<[u32; 2]> {
    let hwnd = HWND(SHOWN_IN.load(Ordering::Acquire) as *mut _);
    if hwnd.0.is_null() {
        return None;
    }
    let mut rc = RECT::default();
    // SAFETY: plain client-rect query on the presentation window.
    if unsafe { GetClientRect(hwnd, &mut rc) }.is_err() {
        return None;
    }
    let w = (rc.right - rc.left).max(0) as u32;
    let h = (rc.bottom - rc.top).max(0) as u32;
    (w > 0 && h > 0).then_some([w, h])
}

/// The DPI of the monitor the picture's window is on, and the height of the
/// window's client area in that monitor's pixels: for the size of what the
/// layer draws over the picture (`crate::overlay`). Asked as a thread that
/// knows each monitor's DPI, whatever the process declared of itself (one
/// that declared nothing is told 96 and a client area scaled to match).
pub(crate) fn shown_dpi() -> Option<(u32, u32)> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetThreadDpiAwarenessContext(context: isize) -> isize;
    }
    #[link(name = "shcore")]
    unsafe extern "system" {
        fn GetDpiForMonitor(monitor: *mut std::ffi::c_void, kind: u32, x: *mut u32, y: *mut u32) -> i32;
    }
    /// `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
    const PER_MONITOR: isize = -4;
    /// `MDT_EFFECTIVE_DPI`.
    const EFFECTIVE: u32 = 0;
    let hwnd = HWND(SHOWN_IN.load(Ordering::Acquire) as *mut _);
    if hwnd.0.is_null() {
        return None;
    }
    // SAFETY: plain queries of a window of this process; the thread's
    // context is put back as it was.
    unsafe {
        let was = SetThreadDpiAwarenessContext(PER_MONITOR);
        let (mut x, mut y) = (0u32, 0u32);
        let asked = GetDpiForMonitor(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST).0, EFFECTIVE, &mut x, &mut y);
        let mut client = RECT::default();
        let sized = GetClientRect(hwnd, &mut client);
        if was != 0 {
            SetThreadDpiAwarenessContext(was);
        }
        (asked >= 0 && y > 0 && sized.is_ok() && client.bottom > client.top).then(|| (y, (client.bottom - client.top) as u32))
    }
}

/// The result of a swap chain's Present, and whether it took the picture:
/// only `S_OK` does. Every other result is not a shown picture, the other
/// success codes too (`DXGI_STATUS_OCCLUDED`,
/// `DXGI_STATUS_MODE_CHANGE_IN_PROGRESS` and the like are positive and show
/// nothing). Only a present that took the picture is counted as one: the
/// overlay's presents here, frame generation's by what this returns. The
/// meter's frames and `crate::queue`'s frame index are counts of the
/// title's frames and do not follow it. A result other than `S_OK` is said
/// once for each result, since a swap chain that shows nothing says why
/// only there.
pub(crate) fn presented(result: windows::core::HRESULT) -> bool {
    if took(result) {
        crate::overlay::perf::presented();
        return true;
    }
    static SAID: Mutex<Vec<i32>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if !said.contains(&result.0) {
        said.push(result.0);
        tracing::warn!(
            result = format_args!("{:#010x}", result.0 as u32),
            message = %result.message(),
            "swap chain: Present did not plainly succeed (said once per result)"
        );
    }
    false
}

/// Whether a Present with this result took the picture ([`presented`]).
fn took(result: windows::core::HRESULT) -> bool {
    result.0 == 0
}

/// Before the swap chain is resized or made again: presents sent ahead and
/// frame generation can both hold back its buffers. Whether it may change
/// now: our frame generation drained in time ([`crate::dlssfg::before_resize`])
/// and Streamline let go of its buffers ([`crate::slfg::resizing`], not asked
/// when ours did not). If not, the presenter stays as it is for a retry and
/// this present shows nothing.
fn prepare_swap_chain_change() -> bool {
    settle_now(WHY_SYNC);
    prepare_swap_chain_change_with(
        || crate::dlssfg::before_resize().is_some(),
        crate::slfg::resizing,
        crate::dlssfg::for_streamline,
    )
}

fn prepare_swap_chain_change_with<T>(
    native_ready: impl FnOnce() -> bool,
    sl_ready: impl FnOnce() -> bool,
    take_frame: impl FnOnce(bool) -> Option<T>,
) -> bool {
    swap_chain_may_change_with(native_ready() && sl_ready(), take_frame)
}

/// Whether the swap chain may be made again or resized now, given whether
/// frame generation let go of its buffers. If not, this frame's inputs are
/// taken here (no tags follow), so the next frame has no earlier camera.
fn swap_chain_may_change_with<T>(released: bool, take_frame: impl FnOnce(bool) -> Option<T>) -> bool {
    if !released {
        let _ = take_frame(false);
    }
    released
}

/// What a present ends with: a present that showed nothing (`None`) lets
/// go of what was submitted for it, its frame generation inputs
/// (`discard_inputs`) and its colour without the interface
/// (`discard_hudless`), so that no later present takes them.
fn finish_present_step<T>(
    presented: Option<T>,
    discard_inputs: impl FnOnce(),
    discard_hudless: impl FnOnce(),
) -> Option<T> {
    // The presenter's lock is let go of by now; each step takes and lets go
    // of its own locks before the next.
    presented.or_else(|| {
        discard_inputs();
        discard_hudless();
        None
    })
}

/// Before the swap chain is made again: frame generation's presenting side
/// lets go of the old one (after any FSR proxy is disabled while its
/// interface resources are alive), and the window is no longer the one
/// shown in until a swap chain is made for it again.
fn retire_for_recreate(p: &mut Presenter) {
    let retired = crate::dlssfg::before_swap_chain_recreate(|| {
        // Also retire windows whose destruction we did not observe.
        window_destroyed(p.hwnd.0);
        if let Some(proxy) = p.fsr_proxy.as_mut() {
            proxy.disable(p.swap_chain.as_raw());
        }
    });
    debug_assert!(retired.is_some(), "frame generation is drained by prepare_swap_chain_change");
}

#[cfg(test)]
mod swap_chain_change_tests {
    use super::{finish_present_step, prepare_swap_chain_change_with, swap_chain_may_change_with};
    use crate::hudless::{Copied, discard_submitted_for_target, submit_copy, take_presented_copy};

    #[test]
    fn a_held_swap_chain_takes_this_frames_inputs_once() {
        let mut taken = Vec::new();
        assert!(!swap_chain_may_change_with(false, |enabled| {
            taken.push(enabled);
            None::<()>
        }));
        assert_eq!(taken, [false]);
        assert!(swap_chain_may_change_with(true, |_| -> Option<()> { panic!("a released swap chain keeps the frame") }));
    }

    #[test]
    fn a_native_timeout_never_asks_streamline_and_takes_the_frame_once() {
        let mut taken = Vec::new();
        let changed = prepare_swap_chain_change_with(
            || false,
            || panic!("Streamline is not asked to let go after our timeout"),
            |enabled| {
                taken.push(enabled);
                None::<()>
            },
        );
        assert!(!changed);
        assert_eq!(taken, [false]);
        let mut asked = false;
        assert!(!prepare_swap_chain_change_with(
            || true,
            || {
                asked = true;
                false
            },
            |_| None::<()>,
        ));
        assert!(asked);
        assert!(prepare_swap_chain_change_with(|| true, || true, |_| -> Option<()> {
            panic!("a released swap chain keeps the frame")
        }));
    }

    #[test]
    fn only_a_skipped_present_discards_in_order() {
        let steps = std::cell::RefCell::new(Vec::new());
        let shown = finish_present_step(Some(false), || panic!("a shown frame keeps its inputs"), || {
            panic!("a shown frame keeps its colour")
        });
        assert_eq!(shown, Some(false));
        let skipped: Option<bool> =
            finish_present_step(None, || steps.borrow_mut().push("inputs"), || steps.borrow_mut().push("hudless"));
        assert_eq!(skipped, None);
        assert_eq!(steps.into_inner(), ["inputs", "hudless"]);
    }

    const A: usize = 1;
    const B: usize = 2;

    /// Copies of targets A and B: 20 (A) and 21 (B) submitted, 22 (A) recorded only.
    fn frame_20() -> (Vec<Copied<u32>>, Vec<Copied<u32>>) {
        let mut pending = vec![
            Copied { id: 20, target: A, texture: 720 },
            Copied { id: 21, target: B, texture: 721 },
            Copied { id: 22, target: A, texture: 722 },
        ];
        let mut submitted = Vec::new();
        submit_copy(&mut pending, &mut submitted, 20);
        submit_copy(&mut pending, &mut submitted, 21);
        (pending, submitted)
    }

    #[test]
    fn a_skipped_present_of_one_target_keeps_the_other_and_later_recordings() {
        for fresh in [true, false] {
            let (mut pending, mut submitted) = frame_20();
            // A's present is skipped (a failed resize or a timeout): its submitted colour goes.
            let skipped: Option<()> = finish_present_step(None, || {}, || {
                drop(discard_submitted_for_target(&mut submitted, A));
            });
            assert_eq!(skipped, None);
            // B's colour and A's recording not submitted yet stay.
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].id, 22);
            assert_eq!(take_presented_copy(&mut submitted, B).0, Some(721));
            // A's next present never takes the skipped frame's colour.
            if fresh {
                submit_copy(&mut pending, &mut submitted, 22);
            }
            assert_eq!(take_presented_copy(&mut submitted, A).0, fresh.then_some(722));
        }
    }
}

#[cfg(test)]
mod present_count_tests {
    use super::{presented, took};
    use windows::core::HRESULT;

    #[test]
    fn only_a_present_the_swap_chain_took_is_counted() {
        // DXGI_STATUS_OCCLUDED and DXGI_STATUS_MODE_CHANGE_IN_PROGRESS
        // (success codes that showed nothing) and DXGI_ERROR_DEVICE_REMOVED.
        // The count itself is the process's, which another test may raise:
        // it is read only where it has to have grown.
        for refused in [HRESULT(0x087A_0001), HRESULT(0x087A_0008), HRESULT(0x887A_0005_u32 as i32)] {
            assert!(!took(refused));
            assert!(!presented(refused));
        }
        assert!(took(HRESULT(0)));
        let before = crate::overlay::perf::presents();
        assert!(presented(HRESULT(0)));
        assert!(crate::overlay::perf::presents() > before);
    }
}

/// The release this executable was built as, for the window's caption and the log
/// (`palmline_core::build`: the repository's `VERSION` file, or `PALMLINE_BUILD` at compile time).
pub fn build_name() -> &'static str {
    palmline_core::build::name()
}

/// Computes the swap-chain back buffer's end-of-present transitions around
/// `overlay::record`: `(to_overlay, to_present)`, where `to_overlay` moves
/// `back` into `COPY_DEST` only when `overlay_shown` is true, and
/// `to_present` returns `back` to `PRESENT` from `COPY_DEST` (when the
/// overlay ran) or directly from `state` (otherwise).
fn present_back_end_transitions(
    state: D3D12_RESOURCE_STATES,
    overlay_shown: bool,
) -> (
    Option<(D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES)>,
    Option<(D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES)>,
) {
    if overlay_shown {
        let to_overlay =
            (state != D3D12_RESOURCE_STATE_COPY_DEST).then_some((state, D3D12_RESOURCE_STATE_COPY_DEST));
        // `overlay::record` expects `back` in `COPY_DEST` and leaves it there.
        let to_present = Some((D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PRESENT));
        (to_overlay, to_present)
    } else {
        let to_present =
            (state != D3D12_RESOURCE_STATE_PRESENT).then_some((state, D3D12_RESOURCE_STATE_PRESENT));
        (None, to_present)
    }
}

#[cfg(test)]
mod window_loss_tests {
    use super::{AfterLoss, WINDOW_GRACE, after_loss};
    use std::time::{Duration, Instant};

    #[test]
    fn no_window_lost_makes_the_swap_chain() {
        let mut since = None;
        assert_eq!(after_loss(&mut since, false, Instant::now()), AfterLoss::Make);
        assert_eq!(since, None);
    }

    #[test]
    fn a_lost_window_waits_for_the_titles_next_then_ends() {
        let lost = Instant::now();
        let mut since = Some(lost);
        assert_eq!(after_loss(&mut since, false, lost), AfterLoss::Wait);
        assert_eq!(after_loss(&mut since, false, lost + WINDOW_GRACE - Duration::from_millis(1)), AfterLoss::Wait);
        assert_eq!(after_loss(&mut since, false, lost + WINDOW_GRACE), AfterLoss::End);
        // Ended stays ended while no window comes.
        assert_eq!(after_loss(&mut since, false, lost + WINDOW_GRACE * 2), AfterLoss::End);
    }

    #[test]
    fn a_window_the_title_makes_in_time_takes_the_place_of_the_lost_one() {
        let lost = Instant::now();
        let mut since = Some(lost);
        assert_eq!(after_loss(&mut since, false, lost), AfterLoss::Wait);
        assert_eq!(after_loss(&mut since, true, lost + Duration::from_millis(50)), AfterLoss::Make);
        assert_eq!(since, None, "a later present makes nothing of the old loss");
        assert_eq!(after_loss(&mut since, false, lost + WINDOW_GRACE * 2), AfterLoss::Make);
    }
}

#[cfg(test)]
mod present_back_transitions_tests {
    use super::super::flights::{TexUse, Touch, meet};
    use super::*;
    use super::super::*;

    fn post_frame_back_state(whole: bool, drawn: bool, capture: bool) -> D3D12_RESOURCE_STATES {
        let mut state = D3D12_RESOURCE_STATE_PRESENT;
        if whole {
            state = D3D12_RESOURCE_STATE_COPY_DEST;
        }
        if drawn {
            state = D3D12_RESOURCE_STATE_RENDER_TARGET;
        }
        if capture && drawn {
            state = D3D12_RESOURCE_STATE_COPY_SOURCE;
        }
        state
    }

    #[test]
    fn skips_copy_dest_bounce_when_overlay_is_hidden() {
        for whole in [false, true] {
            for drawn in [false, true] {
                for capture in [false, true] {
                    let state = post_frame_back_state(whole, drawn, capture);

                    let hidden = present_back_end_transitions(state, false);
                    assert_eq!(hidden.0, None, "whole={whole} drawn={drawn} capture={capture}");
                    match (whole, drawn, capture) {
                        (_, true, true) => {
                            assert_eq!(hidden.1, Some((D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_PRESENT)));
                        }
                        (_, true, false) => {
                            assert_eq!(hidden.1, Some((D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT)));
                        }
                        (true, false, _) => {
                            assert_eq!(hidden.1, Some((D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PRESENT)));
                        }
                        (false, false, _) => {
                            assert_eq!(hidden.1, None);
                        }
                    }

                    let shown = present_back_end_transitions(state, true);
                    match (whole, drawn, capture) {
                        (true, false, _) => assert_eq!(shown.0, None),
                        _ => assert_eq!(shown.0, Some((state, D3D12_RESOURCE_STATE_COPY_DEST))),
                    }
                    assert_eq!(shown.1, Some((D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PRESENT)));
                }
            }
        }
    }

    #[test]
    fn ray_tracing_writes_are_ordered_across_queues_and_reads_are_not() {
        let none = Touch::default();
        let read = Touch { rt_read: true, ..Touch::default() };
        let write = Touch { rt_write: true, ..Touch::default() };
        let both = Touch { rt_read: true, rt_write: true, ..Touch::default() };
        // A build or copy meets a traversal or another build either way round.
        assert!(meet(&write, &read).order);
        assert!(meet(&read, &write).order);
        assert!(meet(&write, &write).order);
        assert!(meet(&both, &read).order);
        assert!(meet(&read, &both).order);
        // Two traversals, or ray tracing beside other work, stay apart.
        assert!(!meet(&read, &read).order);
        assert!(!meet(&write, &none).order);
        assert!(!meet(&none, &write).order);
        assert!(!meet(&read, &none).order);
        assert!(!meet(&none, &none).order);
    }

    #[test]
    fn present_touch_orders_compute_writes_to_presented_textures() {
        let mut present = Touch { from: 4, ..Touch::default() };
        present.textures.insert(0x1000, TexUse { write: false, bracket: true });
        present.textures.insert(0x2000, TexUse { write: false, bracket: true });

        let mut compute_writes_shown = Touch::default();
        compute_writes_shown.textures.insert(0x1000, TexUse { write: true, bracket: false });
        let shared = meet(&present, &compute_writes_shown);
        assert!(shared.order);
        assert!(shared.textures);

        let mut compute_writes_other = Touch::default();
        compute_writes_other.textures.insert(0x3000, TexUse { write: true, bracket: false });
        let disjoint = meet(&present, &compute_writes_other);
        assert!(!disjoint.order);
        assert!(!disjoint.textures);
    }
}

impl Host {
    /// Shows `shown`, a title texture's host copy, as frame `frame` (saved
    /// if captures are on), with the planes `over` laid over it in their
    /// order (`crate::planes`), at the selected output size or, without an
    /// override, the size of the largest plane. The title has handed them to the display, which
    /// on the host is the common layout (`crate::barriers`): the copy and
    /// the draws read them there, bracketed like any of the layer's own at
    /// a submission if they are not. `None` if nothing was shown; else, in
    /// diagnostics builds, whether the frame was black. A frame not shown
    /// lets go of what was submitted for it ([`finish_present_step`]).
    pub(crate) fn present(
        &self,
        shown: &crate::resource::HostTexture,
        over: &[std::sync::Arc<crate::resource::HostTexture>],
        frame: u64,
    ) -> Option<bool> {
        finish_present_step(
            self.present_frame(shown, over, frame),
            crate::dlssfg::discard_skipped_present,
            || crate::hudless::discard_skipped_present(&shown.texture),
        )
    }

    fn present_frame(
        &self,
        shown: &crate::resource::HostTexture,
        over: &[std::sync::Arc<crate::resource::HostTexture>],
        frame: u64,
    ) -> Option<bool> {
        let _zone = palmline_tracy::zone!("present: copy and Present");
        let texture = &shown.texture;
        // SAFETY: a live resource.
        let desc = unsafe { texture.GetDesc() };
        let Some(format) = swap_format(desc.Format) else {
            tracing::warn!(format = desc.Format.0, "present: a picture of this format cannot be presented");
            return None;
        };
        // The planes laid over the first, each with the format it is read
        // in: its own as the window has it.
        let over: Vec<(&crate::resource::HostTexture, DXGI_FORMAT, u32, u32)> = over
            .iter()
            .filter_map(|plane| {
                // SAFETY: a live resource.
                let of = unsafe { plane.texture.GetDesc() };
                let Some(viewed) = swap_format(of.Format) else {
                    static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                    if !ONCE.swap(true, Ordering::Relaxed) {
                        tracing::warn!(format = of.Format.0, "present: a plane of this format is not shown (said once)");
                    }
                    return None;
                };
                Some((&**plane, viewed, of.Width as u32, of.Height))
            })
            .collect();
        let own = (desc.Width as u32, desc.Height);
        let (width, height) = crate::output_mode::for_planes(own, over.iter().map(|p| (p.2, p.3)));
        if palmline_core::NATIVE_OUTPUT.get() == Some(&own) {
            static FIRST: std::sync::Once = std::sync::Once::new();
            FIRST.call_once(|| println!("resolution     title presented a {}x{} primary plane", own.0, own.1));
        }
        // The first plane is copied where it has the picture's size and no
        // exposure adjustment is active; otherwise it is drawn through `planes`.
        let whole = own == (width, height)
            && !crate::planes::exposure_active()
            && crate::planes::aspect_viewport([width, height]).is_none();
        if !over.is_empty() {
            static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !ONCE.swap(true, Ordering::Relaxed) {
                tracing::debug!(
                    first = ?own,
                    over = ?over.iter().map(|plane| (plane.2, plane.3)).collect::<Vec<_>>(),
                    picture = ?(width, height),
                    frame,
                    "present: the title presents more than one plane; the later ones are blended over the first"
                );
            }
        }
        let mut presenter = self.presenter.lock().unwrap_or_else(|e| e.into_inner());
        // The window the swap chain was made for can be destroyed after it
        // (#1325: the title's first window went at frame 3 and another took
        // its place). Presents to a dead window show nothing, so the visible
        // one stayed white: make the swap chain again for the current window.
        if let Some(p) = presenter.as_ref()
            // IsWindow alone can succeed for a recycled handle.
            && (SHOWN_IN.load(Ordering::Acquire) != p.hwnd.0 as usize || !window_alive(p.hwnd))
        {
            // As before a resize: nothing of ours still holds a back buffer.
            if !prepare_swap_chain_change() {
                return None;
            }
            tracing::warn!(
                hwnd = format_args!("{:p}", p.hwnd.0),
                frame,
                "swap chain: its window was destroyed; making it again for the title's current window"
            );
            if let Some(p) = presenter.as_mut() {
                retire_for_recreate(p);
            }
            let idle = !crate::xefg::active() || self.graphics_idle(XEFG_IDLE);
            *presenter = None;
            crate::rr::on_swap_chain_recreated();
            // Every proxy reference is gone with it; the card has settled.
            crate::xefg::retire("its window was destroyed", std::time::Duration::from_millis(500), idle);
            // Below, the swap chain is made again only for a window the title has. Not in
            // the run's first frames: the title replaces its first window there (#1325), and
            // its next one is made again wherever it is, as before.
            if ON_WINDOW_GONE.get().is_some() && frame >= SETTLED_FRAMES {
                *LOST_SINCE.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
            }
        }
        // Intel's swap chain takes no FP16/scRGB: made again as ours.
        if let Some(p) = presenter.as_ref()
            && p.intel
            && p.format != format
            && !crate::xefg::supports(format)
        {
            tracing::warn!(
                format = format.0,
                "XeSS frame generation: the title's format is not supported; palmline's own presentation takes over"
            );
            settle_now(WHY_SYNC);
            let idle = self.graphics_idle(XEFG_IDLE);
            let _ = crate::dlssfg::before_resize();
            SHOWN_IN.store(0, Ordering::Release);
            *presenter = None;
            crate::rr::on_swap_chain_recreated();
            crate::xefg::retire("an unsupported format", std::time::Duration::from_millis(500), idle);
            crate::xefg::refuse();
        }
        if presenter.is_none() {
            // After the window shown in was destroyed: not into a window of the layer's
            // own (`self.presenter` makes one where the title has none), only into the
            // title's next one, or the run ends.
            let after = {
                let mut since = LOST_SINCE.lock().unwrap_or_else(|e| e.into_inner());
                let has_window = since.is_some() && title_window().is_some();
                after_loss(&mut since, has_window, std::time::Instant::now())
            };
            match (after, ON_WINDOW_GONE.get()) {
                (AfterLoss::Make, _) | (_, None) => {}
                (AfterLoss::Wait, Some(_)) => return None,
                (AfterLoss::End, Some(&end)) => {
                    window_gone(end);
                    return None;
                }
            }
            *presenter = match self.presenter(width, height, format) {
                Ok(p) => Some(p),
                Err(e) => {
                    tracing::warn!(error = %e, "swap chain: not made");
                    return None;
                }
            };
        }
        // Whether the swap chain still fits its monitor: one larger than it
        // is made without tearing, and a resize cannot change that flag, so
        // a change of size or of monitor across that bound makes the swap
        // chain again. Read again periodically too: a title window the layer
        // does not see the messages of never says it was moved.
        let mut resize = None;
        if let Some(p) = presenter.as_ref() {
            let buffers_changed = (p.width, p.height, p.format) != (width, height, format);
            if buffers_changed || MONITOR_CHANGED.load(Ordering::Relaxed) || frame.is_multiple_of(64) {
                MONITOR_CHANGED.store(false, Ordering::Relaxed);
                let policy = match monitor_rect_pixels(p.hwnd) {
                    Some(rect) => SwapChainPolicy::new((width, height), Some(pixel_size(rect)), p.allow_tearing),
                    None => SwapChainPolicy { oversized: OVERSIZED_SWAPCHAIN.load(Ordering::Relaxed), tearing: p.tearing },
                };
                match policy.resize_action(p.tearing, buffers_changed) {
                    ResizeAction::Recreate => {
                        if !self.recreate_presenter(&mut presenter, width, height, format, frame) {
                            // A move between monitors may have been the only notice.
                            MONITOR_CHANGED.store(true, Ordering::Relaxed);
                            return None;
                        }
                    }
                    ResizeAction::Resize => resize = Some(policy),
                    // A move between monitors can change only the comparison when tearing is off.
                    ResizeAction::Keep => OVERSIZED_SWAPCHAIN.store(policy.oversized, Ordering::Relaxed),
                }
            }
        }
        let p = presenter.as_mut()?;
        if !p.kept.is_empty() {
            let finished = FINISHED.load(Ordering::Acquire);
            p.kept.retain(|(flown, _)| *flown > finished);
        }
        if let Some(policy) = resize {
            // Presents sent ahead hold back buffers until they have run.
            if !prepare_swap_chain_change() {
                return None;
            }
            if p.intel {
                // The lists that tagged have run (settled above); Intel's own
                // work on the queue it was given has too, or the resize waits
                // for a later present.
                if !self.graphics_idle(XEFG_IDLE) {
                    tracing::warn!("XeSS frame generation: the graphics queue did not finish in time; the resize waits");
                    return None;
                }
                p.kept.clear();
                crate::xefg::resizing();
            }
            if let Some(proxy) = p.fsr_proxy.as_mut() {
                proxy.disable(p.swap_chain.as_raw());
            }
            let count = buffers();
            // SAFETY: no back buffer is held; every submission was waited for.
            let resized = unsafe {
                p.swap_chain
                    .ResizeBuffers(count, width, height, format, swap_chain_flags(p.tearing))
            };
            match resized {
                Ok(()) => {
                    (p.width, p.height, p.format) = (width, height, format);
                    policy.publish();
                    OUTPUT_SIZE.store(
                        u64::from(width) << 32 | u64::from(height),
                        Ordering::Relaxed,
                    );
                    crate::hdr::apply_swap_chain(&p.swap_chain, format);
                    tracing::info!(
                        width,
                        height,
                        format = format.0,
                        buffers = count,
                        frame,
                        "swap chain: buffers made again for another size or format"
                    );
                    self.log_video_memory("right after the swap chain's buffers were made again");
                }
                Err(e) => {
                    tracing::warn!(error = %e, width, height, "swap chain: not resized");
                    return None;
                }
            }
        }
        // Frame generation shows the frame itself, behind the frames it
        // generates before it, unless the frame is read back at once.
        let read_now = crate::capture::wanted(frame) || crate::capture::listed(frame);
        let laid: Vec<crate::dlssfg::Over> = over.iter().map(|plane| (plane.0, plane.1)).collect();
        // Streamline's frame generation (`crate::slfg`): the swap chain is
        // its own and generates at our present; palmline's own stays out.
        let streamline = crate::slfg::live();
        // Intel's swap chain generates (`crate::xefg`): palmline's own frame
        // generation stays out, and the colour without the interface
        // (consumed at every present, as `crate::dlssfg::present` does) is
        // Intel's input.
        let intel = p.intel;
        let hudless = if intel { crate::hudless::presented(&shown.texture) } else { None };
        if !streamline
            && !intel
            && crate::dlssfg::present(
                self,
                &p.swap_chain,
                shown,
                &laid,
                [own.0, own.1],
                [width, height],
                format,
                read_now,
                p.fsr_proxy.as_mut(),
            )
        {
            let fsr_chain = p.fsr_proxy.as_ref().filter(|proxy| proxy.is_armed()).map(|_| &p.swap_chain);
            p.meter.frame(p.hwnd, fsr_chain);
            return Some(false);
        }
        if let Some(proxy) = p.fsr_proxy.as_mut() {
            proxy.disable(p.swap_chain.as_raw());
        }
        // A frame read back at once is shown as it is.
        let tag_now = intel && !read_now;
        // SAFETY: our swap chain, list and a live source texture.
        unsafe {
            let index = p.swap_chain.GetCurrentBackBufferIndex();
            let Ok(back) = p.swap_chain.GetBuffer::<ID3D12Resource>(index) else {
                return None;
            };
            // Sent ahead ([`late`]) unless the frame is to be
            // read back at once (a saved or listed frame): then a list of
            // its own, one whose last flight has finished or a new one.
            let mut air = 0;
            let slot = if late() && !read_now {
                let finished = FINISHED.load(Ordering::Acquire);
                air = p.ahead.iter().filter(|(_, flown)| *flown > finished).count() as u64;
                p.ahead.iter().position(|(_, flown)| *flown <= finished).or_else(|| {
                    let list = self.new_list().ok()?;
                    list.close();
                    p.ahead.push((list, 0));
                    Some(p.ahead.len() - 1)
                })
            } else {
                None
            };
            let copy = match slot {
                Some(i) => &p.ahead[i].0,
                None => &p.copy,
            };
            copy.reset();
            // The shown texture and the planes over it stay alive until this
            // list has run: the copy reads them, and with the list sent ahead
            // ([`late`]) the title can release a texture while a copy that
            // reads it is still to run on the card. The back buffer is not
            // kept: a resize (`ResizeBuffers`) wants no reference of ours left.
            copy.keep(&shown.texture);
            for plane in &over {
                copy.keep(&plane.0.texture);
            }
            let list = &copy.list;
            // Its card time under its own name; it goes with the
            // submission made of it below (`crate::cardzones::layer`).
            crate::cardzones::layer(list, false, "layer: the present's copy");
            let reads = if whole { crate::barriers::ACCESS_COPY_SOURCE } else { crate::barriers::ACCESS_SHADER_RESOURCE };
            let (mut read, mut unread) = crate::barriers::bracket(shown, reads);
            for plane in &over {
                let (there, from) = crate::barriers::bracket(plane.0, crate::barriers::ACCESS_SHADER_RESOURCE);
                read.extend(there);
                unread.extend(from);
            }
            crate::barriers::record_textures(list, &read);
            // The picture: the first plane, then the others over it. With
            // planes drawn, a saved frame is read from the picture.
            let drawn = !whole || !over.is_empty();
            let mut state = D3D12_RESOURCE_STATE_PRESENT;
            let to = |state: &mut D3D12_RESOURCE_STATES, next: D3D12_RESOURCE_STATES| {
                list.ResourceBarrier(&[transition(&back, *state, next)]);
                *state = next;
            };
            // Intel's inputs of this frame, recorded into this list: the list
            // first goes behind every compute flight in the air (the copies
            // may have been written there), and holds them until it has run.
            let kept = std::cell::RefCell::new(None);
            let capture_free = |back_state: D3D12_RESOURCE_STATES| {
                let matching = hudless.as_ref().filter(|h| {
                    let d = h.GetDesc();
                    (d.Width, d.Height, d.Format) == (u64::from(width), height, format)
                });
                self.xefg_order();
                *kept.borrow_mut() = match matching {
                    // The interface-free capture rests as a copy's destination.
                    Some(h) => crate::xefg::tag(&p.swap_chain, list, h, D3D12_RESOURCE_STATE_COPY_DEST, [width, height], true),
                    // The back buffer is the swap chain's until its buffers
                    // are made again, which waits for every list: never held
                    // here, or that resize fails.
                    None => crate::xefg::tag(&p.swap_chain, list, &back, back_state, [width, height], false),
                };
            };
            if intel && !tag_now {
                // A frame read back at once is not tagged: its inputs serve no
                // later present.
                crate::xefg::not_tagged(&p.swap_chain);
            }
            if whole {
                to(&mut state, D3D12_RESOURCE_STATE_COPY_DEST);
                list.CopyResource(&back, texture);
                if tag_now {
                    // The picture before any interface plane.
                    to(&mut state, D3D12_RESOURCE_STATE_COPY_SOURCE);
                    capture_free(state);
                }
            }
            if drawn {
                to(&mut state, D3D12_RESOURCE_STATE_RENDER_TARGET);
                if !whole {
                    crate::planes::record(self, list, &back, [width, height], format, texture, format, false);
                    if tag_now {
                        // Taken now, before the interface planes go over it.
                        capture_free(state);
                    }
                }
                for plane in &over {
                    crate::planes::record(self, list, &back, [width, height], format, &plane.0.texture, plane.1, true);
                }
            }
            let capture = crate::capture::wanted(frame)
                .then(|| {
                    if drawn {
                        to(&mut state, D3D12_RESOURCE_STATE_COPY_SOURCE);
                        crate::capture::read_back(&self.device, list, &back)
                    } else {
                        crate::capture::read_back(&self.device, list, texture)
                    }
                })
                .flatten();
            let overlay_shown = crate::overlay::shown();
            let (to_overlay, to_present) = present_back_end_transitions(state, overlay_shown);
            if let Some((before, after)) = to_overlay {
                debug_assert_eq!(before, state);
                list.ResourceBarrier(&[transition(&back, before, after)]);
            }
            // The layer's panel over the frame, if one shows.
            let overlay =
                if overlay_shown { crate::overlay::record(self, list, &back, format, width, height) } else { None };
            #[cfg(feature = "diagnostics")]
            let probe = if slot.is_some() { None } else { crate::capture::probe(&self.device, list, texture) };
            // Diagnostics: rows for the pass recorder's flash detector.
            #[cfg(feature = "diagnostics")]
            let rows = crate::passrec::rows(list, texture, frame);
            crate::barriers::record_textures(list, &unread);
            if let Some((before, after)) = to_present {
                list.ResourceBarrier(&[transition(&back, before, after)]);
            }
            crate::cardzones::layer_close(list);
            copy.close();
            let kept = match (slot, kept.into_inner()) {
                // Waited for: the list's own hold, let go at its next reset.
                (None, Some(kept)) => {
                    copy.hold(kept);
                    None
                }
                (_, kept) => kept,
            };
            let flown = match slot {
                Some(i) => {
                    let textures = std::iter::once(std::ptr::from_ref(shown) as usize)
                        .chain(over.iter().map(|plane| std::ptr::from_ref(plane.0) as usize));
                    let flown = self.execute_own(copy, textures);
                    p.ahead[i].1 = flown;
                    flown
                }
                None => {
                    self.execute(&[copy]);
                    0
                }
            };
            if let Some(kept) = kept {
                p.kept.push((flown, kept));
            }
            #[cfg(feature = "diagnostics")]
            crate::passrec::rows_sent(rows, flown);
            if let Some(panel) = overlay {
                // Until the list that copies from it has run.
                retire(panel);
            }
            if let Some((buffer, footprint)) = capture {
                crate::capture::save_read_back(frame, &buffer, &footprint);
            }
            // Ready early, and nothing reads the frame at the call: held back
            // for an even pace ([`pace`]); shown by the pace's thread when
            // due, or by the next present first. Never with frame generation
            // (its frames are not the title's, and its inputs are read at
            // the call), a swap chain of Streamline's or Intel's, Reflex's
            // markers around the call, or a frame read back at once.
            if pace::on() {
                let now = std::time::Instant::now();
                let paced = slot.is_some()
                    && !streamline
                    && !intel
                    && !crate::slfg::ready()
                    && !crate::xefg::active()
                    && crate::dlssfg::generated_each() == 0
                    && crate::dlssfg::running().is_none()
                    && !crate::reflex::active();
                let due = if paced {
                    p.pace.ready(now)
                } else {
                    p.pace.forget();
                    None
                };
                if let Some(due) = due
                    && pace::wake_at(due)
                {
                    p.pace.hold(pace::Held { frame, due, flown, air }, now);
                    return Some(false);
                }
            }
            {
                let _zone = palmline_tracy::zone!("swap chain Present");
                let called = std::time::Instant::now();
                if streamline {
                    // The frame's colour without the interface for DLSS-G. Where
                    // the interface is no plane of the present: the copy taken in
                    // front of its composite (`crate::hudless`), resting as a
                    // copy's destination. Where it is a plane laid over the
                    // first and the first is copied whole into the back buffer
                    // (in play the title lays it so, and the composite the
                    // capture waits for never runs): the first plane itself, in
                    // the common layout it rests in between the present's reads.
                    let copied = crate::hudless::presented(&shown.texture);
                    let hudless = if over.is_empty() {
                        copied.map(|t| (t, D3D12_RESOURCE_STATE_COPY_DEST))
                    } else if whole && crate::hudless::wanted() {
                        Some((shown.texture.clone(), D3D12_RESOURCE_STATE_COMMON))
                    } else {
                        None
                    };
                    crate::slfg::before_present(crate::reflex::presenting(), [width, height], hudless);
                }
                if intel {
                    crate::xefg::before_present(&p.swap_chain);
                }
                // With a present queue of its own (`crate::slfg::present_queue`)
                // that queue first waits on the card for every list sent to
                // the frames' queue so far, the present's copy last (sent and
                // signalled above, under the submission lock), and the swap
                // chain presents there: the hold Streamline puts on the
                // presenting queue while frame generation runs then falls on
                // that queue, not on the next frame's lists.
                if streamline && let Some(queue) = crate::slfg::present_queue() {
                    let value = self.signalled[crate::queues::GRAPHICS].load(Ordering::Acquire);
                    // (A queue and a fence of ours, at a value whose signal
                    // is on the graphics queue.)
                    if let Err(e) = queue.Wait(&self.fences[crate::queues::GRAPHICS], value) {
                        super::fail(format_args!("the present queue could not wait for the frame's copy ({e})"));
                    }
                }
                let result = self.presenting(|| p.swap_chain.Present(0, present_flags(p.tearing)));
                if intel {
                    crate::xefg::after_present(&p.swap_chain, result.is_ok());
                }
                presented(result);
                if streamline {
                    crate::slfg::after_present();
                }
                if flown != 0 {
                    present_ahead(flown, air, called.elapsed());
                }
            }
            if pace::on() {
                p.pace.shown(std::time::Instant::now());
            }
            // The meter counts the title's frames, whatever the swap chain
            // said of this one: its per-second sums are of the work done
            // for them, and under frame generation a frame is counted
            // before its present is made at all. What follows the swap
            // chain is the count of presents ([`presented`]).
            p.meter.frame(p.hwnd, None);
            #[cfg(feature = "diagnostics")]
            return Some(probe.is_some_and(|b| crate::capture::black(&b)));
            #[cfg(not(feature = "diagnostics"))]
            Some(false)
        }
    }

    /// Makes the swap chain again for the window it presents into, at
    /// `width` x `height` in `format`: its tearing flag, which a resize
    /// cannot change, no longer fits its size on its monitor. False if it
    /// may not change now (the presenter is kept for a retry) or no swap
    /// chain was made (there is no presenter; the next present makes one).
    fn recreate_presenter(
        &self,
        presenter: &mut Option<Presenter>,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
        frame: u64,
    ) -> bool {
        if presenter.is_none() || !prepare_swap_chain_change() {
            return false;
        }
        // Intel's work on the queue it was given has run, or the change waits.
        if crate::xefg::active() && !self.graphics_idle(XEFG_IDLE) {
            tracing::warn!("XeSS frame generation: the graphics queue did not finish in time; the swap chain is made again later");
            return false;
        }
        let Some(p) = presenter.as_mut() else { return false };
        let hwnd = p.hwnd;
        tracing::info!(
            width,
            height,
            frame,
            "swap chain: made again, its size on its monitor changes whether it may tear"
        );
        retire_for_recreate(p);
        *presenter = None;
        crate::rr::on_swap_chain_recreated();
        // Every proxy reference is gone with it; the card has settled.
        crate::xefg::retire("the swap chain is made again", std::time::Duration::from_millis(500), true);
        let made = self.create_presenter_for_hwnd(hwnd, width, height, format).or_else(|e| {
            tracing::warn!(error = %e, "swap chain: not made again for its window; a window to present into is chosen again");
            self.presenter(width, height, format)
        });
        match made {
            Ok(p) => {
                *presenter = Some(p);
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "swap chain: not made");
                false
            }
        }
    }

    /// A swap chain for the title's window (or one of the layer's own where
    /// the title has none), which then takes the display mode asked for at
    /// the start (`PALMLINE_DISPLAY_MODE`).
    fn presenter(
        &self,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> windows::core::Result<Presenter> {
        let hwnd = match title_window() {
            Some(hwnd) => hwnd,
            None => window(width, height)?,
        };
        let presenter = self.create_presenter_for_hwnd(hwnd, width, height, format)?;
        apply_startup_display_mode(presenter.hwnd);
        Ok(presenter)
    }

    /// A swap chain for window `hwnd`; what is known of it (its window, size
    /// and tearing) is made known only once it is made.
    fn create_presenter_for_hwnd(
        &self,
        hwnd: HWND,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> windows::core::Result<Presenter> {
        self.log_video_memory("right before the swap chain is made");
        // SAFETY: plain object creation for our window.
        unsafe {
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            // Presents that the screen's refresh does not hold, where the
            // system has them ([`TEARING`]).
            let mut tearing = windows::core::BOOL(0);
            let asked = factory.cast::<IDXGIFactory5>().and_then(|f| {
                f.CheckFeatureSupport(
                    DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                    std::ptr::from_mut(&mut tearing).cast(),
                    std::mem::size_of::<windows::core::BOOL>() as u32,
                )
            });
            let allow_tearing =
                asked.is_ok() && tearing.as_bool() && !palmline_core::switch::on("PALMLINE_NO_TEARING");
            // Never with tearing where the swap chain is larger than its monitor
            // ([`SwapChainPolicy`]).
            let monitor = monitor_rect_pixels(hwnd).map(pixel_size);
            let policy = SwapChainPolicy::new((width, height), monitor, allow_tearing);
            match monitor {
                Some((mw, mh)) if policy.oversized && allow_tearing => tracing::warn!(
                    "swap chain {width}x{height} is larger than the {mw}x{mh} monitor its window is on: made without \
                     tearing, so variable refresh (G-SYNC, FreeSync) is lost and the desktop composes and scales every \
                     frame while the window stays on that monitor; PALMLINE_WINDOW_POS=x,y opens the window on a \
                     monitor the size fits"
                ),
                Some((mw, mh)) => tracing::info!(
                    "swap chain {width}x{height} on a {mw}x{mh} monitor{}",
                    if policy.oversized { " (larger than the monitor: scaled down to show)" } else { "" }
                ),
                None => {}
            }
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: buffers(),
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                Flags: swap_chain_flags(policy.tearing).0 as u32,
                ..Default::default()
            };
            // Made before any swap chain: nothing after Intel's can fail and
            // leave its session standing without a presenter.
            let copy = self.new_list()?;
            copy.close();
            // With Streamline's frame generation: through its factory proxy
            // and on its queue proxy, so the swap chain is its proxy.
            let proxied = crate::slfg::swap_chain_factory(&factory).map(|(proxy, queue)| {
                proxy.CreateSwapChainForHwnd(&queue, hwnd, &desc, None, None).and_then(|s| s.cast::<IDXGISwapChain3>())
            });
            if proxied.is_some() && crate::xefg::wanted() {
                tracing::warn!("XeSS frame generation: Streamline's frame generation has the swap chain; Intel's is not made");
                crate::xefg::refuse();
            }
            // Intel's frame generation, asked for this run: its proxy owns the
            // window's swap chain, or ours is made as always.
            let intel = match proxied.is_none().then(|| {
                crate::xefg::swap_chain(&factory, &self.device, &self.queues[crate::queues::GRAPHICS], hwnd, &desc)
            }) {
                Some(crate::xefg::Made::Intel(chain)) => Some(chain),
                Some(crate::xefg::Made::Unsafe) => {
                    // The window may still be owned: no second swap chain.
                    return Err(windows::core::Error::new(
                        windows::Win32::Foundation::E_FAIL,
                        "XeSS frame generation left the window's swap chain in an unknown state",
                    ));
                }
                _ => None,
            };
            let is_intel = intel.is_some();
            let queue = &self.queues[crate::queues::GRAPHICS];
            let (swap_chain, fsr_proxy) = match (intel, proxied) {
                (Some(chain), _) => (chain, None),
                (None, Some(Ok(swap_chain))) => {
                    crate::slfg::swap_chain_made(true, None);
                    (swap_chain, None)
                }
                (None, Some(Err(e))) => {
                    crate::slfg::swap_chain_made(false, Some(&e));
                    (
                        factory
                            .CreateSwapChainForHwnd(queue, hwnd, &desc, None, None)?
                            .cast::<IDXGISwapChain3>()?,
                        None,
                    )
                }
                (None, None) => match crate::fsrfg::Proxy::create(self.is_amd(), &factory, queue, hwnd, &desc) {
                    Some((chain, proxy)) => (chain, Some(proxy)),
                    None => (
                        factory
                            .CreateSwapChainForHwnd(queue, hwnd, &desc, None, None)?
                            .cast::<IDXGISwapChain3>()?,
                        None,
                    ),
                },
            };
            crate::hdr::apply_swap_chain(&swap_chain, format);
            // DXGI's own Alt+Enter puts the swap chain into its full-screen
            // state, where a flip-model swap chain presents nothing until
            // its buffers are made again for the screen; ours follow the
            // title's picture. The layer takes the key itself
            // ([`alt_enter`]). On the factory the swap chain names as its
            // parent, which is the one whose association counts.
            let associated = swap_chain
                .GetParent::<IDXGIFactory1>()
                .or_else(|_| factory.cast::<IDXGIFactory1>())
                .and_then(|parent| parent.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER));
            if let Err(e) = associated {
                tracing::warn!(error = %e, "window: DXGI still handles Alt+Enter (its full-screen state shows nothing)");
            }
            policy.publish();
            PRESENT_WINDOW.store(hwnd.0 as isize, Ordering::Relaxed);
            OUTPUT_SIZE.store(
                u64::from(width) << 32 | u64::from(height),
                Ordering::Relaxed,
            );
            SHOWN_IN.store(hwnd.0 as usize, Ordering::Release);
            tracing::info!(
                width,
                height,
                format = format.0,
                buffers = desc.BufferCount,
                tearing = policy.tearing,
                "swap chain: presenting to a window"
            );
            self.log_video_memory("right after the swap chain is made");
            Ok(Presenter {
                fsr_proxy,
                swap_chain,
                allow_tearing,
                tearing: policy.tearing,
                width,
                height,
                format,
                copy,
                ahead: Vec::new(),
                hwnd,
                meter: Meter::new(),
                intel: is_intel,
                kept: Vec::new(),
                pace: pace::Pace::default(),
            })
        }
    }

    /// Before Intel's tags are recorded into a present's list: the graphics
    /// queue runs nothing sent from here on before every compute flight in
    /// the air (the frame's depth and motion vector copies may be written
    /// there). A wait on the queue, never on the CPU.
    fn xefg_order(&self) {
        let latest = self.flights(crate::queues::COMPUTE, 0, |flights, waited| {
            flights.iter().filter(|f| f.0 > waited).map(|f| f.0).max()
        });
        if let Some(Some(latest)) = latest {
            self.order(crate::queues::GRAPHICS, latest, crate::queues::WHY_SHARED);
        }
    }

    /// The present held back for an even pace ([`pace`]) is shown if its
    /// time has come; when it is due, if that is later. For the pace's
    /// thread.
    pub(super) fn show_held(&self) -> Option<std::time::Instant> {
        let mut presenter = self.presenter.lock().unwrap_or_else(|e| e.into_inner());
        let p = presenter.as_mut()?;
        let due = p.pace.due()?;
        if std::time::Instant::now() < due {
            return Some(due);
        }
        if let Some(held) = p.pace.take(false) {
            p.show_held(held, &self.warm_pipeline_release);
        }
        None
    }

    /// At the process's end: Intel's swap chain dropped after the card
    /// settled, then its contexts ended. Waits for the presenter's lock at
    /// most `limit`.
    pub(crate) fn xefg_end(&self, limit: std::time::Duration) {
        let deadline = std::time::Instant::now() + limit;
        let mut presenter = loop {
            match self.presenter.try_lock() {
                Ok(g) => break g,
                Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    tracing::warn!("XeSS frame generation: the presenter is busy at exit; its session is left to the process end");
                    return;
                }
            }
        };
        let mut idle = true;
        if presenter.as_ref().is_some_and(|p| p.intel) {
            settle_now(WHY_SYNC);
            idle = self.graphics_idle(XEFG_IDLE);
            SHOWN_IN.store(0, Ordering::Release);
            *presenter = None;
        }
        drop(presenter);
        crate::xefg::retire("the process ends", std::time::Duration::from_millis(200), idle);
    }

    /// Whether everything sent to the graphics queue so far, by us and by
    /// Intel's swap chain (which records its work on the queue it was given),
    /// has run: a fresh fence signalled on the queue, waited at most `limit`.
    /// False on a timeout or a removed device.
    fn graphics_idle(&self, limit: std::time::Duration) -> bool {
        use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
        // SAFETY: plain object creation, a signal on our queue, and a wait
        // on an event of ours that is closed after it.
        unsafe {
            let Ok(fence) = self.device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) else { return false };
            if self.queues[crate::queues::GRAPHICS].Signal(&fence, 1).is_err() {
                return false;
            }
            let done = |f: &ID3D12Fence| {
                let v = f.GetCompletedValue();
                v >= 1 && v != u64::MAX
            };
            if done(&fence) {
                return true;
            }
            let Ok(event) = CreateEventW(None, false, false, None) else { return false };
            let waited = fence.SetEventOnCompletion(1, event).is_ok()
                && WaitForSingleObject(event, limit.as_millis().min(u128::from(u32::MAX - 1)) as u32) == WAIT_OBJECT_0;
            let finished = waited && done(&fence);
            if finished {
                let _ = CloseHandle(event);
            } else {
                // The signal may still be queued: the fence and the event it
                // would set stay alive for the rest of the run.
                std::mem::forget(fence);
            }
            finished
        }
    }
}
