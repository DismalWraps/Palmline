//! Guards over faults of the title's own code, keyed by the build's hash
//! and placed before it runs.
//!
//! - [`pool_bounds`]: a pool scan that reads a slot's bounds through a
//!   pointer it does not test for null.
//! - [`fw_pool_worker`]: a load phase whose eight workers race on shared
//!   pool state.
//! - [`stall_break`]: a watchdog's break for a debugger, which ends the
//!   game on the PC.

use std::sync::atomic::{AtomicUsize, Ordering};

/// An empty box (`min > max` on every axis), on 16 bytes as the scan's
/// `vmovaps` loads want it: what the guarded getter gives for a slot whose
/// bounds pointer is null, so the scan's own test skips the slot.
#[repr(C, align(16))]
struct EmptyBounds {
    min: [f32; 4],
    max: [f32; 4],
}

static EMPTY_BOUNDS: EmptyBounds = EmptyBounds { min: [1.0, 1.0, 1.0, 0.0], max: [-1.0, -1.0, -1.0, 0.0] };

/// In place of the pool scan's bounds getter (`lea rax, [rcx + 0x70]; ret`):
/// the same for a pointer, the empty box for null. Written in assembly so
/// that, like the getter, it changes `rax` and the flags only: the scan
/// may rely on more of its registers across this call than the calling
/// convention promises it.
#[unsafe(naked)]
extern "system" fn bounds_or_empty() {
    core::arch::naked_asm!(
        "test rcx, rcx",
        "jz 2f",
        "lea rax, [rcx + 0x70]",
        "ret",
        "2:",
        "lea rax, [rip + {empty}]",
        "ret",
        empty = sym EMPTY_BOUNDS,
    )
}

/// Retargets the pool scan's call of its bounds getter in the image at
/// `base` (`palmline_game::hooks::PoolBounds`) to [`bounds_or_empty`]: a
/// slot whose bounds pointer is null (a slot being streamed out or torn
/// down) is skipped by the scan's own test instead of ending the game
/// with a read of 0x70. Before, that fault also left a lock of the title's
/// held while it unwound, until its 31 s watchdog ended the run. Only when
/// the code around the call and the getter are the table's, byte for byte.
/// Call before the title runs.
pub fn pool_bounds(blake3_hex: &str, base: usize, image_size: usize) {
    const WITHOUT: &str = "a pool slot with no bounds ends the game as before";
    let Some(b) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.pool_bounds) else {
        tracing::debug!("hook: none for this build (pool bounds scan)");
        return;
    };
    let inside = |rva: usize, len: usize| rva.checked_add(len).is_some_and(|end| end <= image_size);
    if !inside(b.context_rva, b.context.len()) || !inside(b.getter_rva, b.getter.len()) {
        tracing::warn!("hook: the pool bounds scan's code lies outside the image: {WITHOUT}");
        return;
    }
    // SAFETY: inside the mapped image (checked above), read only.
    let same = unsafe {
        std::slice::from_raw_parts((base + b.context_rva) as *const u8, b.context.len()) == b.context
            && std::slice::from_raw_parts((base + b.getter_rva) as *const u8, b.getter.len()) == b.getter
    };
    if !same {
        tracing::warn!("hook: the pool bounds scan at title+{:#x} is not the code the table names: {WITHOUT}", b.call.rva);
        return;
    }
    // SAFETY: a direct call of this exact image, compared above; the guard
    // stands for the getter at this one site; no title code runs yet.
    match unsafe { palmline_loader::call_site(base + b.call.rva, &b.call.bytes, bounds_or_empty as *const () as usize) } {
        Ok(()) => tracing::debug!("hook: the pool bounds scan's getter at title+{:#x} skips a slot with no bounds", b.call.rva),
        Err(e) => tracing::warn!("hook: the pool bounds scan's call at title+{:#x} not changed: {e}; {WITHOUT}", b.call.rva),
    }
}

/// The load phase's worker as it was.
static FW_POOL_WORKER: AtomicUsize = AtomicUsize::new(0);

/// The lock that serialises the worker's runs: a critical section, which
/// is re-entrant on its thread (a worker may reach the function again from
/// inside it). Made before the detour is placed, never moved or deleted.
static FW_POOL_LOCK: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

/// In place of the load phase's worker: the function as it was, one run at
/// a time. Its four argument registers and its result are passed through
/// as they are (it takes one 32-bit argument and returns nothing, so the
/// rest are unused).
extern "system" fn fw_pool_worker_serialised(a: usize, b: usize, c: usize, d: usize) -> usize {
    use windows_sys::Win32::System::Threading::{CRITICAL_SECTION, EnterCriticalSection, LeaveCriticalSection};
    let lock = FW_POOL_LOCK.get().copied().map(|l| l as *mut CRITICAL_SECTION);
    // SAFETY: made in `fw_pool_worker` before the detour went in; it lives
    // for the process.
    if let Some(lock) = lock {
        unsafe { EnterCriticalSection(lock) };
    }
    // SAFETY: the function as it was, with the registers it was called with.
    let original: extern "system" fn(usize, usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(FW_POOL_WORKER.load(Ordering::Acquire)) };
    let result = original(a, b, c, d);
    if let Some(lock) = lock {
        // SAFETY: entered above on this thread.
        unsafe { LeaveCriticalSection(lock) };
    }
    result
}

/// Detours the load-time pool phase's worker in the image at `base`
/// (`palmline_game::hooks::Hooks::fw_pool_worker`) so that its eight
/// workers run it one at a time. Run at once, they race on shared state of
/// the title's pools: one loop frees what another still reads (an
/// access violation, or a call through a null table), and bit sets and
/// hash tables are written without atomics. Loading is a moment of the
/// start, so serialising it costs little. `PALMLINE_FWPOOL_GUARD=0` leaves
/// the function as it is. Call before the title runs.
pub fn fw_pool_worker(blake3_hex: &str, base: usize, image_size: usize) {
    const NAME: &str = "PALMLINE_FWPOOL_GUARD";
    let Some(f) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.fw_pool_worker) else {
        tracing::debug!("hook: none for this build (pool load phase)");
        return;
    };
    if std::env::var_os(NAME).is_some() && !palmline_core::switch::on(NAME) {
        tracing::info!("hook: the pool load phase's workers run at once, as the title's ({NAME}=0)");
        return;
    }
    if f.rva.checked_add(f.entry.len()).is_none_or(|end| end > image_size) {
        tracing::warn!("hook: the pool load phase's worker lies outside the image; its workers run at once");
        return;
    }
    FW_POOL_LOCK.get_or_init(|| {
        use windows_sys::Win32::System::Threading::{CRITICAL_SECTION, InitializeCriticalSectionAndSpinCount};
        // Never freed: the lock is used for the whole run.
        // SAFETY: plain data, initialised in place before any use.
        let lock: &'static mut CRITICAL_SECTION = Box::leak(Box::new(unsafe { std::mem::zeroed() }));
        // SAFETY: an unused critical section of ours; a spin before sleeping
        // suits the workers' short runs.
        unsafe { InitializeCriticalSectionAndSpinCount(lock, 4000) };
        std::ptr::from_mut(lock) as usize
    });
    // SAFETY: the table is for this exact image (its hash), mapped at `base`;
    // `detour` compares the prologue; no title code runs yet.
    match unsafe {
        palmline_loader::detour(
            base + f.rva,
            f.entry,
            f.rip_relative,
            fw_pool_worker_serialised as *const () as usize,
            &FW_POOL_WORKER,
        )
    } {
        Ok(()) => tracing::debug!("hook: the pool load phase's worker at title+{:#x} runs one at a time", f.rva),
        Err(e) => tracing::warn!("hook: the pool load phase's worker at title+{:#x} not placed: {e}; its workers run at once", f.rva),
    }
}

/// Has the crash handler step over the frame-stall watchdog's `int3` in the
/// image at `base` (`palmline_game::hooks::Hooks::stall_break`), as a
/// debugger would; the title's own jump after it goes on. Players on 6 and
/// 8 GB cards had the game end there. Only when the site is `int3; jmp
/// short`, as the table says. Call before the title runs.
pub fn stall_break(blake3_hex: &str, base: usize, image_size: usize) {
    let Some(rva) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.stall_break) else {
        tracing::debug!("hook: none for this build (frame-stall break)");
        return;
    };
    if rva.checked_add(2).is_none_or(|end| end > image_size) {
        tracing::warn!("hook: the frame-stall break lies outside the image; it ends the game as before");
        return;
    }
    // SAFETY: inside the mapped image (checked above), read only.
    let bytes = unsafe { ((base + rva) as *const [u8; 2]).read_unaligned() };
    if bytes != [0xCC, 0xEB] {
        tracing::warn!("hook: title+{rva:#x} is not the frame-stall break the table names; it ends the game as before");
        return;
    }
    palmline_loader::step_over_breaks(vec![base + rva]);
    tracing::debug!("hook: the frame-stall break at title+{rva:#x} is stepped over");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The empty box fails `min <= max` on all three axes, so the scan's
    /// `vcmpleps; vmovmskps; not al; test al, 7; jne` skips the slot; and it
    /// lies on 16 bytes for `vmovaps`.
    #[test]
    fn the_empty_box_is_skipped_by_the_scans_test() {
        let at = std::ptr::from_ref(&EMPTY_BOUNDS) as usize;
        assert_eq!(at % 16, 0);
        let mut le = 0u8;
        for axis in 0..3 {
            if EMPTY_BOUNDS.min[axis] <= EMPTY_BOUNDS.max[axis] {
                le |= 1 << axis;
            }
        }
        assert_eq!(!le & 7, 7);
    }

    /// The guarded getter gives the getter's answer for a pointer and the
    /// empty box for null.
    #[test]
    fn the_guarded_getter_adds_the_offset_or_gives_the_empty_box() {
        // SAFETY: the stub reads rcx and returns rax, as this signature says.
        let getter: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(bounds_or_empty as *const ()) };
        assert_eq!(getter(0x1234_5000), 0x1234_5070);
        assert_eq!(getter(0), std::ptr::from_ref(&EMPTY_BOUNDS) as usize);
    }
}
