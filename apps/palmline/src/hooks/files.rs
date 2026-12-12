//! `PALMLINE_FILE_LOG=1` (off by default): every file the title opens by
//! name, once each, to `logs\files.log` (`palmline_hle::filelog`).

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

static FILE_DEVICE: AtomicUsize = AtomicUsize::new(0);

extern "system" fn file_device_detour(path: *const std::ffi::c_char, read_only: u32) -> *mut c_void {
    // SAFETY: the title's path.
    unsafe { palmline_hle::filelog::opened(path) };
    // SAFETY: the original, same signature.
    unsafe {
        std::mem::transmute::<usize, extern "system" fn(*const std::ffi::c_char, u32) -> *mut c_void>(
            FILE_DEVICE.load(Ordering::Acquire),
        )(path, read_only)
    }
}

/// With `PALMLINE_FILE_LOG=1`: logs the files the title opens by name
/// (`palmline_hle::filelog`). Call before the title runs.
pub fn file_log(blake3_hex: &str, base: usize) {
    if !palmline_hle::filelog::on() {
        return;
    }
    let Some(f) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.file_device) else {
        tracing::warn!("hook: no file lookup known for this build; PALMLINE_FILE_LOG does nothing");
        return;
    };
    // SAFETY: this build's entry, compared by the detour; the title has not started.
    match unsafe {
        palmline_loader::detour(base + f.rva, f.entry, f.rip_relative, file_device_detour as *const () as usize, &FILE_DEVICE)
    } {
        Ok(()) => tracing::info!("hook (PALMLINE_FILE_LOG): the files the title opens go to logs\\files.log"),
        Err(e) => tracing::warn!("hook: the title's file lookup at title+{:#x} not placed: {e}", f.rva),
    }
}
