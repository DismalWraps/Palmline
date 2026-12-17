//! Guards for the ray-traced reflections and global illumination of the Ultra quality row,
//! build 1.0.2.1 only ([`install`], [`frame`]). `PALMLINE_RT_ULTRA_GUARDS=0` leaves all out.
//!
//! - The quality table's Ultra row ships five empty ranges (both ends 1.0: two roughness
//!   ranges and three remap ranges), so the reciprocals of their lengths, which the title
//!   computes at each reset of the reflections, are infinite (NaN in the light). Before the
//!   title runs they take the High row's ranges, and the live copies the title makes of the
//!   active row are kept finite the same way.
//! - The reflections' upscale switch (`SR_UPSCALE`) is kept in step with the active global
//!   illumination tier: off at Ultra, on below (the shipped value). Left upscaled at Ultra, an
//!   8x8 blue/purple dot grid showed on cars and metal.
//! - At the entry of the reflections' teardown (`SR_DESTROY`), a tile list pointer that is the
//!   same in both of its slots is cleared in the first: the teardown frees both, and an aliased
//!   one twice (a crash).
//!
//! Every address is this build's; the table's twenty shipped vectors, the upscale switch, both
//! function heads and the teardown's loads of the tile lists are compared byte for byte before
//! anything is written, and nothing is placed otherwise.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};

use palmline_loader::callhook::{self, Regs};

const BUILD_1_0_2_1: &str = "b99f876b74d4a77f";

/// The ray-tracing quality table: four rows (Low, Medium, High, Ultra) of 0x100 bytes.
const TABLE: usize = 0x06B4_D760;
const ROW: usize = 0x100;
/// The roughness ranges (two) and remap ranges (three) of a row, four floats each.
const ROUGH: [usize; 2] = [0x60, 0x70];
const REMAP: [usize; 3] = [0x80, 0x90, 0xA0];
/// Each row's ranges as the build ships them (roughness, then remap): Ultra's are empty.
const SHIPPED: [([[f32; 4]; 2], [f32; 4]); 4] = [
    ([[0.5, 1.0, 0.5, 0.5], [0.25, 0.75, 0.25, 0.25]], [0.5, 1.0, 0.5, 0.5]),
    ([[0.5, 1.0, 0.5, 0.5], [0.25, 0.75, 0.25, 0.25]], [0.75, 1.0, 0.75, 0.75]),
    ([[1.0, 2.0, 1.0, 1.0], [0.5, 0.75, 0.5, 0.5]], [0.0, 0.25, 0.0, 0.0]),
    ([[1.0; 4], [1.0; 4]], [1.0; 4]),
];
/// What an empty range becomes: the High row's first roughness range and its remap range.
const SAFE_ROUGH: [f32; 4] = [1.0, 2.0, 1.0, 1.0];
const SAFE_REMAP: [f32; 4] = [0.0, 0.25, 0.0, 0.0];
/// The live copies of the active row's ranges.
const LIVE_ROUGH: [usize; 3] = [0x06B4_DF70, 0x06B4_DF80, 0x06B4_DF90];
const LIVE_REMAP: [usize; 3] = [0x0876_E160, 0x0876_E170, 0x0876_E180];
/// The active global illumination tier (3 Ultra) and the reflections' upscale switch (shipped 1).
const GI_TIER: usize = 0x06B4_DEF4;
const SR_UPSCALE: usize = 0x06B4_DF58;
/// The reflections' tile lists: three buffers and three views, each in two slots
/// (`B` = `A` + 0x40).
const TILE_BUF_A: usize = 0x0876_E640;
const TILE_VIEW_A: usize = 0x0876_E660;
const TILE_BUF_B: usize = 0x0876_E680;
const TILE_VIEW_B: usize = 0x0876_E6A0;
/// The reflections' reset: `push rbp; push r15; push r14; push r13`.
const SR_RESET: usize = 0x01EE_A9E0;
const SR_RESET_ENTRY: [u8; 7] = [0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55];
/// The reflections' teardown: its pushes and `sub rsp, 28h`.
const SR_DESTROY: usize = 0x0358_D170;
const SR_DESTROY_ENTRY: [u8; 16] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28,
];
/// In the teardown, `lea r13, [TILE_VIEW_A]; lea r14, [TILE_BUF_A]; lea r12, [TILE_VIEW_B]`.
const SR_DESTROY_LISTS: usize = 0x0358_D1A4;
const SR_DESTROY_LISTS_BYTES: [u8; 21] = [
    0x4C, 0x8D, 0x2D, 0xB5, 0x14, 0x1E, 0x05, 0x4C, 0x8D, 0x35, 0x8E, 0x14, 0x1E, 0x05, 0x4C, 0x8D, 0x25, 0xE7, 0x14,
    0x1E, 0x05,
];

const SWITCH: &str = "PALMLINE_RT_ULTRA_GUARDS";

static BASE: AtomicUsize = AtomicUsize::new(0);
static UPSCALE_OK: AtomicBool = AtomicBool::new(false);
static LIVE_FIXES: AtomicU32 = AtomicU32::new(0);
static DOUBLE_FREES: AtomicU32 = AtomicU32::new(0);

fn at<T: Copy>(base: usize, rva: usize) -> *mut T {
    (base + rva) as *mut T
}

/// # Safety
/// `base + rva` is readable data of type `T`.
unsafe fn read<T: Copy>(base: usize, rva: usize) -> T {
    // SAFETY: the caller's.
    unsafe { at::<T>(base, rva).read_volatile() }
}

/// Writes `v` only when it differs.
///
/// # Safety
/// `base + rva` is writable data of type `T`.
unsafe fn write<T: Copy + PartialEq>(base: usize, rva: usize, v: T) {
    // SAFETY: the caller's.
    unsafe {
        if at::<T>(base, rva).read_volatile() != v {
            at::<T>(base, rva).write_volatile(v);
        }
    }
}

/// A range of no length whose start is above a half: what the Ultra row ships.
fn degenerate(v: [f32; 4]) -> bool {
    (v[1] - v[0]).abs() < 1e-4 && v[0] > 0.5
}

/// Whether the table at `table` (four rows) holds the shipped ranges, every one.
fn shipped(table: &[u8]) -> bool {
    let vector = |at: usize| -> Option<[f32; 4]> {
        let b = table.get(at..at + 16)?;
        Some(std::array::from_fn(|i| f32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap_or_default())))
    };
    SHIPPED.iter().enumerate().all(|(row, (rough, remap))| {
        ROUGH.iter().zip(rough).all(|(&off, v)| vector(row * ROW + off) == Some(*v))
            && REMAP.iter().all(|&off| vector(row * ROW + off) == Some(*remap))
    })
}

/// The empty ranges of the Ultra row and of the live copies made finite; how many.
///
/// # Safety
/// `base` is the mapped image of build 1.0.2.1.
unsafe fn guard_ranges(base: usize) -> u32 {
    let ultra = TABLE + 3 * ROW;
    let rough = ROUGH.map(|o| ultra + o);
    let remap = REMAP.map(|o| ultra + o);
    let mut n = 0;
    for (rvas, safe) in [(&rough[..], SAFE_ROUGH), (&remap[..], SAFE_REMAP), (&LIVE_ROUGH[..], SAFE_ROUGH), (&LIVE_REMAP[..], SAFE_REMAP)] {
        for &rva in rvas {
            // SAFETY: the caller's image; these are its data.
            unsafe {
                if degenerate(read(base, rva)) {
                    write(base, rva, safe);
                    n += 1;
                }
            }
        }
    }
    n
}

/// The reflections' upscale switch in step with the global illumination tier.
///
/// # Safety
/// As [`guard_ranges`].
unsafe fn sync_upscale(base: usize) {
    if UPSCALE_OK.load(Relaxed) {
        // SAFETY: the caller's image.
        unsafe {
            let tier: i32 = read(base, GI_TIER);
            write(base, SR_UPSCALE, u8::from(tier != 3));
        }
    }
}

unsafe extern "C" fn on_sr_reset(_regs: *mut Regs) {
    let base = BASE.load(Relaxed);
    // SAFETY: set by `install` before the hook went in.
    unsafe {
        guard_ranges(base);
        sync_upscale(base);
    }
}

unsafe extern "C" fn on_sr_destroy(_regs: *mut Regs) {
    let base = BASE.load(Relaxed);
    let mut cleared = 0;
    for (a, b) in [(TILE_BUF_A, TILE_BUF_B), (TILE_VIEW_A, TILE_VIEW_B)] {
        for k in 0..3 {
            // SAFETY: the image's tile lists (`install` compared the loads of them).
            unsafe {
                let x: u64 = read(base, a + k * 8);
                if x != 0 && x == read::<u64>(base, b + k * 8) {
                    at::<u64>(base, a + k * 8).write_volatile(0);
                    cleared += 1;
                }
            }
        }
    }
    if cleared > 0 && DOUBLE_FREES.fetch_add(1, Relaxed) < 4 {
        tracing::info!(cleared, "RT Ultra guards: an aliased reflection tile list cleared before the teardown frees it twice");
    }
}

/// Whether `PALMLINE_RT_ULTRA_GUARDS` leaves the guards in (on unless `0`/`off`).
fn wanted(set: Option<&str>) -> bool {
    !set.map(str::trim).is_some_and(|v| v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false"))
}

/// Places the guards in the image at `base` if it is build 1.0.2.1 and its bytes are the ones
/// these guards are for; returns whether they are in (then call [`frame`] once a frame).
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize, image_size: usize) -> bool {
    if !blake3_hex.to_ascii_lowercase().starts_with(BUILD_1_0_2_1) {
        tracing::debug!("RT Ultra guards: none for this build");
        return false;
    }
    if !wanted(std::env::var(SWITCH).ok().as_deref()) {
        tracing::info!("RT Ultra guards: left out ({SWITCH}=0)");
        return false;
    }
    if [TABLE + 4 * ROW, SR_UPSCALE + 1, SR_DESTROY_LISTS + SR_DESTROY_LISTS_BYTES.len(), TILE_VIEW_B + 24, LIVE_REMAP[2] + 16]
        .iter()
        .any(|&end| end > image_size)
    {
        tracing::warn!("RT Ultra guards: an address lies outside the image; left out");
        return false;
    }
    // SAFETY: inside the mapped image (checked above), read only.
    let (table, lists, upscale) = unsafe {
        (
            std::slice::from_raw_parts((base + TABLE) as *const u8, 4 * ROW),
            std::slice::from_raw_parts((base + SR_DESTROY_LISTS) as *const u8, SR_DESTROY_LISTS_BYTES.len()),
            read::<u8>(base, SR_UPSCALE),
        )
    };
    if !shipped(table) || lists != SR_DESTROY_LISTS_BYTES {
        tracing::warn!("RT Ultra guards: the quality table or the reflections' teardown is not the one these guards are for; left out");
        return false;
    }
    BASE.store(base, Relaxed);
    // SAFETY: the image of build 1.0.2.1, compared above; no title thread runs yet.
    let guarded = unsafe { guard_ranges(base) };
    UPSCALE_OK.store(upscale == 1, Relaxed);
    if upscale != 1 {
        tracing::warn!(upscale, "RT Ultra guards: the reflections' upscale switch is not the shipped 1; left as it is");
    }
    // SAFETY: the caller's promise; `hook_entry` compares each head before writing.
    let reset = unsafe { callhook::hook_entry(base + SR_RESET, &SR_RESET_ENTRY, on_sr_reset) };
    // SAFETY: as above.
    let destroy = unsafe { callhook::hook_entry(base + SR_DESTROY, &SR_DESTROY_ENTRY, on_sr_destroy) };
    if let Err(e) = &reset {
        tracing::warn!("RT Ultra guards: the reflections' reset is not hooked ({e}); the ranges are kept once a frame only");
    }
    if let Err(e) = &destroy {
        tracing::warn!("RT Ultra guards: the reflections' teardown is not hooked ({e}); an aliased tile list is freed twice as before");
    }
    tracing::info!(
        guarded,
        reset = reset.is_ok(),
        teardown = destroy.is_ok(),
        "RT Ultra guards: the Ultra row's empty ranges made finite, the reflections' upscale kept in step with the GI tier, \
         aliased tile lists cleared before the teardown ({SWITCH}=0 leaves them out)"
    );
    true
}

/// Once a frame (or a thread's tick): the live ranges kept finite and the upscale switch in
/// step with the global illumination tier. Nothing before [`install`] placed the guards.
pub fn frame() {
    let base = BASE.load(Relaxed);
    if base == 0 {
        return;
    }
    // SAFETY: `install` compared the image before it set `BASE`.
    unsafe {
        let n = guard_ranges(base);
        if n > 0 && LIVE_FIXES.fetch_add(1, Relaxed) < 4 {
            tracing::info!(n, "RT Ultra guards: an empty reflection range made finite");
        }
        sync_upscale(base);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> Vec<u8> {
        let mut t = vec![0xA5u8; 4 * ROW];
        for (row, (rough, remap)) in SHIPPED.iter().enumerate() {
            let mut put = |off: usize, v: [f32; 4]| {
                for (i, x) in v.iter().enumerate() {
                    t[row * ROW + off + 4 * i..row * ROW + off + 4 * i + 4].copy_from_slice(&x.to_le_bytes());
                }
            };
            for (&off, v) in ROUGH.iter().zip(rough) {
                put(off, *v);
            }
            for &off in &REMAP {
                put(off, *remap);
            }
        }
        t
    }

    #[test]
    fn the_safe_ranges_are_finite_and_the_shipped_ultra_ones_are_not() {
        assert!(degenerate([1.0; 4]));
        for v in [SAFE_ROUGH, SAFE_REMAP] {
            assert!(!degenerate(v));
            assert!((1.0 / (v[1] - v[0])).is_finite());
        }
        // The High row's own.
        assert_eq!(SHIPPED[2].0[0], SAFE_ROUGH);
        assert_eq!(SHIPPED[2].1, SAFE_REMAP);
        for row in 0..3 {
            assert!(SHIPPED[row].0.iter().all(|v| !degenerate(*v)) && !degenerate(SHIPPED[row].1));
        }
    }

    #[test]
    fn only_the_shipped_table_is_taken() {
        let t = table();
        assert!(shipped(&t));
        // (the last remap range cut short)
        assert!(!shipped(&t[..3 * ROW + REMAP[2] + 15]));
        for row in 0..4 {
            for off in ROUGH.iter().chain(&REMAP) {
                let mut other = t.clone();
                other[row * ROW + off + 7] ^= 0x40;
                assert!(!shipped(&other), "row {row} +{off:#x}");
            }
        }
    }

    #[test]
    fn the_ultra_row_and_the_live_copies_are_made_finite() {
        // (u128s: aligned for the floats; zeroed memory is given lazily)
        let mut mem = vec![0u128; (LIVE_REMAP[2] + 16).div_ceil(16)];
        let base = mem.as_mut_ptr() as usize;
        // SAFETY: inside `mem`.
        unsafe { std::ptr::copy_nonoverlapping(table().as_ptr(), (base + TABLE) as *mut u8, 4 * ROW) };
        for rva in LIVE_ROUGH.iter().chain(&LIVE_REMAP) {
            // SAFETY: inside `mem`.
            unsafe { write(base, *rva, [1.0f32; 4]) };
        }
        // SAFETY: inside `mem`.
        assert_eq!(unsafe { guard_ranges(base) }, 11);
        assert_eq!(unsafe { guard_ranges(base) }, 0);
        // SAFETY: as above.
        unsafe {
            assert_eq!(read::<[f32; 4]>(base, TABLE + 3 * ROW + 0x60), SAFE_ROUGH);
            assert_eq!(read::<[f32; 4]>(base, TABLE + 3 * ROW + 0xA0), SAFE_REMAP);
            assert_eq!(read::<[f32; 4]>(base, LIVE_REMAP[0]), SAFE_REMAP);
            // The other rows as they were.
            assert_eq!(read::<[f32; 4]>(base, TABLE + ROW + 0x80), [0.75, 1.0, 0.75, 0.75]);
        }
    }

    /// The teardown's loads name the tile lists by their addresses, and each list's second
    /// slot lies 0x40 after its first.
    #[test]
    fn the_teardown_loads_the_tile_lists_named_here() {
        let target = |i: usize| {
            let at = SR_DESTROY_LISTS + 7 * i;
            let rel = i32::from_le_bytes(SR_DESTROY_LISTS_BYTES[7 * i + 3..7 * i + 7].try_into().unwrap());
            (at + 7).wrapping_add_signed(rel as isize)
        };
        assert_eq!([target(0), target(1), target(2)], [TILE_VIEW_A, TILE_BUF_A, TILE_VIEW_B]);
        assert_eq!(TILE_BUF_B, TILE_BUF_A + 0x40);
        assert_eq!(TILE_VIEW_B, TILE_VIEW_A + 0x40);
    }

    #[test]
    fn the_switch_is_on_unless_zero_or_off() {
        assert!(wanted(None));
        assert!(wanted(Some("1")));
        assert!(wanted(Some("")));
        assert!(!wanted(Some("0")));
        assert!(!wanted(Some(" off ")));
    }
}
