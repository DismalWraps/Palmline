//! The window: made by the host, borderless or windowed, and its message pump.

use std::sync::Mutex;
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use super::present::{
    MONITOR_CHANGED, OUTPUT_SIZE, SHOWN_IN, is_oversized, monitor_rect_pixels, pixel_size, window_destroyed,
    with_per_monitor_dpi,
};
use super::mapped::on_wine;
use std::sync::OnceLock;

/// A window of the given client size, owned by its own message thread.
pub(super) fn window(width: u32, height: u32) -> windows::core::Result<HWND> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("palmline-window".into())
        .spawn(move || {
            let made = make_window(width, height);
            let ok = made.is_ok();
            let _ = sender.send(made.map(|h| h.0 as usize));
            if ok {
                pump();
            }
        })
        .map_err(|_| windows::core::Error::empty())?;
    let hwnd = receiver
        .recv()
        .map_err(|_| windows::core::Error::empty())??;
    Ok(HWND(hwnd as *mut _))
}

/// Callback installed by the runtime (`palmline-hle`) to observe and optionally
/// consume Win32 messages delivered to the host presenter window.
pub type WindowMessageHandler = fn(*mut std::ffi::c_void, u32, usize, isize) -> bool;

static ON_PRESENTER_MESSAGE: std::sync::atomic::AtomicPtr<()> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

#[inline]
fn decode_presenter_message_handler(raw: *mut ()) -> Option<WindowMessageHandler> {
    if raw.is_null() {
        None
    } else {
        // SAFETY: `ON_PRESENTER_MESSAGE` only stores null or a valid
        // `WindowMessageHandler` function pointer cast to `*mut ()`.
        Some(unsafe { std::mem::transmute::<*mut (), WindowMessageHandler>(raw) })
    }
}

/// Atomically installs (or clears) the presenter window message handler,
/// returning any previously installed handler.
pub fn on_presenter_message(
    handler: Option<WindowMessageHandler>,
) -> Option<WindowMessageHandler> {
    let next = handler.map_or(std::ptr::null_mut(), |f| f as *mut ());
    decode_presenter_message_handler(ON_PRESENTER_MESSAGE.swap(next, Ordering::AcqRel))
}

/// Dispatches a presenter window message to the registered [`WindowMessageHandler`],
/// returning `true` when the handler consumed the message.
pub fn dispatch_presenter_message(
    hwnd: *mut std::ffi::c_void,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> bool {
    decode_presenter_message_handler(ON_PRESENTER_MESSAGE.load(Ordering::Acquire))
        .is_some_and(|handler| handler(hwnd, message, wparam, lparam))
}

fn handle_presenter_window_proc(
    hwnd: *mut std::ffi::c_void,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> bool {
    // Suppress keyboard menu activation (Alt / F10) so Windows never stalls
    // the presenter window thread in a modal menu loop (mirroring `lifecycle.rs`).
    if message == WM_SYSCOMMAND && (wparam & 0xFFF0) == SC_KEYMENU as usize {
        return true;
    }
    if alt_enter(hwnd, message, wparam, lparam) {
        return true;
    }
    dispatch_presenter_message(hwnd, message, wparam, lparam)
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCDESTROY {
        window_destroyed(hwnd.0);
    }
    if handle_presenter_window_proc(hwnd.0, message, wparam.0, lparam.0) {
        // A handled WM_SETCURSOR must return TRUE to stop child-window fallback.
        return LRESULT(isize::from(message == WM_SETCURSOR));
    }
    if erase_background(hwnd.0, message, wparam.0) {
        return LRESULT(1);
    }
    if erase_background(hwnd.0, message, wparam.0) {
        return LRESULT(1);
    }
    // SAFETY: the default handling for our window.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// For the procedure of a window the picture may be shown in (the title's,
/// through `palmline-hle`, or ours), before anything else sees `message`:
/// true if it is `WM_ERASEBKGND`, which is then answered here and goes no
/// further (the procedure returns 1, erased). The client area is filled
/// black in the device context the message names; without a usable
/// context or client rectangle nothing is erased and this is false.
///
/// The default procedure erases with the class's brush, and a title's
/// class may name `COLOR_WINDOW + 1`, white in the light theme. The window
/// is erased whenever part of it is uncovered again, as when Alt+Tab
/// brings it back, and what the brush paints can show until the swap
/// chain's next picture: SDR white over an HDR10 picture, most visible
/// where the title presents slowly, as on its pause screen. (After
/// larpcity/larp 0a93702, #2783, scratchyone, GPL-3.0.)
pub fn erase_background(hwnd: *mut std::ffi::c_void, message: u32, wparam: usize) -> bool {
    use std::sync::atomic::AtomicU32;
    use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, FillRect, GetStockObject, HBRUSH, HDC};
    if message != WM_ERASEBKGND {
        return false;
    }
    let hdc = HDC(wparam as *mut std::ffi::c_void);
    let mut client = RECT::default();
    // SAFETY: the device context and window the system named for this
    // message, on the window's thread; a stock brush, never deleted.
    unsafe {
        if hdc.is_invalid() || GetClientRect(HWND(hwnd), &mut client).is_err() {
            return false;
        }
        FillRect(hdc, &client, HBRUSH(GetStockObject(BLACK_BRUSH).0));
    }
    static SAID: AtomicU32 = AtomicU32::new(0);
    if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
        tracing::debug!(
            hwnd = format_args!("{hwnd:p}"),
            shown_in = hwnd as usize == SHOWN_IN.load(Ordering::Acquire),
            "window: background erased black, not with its class's brush (first 8 said)"
        );
    }
    true
}

/// For the procedure of a window (the title's, through `palmline-hle`, or
/// ours), before anything else sees `message`: true if it is Alt+Enter or
/// the deferred startup borderless message in the window the picture is
/// shown in, which then goes no further. The key
/// switches that window between how it was and a borderless window over
/// its monitor ([`switch_borderless`]). The swap chain is not touched: its
/// buffers keep the title's size and stretch to the window, as they do to
/// a window of any size, so neither the copy into them nor frame
/// generation (made for the picture's size) is told anything.
/// Private message posted from the render thread to switch `hwnd` to
/// borderless fullscreen safely on its own Win32 message-loop thread.
pub(super) const WM_APP_BORDERLESS: u32 = 0x8000 + 0x4C;

/// What the layer does after Alt+Enter switched the shown window, given
/// whether it is now borderless (`palmline-hle`'s settings keep the mode, so the
/// menu's row shows it and the next start opens in it). Only the key calls
/// it: the menu's own switch ([`set_borderless`]) and the start's do not.
static ON_ALT_ENTER: OnceLock<fn(bool)> = OnceLock::new();

/// Sets what Alt+Enter's switch is followed by.
pub fn on_alt_enter(switched: fn(bool)) {
    let _ = ON_ALT_ENTER.set(switched);
}
/// The window back as it was, if it is borderless ([`set_borderless`]).
const WM_APP_WINDOWED: u32 = 0x8000 + 0x4D;

/// What a window-mode message asks of the shown window, now borderless or
/// not (`borderless`, asked only for such a message): `Some(true)` to
/// switch, `Some(false)` to stay as it is (it is in the mode asked for
/// already), `None` for any other message.
fn mode_switch(message: u32, borderless: impl FnOnce() -> bool) -> Option<bool> {
    let wants_borderless = match message {
        WM_APP_BORDERLESS => true,
        WM_APP_WINDOWED => false,
        _ => return None,
    };
    Some(borderless() != wants_borderless)
}

/// Makes the shown window borderless over its monitor (`on`) or puts it
/// back as it was, as Alt+Enter does, on the window's own thread. False if
/// no window is shown yet.
pub fn set_borderless(on: bool) -> bool {
    let hwnd = SHOWN_IN.load(Ordering::Acquire);
    if hwnd == 0 {
        return false;
    }
    let message = if on { WM_APP_BORDERLESS } else { WM_APP_WINDOWED };
    // SAFETY: a plain post to the window the swap chain was made for.
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(HWND(hwnd as *mut std::ffi::c_void)),
            message,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        )
        .is_ok()
    }
}

/// The display mode asked for at the start
/// (`PALMLINE_DISPLAY_MODE=borderless|fullscreen|windowed`), for the window a
/// swap chain was just made for by choosing one. Posted to the window's own
/// thread, which owns the mode, so the render thread never waits on its
/// message loop. A swap chain made again for the same window keeps the
/// window's mode as it is.
pub(super) fn apply_startup_display_mode(hwnd: HWND) {
    let display_mode = std::env::var("PALMLINE_DISPLAY_MODE")
        .or_else(|_| std::env::var("DARNER_DISPLAY_MODE"))
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match display_mode.as_str() {
        "borderless" | "borderless-fullscreen" | "borderless_fullscreen" | "fullscreen" | "exclusive" => {
            // SAFETY: posts a mode request to the swap chain's window thread.
            let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_BORDERLESS, WPARAM(0), LPARAM(0)) };
            tracing::info!(
                mode = %display_mode,
                "display mode: borderless fullscreen queued on window thread"
            );
        }
        _ => {}
    }
}

pub fn alt_enter(hwnd: *mut std::ffi::c_void, message: u32, wparam: usize, lparam: isize) -> bool {
    if matches!(message, WM_WINDOWPOSCHANGED | WM_DISPLAYCHANGE | WM_DPICHANGED)
        && hwnd as usize == SHOWN_IN.load(Ordering::Acquire)
    {
        MONITOR_CHANGED.store(true, Ordering::Relaxed);
    }
    if hwnd as usize == SHOWN_IN.load(Ordering::Acquire)
        && let Some(switch) = mode_switch(message, || {
            WINDOWED.lock().unwrap_or_else(|e| e.into_inner()).is_some()
        })
    {
        if switch {
            switch_borderless(HWND(hwnd));
        }
        return true;
    }
    if message == WM_ACTIVATE && hwnd as usize == SHOWN_IN.load(Ordering::Acquire) {
        let topmost = WINDOWED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|w| w.hwnd == hwnd as usize && w.topmost);
        if topmost {
            let active = (wparam & 0xFFFF) != WA_INACTIVE as usize;
            let z_after = if active { HWND_TOPMOST } else { HWND_NOTOPMOST };
            // SAFETY: the shown window on its own thread; Z-order update only.
            unsafe {
                let _ = SetWindowPos(
                    HWND(hwnd),
                    Some(z_after),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
            }
        }
        return false;
    }
    // Alt held: bit 29 of the key's flags.
    const ALT: isize = 1 << 29;
    // The key was already down: a repeat.
    const REPEAT: isize = 1 << 30;
    const VK_RETURN: usize = 0x0D;
    let enter = match message {
        WM_SYSKEYDOWN => wparam == VK_RETURN,
        // The character the key makes, which the default procedure would
        // turn into the window menu's key.
        WM_SYSCHAR => wparam == usize::from(b'\r'),
        _ => false,
    };
    if !enter || lparam & ALT == 0 || hwnd as usize != SHOWN_IN.load(Ordering::Acquire) {
        return false;
    }
    if message == WM_SYSKEYDOWN && lparam & REPEAT == 0 {
        // On the window's own thread and synchronous: the style and place
        // are changed and `WINDOWED` updated before it returns (only the
        // menu's and the start's switches are posted, as `WM_APP_*`).
        switch_borderless(HWND(hwnd));
        report_key_switch(ON_ALT_ENTER.get());
    }
    true
}

/// Gives `switched` what the window is after the key's switch: borderless
/// while [`WINDOWED`] keeps how it was before. A switch that could not be
/// made leaves `WINDOWED` as it was, so the mode reported is the unchanged
/// one and nothing new is kept.
fn report_key_switch(switched: Option<&fn(bool)>) {
    let borderless = WINDOWED.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    if let Some(switched) = switched {
        switched(borderless);
    }
}


/// How a window was before [`switch_borderless`] made it cover its monitor.
struct Windowed {
    hwnd: usize,
    style: isize,
    ex_style: isize,
    placement: WINDOWPLACEMENT,
    topmost: bool,
}

// SAFETY: a window's handle as a number and plain values.
unsafe impl Send for Windowed {}

static WINDOWED: Mutex<Option<Windowed>> = Mutex::new(None);

/// What decides whether a borderless window stays a pixel short of its
/// monitor ([`Borderless::stays_short`]).
#[derive(Clone, Copy)]
pub(super) struct Borderless {
    /// `PALMLINE_BORDERLESS_EXACT`: always cover the whole monitor.
    pub(super) exact: bool,
    /// A swap chain bigger than the monitor, or `PALMLINE_NO_TEARING` /
    /// `PALMLINE_BORDERLESS_COMPOSED`.
    pub(super) composed: bool,
    /// Running under Wine ([`on_wine`]).
    pub(super) wine: bool,
}

impl Borderless {
    /// Whether the window stays a pixel short of its monitor (and topmost)
    /// so that DWM keeps it in Composed Flip. Never under Wine: there is no
    /// DWM, and winex11 marks a window full-screen
    /// (`_NET_WM_STATE_FULLSCREEN`) only if it covers its whole monitor; a
    /// window a pixel short of it is not, and without a frame it is also
    /// fixed in size, which window managers float.
    pub(super) fn stays_short(self) -> bool {
        !self.exact && !self.wine && self.composed
    }
}

/// Borderless window style: strips the overlapped frame, and under Wine/Proton
/// also sets `WS_POPUP` so Wayland/KWin/Hyprland compositors treat it as a true
/// borderless fullscreen surface without altering native Windows DWM
/// Direct/Composed Flip style bits.
///
/// Under Wine it also clears `WS_MAXIMIZE`: winex11 keeps a maximized window
/// `_NET_WM_STATE_MAXIMIZED` beside `_NET_WM_STATE_FULLSCREEN`. When the
/// window manager's full-screen size is not the monitor's (KWin at a scale
/// that does not divide the output, 3840 / 2.2), Wine drops full screen, the
/// manager maximizes the frameless window back over the monitor, and Wine asks
/// for full screen again, every few frames. The saved placement maximizes the
/// window again on the way back ([`switch_borderless`]).
fn borderless_style(style: isize, wine: bool) -> isize {
    let frame = WS_OVERLAPPEDWINDOW.0 as isize;
    let stripped = style & !frame;
    if wine {
        (stripped & !(WS_MAXIMIZE.0 as isize)) | (WS_POPUP.0 as isize)
    } else {
        stripped
    }
}

/// Restored windowed style: takes the saved style but preserves the window's
/// live `WS_VISIBLE` state so exiting borderless never hides a visible window.
fn restored_style(saved: isize, current: isize) -> isize {
    let visible = WS_VISIBLE.0 as isize;
    (saved & !visible) | (current & visible)
}

/// Makes `hwnd` a borderless window over the monitor it is on, or, if it
/// is one, puts back its frame, place and size. On the window's thread.
fn switch_borderless(hwnd: HWND) {
    // Not held while the window is moved: that sends it messages.
    let was = WINDOWED.lock().unwrap_or_else(|e| e.into_inner()).take();
    // SAFETY: our caller's window, on its own thread; plain calls on it.
    unsafe {
        if let Some(was) = was.filter(|w| w.hwnd == hwnd.0 as usize) {
            let current = GetWindowLongPtrW(hwnd, GWL_STYLE);
            SetWindowLongPtrW(hwnd, GWL_STYLE, restored_style(was.style, current));
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, was.ex_style);
            let _ = SetWindowPlacement(hwnd, &was.placement);
            // The frame put back is drawn; also drop HWND_TOPMOST if composed borderless set it.
            let (after, flags) = if was.topmost {
                (Some(HWND_NOTOPMOST), SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER | SWP_FRAMECHANGED)
            } else {
                (None, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED)
            };
            let _ = SetWindowPos(hwnd, after, 0, 0, 0, 0, flags);
            tracing::debug!("Alt+Enter: the window is back as it was");
            return;
        }
        let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let Some(m) = monitor_rect_pixels(hwnd).filter(|_| GetWindowPlacement(hwnd, &mut placement).is_ok()) else {
            tracing::warn!("Alt+Enter: the window's place or its monitor is not known; the window stays as it is");
            return;
        };
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let edges = (WS_EX_DLGMODALFRAME | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_STATICEDGE).0 as isize;
        SetWindowLongPtrW(hwnd, GWL_STYLE, borderless_style(style, on_wine()));
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style & !edges);
        // Only trim 1px off borderless height when the swap chain exceeds the monitor's
        // dimensions (or opted in via PALMLINE_NO_TEARING=1 / PALMLINE_BORDERLESS_COMPOSED=1),
        // keeping full monitor height for normal native-resolution / G-SYNC setups
        // (avoids Windows 11 taskbar auto-hide regressions). Opt out with PALMLINE_BORDERLESS_EXACT=1.
        // Never under Wine, where the trim stops the window counting as full-screen
        // ([`Borderless::stays_short`]); the three switches are then ignored.
        // The same switch words as the swap chain's `PALMLINE_NO_TEARING`.
        // The swap chain's size now against this monitor's: the comparison
        // kept at the swap chain's making may be of another monitor.
        let size = OUTPUT_SIZE.load(Ordering::Relaxed);
        let composed = is_oversized(((size >> 32) as u32, size as u32), pixel_size(m))
            || palmline_core::switch::on("PALMLINE_NO_TEARING")
            || palmline_core::switch::on("PALMLINE_BORDERLESS_COMPOSED");
        let short = Borderless {
            exact: palmline_core::switch::on("PALMLINE_BORDERLESS_EXACT"),
            composed,
            wine: on_wine(),
        }
        .stays_short();
        let borderless_h = if short {
            (m.bottom - m.top).saturating_sub(1)
        } else {
            m.bottom - m.top
        };
        // When `borderless_h` is 1 px shorter than the monitor to stay in DWM Composed Flip,
        // Windows Shell does not treat the window as fullscreen and leaves the taskbar on top.
        // Promote to HWND_TOPMOST while active (cleared on WM_ACTIVATE WA_INACTIVE for Alt+Tab).
        let z_after = if short { HWND_TOPMOST } else { HWND_TOP };
        // Its place and size in the same pixels as the monitor's above.
        let _ = with_per_monitor_dpi(|| {
            SetWindowPos(
                hwnd,
                Some(z_after),
                m.left,
                m.top,
                m.right - m.left,
                borderless_h,
                SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
            )
        });
        *WINDOWED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Windowed {
            hwnd: hwnd.0 as usize,
            style,
            ex_style,
            placement,
            topmost: short,
        });
        tracing::debug!(
            left = m.left,
            top = m.top,
            width = m.right - m.left,
            height = m.bottom - m.top,
            "Alt+Enter: the window covers its monitor, without a frame"
        );
    }
}

#[cfg(test)]
mod erase_tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetPixel, PatBlt, ReleaseDC,
        SelectObject, WHITENESS,
    };

    #[test]
    fn erase_background_answers_only_its_message_and_fills_black() {
        let hwnd = make_window(64, 48).expect("a window");
        // SAFETY: the test's own window and a memory device context, all
        // released before the test ends.
        unsafe {
            let screen = GetDC(Some(hwnd));
            let dc = CreateCompatibleDC(Some(screen));
            let bitmap = CreateCompatibleBitmap(screen, 64, 48);
            let old = SelectObject(dc, bitmap.into());
            assert!(PatBlt(dc, 0, 0, 64, 48, WHITENESS).as_bool());
            assert!(!erase_background(hwnd.0, WM_PAINT, dc.0 as usize));
            assert!(!erase_background(hwnd.0, WM_ERASEBKGND, 0), "no device context: nothing erased");
            assert_ne!(GetPixel(dc, 4, 4).0, 0, "other messages leave the surface alone");
            assert!(erase_background(hwnd.0, WM_ERASEBKGND, dc.0 as usize));
            assert_eq!(GetPixel(dc, 4, 4).0, 0, "erased black");
            assert!(PatBlt(dc, 0, 0, 64, 48, WHITENESS).as_bool());
            assert_eq!(SendMessageW(hwnd, WM_ERASEBKGND, Some(WPARAM(dc.0 as usize)), None), LRESULT(1));
            assert_eq!(GetPixel(dc, 4, 4).0, 0, "the layer's window procedure erases black");
            SelectObject(dc, old);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            ReleaseDC(Some(hwnd), screen);
            let _ = DestroyWindow(hwnd);
        }
    }
}

#[cfg(test)]
mod alt_enter_tests {
    use std::sync::atomic::{AtomicU8, Ordering};

    use super::{WINDOWED, WINDOWPLACEMENT, Windowed, report_key_switch};

    /// What the callback was last given: 0 nothing, 1 windowed, 2 borderless.
    static GIVEN: AtomicU8 = AtomicU8::new(0);

    /// Held by every test that writes or reads `WINDOWED`.
    pub(super) static WINDOWED_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn record(borderless: bool) {
        GIVEN.store(if borderless { 2 } else { 1 }, Ordering::SeqCst);
    }

    fn set_windowed(was: Option<Windowed>) {
        *WINDOWED.lock().unwrap_or_else(|e| e.into_inner()) = was;
    }

    fn a_window_before() -> Windowed {
        Windowed { hwnd: 1, style: 0, ex_style: 0, placement: WINDOWPLACEMENT::default(), topmost: false }
    }

    /// The callback gets the mode the window ended in: borderless after a
    /// switch to it, windowed after the way back, the unchanged mode after a
    /// switch that could not be made, and nothing is called without one.
    #[test]
    fn the_key_switch_reports_the_resulting_mode() {
        let _windowed = WINDOWED_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let switched: fn(bool) = record;
        // Windowed -> borderless succeeded: `WINDOWED` keeps how it was.
        set_windowed(Some(a_window_before()));
        report_key_switch(Some(&switched));
        let to_borderless = GIVEN.load(Ordering::SeqCst);
        // Borderless -> windowed succeeded: `WINDOWED` is empty again.
        set_windowed(None);
        report_key_switch(Some(&switched));
        let to_windowed = GIVEN.load(Ordering::SeqCst);
        // Windowed -> borderless failed (place or monitor unknown): still empty.
        GIVEN.store(0, Ordering::SeqCst);
        report_key_switch(Some(&switched));
        let after_failure = GIVEN.load(Ordering::SeqCst);
        // No callback registered: nothing to call.
        GIVEN.store(0, Ordering::SeqCst);
        report_key_switch(None);
        let unregistered = GIVEN.load(Ordering::SeqCst);
        set_windowed(None);
        assert_eq!(to_borderless, 2);
        assert_eq!(to_windowed, 1);
        assert_eq!(after_failure, 1, "a failed switch reports the unchanged (windowed) mode");
        assert_eq!(unregistered, 0);
    }
}

#[cfg(test)]
mod presenter_window_proc_tests {
    use std::ffi::c_void;
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;

    use super::{
        CreateWindowExW, DestroyWindow, GA_ROOT, GetAncestor, GetParent, HWND, LPARAM, LRESULT,
        SC_KEYMENU, SC_RESTORE, SHOWN_IN, WINDOW_EX_STYLE, WINDOW_STYLE, WM_LBUTTONDOWN,
        WM_MOUSEMOVE, WM_SETCURSOR, WM_SYSCHAR, WM_SYSCOMMAND, WM_SYSKEYDOWN, WPARAM, WS_CHILD,
        WS_OVERLAPPED, WS_POPUP, WindowMessageHandler, dispatch_presenter_message,
        handle_presenter_window_proc, on_presenter_message,
        window_destroyed, window_proc,
    };
    use super::super::present::{is_title_window, presentation_hwnd};
    use windows::core::w;

    static PRESENTER_TEST_LOCK: Mutex<()> = Mutex::new(());
    static RECORDED: Mutex<Vec<(usize, u32, usize, isize)>> = Mutex::new(Vec::new());

    fn test_handler(hwnd: *mut c_void, message: u32, wparam: usize, lparam: isize) -> bool {
        RECORDED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((hwnd as usize, message, wparam, lparam));
        matches!(message, WM_LBUTTONDOWN | WM_SETCURSOR)
    }

    struct RestoreGuard {
        prev_handler: Option<WindowMessageHandler>,
        prev_shown_in: usize,
    }

    impl Drop for RestoreGuard {
        fn drop(&mut self) {
            let _ = on_presenter_message(self.prev_handler);
            SHOWN_IN.store(self.prev_shown_in, Ordering::Release);
            RECORDED.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
    }

    /// Each window-mode message switches the window only from the other
    /// mode; no other message is one (and does not ask for the mode).
    #[test]
    fn a_window_mode_message_switches_only_from_the_other_mode() {
        use super::{WM_APP_BORDERLESS, WM_APP_WINDOWED, mode_switch};
        assert_eq!(mode_switch(WM_APP_BORDERLESS, || false), Some(true));
        assert_eq!(mode_switch(WM_APP_BORDERLESS, || true), Some(false));
        assert_eq!(mode_switch(WM_APP_WINDOWED, || true), Some(true));
        assert_eq!(mode_switch(WM_APP_WINDOWED, || false), Some(false));
        let not_asked = || -> bool { panic!("the mode is asked for another message") };
        assert_eq!(mode_switch(WM_SYSCHAR, not_asked), None);
        assert_eq!(mode_switch(super::WM_ACTIVATE, not_asked), None);
    }

    /// The layer's two window-mode messages are its own only in the window it
    /// shows in: in any other window of the title they are the title's.
    #[test]
    fn window_mode_messages_are_taken_in_the_shown_window_only() {
        let _lock = PRESENTER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _windowed = super::alt_enter_tests::WINDOWED_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = RestoreGuard {
            prev_handler: on_presenter_message(None),
            prev_shown_in: SHOWN_IN.load(Ordering::Acquire),
        };
        let (shown, other) = (0x6060usize, 0x7070usize as *mut c_void);
        SHOWN_IN.store(shown, Ordering::Release);
        assert!(
            super::WINDOWED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none()
        );
        for message in [super::WM_APP_BORDERLESS, super::WM_APP_WINDOWED] {
            assert!(!super::alt_enter(other, message, 0, 0), "{message:#x}");
        }
        // Control: in the shown window, already windowed, the message is
        // taken and changes nothing.
        assert!(super::alt_enter(
            shown as *mut c_void,
            super::WM_APP_WINDOWED,
            0,
            0
        ));
    }

    #[test]
    fn presenter_window_proc_routes_messages_to_registered_handler() {
        let _lock = PRESENTER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_shown_in = SHOWN_IN.load(Ordering::Acquire);
        let prev_handler = on_presenter_message(None);
        let _restore = RestoreGuard {
            prev_handler,
            prev_shown_in,
        };
        RECORDED.lock().unwrap_or_else(|e| e.into_inner()).clear();

        let fake_hwnd = 0x5050usize as *mut c_void;

        // With no handler installed, messages pass through unconsumed.
        assert!(!dispatch_presenter_message(fake_hwnd, WM_LBUTTONDOWN, 1, 2));
        assert!(!handle_presenter_window_proc(fake_hwnd, WM_LBUTTONDOWN, 1, 2));

        // Install handler and verify previous was None.
        assert!(on_presenter_message(Some(test_handler)).is_none());

        // Consumed message returns true / LRESULT(0) without touching DefWindowProcW.
        assert!(dispatch_presenter_message(fake_hwnd, WM_LBUTTONDOWN, 0x11, 0x22));
        assert_eq!(
            window_proc(HWND(fake_hwnd), WM_LBUTTONDOWN, WPARAM(0x33), LPARAM(0x44)),
            LRESULT(0)
        );

        // Unconsumed message passes through (returns false).
        assert!(!handle_presenter_window_proc(fake_hwnd, WM_MOUSEMOVE, 0x55, 0x66));

        // Only this test's window: a real window another test makes meanwhile reaches the
        // handler too (its WM_NCCREATE), which is no fault of the routing.
        let ours: Vec<_> = RECORDED.lock().unwrap_or_else(|e| e.into_inner()).iter().copied().filter(|r| r.0 == 0x5050).collect();
        assert_eq!(
            ours,
            vec![
                (0x5050, WM_LBUTTONDOWN, 0x11, 0x22),
                (0x5050, WM_LBUTTONDOWN, 0x33, 0x44),
                (0x5050, WM_MOUSEMOVE, 0x55, 0x66),
            ]
        );
        RECORDED.lock().unwrap_or_else(|e| e.into_inner()).clear();

        // A child asks its parent to set the cursor. Returning FALSE would
        // let DefWindowProc restore the child's class cursor over our choice.
        let hit_client = LPARAM(super::HTCLIENT as isize);
        assert_eq!(
            window_proc(HWND(fake_hwnd), WM_SETCURSOR, WPARAM(0x6060), hit_client),
            LRESULT(1)
        );
        RECORDED.lock().unwrap_or_else(|e| e.into_inner()).clear();

        // SC_KEYMENU (including low-nibble modifiers) is suppressed before reaching the handler,
        // while other WM_SYSCOMMAND codes still reach the handler.
        assert_eq!(
            window_proc(
                HWND(fake_hwnd),
                WM_SYSCOMMAND,
                WPARAM(SC_KEYMENU as usize | 0x0003),
                LPARAM(0),
            ),
            LRESULT(0)
        );
        assert!(RECORDED.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
        assert!(!handle_presenter_window_proc(
            fake_hwnd,
            WM_SYSCOMMAND,
            SC_RESTORE as usize,
            0,
        ));
        assert_eq!(
            *RECORDED.lock().unwrap_or_else(|e| e.into_inner()),
            vec![(0x5050, WM_SYSCOMMAND, SC_RESTORE as usize, 0)]
        );
        RECORDED.lock().unwrap_or_else(|e| e.into_inner()).clear();

        // Alt+Enter on SHOWN_IN takes precedence over the presenter handler,
        // while F10 (WM_SYSKEYDOWN VK_F10) falls through to the presenter handler.
        SHOWN_IN.store(fake_hwnd as usize, Ordering::Release);
        assert_eq!(
            window_proc(
                HWND(fake_hwnd),
                WM_SYSCHAR,
                WPARAM(usize::from(b'\r')),
                LPARAM(1 << 29),
            ),
            LRESULT(0)
        );
        assert!(RECORDED.lock().unwrap_or_else(|e| e.into_inner()).is_empty());

        assert!(!handle_presenter_window_proc(
            fake_hwnd,
            WM_SYSKEYDOWN,
            0x79,
            1 << 29,
        ));
        assert_eq!(
            *RECORDED.lock().unwrap_or_else(|e| e.into_inner()),
            vec![(0x5050, WM_SYSKEYDOWN, 0x79, 1 << 29)]
        );

        // Swapping back to None returns the installed handler and stops dispatch.
        let removed = on_presenter_message(None);
        assert!(
            removed.is_some_and(|f| std::ptr::fn_addr_eq(f, test_handler as WindowMessageHandler))
        );
        RECORDED.lock().unwrap_or_else(|e| e.into_inner()).clear();
        assert!(!dispatch_presenter_message(fake_hwnd, WM_LBUTTONDOWN, 1, 2));
        assert!(RECORDED.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
    }

    /// A real window of the predefined STATIC class, destroyed on drop.
    struct RealWindow(HWND);

    impl RealWindow {
        fn new(parent: Option<HWND>, style: WINDOW_STYLE) -> Self {
            // SAFETY: a predefined class and NUL-terminated names; `parent`
            // is null or a live window owned by the test; no menu or data.
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!("palmline close target test"),
                    style,
                    0,
                    0,
                    1,
                    1,
                    parent,
                    None,
                    None,
                    None,
                )
            }
            .expect("create a real test window");
            Self(hwnd)
        }
    }

    impl Drop for RealWindow {
        fn drop(&mut self) {
            // SAFETY: this test's own live window, destroyed once; children
            // are declared after their parents, so they drop first.
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    /// Real HWNDs through the recorded presentation window: publishing one
    /// in `SHOWN_IN` makes only it the close target, `window_destroyed`
    /// retires only that exact handle, and a late destroy notification for
    /// a replaced window cannot clear its replacement. (The opaque-handle
    /// tests above cover `matches_title_window` itself; this covers the
    /// same predicate against User32 windows.)
    #[test]
    fn recorded_real_hwnd_is_the_only_close_target_and_survives_late_destroy() {
        let _lock = PRESENTER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let owner = RealWindow::new(None, WS_OVERLAPPED);
        let presentation = RealWindow::new(Some(owner.0), WS_POPUP); // owned top-level
        let helper = RealWindow::new(Some(owner.0), WS_POPUP); // owned top-level helper
        let unrelated = RealWindow::new(None, WS_OVERLAPPED); // unrelated top-level
        let child = RealWindow::new(Some(owner.0), WS_CHILD);
        let replacement = RealWindow::new(None, WS_OVERLAPPED);

        // The windows are the categories they claim to be. SAFETY: all are
        // live; these only read User32 parentage.
        unsafe {
            assert_eq!(GetParent(presentation.0).expect("owned window has a parent"), owner.0);
            assert_eq!(GetParent(child.0).expect("child has a parent"), owner.0);
            assert_eq!(GetAncestor(presentation.0, GA_ROOT), presentation.0);
            assert_eq!(GetAncestor(helper.0, GA_ROOT), helper.0);
            assert_eq!(GetAncestor(unrelated.0, GA_ROOT), unrelated.0);
            assert_eq!(GetAncestor(replacement.0, GA_ROOT), replacement.0);
            assert_eq!(GetAncestor(child.0, GA_ROOT), owner.0);
        }

        let prev_shown_in = SHOWN_IN.load(Ordering::Acquire);
        SHOWN_IN.store(presentation.0.0 as usize, Ordering::Release);
        // Restores the previous recording even if an assertion panics.
        let _restore_shown_in = ShownInGuard(prev_shown_in);

        // Only the recorded presentation window is the close target.
        assert_eq!(presentation_hwnd(), presentation.0.0);
        assert!(is_title_window(presentation.0.0));
        assert!(!is_title_window(helper.0.0));
        assert!(!is_title_window(unrelated.0.0));
        assert!(!is_title_window(child.0.0));
        assert!(!is_title_window(owner.0.0));

        // A helper's destruction does not retire the presentation window.
        window_destroyed(helper.0.0);
        assert_eq!(presentation_hwnd(), presentation.0.0);
        assert!(is_title_window(presentation.0.0));

        // The presentation window's own destruction does.
        window_destroyed(presentation.0.0);
        assert!(presentation_hwnd().is_null());

        // A replacement is published; the old window's late destroy
        // notification must not clear it.
        SHOWN_IN.store(replacement.0.0 as usize, Ordering::Release);
        assert!(is_title_window(replacement.0.0));
        assert!(!is_title_window(presentation.0.0));
        window_destroyed(presentation.0.0);
        assert_eq!(presentation_hwnd(), replacement.0.0);
        assert!(is_title_window(replacement.0.0));
        assert!(!is_title_window(presentation.0.0));
    }

    struct ShownInGuard(usize);

    impl Drop for ShownInGuard {
        fn drop(&mut self) {
            SHOWN_IN.store(self.0, Ordering::Release);
        }
    }
}

fn make_window(width: u32, height: u32) -> windows::core::Result<HWND> {
    use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
    const CLASS: PCWSTR = w!("palmline");
    // SAFETY: registers our class once and creates a window of it.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let (icon, small_icon) = crate::icon::icons();
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(
                windows::Win32::Graphics::Gdi::GetStockObject(windows::Win32::Graphics::Gdi::BLACK_BRUSH).0,
            ),
            hIcon: icon,
            hIconSm: small_icon,
            ..Default::default()
        };
        RegisterClassExW(&class);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        AdjustWindowRect(&mut rect, WS_OVERLAPPEDWINDOW, false)?;
        let (outer_width, outer_height) = (rect.right - rect.left, rect.bottom - rect.top);
        // `PALMLINE_WINDOW_POS`: on the monitor asked for, else where Windows puts it.
        let (x, y) = window_spot()
            .map(|spot| spot.place(outer_width, outer_height))
            .unwrap_or((CW_USEDEFAULT, CW_USEDEFAULT));
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("palmline"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            x,
            y,
            outer_width,
            outer_height,
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
}

/// Where a top-level window opens: the corner asked for
/// (`PALMLINE_WINDOW_POS=x,y`, desktop coordinates as the game sees them)
/// and the work area of the monitor it lies on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowSpot {
    pub at: (i32, i32),
    /// Left, top, right, bottom.
    pub work: (i32, i32, i32, i32),
}

impl WindowSpot {
    /// The top-left corner of a `width` x `height` window opened here: the
    /// corner asked for, moved back as far as needed (never past the work
    /// area's left or top) for the window to end inside the monitor's work
    /// area.
    pub fn place(self, width: i32, height: i32) -> (i32, i32) {
        let (left, top, right, bottom) = self.work;
        (self.at.0.min(right.saturating_sub(width)).max(left), self.at.1.min(bottom.saturating_sub(height)).max(top))
    }

    /// The work area's width and height.
    pub fn work_size(self) -> (i32, i32) {
        let (left, top, right, bottom) = self.work;
        (right - left, bottom - top)
    }
}

/// `x,y`: two whole numbers, either below 0 (a monitor left of or above the
/// main one), spaces allowed.
pub(crate) fn parse_window_pos(value: &str) -> Option<(i32, i32)> {
    let (x, y) = value.trim().split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

/// `PALMLINE_WINDOW_POS`, read once; said once if it is no position.
fn window_pos() -> Option<(i32, i32)> {
    static POS: OnceLock<Option<(i32, i32)>> = OnceLock::new();
    *POS.get_or_init(|| {
        let value = std::env::var_os("PALMLINE_WINDOW_POS")?;
        let parsed = value.to_str().and_then(parse_window_pos);
        if parsed.is_none() {
            tracing::warn!(?value, "window: PALMLINE_WINDOW_POS is no position (x,y); the window opens where Windows puts it");
        }
        parsed
    })
}

/// The spot asked for with `PALMLINE_WINDOW_POS` and its monitor's work
/// area, read on the calling thread (its coordinates are those of the
/// thread's DPI awareness, as the window it makes). `None` when nothing is
/// asked, or when the point lies on no monitor (said once): the window then
/// opens where Windows puts it, never off every screen.
pub fn window_spot() -> Option<WindowSpot> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint};
    static OFF_SCREEN_SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let (x, y) = window_pos()?;
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: plain queries; a point on no monitor gives a null handle, which
    // `GetMonitorInfoW` refuses.
    let found = unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL);
        !monitor.0.is_null() && GetMonitorInfoW(monitor, &mut info).as_bool()
    };
    if !found {
        if !OFF_SCREEN_SAID.swap(true, Ordering::Relaxed) {
            tracing::warn!("window: PALMLINE_WINDOW_POS={x},{y} lies on no monitor; the window opens where Windows puts it");
        }
        return None;
    }
    let work = info.rcWork;
    let spot = WindowSpot { at: (x, y), work: (work.left, work.top, work.right, work.bottom) };
    tracing::info!(
        "window: opens at {x},{y} (PALMLINE_WINDOW_POS) on the monitor whose work area is {}x{} at {},{}",
        work.right - work.left,
        work.bottom - work.top,
        work.left,
        work.top
    );
    Some(spot)
}

#[cfg(test)]
mod window_pos_tests {
    use super::{WindowSpot, parse_window_pos};

    #[test]
    fn a_position_is_two_whole_numbers() {
        assert_eq!(parse_window_pos("3840,0"), Some((3840, 0)));
        assert_eq!(parse_window_pos(" -2560 , -100 "), Some((-2560, -100)));
        assert_eq!(parse_window_pos("3840x0"), None);
        assert_eq!(parse_window_pos("3840"), None);
        assert_eq!(parse_window_pos("a,0"), None);
        assert_eq!(parse_window_pos("1.5,0"), None);
        assert_eq!(parse_window_pos(""), None);
    }

    #[test]
    fn a_window_opens_at_its_corner_inside_the_monitors_work_area() {
        // A 3840x2160 monitor right of a 5120x1440 main one, its taskbar 48 high.
        let spot = WindowSpot { at: (5120, 0), work: (5120, 0, 8960, 2112) };
        assert_eq!(spot.place(1920, 1080), (5120, 0));
        assert_eq!(spot.work_size(), (3840, 2112));
        // Too far right or down: moved back so the window ends on that monitor.
        let late = WindowSpot { at: (8000, 2000), ..spot };
        assert_eq!(late.place(1920, 1080), (8960 - 1920, 2112 - 1080));
        // Larger than the work area: its corner at the work area's.
        assert_eq!(late.place(4000, 2200), (5120, 0));
        // Left of the main monitor.
        let left = WindowSpot { at: (-2560, 100), work: (-2560, 0, 0, 1400) };
        assert_eq!(left.place(1280, 720), (-2560, 100));
    }
}

fn pump() {
    let mut message = MSG::default();
    // SAFETY: the standard message loop of this thread's window.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

#[cfg(test)]
mod fullscreen_tests {
    use super::*;

    #[test]
    fn borderless_style_drops_frame_sets_popup_only_on_wine_and_is_idempotent() {
        let initial = (WS_OVERLAPPEDWINDOW | WS_VISIBLE).0 as isize;
        let wine = borderless_style(initial, true);
        assert_eq!(wine & (WS_OVERLAPPEDWINDOW.0 as isize), 0);
        assert_ne!(wine & (WS_POPUP.0 as isize), 0);
        assert_ne!(wine & (WS_VISIBLE.0 as isize), 0);
        assert_eq!(borderless_style(wine, true), wine);

        let native = borderless_style(initial, false);
        assert_eq!(native & (WS_OVERLAPPEDWINDOW.0 as isize), 0);
        assert_eq!(native & (WS_POPUP.0 as isize), 0);
        assert_ne!(native & (WS_VISIBLE.0 as isize), 0);
        assert_eq!(borderless_style(native, false), native);
    }

    /// A window maximized before the switch is not maximized while it is a
    /// Wine borderless window, and the saved style maximizes it again on the
    /// way back; a native window keeps the bit.
    #[test]
    fn borderless_style_unmaximizes_only_on_wine_and_restore_maximizes_again() {
        // `WS_MAXIMIZE` per winuser.h.
        const MAXIMIZE: isize = 0x0100_0000;
        assert_eq!(WS_MAXIMIZE.0 as isize, MAXIMIZE);
        let maximized = (WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_MAXIMIZE).0 as isize;

        let wine = borderless_style(maximized, true);
        assert_eq!(
            wine & MAXIMIZE,
            0,
            "a Wine borderless window still has WS_MAXIMIZE: {wine:#x}"
        );
        assert_ne!(
            wine & (WS_VISIBLE.0 as isize),
            0,
            "the window was hidden: {wine:#x}"
        );
        assert_ne!(
            wine & (WS_POPUP.0 as isize),
            0,
            "WS_POPUP missing: {wine:#x}"
        );

        let native = borderless_style(maximized, false);
        assert_ne!(
            native & MAXIMIZE,
            0,
            "a native window lost WS_MAXIMIZE: {native:#x}"
        );

        let back = restored_style(maximized, wine);
        assert_ne!(
            back & MAXIMIZE,
            0,
            "leaving borderless did not maximize again: {back:#x}"
        );
        assert_eq!(
            back & (WS_POPUP.0 as isize),
            0,
            "WS_POPUP left on the framed window: {back:#x}"
        );
    }

    #[test]
    fn restored_style_preserves_live_visibility() {
        let saved_hidden = WS_OVERLAPPEDWINDOW.0 as isize;
        let current_visible = (WS_POPUP | WS_VISIBLE).0 as isize;
        let restored = restored_style(saved_hidden, current_visible);
        assert_ne!(restored & (WS_VISIBLE.0 as isize), 0);
        assert_eq!(restored & (WS_OVERLAPPEDWINDOW.0 as isize), saved_hidden);
    }

    #[test]
    #[ignore = "requires an interactive Win32 desktop or Wine compositor"]
    fn live_wine_borderless_hwnd_enters_fullscreen_and_restores_visible_window() {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetWindowRect, IsWindowVisible, MSG,
            PM_REMOVE, PeekMessageW, RegisterClassW, SW_SHOW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE,
            WNDCLASSW,
        };
        use windows::core::w;

        unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            // SAFETY: delegates directly to DefWindowProcW.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        let class_name = w!("PalmlineBorderlessSmokeTestClass");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            lpszClassName: class_name,
            ..Default::default()
        };
        // SAFETY: valid WNDCLASSW and HWND lifecycle on this thread.
        unsafe {
            let _ = RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!("palmline borderless smoke"),
                WS_OVERLAPPEDWINDOW,
                100,
                100,
                1280,
                720,
                None,
                None,
                None,
                None,
            )
            .expect("CreateWindowExW");

            let pump = || {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            };

            // 1. Show window first, then switch to borderless (Alt+Enter on a visible window).
            let _ = ShowWindow(hwnd, SW_SHOW);
            pump();
            std::thread::sleep(std::time::Duration::from_millis(50));
            pump();
            switch_borderless(hwnd);
            pump();
            std::thread::sleep(std::time::Duration::from_millis(100));
            pump();

            let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            assert!(GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut monitor).as_bool());
            let mut rc = RECT::default();
            GetWindowRect(hwnd, &mut rc).expect("GetWindowRect borderless");
            let bl_style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            println!(
                "borderless: style={bl_style:#x} visible={} rect=({}, {}, {}, {}) monitor=({}, {}, {}, {}) wine={}",
                IsWindowVisible(hwnd).as_bool(),
                rc.left,
                rc.top,
                rc.right,
                rc.bottom,
                monitor.rcMonitor.left,
                monitor.rcMonitor.top,
                monitor.rcMonitor.right,
                monitor.rcMonitor.bottom,
                on_wine(),
            );
            assert!(IsWindowVisible(hwnd).as_bool(), "borderless window must be visible");
            assert_eq!(bl_style & (WS_OVERLAPPEDWINDOW.0 as isize), 0, "overlapped frame must be stripped");
            if on_wine() {
                assert_ne!(bl_style & (WS_POPUP.0 as isize), 0, "Wine borderless must set WS_POPUP");
            }
            let filled = (rc.right - rc.left, rc.bottom - rc.top)
                == (monitor.rcMonitor.right - monitor.rcMonitor.left, monitor.rcMonitor.bottom - monitor.rcMonitor.top);
            println!("borderless fills monitor: {filled}");
            assert!(filled, "borderless window must fill the monitor");

            // 2. Restore windowed (Alt+Enter): must preserve live WS_VISIBLE.
            //    Also verify the hidden-capture edge case: clear WS_VISIBLE in saved `WINDOWED`
            //    (as occurs when borderless was requested before ShowWindow) and assert restore
            //    still keeps the live window visible.
            if let Some(w) = WINDOWED.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                w.style &= !(WS_VISIBLE.0 as isize);
            }
            switch_borderless(hwnd);
            pump();
            std::thread::sleep(std::time::Duration::from_millis(100));
            pump();

            let mut restored_rc = RECT::default();
            GetWindowRect(hwnd, &mut restored_rc).expect("GetWindowRect restored");
            let rest_style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            println!(
                "restored:   style={rest_style:#x} visible={} rect=({}, {}, {}, {})",
                IsWindowVisible(hwnd).as_bool(),
                restored_rc.left,
                restored_rc.top,
                restored_rc.right,
                restored_rc.bottom,
            );
            assert!(IsWindowVisible(hwnd).as_bool(), "restored window must stay visible (WS_VISIBLE preserved)");
            assert_eq!(
                rest_style & (WS_OVERLAPPEDWINDOW.0 as isize),
                WS_OVERLAPPEDWINDOW.0 as isize,
                "restored window must regain WS_OVERLAPPEDWINDOW"
            );
            assert_eq!(rest_style & (WS_POPUP.0 as isize), 0, "restored window must clear WS_POPUP");

            let _ = DestroyWindow(hwnd);
            pump();
        }
    }
}
