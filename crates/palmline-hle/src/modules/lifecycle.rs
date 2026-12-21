//! The title's life cycle. A console title is never told it is closing:
//! quitting it or launching a new game first suspends it (its suspend
//! routines run, and it has a second to save) and then ends the process.
//! Closing the title's window does the same here; a new launch then starts
//! `palmline` again, which waits for this process to be gone.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]
#![allow(clippy::too_many_arguments)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, LazyLock, Mutex};
use std::thread::ThreadId;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, RECT, SetLastError, WPARAM,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows_sys::Win32::UI::WindowsAndMessaging::{self as wm, HMENU};
use windows_sys::core::{PCSTR, PCWSTR, w};

use crate::{HleModule, hle_export};

type Routine = extern "system" fn(quiesced: u8, context: *mut c_void);

// Port of VIctory's constrained-before-quiesced delivery. A desktop host
// does not deliver the constrained notification on a title window close.
type Registration = (usize, Routine, usize);
struct Subscribers {
    entries: Vec<Registration>,
    running: Vec<(usize, ThreadId)>,
}
struct Notifications {
    subscribers: Mutex<Subscribers>,
    done: Condvar,
}
impl Notifications {
    const fn new() -> Self {
        Self { subscribers: Mutex::new(Subscribers { entries: Vec::new(), running: Vec::new() }), done: Condvar::new() }
    }

    fn register(&self, routine: Option<Routine>, context: *mut c_void, out: *mut usize) -> u32 {
        let Some(routine) = routine else { return ERROR_INVALID_PARAMETER };
        if out.is_null() { return ERROR_INVALID_PARAMETER; }
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut state = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the title provides room for its token; publish it before the callback can run.
        unsafe { out.write(id) };
        state.entries.push((id, routine, context as usize));
        0
    }

    fn unregister(&self, id: usize) {
        let me = std::thread::current().id();
        let mut state = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        state.entries.retain(|entry| entry.0 != id);
        while state.running.iter().any(|t| t.0 == id && t.1 != me) {
            state = self.done.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn notify(&self) {
        let ids: Vec<_> = self.subscribers.lock().unwrap_or_else(|e| e.into_inner()).entries.iter().map(|e| e.0).collect();
        let me = std::thread::current().id();
        for id in ids {
            let mut state = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
            let Some((_, routine, context)) = state.entries.iter().find(|e| e.0 == id).copied() else { continue };
            state.running.push((id, me));
            drop(state);
            routine(1, context as *mut c_void);
            let mut state = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = state.running.iter().rposition(|v| *v == (id, me)) { state.running.swap_remove(i); }
            drop(state);
            self.done.notify_all();
        }
    }
}

static CONSTRAINED: Notifications = Notifications::new();
static ROUTINES: Notifications = Notifications::new();

fn constrain_then_suspend(constrained: &Notifications, suspend: &Notifications) {
    constrained.notify();
    suspend.notify();
}

#[cfg(test)]
mod suspend_tests {
    use super::*;

    #[test]
    fn constrain_precedes_quiesce_and_can_cancel_a_later_callback() {
        struct State { suspend: Notifications, cancel: usize, calls: Mutex<Vec<u8>> }
        extern "system" fn prepare(flag: u8, ctx: *mut c_void) {
            // SAFETY: these callbacks run on this test's thread while the state lives.
            let s = unsafe { &*ctx.cast::<State>() };
            s.calls.lock().unwrap().push(flag);
            s.suspend.unregister(s.cancel);
        }
        extern "system" fn save(flag: u8, ctx: *mut c_void) {
            // SAFETY: same caller-owned test context as `prepare`.
            unsafe { &*ctx.cast::<State>() }.calls.lock().unwrap().push(1 + flag);
        }
        let mut s = State { suspend: Notifications::new(), cancel: 0, calls: Default::default() };
        let ctx = std::ptr::from_mut(&mut s).cast();
        let constrained = Notifications::new();
        let mut id = 0;
        assert_eq!(constrained.register(Some(prepare), ctx, &mut id), 0);
        assert_eq!(s.suspend.register(Some(save), ctx, &mut s.cancel), 0);
        assert_eq!(s.suspend.register(Some(save), ctx, &mut id), 0);
        constrain_then_suspend(&constrained, &s.suspend);
        assert_eq!(*s.calls.lock().unwrap(), [1, 2]);
    }
}

/// How long the console lets suspend routines run before it ends the title.
const SUSPEND_DEADLINE: Duration = Duration::from_secs(1);

/// How long [`end`]'s cleanup (the pads, the pipeline cache) may take.
const CLEANUP_DEADLINE: Duration = Duration::from_secs(5);

/// How long after [`SUSPEND_DEADLINE`] the process may still run once the
/// end began, whatever holds it ([`end_title`]'s last word).
const END_DEADLINE: Duration = Duration::from_secs(14);

const ERROR_INVALID_PARAMETER: u32 = 87;

pub extern "system" fn RegisterAppStateChangeNotification(
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    ROUTINES.register(routine, context, registration)
}

pub extern "system" fn UnregisterAppStateChangeNotification(registration: usize) {
    ROUTINES.unregister(registration);
}

pub extern "system" fn RegisterAppConstrainedChangeNotification(
    routine: Option<Routine>, context: *mut c_void, registration: *mut usize,
) -> u32 {
    CONSTRAINED.register(routine, context, registration)
}

pub extern "system" fn UnregisterAppConstrainedChangeNotification(registration: usize) {
    CONSTRAINED.unregister(registration);
}

/// The window procedure each subclassed title window had before ours, keyed by
/// `hwnd as usize`. Kept in process-local storage rather than a Win32 window
/// property (`SetPropW`), because `SetPropW` allocates a global atom and fails
/// with `ERROR_NOT_ENOUGH_MEMORY` when the session's global atom table is
/// exhausted (#2155).
static TITLE_PROCS: LazyLock<Mutex<HashMap<usize, isize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub extern "system" fn CreateWindowExW(
    ex_style: u32,
    class: PCWSTR,
    name: PCWSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let (x, y, width, height) = fit(parent, x, y, width, height);
    let name = if parent.is_null() && !name.is_null() { NAME } else { name };
    // SAFETY: the title's own arguments, forwarded (the size fitted, a
    // top-level window named ours).
    let hwnd = unsafe {
        wm::CreateWindowExW(
            ex_style, class, name, style, x, y, width, height, parent, menu, instance, param,
        )
    };
    hook(hwnd);
    if parent.is_null() {
        palmline_gpu::title_window_made(hwnd);
        dress(hwnd);
    }
    hwnd
}

/// See [`CreateWindowExW`].
pub extern "system" fn CreateWindowExA(
    ex_style: u32,
    class: PCSTR,
    name: PCSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let (x, y, width, height) = fit(parent, x, y, width, height);
    let name = if parent.is_null() && !name.is_null() { NAME_A } else { name };
    // SAFETY: the title's own arguments, forwarded (the size fitted, a
    // top-level window named ours).
    let hwnd = unsafe {
        wm::CreateWindowExA(
            ex_style, class, name, style, x, y, width, height, parent, menu, instance, param,
        )
    };
    hook(hwnd);
    if parent.is_null() {
        palmline_gpu::title_window_made(hwnd);
        dress(hwnd);
    }
    hwnd
}

/// The name a top-level window of the title gets in place of its own: the
/// fork's, with credit to VIctory, the runtime it is built on ("VIctory |
/// Palmline"), shown in its caption and the taskbar.
const NAME: PCWSTR = w!("VIctory | Palmline");
const NAME_A: PCSTR = c"VIctory | Palmline".as_ptr().cast();

/// The VIctory Launcher's colours and Palmline's icon on a top-level window's frame (Windows 11;
/// older Windows and Wine ignore what they do not know): the dark caption
/// of the launcher's cards (#1a1030), its pink border (#ff3d9a), its text
/// colour (#f2eaff), and dark mode for the caption's buttons. COLORREF is
/// 0x00BBGGRR.
fn dress(hwnd: HWND) {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    const DARK_MODE: u32 = 20;
    const BORDER: u32 = 34;
    const CAPTION: u32 = 35;
    const TEXT: u32 = 36;
    if hwnd.is_null() {
        return;
    }
    for (what, value) in [(DARK_MODE, 1u32), (CAPTION, 0x0030_101a), (BORDER, 0x009a_3dff), (TEXT, 0x00ff_eaf2)] {
        // SAFETY: a window just made on this thread, a u32 of the size given.
        unsafe { DwmSetWindowAttribute(hwnd, what, (&raw const value).cast(), size_of::<u32>() as u32) };
    }
    // Palmline's icon in the caption and the taskbar.
    palmline_gpu::icon::set_on(hwnd.cast());
}

/// A console title sizes its window to its render target (
/// the title: 3840x2160 on a Series X), which can exceed the host's screen.
/// A top-level window larger than the work area is shrunk to fit, keeping
/// its proportions, and centred; what it shows is scaled to it (the swap
/// chain stretches). `PALMLINE_WINDOW_MAX=WIDTHxHEIGHT` is a smaller limit
/// than the work area, the title's render size unchanged (from VIctory-RT's
/// `VICTORY_WINDOW_MAX`, `victory-hle` `lifecycle`). Borderless and full
/// screen cover the monitor whatever it says.
fn fit(parent: HWND, x: i32, y: i32, width: i32, height: i32) -> (i32, i32, i32, i32) {
    // `PALMLINE_WINDOW_POS`: on the monitor asked for, fitted to its work area.
    if parent.is_null()
        && let Some(spot) = palmline_gpu::window_spot()
    {
        return fit_at(spot, width, height, window_limit());
    }
    let mut area = RECT::default();
    // SAFETY: `area` receives the primary monitor's work area.
    let known =
        unsafe { wm::SystemParametersInfoW(wm::SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0) };
    let limit = window_limit();
    let fitted = fit_with_limit(&area, width, height, limit);
    if !parent.is_null() || known == 0 || fitted == (width, height) {
        return (x, y, width, height);
    }
    match limit {
        Some((mw, mh)) => tracing::info!(
            "title window: {width}x{height} made {}x{} on the desktop (PALMLINE_WINDOW_MAX={mw}x{mh}, the screen's work area {}x{}); the picture is scaled into it, the render size is the title's",
            fitted.0,
            fitted.1,
            area.right - area.left,
            area.bottom - area.top
        ),
        None => tracing::debug!(width, height, to = ?fitted, "title window: fitted to the screen"),
    }
    let (w, h) = fitted;
    let left = area.left + (area.right - area.left - w) / 2;
    let top = area.top + (area.bottom - area.top - h) / 2;
    (left, top, w, h)
}

/// A top-level window at `spot` (`PALMLINE_WINDOW_POS`): `width` x `height`
/// fitted into the work area of that monitor (and `limit`), its corner where
/// it was asked for or moved back far enough for the window to end on that
/// monitor. A size the title leaves to Windows (not above 0) stays as it is,
/// at the corner asked for.
fn fit_at(spot: palmline_gpu::WindowSpot, width: i32, height: i32, limit: Option<(i32, i32)>) -> (i32, i32, i32, i32) {
    if width <= 0 || height <= 0 {
        return (spot.at.0, spot.at.1, width, height);
    }
    let (aw, ah) = spot.work_size();
    let area = RECT { left: 0, top: 0, right: aw, bottom: ah };
    let (w, h) = fit_with_limit(&area, width, height, limit);
    if (w, h) != (width, height) {
        tracing::info!(
            "title window: {width}x{height} made {w}x{h} on the desktop (the work area {aw}x{ah} of the monitor PALMLINE_WINDOW_POS names{}); the picture is scaled into it, the render size is the title's",
            limit.map(|(mw, mh)| format!(", PALMLINE_WINDOW_MAX={mw}x{mh}")).unwrap_or_default()
        );
    }
    let (left, top) = spot.place(w, h);
    (left, top, w, h)
}

/// `WIDTHxHEIGHT`, both positive (`x` or `X`, spaces allowed).
fn parse_window_limit(value: &str) -> Option<(i32, i32)> {
    let (width, height) = value.trim().split_once(['x', 'X'])?;
    let (width, height) = (width.trim().parse().ok()?, height.trim().parse().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

/// `PALMLINE_WINDOW_MAX`, read once; said if it is no size.
fn window_limit() -> Option<(i32, i32)> {
    static LIMIT: std::sync::OnceLock<Option<(i32, i32)>> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        let value = std::env::var_os("PALMLINE_WINDOW_MAX")?;
        let parsed = value.to_str().and_then(parse_window_limit);
        if parsed.is_none() {
            tracing::warn!(?value, "title window: PALMLINE_WINDOW_MAX is no size (WIDTHxHEIGHT, both above 0); not used");
        }
        parsed
    })
}

/// `width` x `height` fitted into the work area `area`, and into `limit`
/// as well where there is one ([`fit_into`]).
fn fit_with_limit(area: &RECT, width: i32, height: i32, limit: Option<(i32, i32)>) -> (i32, i32) {
    let Some((max_width, max_height)) = limit else {
        return fit_into(area, width, height);
    };
    let bounded = RECT {
        left: 0,
        top: 0,
        right: (area.right - area.left).min(max_width),
        bottom: (area.bottom - area.top).min(max_height),
    };
    fit_into(&bounded, width, height)
}

#[cfg(test)]
mod window_limit_tests {
    use super::*;

    #[test]
    fn the_limit_parses() {
        assert_eq!(parse_window_limit("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_window_limit(" 2560 X 1440 "), Some((2560, 1440)));
        assert_eq!(parse_window_limit("0x1080"), None);
        assert_eq!(parse_window_limit("-1x1080"), None);
        assert_eq!(parse_window_limit("1920"), None);
        assert_eq!(parse_window_limit("big"), None);
    }

    /// The smaller of the work area and the limit holds the window, its
    /// proportions kept; a window that fits both is left as it is.
    #[test]
    fn the_window_fits_the_smaller_of_the_area_and_the_limit() {
        let area = RECT { left: 0, top: 0, right: 3840, bottom: 2100 };
        assert_eq!(fit_with_limit(&area, 3840, 2160, Some((1920, 1080))), (1920, 1080));
        assert_eq!(fit_with_limit(&area, 3840, 2160, Some((960, 1200))), (960, 540));
        assert_eq!(fit_with_limit(&area, 1280, 720, Some((1920, 1080))), (1280, 720));
        // The work area smaller than the limit: the area holds it.
        let small = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        assert_eq!(fit_with_limit(&small, 3840, 2160, Some((2560, 1440))), (1920, 1080));
        assert_eq!(fit_with_limit(&small, 3840, 2160, None), (1920, 1080));
    }

    /// `PALMLINE_WINDOW_POS`: the title's window opens on the monitor asked
    /// for, fitted to that monitor's work area (not the main one's), and
    /// ends on it.
    #[test]
    fn a_window_asked_for_on_a_monitor_opens_there_and_fits_it() {
        // A 3840x2160 monitor (taskbar 48 high) right of a 5120x1440 main one.
        let spot = palmline_gpu::WindowSpot { at: (5120, 0), work: (5120, 0, 8960, 2112) };
        // 3840x2160 does not fit its work area: made smaller, proportions kept.
        assert_eq!(fit_at(spot, 3840, 2160, None), (5120, 0, 3754, 2112));
        assert_eq!(fit_at(spot, 1920, 1080, None), (5120, 0, 1920, 1080));
        assert_eq!(fit_at(spot, 3840, 2160, Some((1920, 1080))), (5120, 0, 1920, 1080));
        // A corner too far right: moved back onto the monitor.
        let late = palmline_gpu::WindowSpot { at: (8000, 100), ..spot };
        assert_eq!(fit_at(late, 1920, 1080, None), (8960 - 1920, 100, 1920, 1080));
        // A size left to Windows stays so.
        let default = wm::CW_USEDEFAULT;
        assert_eq!(fit_at(spot, default, default, None), (5120, 0, default, default));
    }
}

/// `width` x `height` scaled down to fit `area`, or unchanged if it fits
/// (or is `CW_USEDEFAULT`).
fn fit_into(area: &RECT, width: i32, height: i32) -> (i32, i32) {
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    if width <= 0 || height <= 0 || aw <= 0 || ah <= 0 || (width <= aw && height <= ah) {
        return (width, height);
    }
    let scale = f64::min(
        f64::from(aw) / f64::from(width),
        f64::from(ah) / f64::from(height),
    );
    (
        (f64::from(width) * scale) as i32,
        (f64::from(height) * scale) as i32,
    )
}

/// Puts our procedure in front of the title's.
fn hook(hwnd: HWND) {
    #[cfg(windows)]
    {
        palmline_gpu::on_presenter_message(Some(super::gameinput::mouse::handle_window_message));
    }
    if hwnd.is_null() {
        return;
    }
    let ours = window_proc as *const () as isize;
    // SAFETY: a window this thread just created. The title's procedure is
    // recorded before installing `window_proc`, so every forwarded message
    // reaches it without relying on Win32 window properties (`SetPropW`).
    unsafe {
        let previous = wm::GetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC);
        if previous == 0 || previous == ours {
            return;
        }
        TITLE_PROCS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(hwnd as usize, previous);
        SetLastError(0);
        let replaced = wm::SetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC, ours);
        if replaced == 0 && GetLastError() != 0 {
            TITLE_PROCS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&(hwnd as usize));
            tracing::warn!(
                hwnd = hwnd as usize,
                error = %std::io::Error::last_os_error(),
                "title window: failed to install window procedure; leaving original intact"
            );
            return;
        }
        if replaced != 0 && replaced != previous && replaced != ours {
            TITLE_PROCS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(hwnd as usize, replaced);
        }
        let brush = wm::GetClassLongPtrW(hwnd, wm::GCLP_HBRBACKGROUND);
        tracing::debug!(
            brush = format_args!("{brush:#x}"),
            "title window: its class's background brush (erased black instead)"
        );
    }
    super::theme::apply(hwnd);
    detach_ime(hwnd);
}

/// Detaches the Windows IME from `hwnd` so CJK input methods (MS Pinyin,
/// Sogou, etc.) never pop up candidate boxes or intercept WASD/Shift keys
/// during gameplay. Opt out with `PALMLINE_IME_DETACH=0`.
fn detach_ime(hwnd: HWND) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let enabled = *ENABLED.get_or_init(|| {
        std::env::var("PALMLINE_IME_DETACH").ok().as_deref().map(str::trim) != Some("0")
    });
    if !enabled || hwnd.is_null() {
        return;
    }
    #[link(name = "imm32")]
    unsafe extern "system" {
        fn ImmAssociateContextEx(hwnd: HWND, himc: *mut c_void, flags: u32) -> i32;
    }
    // SAFETY: `hwnd` is a valid window handle on this thread; passing a null
    // HIMC with flags=0 detaches the IME only from this window.
    unsafe {
        let _ = ImmAssociateContextEx(hwnd, std::ptr::null_mut(), 0);
    }
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // A close asked of the title's window: the system menu's (close button,
    // Alt+F4, window or taskbar menu) or a WM_CLOSE sent to it (Task
    // Manager's End task, Windows 11's close in Alt+Tab, `taskkill` without
    // `/F`). A console title never sees one. Left to Windows it destroyed the
    // window and the process ran on with nothing shown. A close of a helper or
    // child window is not the title's (`palmline_gpu::is_title_window`).
    let close_target = is_close_request(message, wparam) && palmline_gpu::is_title_window(hwnd);
    if let Some(why) = close_request(message, wparam, close_target) {
        end_title(why, Box::new(|| {}));
        return 0;
    }
    // The Windows session ends (log-off, shut-down): the process goes with
    // it, so the log says why it stopped.
    if message == wm::WM_ENDSESSION && wparam != 0 {
        crate::outside_close::session_ending(lparam);
    }
    // Alt or F10 puts a window into menu mode: the system runs a modal menu
    // loop on the thread that owns the window, which is the title's. The
    // title then stops (no frames, no input) until a key ends the loop, and
    // nothing shows it, since the window has no menu bar;
    // the title aborts itself about half a minute later. A console has no window
    // menu. The mouse still opens it from the title bar.
    if message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_KEYMENU as usize {
        return 0;
    }
    // Alt+Enter is the layer's (a console title has no such key): the
    // window the picture is shown in becomes a borderless one over its
    // monitor, or goes back.
    if message == wm::WM_SETTINGCHANGE {
        super::theme::apply_for_setting(hwnd, lparam);
    }
    if message == wm::WM_SETFOCUS {
        detach_ime(hwnd);
    }
    if palmline_gpu::alt_enter(hwnd, message, wparam, lparam) {
        return 0;
    }
    // Never the title class's brush (often white) under the picture
    // (larpcity/larp #2783).
    if palmline_gpu::erase_background(hwnd, message, wparam) {
        return 1;
    }
    // The mod menu's keys: F2, and Alt with the numpad's digits and the
    // character Windows composes for them (no beep, nothing to the title).
    if super::gameinput::modkeys::window_message(message, wparam, lparam) {
        return 0;
    }
    if super::gameinput::mouse::handle_window_message(hwnd, message, wparam, lparam) {
        // DefWindowProc asks the parent first and honors its cursor only on TRUE.
        return isize::from(message == wm::WM_SETCURSOR);
    }
    let title = {
        let mut procs = TITLE_PROCS.lock().unwrap_or_else(|e| e.into_inner());
        if message == wm::WM_NCDESTROY {
            // Retire the presentation window if this is it (a compare-exchange
            // inside `window_destroyed`, so a newer replacement is untouched),
            // then drop this window's saved original procedure below.
            palmline_gpu::window_destroyed(hwnd);
            procs.remove(&(hwnd as usize))
        } else {
            procs.get(&(hwnd as usize)).copied()
        }
    };
    // SAFETY: `title` is the procedure or Win32 ANSI/Unicode call-proc token
    // saved by `hook`. Fall back to `DefWindowProcW` if absent rather than
    // calling `CallWindowProcW(NULL, ...)`.
    unsafe {
        match title.filter(|&p| p != 0) {
            Some(proc) => {
                let proc = std::mem::transmute::<isize, wm::WNDPROC>(proc);
                wm::CallWindowProcW(proc, hwnd, message, wparam, lparam)
            }
            None => wm::DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

/// The window the picture is shown in is gone for good (`palmline_gpu::on_window_gone`:
/// destroyed under the swap chain, and no other window of the process took its place): the
/// title ends as on a close, suspended as the console ends it, with no
/// `std::process::exit`, whose DLL teardown would run under frame generation's threads.
pub(crate) fn window_gone() {
    end_title("window gone", Box::new(|| {}));
}

/// Set once [`end_title`] began ending the title.
static ENDING: AtomicBool = AtomicBool::new(false);

/// Whether the title is being ended ([`end_title`]: its window closed, the
/// settings menu's quit or restart, or the title's own exit).
pub fn ending() -> bool {
    ENDING.load(Ordering::SeqCst)
}

/// [`ending`], as the app's hooks ask it.
pub fn title_ending() -> bool {
    ending()
}

/// Whether `message` is a direct close or a masked system close command.
fn is_close_request(message: u32, wparam: WPARAM) -> bool {
    message == wm::WM_CLOSE
        || (message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_CLOSE as usize)
}

/// How a close asked of the window is logged, if `message` is one and `close_target`
/// says it was sent to the title's window: a user close (`WM_SYSCOMMAND`/`SC_CLOSE`)
/// or a `WM_CLOSE` sent by another program (`Process.CloseMainWindow`, `taskkill`
/// without `/F`). Helper/child windows are ignored.
fn close_request(message: u32, wparam: WPARAM, close_target: bool) -> Option<&'static str> {
    match message {
        wm::WM_SYSCOMMAND if close_target && wparam & 0xFFF0 == wm::SC_CLOSE as usize => Some("window closed"),
        wm::WM_CLOSE if close_target => Some("window closed (WM_CLOSE)"),
        _ => None,
    }
}

/// Suspends the title as the console does when it ends it, runs `then`
/// (once), then ends the process. Returns at once; later calls do nothing.
pub(crate) fn end_title(why: &'static str, then: Box<dyn FnOnce() + Send>) {
    if ENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    tracing::info!("title: constraining then suspending ({why})");
    // Whoever comes first (the routines or the deadline) runs `then`; the
    // other waits for it, so the process never ends halfway through.
    let then = std::sync::Arc::new(Mutex::new(Some(then)));
    let finish = move |how: &str| {
        let mut then = then.lock().unwrap_or_else(|e| e.into_inner());
        tracing::info!("title: ending ({how})");
        if let Some(then) = then.take() {
            then();
        }
        end();
    };
    let late = finish.clone();
    // Not on the calling thread: titles hand the suspend to their window
    // thread and wait for it inside the routine.
    std::thread::spawn(move || {
        palmline_tracy::thread_name("palmline: title suspend routines");
        super::placement::title_thread();
        constrain_then_suspend(&CONSTRAINED, &ROUTINES);
        finish("suspended");
    });
    std::thread::spawn(move || {
        std::thread::sleep(SUSPEND_DEADLINE);
        late("did not finish suspending in time");
    });
    // The last word: the process ends by this time whatever holds the steps
    // above (`then`, or [`end`]'s cleanup waiting on a lock a stuck thread
    // keeps). A process left running with the window gone kept the launcher
    // saying the game was open. (After Clancy, ka1qux/clancy-larp 1fcac45,
    // GPL-3.0.)
    std::thread::spawn(|| {
        palmline_tracy::thread_name("palmline: end deadline");
        std::thread::sleep(SUSPEND_DEADLINE + END_DEADLINE);
        tracing::warn!(
            seconds = (SUSPEND_DEADLINE + END_DEADLINE).as_secs(),
            "title: still running after the end began; the process is ended now"
        );
        palmline_core::logging::shutdown();
        // SAFETY: ends this process.
        unsafe { TerminateProcess(GetCurrentProcess(), 0) };
    });
}

/// Set in the environment of a relaunched `palmline`: an inherited handle
/// of the process it replaces.
const RELAUNCHED_FROM: &str = "PALMLINE_RELAUNCHED_FROM";

/// Starts `palmline` again with `args` (after the title has suspended); the
/// new process waits until this one has ended.
pub(crate) fn relaunch(args: Vec<std::ffi::OsString>) {
    relaunch_with(args, &[]);
}

/// [`relaunch`] with the environment changed for the new process: each
/// variable set to its value, or taken out (`None`). The settings menu's
/// restart gives it the start switches chosen in this run.
pub(crate) fn relaunch_with(args: Vec<std::ffi::OsString>, env: &[(String, Option<String>)]) {
    use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    let mut me: HANDLE = std::ptr::null_mut();
    // SAFETY: an inheritable duplicate of our own process handle.
    let duplicated = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentProcess(),
            GetCurrentProcess(),
            &mut me,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    } != 0;
    let spawned = std::env::current_exe().and_then(|exe| {
        let mut command = std::process::Command::new(exe);
        command.args(&args);
        for (var, value) in env {
            match value {
                Some(value) => command.env(var, value),
                None => command.env_remove(var),
            };
        }
        if duplicated {
            command.env(RELAUNCHED_FROM, (me as usize).to_string());
        }
        command.spawn()
    });
    if duplicated && !me.is_null() {
        // Our duplicate: the child has its own inherited copy by now (or
        // never started), so this process's goes back.
        // SAFETY: a handle `DuplicateHandle` made for us above.
        unsafe { CloseHandle(me) };
    }
    match spawned {
        Ok(child) => tracing::info!(pid = child.id(), ?args, "relaunch: started"),
        Err(e) => tracing::warn!(%e, "relaunch: failed, the title just ends"),
    }
    if duplicated && !me.is_null() {
        // Our duplicate: the child has its own inherited copy by now (or
        // never started), so this process's handle goes back.
        // SAFETY: a handle `DuplicateHandle` made for us above.
        unsafe { CloseHandle(me) };
    }
}

/// In a relaunched `palmline`, waits (30 s at most) for the process it replaces.
/// Returns `true` when no predecessor handle is inherited or the predecessor
/// exited within the wait, and `false` on malformed/zero handles,
/// `WAIT_TIMEOUT`, or `WAIT_FAILED` so callers avoid truncating shared files.
pub fn wait_for_previous() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    wait_for_previous_with(
        || std::env::var_os(RELAUNCHED_FROM),
        || {
            // SAFETY: removing our own variable before any other thread reads it.
            unsafe { std::env::remove_var(RELAUNCHED_FROM) };
        },
        |handle| {
            wait_for_handle(
                handle as HANDLE,
                30_000,
                |handle, timeout| {
                    // SAFETY: the inherited process handle the previous process gave us.
                    unsafe { WaitForSingleObject(handle, timeout) }
                },
                |handle| {
                    // SAFETY: close the inherited process handle exactly once.
                    unsafe { CloseHandle(handle) };
                },
            )
        },
    )
}

fn parse_inherited_handle(raw: &std::ffi::OsStr) -> Option<usize> {
    raw.to_str()
        .and_then(|h| h.parse::<usize>().ok())
        .filter(|&handle| handle != 0)
}

fn wait_for_previous_with(
    read_env: impl FnOnce() -> Option<std::ffi::OsString>,
    remove_env: impl FnOnce(),
    wait_and_close: impl FnOnce(usize) -> bool,
) -> bool {
    let Some(raw) = read_env() else {
        return true;
    };
    remove_env();
    let Some(handle) = parse_inherited_handle(&raw) else {
        return false;
    };
    wait_and_close(handle)
}

fn wait_for_handle(
    handle: windows_sys::Win32::Foundation::HANDLE,
    timeout_ms: u32,
    wait: impl FnOnce(windows_sys::Win32::Foundation::HANDLE, u32) -> u32,
    close: impl FnOnce(windows_sys::Win32::Foundation::HANDLE),
) -> bool {
    let result = wait(handle, timeout_ms);
    close(handle);
    result == windows_sys::Win32::Foundation::WAIT_OBJECT_0
}

/// Hooks that run once when an orderly shutdown begins. `end` runs them
/// before `TerminateProcess`, which skips any cleanup that would otherwise
/// run after `run` returns.
static ORDERLY_SHUTDOWN: Mutex<Vec<Box<dyn FnOnce() + Send>>> = Mutex::new(Vec::new());
static ORDERLY_SHUTDOWN_RAN: AtomicBool = AtomicBool::new(false);

/// Registers `hook` to run once when an orderly shutdown begins, before the
/// process terminates. A hook runs on the thread that ends the title; keep
/// it quick and non-panicking. Register before the title can end: a hook
/// registered after the shutdown began never runs.
pub fn on_orderly_shutdown(hook: Box<dyn FnOnce() + Send>) {
    ORDERLY_SHUTDOWN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(hook);
}

/// Runs the registered orderly-shutdown hooks, each exactly once, in
/// registration order. `end` calls this before `TerminateProcess`; it is
/// separate so tests can exercise the cleanup without ending the process.
pub fn run_orderly_shutdown_hooks() {
    if ORDERLY_SHUTDOWN_RAN.swap(true, Ordering::SeqCst) {
        return;
    }
    let hooks = std::mem::take(&mut *ORDERLY_SHUTDOWN.lock().unwrap_or_else(|e| e.into_inner()));
    for hook in hooks {
        hook();
    }
}

fn end() {
    // The next start must not see cleanup this process owes it (the crash
    // marker, for one): TerminateProcess skips everything after `run`
    // returns, so the hooks run here, before the process ends.
    run_orderly_shutdown_hooks();
    crate::playtime::checkpoint();
    // The cleanup on a thread of its own, for [`CLEANUP_DEADLINE`] at most:
    // a step that waits for ever (a lock a stuck thread keeps) no longer
    // keeps the process alive, and the step that held it is said. (After
    // Clancy, ka1qux/clancy-larp 1fcac45, GPL-3.0.)
    let step = std::sync::Arc::new(Mutex::new("releasing the pads' triggers and rumble"));
    let at = step.clone();
    let (done, finished) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        palmline_tracy::thread_name("palmline: end cleanup");
        // Release any stiff DualSense triggers and stop pad rumble before terminating.
        super::gameinput::shutdown();
        *at.lock().unwrap_or_else(|e| e.into_inner()) = "ending XeSS frame generation";
        // Intel's frame generation, if it presents: its swap chain and
        // contexts ended in order, never holding the end up past the limit.
        palmline_gpu::xefg::shutdown(std::time::Duration::from_millis(1500));
        *at.lock().unwrap_or_else(|e| e.into_inner()) = "saving the pipeline cache";
        // Compiled host pipelines kept for the next run.
        palmline_gpu::pipeline::save_pipeline_cache();
        let _ = done.send(());
    });
    if finished.recv_timeout(CLEANUP_DEADLINE).is_err() {
        let step = *step.lock().unwrap_or_else(|e| e.into_inner());
        tracing::warn!(
            step,
            seconds = CLEANUP_DEADLINE.as_secs(),
            "title: the end's cleanup did not finish; the process is ended without it"
        );
    }
    palmline_core::logging::shutdown();
    // SAFETY: ends this process, as the console ends a suspended title.
    unsafe { TerminateProcess(GetCurrentProcess(), 0) };
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "lifecycle",
        dlls: &[
            "api-ms-win-core-psm-appnotify-*",
            "ext-ms-win-rtcore-ntuser-window-*",
        ],
        exports: vec![
            hle_export!(RegisterAppStateChangeNotification),
            hle_export!(UnregisterAppStateChangeNotification),
            hle_export!(RegisterAppConstrainedChangeNotification),
            hle_export!(UnregisterAppConstrainedChangeNotification),
            hle_export!(CreateWindowExW),
            hle_export!(CreateWindowExA),
        ],
    }
}

#[cfg(test)]
mod wndproc_tests {
    use super::*;
    use std::ffi::CString;
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, GetUpdateRect, InvalidateRect, PAINTSTRUCT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleA;
    use windows_sys::core::w;

    const CUSTOM_MSG: u32 = wm::WM_APP + 0x42;
    static PAINT_COUNT: AtomicUsize = AtomicUsize::new(0);
    static CUSTOM_COUNT: AtomicUsize = AtomicUsize::new(0);

    extern "system" fn ansi_title_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == wm::WM_PAINT {
            PAINT_COUNT.fetch_add(1, Ordering::SeqCst);
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: valid HWND inside WM_PAINT.
            unsafe {
                BeginPaint(hwnd, &mut ps);
                EndPaint(hwnd, &ps);
            }
            return 0;
        }
        if message == CUSTOM_MSG {
            CUSTOM_COUNT.fetch_add(1, Ordering::SeqCst);
            return 0x1234;
        }
        // SAFETY: forwarding unhandled messages to the ANSI default procedure.
        unsafe { wm::DefWindowProcA(hwnd, message, wparam, lparam) }
    }

    #[test]
    fn subclassed_ansi_window_forwards_paint_and_cleans_up_without_window_props() {
        // `CreateWindowExA` hooks the window into `mouse::handle_window_message`
        // and registers the presenter callback; serialize with `mouse` tests that
        // install process-global `MockOsGuard` / capture state under `MOUSE_TEST_LOCK`.
        let _mouse_guard = crate::modules::gameinput::mouse::test_lock();
        PAINT_COUNT.store(0, Ordering::SeqCst);
        CUSTOM_COUNT.store(0, Ordering::SeqCst);

        let class_name = CString::new(format!("palmline_lifecycle_test_{}", std::process::id())).unwrap();
        // SAFETY: registering a temporary ANSI window class for this test process.
        let instance = unsafe { GetModuleHandleA(std::ptr::null()) };
        let wc = wm::WNDCLASSA {
            lpfnWndProc: Some(ansi_title_proc),
            hInstance: instance,
            lpszClassName: class_name.as_ptr().cast(),
            ..Default::default()
        };
        let atom = unsafe { wm::RegisterClassA(&wc) };
        assert_ne!(atom, 0, "RegisterClassA failed: {}", std::io::Error::last_os_error());

        // CreateWindowExA hooks the window via `hook(hwnd)` and produces a
        // Win32 ANSI->Unicode call-proc handle from `GetWindowLongPtrW`.
        let hwnd = CreateWindowExA(
            0,
            class_name.as_ptr().cast(),
            c"palmline-test".as_ptr().cast(),
            wm::WS_OVERLAPPEDWINDOW,
            0,
            0,
            64,
            64,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        assert!(!hwnd.is_null(), "CreateWindowExA failed: {}", std::io::Error::last_os_error());

        // Must not depend on `SetPropW(hwnd, L"palmline.wndproc", ...)`.
        // SAFETY: querying property on a live HWND we own.
        assert!(unsafe { wm::GetPropW(hwnd, w!("palmline.wndproc")) }.is_null());

        // Invalidate and dispatch WM_PAINT: must reach `ansi_title_proc` and
        // clear the pending update region.
        // SAFETY: valid HWND we own.
        unsafe {
            InvalidateRect(hwnd, std::ptr::null(), 0);
            wm::SendMessageW(hwnd, wm::WM_PAINT, 0, 0);
        }
        assert_eq!(PAINT_COUNT.load(Ordering::SeqCst), 1);
        let mut rect = RECT::default();
        // SAFETY: valid HWND we own.
        assert_eq!(unsafe { GetUpdateRect(hwnd, &mut rect, 0) }, 0, "update region must be validated");

        // Custom message reaches the original ANSI procedure.
        // SAFETY: valid HWND we own.
        assert_eq!(unsafe { wm::SendMessageW(hwnd, CUSTOM_MSG, 0, 0) }, 0x1234);
        assert_eq!(CUSTOM_COUNT.load(Ordering::SeqCst), 1);

        // Hooking the same window a second time must be a no-op (no recursion).
        hook(hwnd);
        // SAFETY: valid HWND we own.
        assert_eq!(unsafe { wm::SendMessageW(hwnd, CUSTOM_MSG, 0, 0) }, 0x1234);
        assert_eq!(CUSTOM_COUNT.load(Ordering::SeqCst), 2);

        // Destroying the window removes its entry on WM_NCDESTROY.
        // SAFETY: valid HWND we own.
        assert_ne!(unsafe { wm::DestroyWindow(hwnd) }, 0);
        assert!(
            !TITLE_PROCS.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&(hwnd as usize)),
            "WM_NCDESTROY must remove the TITLE_PROCS entry"
        );

        // SAFETY: unregistering our test class after its window is destroyed.
        unsafe { wm::UnregisterClassA(class_name.as_ptr().cast(), instance) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::core::w;

    #[test]
    fn predecessor_timeout_disallows_shared_trace_file_and_closes_handle() {
        let sentinel = 0x1234usize as windows_sys::Win32::Foundation::HANDLE;
        let closed = std::cell::Cell::new(false);
        let finished = wait_for_handle(
            sentinel,
            30_000,
            |handle, timeout| {
                assert_eq!(handle, sentinel);
                assert_eq!(timeout, 30_000);
                windows_sys::Win32::Foundation::WAIT_TIMEOUT
            },
            |handle| {
                assert_eq!(handle, sentinel);
                assert!(!closed.replace(true));
            },
        );
        assert!(!finished);
        assert!(closed.get());
    }

    #[test]
    fn predecessor_wait_requires_a_signaled_process_handle() {
        for (wait_result, expected) in [
            (windows_sys::Win32::Foundation::WAIT_OBJECT_0, true),
            (windows_sys::Win32::Foundation::WAIT_FAILED, false),
            (windows_sys::Win32::Foundation::WAIT_ABANDONED, false),
        ] {
            let sentinel = 0x5678usize as windows_sys::Win32::Foundation::HANDLE;
            let closed = std::cell::Cell::new(false);
            let finished = wait_for_handle(
                sentinel,
                30_000,
                |handle, timeout| {
                    assert_eq!(handle, sentinel);
                    assert_eq!(timeout, 30_000);
                    wait_result
                },
                |handle| {
                    assert_eq!(handle, sentinel);
                    assert!(!closed.replace(true));
                },
            );
            assert_eq!(finished, expected, "wait_result={wait_result}");
            assert!(closed.get(), "handle not closed for {wait_result}");
        }
    }

    #[test]
    fn predecessor_wait_handles_absent_malformed_zero_and_valid_handles() {
        // Absent env var: predecessor wait is not applicable, returns true without waiting.
        let mut removed = false;
        let mut waited = false;
        assert!(wait_for_previous_with(
            || None,
            || removed = true,
            |_| {
                waited = true;
                false
            },
        ));
        assert!(!removed);
        assert!(!waited);

        // Zero and malformed values: remove env var, skip Win32 wait/close, return false.
        for raw in ["", "0", "not-a-handle", "-1", " 42"] {
            let mut removed = false;
            let mut waited = false;
            let finished = wait_for_previous_with(
                || Some(raw.into()),
                || removed = true,
                |_| {
                    waited = true;
                    true
                },
            );
            assert!(!finished, "expected false for {raw:?}");
            assert!(removed, "expected env removal for {raw:?}");
            assert!(!waited, "must not wait on invalid handle {raw:?}");
        }

        // Valid handle value: removes env var and forwards parsed handle to wait/close.
        for wait_result in [true, false] {
            let mut removed = false;
            let mut seen_handle = None;
            let finished = wait_for_previous_with(
                || Some("42".into()),
                || removed = true,
                |handle| {
                    seen_handle = Some(handle);
                    wait_result
                },
            );
            assert_eq!(finished, wait_result);
            assert!(removed);
            assert_eq!(seen_handle, Some(42));
        }
    }

    #[test]
    fn predecessor_wait_for_handle_exercises_real_win32_event() {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

        for (initial_state, expected) in [(0, false), (1, true)] {
            // SAFETY: unnamed manual-reset event created and owned by this test.
            let event = unsafe { CreateEventW(std::ptr::null(), 1, initial_state, std::ptr::null()) };
            assert!(!event.is_null());
            let closed = std::cell::Cell::new(false);
            let finished = wait_for_handle(
                event,
                0,
                |handle, timeout| {
                    // SAFETY: `handle` is an open Win32 event handle owned by this test.
                    unsafe { WaitForSingleObject(handle, timeout) }
                },
                |handle| {
                    // SAFETY: `handle` is closed once by `wait_for_handle`.
                    let ok = unsafe { CloseHandle(handle) };
                    assert_ne!(ok, 0);
                    closed.set(true);
                },
            );
            assert_eq!(finished, expected);
            assert!(closed.get());
        }
    }

    #[test]
    fn direct_and_system_close_requests_are_recognized_and_target_filtered() {
        assert!(is_close_request(wm::WM_CLOSE, 0));
        assert!(is_close_request(wm::WM_SYSCOMMAND, wm::SC_CLOSE as usize | 1));
        assert!(!is_close_request(wm::WM_SYSCOMMAND, wm::SC_MINIMIZE as usize));
        assert!(!is_close_request(wm::WM_SYSCOMMAND, wm::SC_KEYMENU as usize));
        assert!(!is_close_request(wm::WM_NCDESTROY, wm::SC_CLOSE as usize));
        assert_eq!(
            close_request(wm::WM_SYSCOMMAND, wm::SC_CLOSE as usize, true),
            Some("window closed")
        );
        assert_eq!(
            close_request(wm::WM_SYSCOMMAND, (wm::SC_CLOSE as usize) | 0x4, true),
            Some("window closed")
        );
        assert_eq!(
            close_request(wm::WM_CLOSE, 0, true),
            Some("window closed (WM_CLOSE)")
        );
        assert_eq!(close_request(wm::WM_SYSCOMMAND, wm::SC_CLOSE as usize, false), None);
        assert_eq!(close_request(wm::WM_CLOSE, 0, false), None);
        assert_eq!(close_request(wm::WM_SYSCOMMAND, wm::SC_MINIMIZE as usize, true), None);
    }

    struct Window(HWND);

    impl Window {
        fn new(parent: HWND, style: u32) -> Self {
            // SAFETY: a predefined STATIC class and NUL-terminated names; `parent`
            // is null or a live window; no creation data is used.
            let hwnd = unsafe {
                wm::CreateWindowExW(
                    0,
                    w!("STATIC"),
                    w!("palmline lifecycle test"),
                    style,
                    0,
                    0,
                    1,
                    1,
                    parent,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            };
            assert!(!hwnd.is_null());
            Self(hwnd)
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            // SAFETY: destroy this test's own window once, after its children drop first.
            let _ = unsafe { wm::DestroyWindow(self.0) };
        }
    }

    /// Real windows fall into the ancestry categories the close-target
    /// predicate (`is_title_window` in `palmline-gpu`) distinguishes: an owned
    /// top-level window has an owner but is its own root, a child is not
    /// its own root, and an unowned top-level window is its own root.
    /// This pins only those categories against User32; the recorded-HWND
    /// routing itself is exercised in `palmline-gpu`'s host tests
    /// (`recorded_real_hwnd_is_the_only_close_target_and_survives_late_destroy`).
    #[test]
    fn real_windows_have_the_ancestry_categories_close_targeting_uses() {
        let owner = Window::new(std::ptr::null_mut(), wm::WS_OVERLAPPED);
        let presentation = Window::new(owner.0, wm::WS_POPUP); // owned top-level, not a child
        let helper = Window::new(owner.0, wm::WS_POPUP); // owned top-level helper
        let secondary = Window::new(std::ptr::null_mut(), wm::WS_OVERLAPPED); // unowned top-level helper
        let child = Window::new(owner.0, wm::WS_CHILD);

        // SAFETY: all windows are live; `GetParent` and `GetAncestor` only read User32 ancestry.
        unsafe {
            assert!(wm::GetParent(presentation.0) == owner.0);
            assert!(wm::GetAncestor(owner.0, wm::GA_ROOT) == owner.0);
            assert!(wm::GetAncestor(presentation.0, wm::GA_ROOT) == presentation.0);
            assert!(wm::GetAncestor(helper.0, wm::GA_ROOT) == helper.0);
            assert!(wm::GetAncestor(secondary.0, wm::GA_ROOT) == secondary.0);
            assert!(wm::GetAncestor(child.0, wm::GA_ROOT) == owner.0);
            assert!(wm::GetAncestor(child.0, wm::GA_ROOT) != child.0);
        }
    }
}

#[cfg(test)]
mod erase_tests {
    use super::*;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetPixel,
        GetStockObject, PatBlt, ReleaseDC, SelectObject, WHITE_BRUSH, WHITENESS,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::core::w;

    extern "system" fn default_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: the system's default procedure for the test window.
        unsafe { wm::DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    /// A title window whose class erases with a white brush (as
    /// `COLOR_WINDOW + 1` is in the light theme), made through the layer's
    /// `CreateWindowExW` so `hook` puts our procedure in front of the
    /// title's, is erased black; the title's procedure alone would paint
    /// the class's brush. (After larpcity/larp 0a93702, #2783.)
    #[test]
    fn a_title_window_with_a_white_class_brush_is_erased_black() {
        // SAFETY: a class and a hidden window of this test's thread, a
        // memory device context, all released before the test ends.
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let class_name = w!("palmline-test-white-brush");
            let class = wm::WNDCLASSEXW {
                cbSize: size_of::<wm::WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(default_proc),
                hInstance: instance,
                hbrBackground: GetStockObject(WHITE_BRUSH),
                lpszClassName: class_name,
                ..std::mem::zeroed()
            };
            assert_ne!(wm::RegisterClassExW(&class), 0);
            let hwnd = super::CreateWindowExW(
                0,
                class_name,
                w!("palmline test"),
                wm::WS_OVERLAPPEDWINDOW,
                0,
                0,
                96,
                72,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            );
            assert!(!hwnd.is_null());
            assert_eq!(
                wm::GetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC),
                window_proc as *const () as isize,
                "the layer's CreateWindowExW hooked the window"
            );
            let title = TITLE_PROCS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&(hwnd as usize))
                .copied()
                .expect("the title's own procedure is kept for forwarding");
            assert_eq!(title, default_proc as *const () as isize);
            let screen = GetDC(hwnd);
            let dc = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, 96, 72);
            let old = SelectObject(dc, bitmap);

            assert_ne!(PatBlt(dc, 0, 0, 96, 72, WHITENESS), 0);
            let title = std::mem::transmute::<isize, wm::WNDPROC>(title);
            assert_ne!(wm::CallWindowProcW(title, hwnd, wm::WM_ERASEBKGND, dc as usize, 0), 0);
            assert_ne!(GetPixel(dc, 4, 4), 0, "the title's own procedure paints its class's (white) brush");

            assert_ne!(PatBlt(dc, 0, 0, 96, 72, WHITENESS), 0);
            assert_eq!(wm::SendMessageW(hwnd, wm::WM_ERASEBKGND, dc as usize, 0), 1);
            assert_eq!(GetPixel(dc, 4, 4), 0, "erased black through the layer's procedure");

            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
            ReleaseDC(hwnd, screen);
            wm::DestroyWindow(hwnd);
            wm::UnregisterClassW(class_name, instance);
        }
    }
}

#[cfg(test)]
mod orderly_shutdown_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    // The hook registry is process-wide and this is its only test, so the
    // state stays isolated (one test per global state). `end` itself is not
    // called here: TerminateProcess would end the test process with it.
    static RUNS: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn orderly_shutdown_hooks_run_exactly_once_in_registration_order() {
        RUNS.store(0, Ordering::SeqCst);
        let order = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        for name in ["first", "second", "third"] {
            let order = order.clone();
            on_orderly_shutdown(Box::new(move || {
                RUNS.fetch_add(1, Ordering::SeqCst);
                order.lock().unwrap_or_else(|e| e.into_inner()).push(name);
            }));
        }

        run_orderly_shutdown_hooks();
        assert_eq!(RUNS.load(Ordering::SeqCst), 3, "each hook ran once");
        assert_eq!(
            *order.lock().unwrap_or_else(|e| e.into_inner()),
            ["first", "second", "third"],
            "hooks ran in registration order"
        );

        // A second call is a no-op: the process ends after the first, and
        // no hook runs twice.
        run_orderly_shutdown_hooks();
        assert_eq!(RUNS.load(Ordering::SeqCst), 3, "no hook ran twice");
    }
}
