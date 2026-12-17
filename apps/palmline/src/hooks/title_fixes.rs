//! Small fixes of the title's own code, for stops and limits a console never
//! meets: a few bytes of build 1.0.2.1 each, compared before anything is
//! written and placed before the title runs. Each has a switch that leaves
//! it out.
//!
//! - [`full_pool`]: an element pool's take (title+0xC32580) with no free
//!   element, or no storage, ran `int3` at +0xC32642. It now leaves by its
//!   own way out for "nothing", 0, which every caller tests for.
//!   `PALMLINE_FULL_POOL_GUARD=0` leaves it out.
//! - [`fast_turns`]: past a set speed (about 330 degrees a second) between
//!   two frames, the title shortened the camera turn it makes motion vectors
//!   from (it wrote a shortened previous camera over the real one), so fast
//!   mouse turns smeared under DLSS, FSR, XeSS and frame generation. The jump
//!   to that code (+0x8752D4) is taken out. `PALMLINE_FAST_TURNS=0` leaves it
//!   out.
//! - [`model_info`]: a person's second object's model info is looked up by
//!   its model id (+0x9C) and read without a check (title+0x625698), where
//!   the first object's is checked; an id with none faulted reading +0x15
//!   at +0x62569D, about ten minutes into busy play. That one call now gives
//!   an empty model info for an id with none: no flag set, so the title goes
//!   its own way for neither flag. `PALMLINE_MODEL_INFO_GUARD=0` leaves it
//!   out.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::hooks::RETAIL_BUILD;

/// Code changed in place: its offset in the image, its bytes and what
/// replaces them.
struct Patch {
    what: &'static str,
    rva: usize,
    old: &'static [u8],
    new: &'static [u8],
}

/// `xor edi, edi; jmp <the epilogue, which returns rdi>`, then the `int3`
/// both of the take's checks (an empty free list, no storage) jump to: it
/// becomes a jump back to the first instruction. No branch of the function
/// enters the two bytes after it (its other branches reach +0xC32645).
const FULL_POOL: Patch = Patch {
    what: "a full element pool gives nothing",
    rva: 0xC3_263B,
    old: &[0x31, 0xFF, 0xE9, 0xA6, 0, 0, 0, 0xCC, 0x31, 0xFF],
    new: &[0x31, 0xFF, 0xE9, 0xA6, 0, 0, 0, 0xEB, 0xF7, 0xCC],
};

/// `ja <the turn, shortened>`: that code writes a shortened previous camera
/// at +0x830 of the camera and comes back to the instruction after the jump.
const TURN_LIMIT: Patch = Patch {
    what: "motion vectors follow fast camera turns",
    rva: 0x87_52D4,
    old: &[0x0F, 0x87, 0x26, 0x03, 0, 0],
    new: &[0x90; 6],
};

/// Whether the fix behind `switch` is wanted: on unless an off word.
fn wanted(switch: &str) -> bool {
    palmline_core::switch::asked(switch) != Some(false)
}

/// Writes `p` in the image at `base` (`image_size` bytes) of the build
/// `blake3_hex`, after comparing its bytes; says what happened.
fn place(p: &Patch, blake3_hex: &str, base: usize, image_size: usize, switch: &str) {
    if blake3_hex != RETAIL_BUILD {
        tracing::debug!("title fix: none for this build ({})", p.what);
        return;
    }
    if !wanted(switch) {
        tracing::info!("title fix: left out ({switch}=0): {}", p.what);
        return;
    }
    if p.rva.checked_add(p.old.len()).is_none_or(|end| end > image_size) {
        tracing::warn!("title fix: {} lies outside the image; left out", p.what);
        return;
    }
    // SAFETY: the bytes are the retail build's (its hash), mapped at `base`
    // (checked inside the image above), and compared before they are
    // written; whole instructions, entered only at their first; no title
    // code runs yet.
    match unsafe { palmline_loader::patch(base + p.rva, p.old, p.new) } {
        Ok(()) => tracing::info!("title fix: {} (title+{:#x}; {switch}=0 leaves it out)", p.what, p.rva),
        Err(e) => tracing::warn!("title fix: {}: not placed at title+{:#x} ({e}); the title's code is left as it is", p.what, p.rva),
    }
}

/// A full element pool gives nothing ([`FULL_POOL`]) in the image at `base`.
/// Call before the title runs.
pub fn full_pool(blake3_hex: &str, base: usize, image_size: usize) {
    place(&FULL_POOL, blake3_hex, base, image_size, "PALMLINE_FULL_POOL_GUARD");
}

/// Motion vectors follow fast camera turns ([`TURN_LIMIT`]) in the image at
/// `base`. Call before the title runs.
pub fn fast_turns(blake3_hex: &str, base: usize, image_size: usize) {
    place(&TURN_LIMIT, blake3_hex, base, image_size, "PALMLINE_FAST_TURNS");
}

/// The call of the model-info lookup for a person's second object, the
/// only place its answer goes unchecked.
const MODEL_INFO_CALL: usize = 0x62_5698;
const MODEL_INFO_CALL_OLD: [u8; 5] = [0xE8, 0xE3, 0x0B, 0x8D, 0x04];
/// The lookup `(model id) -> model info, or 0`.
const MODEL_INFO_LOOKUP: usize = 0x4EF_6280;
/// What the code after the call reads of the answer, each for one flag:
/// `test byte [rax+0x15], 0x20` and `test byte [rax+0xA1], 0x20`. Compared
/// with the image too, so [`NO_MODEL_INFO`] is known to cover them.
const MODEL_INFO_READS: [(usize, &[u8]); 2] =
    [(0x62_569D, &[0xF6, 0x40, 0x15, 0x20]), (0x62_56AA, &[0xF6, 0x80, 0xA1, 0x00, 0x00, 0x00, 0x20])];
/// The title's lookup, as it is.
static MODEL_INFO: AtomicUsize = AtomicUsize::new(0);
/// What that call gives for an id with no model info: no flag set, and the
/// code keeps nothing of it.
static NO_MODEL_INFO: [u8; 0xA2] = [0; 0xA2];
/// How often an id had none (said in the log at 1, 2, 4, 8, ...).
static NO_MODEL_INFO_GIVEN: AtomicU32 = AtomicU32::new(0);

/// In place of that one call of the lookup: its answer, or [`NO_MODEL_INFO`]
/// for an id with none.
extern "system" fn model_info_or_none(id: u32) -> usize {
    // SAFETY: the title's lookup ([`model_info`] stores it before placing
    // the call), with the call's own argument.
    let lookup: extern "system" fn(u32) -> usize = unsafe { std::mem::transmute(MODEL_INFO.load(Ordering::Acquire)) };
    let found = lookup(id);
    if found != 0 {
        return found;
    }
    let times = NO_MODEL_INFO_GIVEN.fetch_add(1, Ordering::Relaxed).saturating_add(1);
    if times.is_power_of_two() {
        tracing::warn!(
            id,
            times,
            "title fix: a person's object with no model info, read as one with no flags (said at the 1st, 2nd, 4th... time)"
        );
    }
    NO_MODEL_INFO.as_ptr() as usize
}

/// A person's object with no model info is read as one with no flags, in
/// the image at `base` (see the module's notes). Call before the title runs.
pub fn model_info(blake3_hex: &str, base: usize, image_size: usize) {
    const SWITCH: &str = "PALMLINE_MODEL_INFO_GUARD";
    const WHAT: &str = "a person's object with no model info is read as one with no flags";
    if blake3_hex != RETAIL_BUILD {
        tracing::debug!("title fix: none for this build ({WHAT})");
        return;
    }
    if !wanted(SWITCH) {
        tracing::info!("title fix: left out ({SWITCH}=0): {WHAT}");
        return;
    }
    let reads_ok = MODEL_INFO_READS.iter().all(|&(rva, bytes)| {
        rva + bytes.len() <= image_size
            // SAFETY: inside the mapped image (checked first), read only.
            && unsafe { std::slice::from_raw_parts((base + rva) as *const u8, bytes.len()) } == bytes
    });
    if MODEL_INFO_LOOKUP >= image_size || MODEL_INFO_CALL + 5 > image_size || !reads_ok {
        tracing::warn!("title fix: the code after title+{MODEL_INFO_CALL:#x} is not the table's; {WHAT}: left out");
        return;
    }
    MODEL_INFO.store(base + MODEL_INFO_LOOKUP, Ordering::Release);
    // SAFETY: the bytes are the retail build's (its hash), mapped at `base`
    // and compared before they are written; `model_info_or_none` has the
    // lookup's signature and calling convention and keeps the registers the
    // code after the call reads (rbx, rbp, rsi, rdi and r14 are
    // callee-saved); no title code runs yet.
    match unsafe { palmline_loader::call_site(base + MODEL_INFO_CALL, &MODEL_INFO_CALL_OLD, model_info_or_none as *const () as usize) } {
        Ok(()) => tracing::info!("title fix: {WHAT} (title+{MODEL_INFO_CALL:#x}; {SWITCH}=0 leaves it out)"),
        Err(e) => tracing::warn!("title fix: {WHAT}: not placed at title+{MODEL_INFO_CALL:#x} ({e})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};

    /// `code` in a page that can run, kept for the test process's life.
    fn page(code: &[u8]) -> usize {
        // SAFETY: a new page, larger than the code.
        unsafe {
            let page = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE).cast::<u8>();
            assert!(!page.is_null() && code.len() <= 0x1000);
            page.copy_from_nonoverlapping(code.as_ptr(), code.len());
            page as usize
        }
    }

    /// A take shaped as the title's: an empty list (`0x1FFFE`) jumps to the
    /// stop, anything else makes 7. Its start, and where the patch goes.
    fn take() -> (usize, usize) {
        // push rdi; cmp ecx, 0x1FFFE; je <the stop>; mov edi, 7; jmp <the end>
        let mut code = vec![0x57, 0x81, 0xF9, 0xFE, 0xFF, 0x01, 0x00, 0x74, 0x00, 0xBF, 7, 0, 0, 0, 0xE9, 0, 0, 0, 0];
        let window = code.len();
        code[8] = (window + 7 - 9) as u8;
        let done = window + 7 + 0xA6;
        code[15..19].copy_from_slice(&((done - window) as u32).to_le_bytes());
        code.extend_from_slice(FULL_POOL.old);
        code.resize(done, 0xCC);
        code.extend_from_slice(&[0x48, 0x89, 0xF8, 0x5F, 0xC3]); // mov rax, rdi; pop rdi; ret
        (page(&code), window)
    }

    #[test]
    fn a_full_pool_gives_nothing_and_others_are_as_before() {
        let (at, window) = take();
        // SAFETY: the page above, which nothing runs yet; then code with this signature.
        let run: extern "system" fn(u32) -> usize = unsafe {
            palmline_loader::patch(at + window, FULL_POOL.old, FULL_POOL.new).unwrap();
            std::mem::transmute(at)
        };
        assert_eq!(run(3), 7);
        assert_eq!(run(0x1_FFFE), 0);
    }

    /// The stop's jump back lands on the `xor edi, edi` the patch keeps.
    #[test]
    fn the_stop_jumps_back_to_the_way_out() {
        let stop = 7;
        assert_eq!(FULL_POOL.new[stop], 0xEB);
        assert_eq!(stop as isize + 2 + FULL_POOL.new[stop + 1] as i8 as isize, 0);
        assert_eq!(FULL_POOL.old[..stop], FULL_POOL.new[..stop]);
        assert_eq!(TURN_LIMIT.old.len(), TURN_LIMIT.new.len());
    }

    /// Build 1.0.2.1's executable as `PALMLINE_TEST_GAME_EXE` names it (read
    /// only, never written): `len` bytes at `rva` of its sections; `None`
    /// without the variable.
    fn executable(rva: usize, len: usize) -> Option<Vec<u8>> {
        let path = std::env::var_os("PALMLINE_TEST_GAME_EXE")?;
        let file = std::fs::read(path).expect("the executable reads");
        let u16_at = |at: usize| u16::from_le_bytes([file[at], file[at + 1]]) as usize;
        let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let pe = u32_at(0x3C);
        let sections = pe + 24 + u16_at(pe + 20);
        let (va, _, raw) = (0..u16_at(pe + 6))
            .map(|i| sections + i * 40)
            .map(|s| (u32_at(s + 12), u32_at(s + 16), u32_at(s + 20)))
            .find(|&(va, size, _)| rva >= va && rva + len <= va + size)?;
        file.get(raw + rva - va..raw + rva - va + len).map(<[u8]>::to_vec)
    }

    /// With the executable: every patch's bytes are the file's, and the
    /// model info call is the lookup's, with the reads after it.
    #[test]
    fn the_patches_are_the_executables_when_one_is_given() {
        for p in [&FULL_POOL, &TURN_LIMIT] {
            let Some(found) = executable(p.rva, p.old.len()) else { return };
            assert_eq!(found, p.old, "{}", p.what);
        }
        assert_eq!(executable(MODEL_INFO_CALL, 5).unwrap(), MODEL_INFO_CALL_OLD);
        for (rva, bytes) in MODEL_INFO_READS {
            assert_eq!(executable(rva, bytes.len()).unwrap(), bytes, "{rva:#x}");
        }
        // The lookup's end: `xor eax, eax; ret` for an id with none.
        assert_eq!(executable(MODEL_INFO_LOOKUP + 0x48, 3).unwrap(), [0x31, 0xC0, 0xC3]);
    }

    /// A lookup that knows every id but 0.
    static FOUND: [u8; 0xA2] = [0x20; 0xA2];
    extern "system" fn lookup_all_but_zero(id: u32) -> usize {
        if id == 0 { 0 } else { FOUND.as_ptr() as usize }
    }

    #[test]
    fn an_object_with_no_model_info_reads_as_one_with_no_flags() {
        MODEL_INFO.store(lookup_all_but_zero as *const () as usize, Ordering::Release);
        assert_eq!(model_info_or_none(7), FOUND.as_ptr() as usize);
        let none = model_info_or_none(0);
        assert_eq!(none, NO_MODEL_INFO.as_ptr() as usize);
        // The two flags the code after the call tests, at the offsets its
        // instructions read.
        for (_, bytes) in MODEL_INFO_READS {
            let at = if bytes[1] == 0x40 { usize::from(bytes[2]) } else { u32::from_le_bytes(bytes[2..6].try_into().unwrap()) as usize };
            assert!(at < NO_MODEL_INFO.len());
            // SAFETY: inside NO_MODEL_INFO (checked above).
            assert_eq!(unsafe { *(none as *const u8).add(at) } & bytes[bytes.len() - 1], 0);
        }
    }

    #[test]
    fn the_model_info_call_is_the_lookups() {
        let to = i32::from_le_bytes(MODEL_INFO_CALL_OLD[1..].try_into().unwrap());
        assert_eq!(MODEL_INFO_CALL_OLD[0], 0xE8);
        assert_eq!((MODEL_INFO_CALL + 5).wrapping_add_signed(to as isize), MODEL_INFO_LOOKUP);
    }
}
