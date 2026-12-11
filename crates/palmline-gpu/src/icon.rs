//! Palmline's window icon: "VI" in the VIctory Launcher's neon colours,
//! built into the program (`assets/palmline.ico`, drawn by
//! `tools/icon/make_icon.py`), at the system's two icon sizes. Set on the
//! host's window class (`crate::host` `host_window`) and on the title's own
//! top-level window, the one shown (`palmline_hle` `lifecycle`, [`set_on`]):
//! on the window and on its class. The taskbar asks the window for its icon
//! with a message that waits only so long; the title's window answers none
//! while its thread is busy at the start, and the taskbar then takes the
//! class's, which the title's class has none of (a run showed Windows'
//! default icon on the taskbar with the window's own set).

use std::sync::OnceLock;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, GCLP_HICON, GCLP_HICONSM, GetSystemMetrics, HICON, ICON_BIG, ICON_SMALL, IMAGE_FLAGS,
    SM_CXICON, SM_CXSMICON, SendMessageW, SetClassLongPtrW, WM_SETICON,
};

/// The icon file: an icon directory and its images (PNG or bitmap).
const FILE: &[u8] = include_bytes!("../../../assets/palmline.ico");

/// The images' version `CreateIconFromResourceEx` is told (3.0).
const VERSION: u32 = 0x0003_0000;

/// The system's large and small icon, made once (as addresses: an icon
/// handle is the system's, valid on every thread for the process's life).
static ICONS: OnceLock<[usize; 2]> = OnceLock::new();

/// The system's large and small icon, each made from the file's image that
/// fits its size best; a default (no icon) for one that cannot be made.
pub(crate) fn icons() -> (HICON, HICON) {
    let [large, small] = *ICONS.get_or_init(|| {
        // SAFETY: plain system metrics.
        [SM_CXICON, SM_CXSMICON].map(|m| make(unsafe { GetSystemMetrics(m) }.max(16) as u32).map_or(0, |i| i.0 as usize))
    });
    (HICON(large as *mut _), HICON(small as *mut _))
}

/// Gives the window `hwnd` (a top-level window of this process) and its
/// class the icon.
pub fn set_on(hwnd: *mut std::ffi::c_void) {
    if hwnd.is_null() {
        return;
    }
    let (large, small) = icons();
    for (which, class, icon) in [(ICON_BIG, GCLP_HICON, large), (ICON_SMALL, GCLP_HICONSM, small)] {
        if !icon.is_invalid() {
            // SAFETY: a window of this process and an icon handle that lives
            // as long as it; the message and the class only store the handle.
            unsafe {
                SendMessageW(HWND(hwnd), WM_SETICON, Some(WPARAM(which as usize)), Some(LPARAM(icon.0 as isize)));
                SetClassLongPtrW(HWND(hwnd), class, icon.0 as isize);
            }
        }
    }
}

fn make(size: u32) -> Option<HICON> {
    let image = image(FILE, size)?;
    // SAFETY: `image` is a whole image of the file, PNG or a bitmap as the
    // call reads an icon resource; the call copies it.
    unsafe { CreateIconFromResourceEx(image, true, VERSION, size as i32, size as i32, IMAGE_FLAGS(0)) }.ok()
}

/// Of an icon file's images, the smallest at least `size` wide, else the
/// largest; its bytes.
fn image(file: &[u8], size: u32) -> Option<&[u8]> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(file.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?));
    if u16_at(0)? != 0 || u16_at(2)? != 1 {
        return None;
    }
    let entries = (0..usize::from(u16_at(4)?)).filter_map(|i| {
        let at = 6 + 16 * i;
        // A width byte of 0 means 256.
        let width = match *file.get(at)? {
            0 => 256,
            w => u32::from(w),
        };
        let (len, offset) = (u32_at(at + 8)? as usize, u32_at(at + 12)? as usize);
        Some((width, file.get(offset..offset.checked_add(len)?)?))
    });
    let (fits, larger): (Vec<_>, Vec<_>) = entries.partition(|&(w, _)| w >= size);
    let best = match fits.into_iter().min_by_key(|&(w, _)| w) {
        Some(found) => found,
        None => larger.into_iter().max_by_key(|&(w, _)| w)?,
    };
    Some(best.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_has_the_sizes_the_window_uses() {
        for (size, want) in [(16, 16), (20, 20), (32, 32), (33, 40), (48, 48), (256, 256), (300, 256)] {
            let found = image(FILE, size).expect("an image");
            let width = |w: u32| image(FILE, w).map(<[u8]>::len);
            assert_eq!(Some(found.len()), width(want), "size {size}");
        }
    }

    #[test]
    fn a_damaged_file_gives_no_image() {
        assert!(image(&[], 32).is_none());
        assert!(image(&[0, 0, 2, 0, 1, 0], 32).is_none());
        let mut cut = FILE[..6 + 16].to_vec();
        cut[4] = 1;
        assert!(image(&cut, 32).is_none());
    }
}
