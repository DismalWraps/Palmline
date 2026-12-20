//! 3x and 4x of Intel's XeSS frame generation off Intel cards: the one
//! known build of `libxess_fg.dll` is changed in this process's memory, before
//! its first context is made, so it takes and reports two or three generated
//! frames to each of the title's instead of one.
//!
//! Intel's library offers one generated frame (2x) on every card that is not
//! Intel's. That cap is five places in its code: a branch to a one-frame
//! fallback, a branch to a lighter model, the default ceiling, the clamp of
//! the count asked at init, and the most it reports. Only
//! `libxess_fg.dll` 1.3.1.78 (XeSS SDK 3.0.1 / 3.0.2; the image's PE time
//! stamp `0x69cb0f4d` and `SizeOfImage` `0x015ed000`) is known; every other
//! build is left as it is and runs at 2x. Before the first write every place
//! is read and must hold exactly the bytes below; each write is read back,
//! and a failed one puts the places written before it back to those same
//! bytes. The file on disk is never written: the pages are this process's
//! copy of the image (copy-on-write).
//!
//! None of the places holds an absolute address, so the image's relocation
//! (wherever Windows or Wine maps it) leaves their bytes as listed.
//!
//! The places and their bytes follow the research behind OptiScaler / AMD-NR's
//! XeFGUnlock (Coldwood1026 and contributors) as written in Rust by
//! HJY-hajiyang's VDL-FSR and VGLALALA's vodka-rdna (GPL-3.0); see NOTICE.md.

use std::ffi::c_void;

/// The one build the places below were read from.
pub(crate) const BUILD: &str = "libxess_fg.dll 1.3.1.78 (XeSS SDK 3.0.1 / 3.0.2)";
const TIMESTAMP: u32 = 0x69cb_0f4d;
const SIZE_OF_IMAGE: u32 = 0x015e_d000;

/// The most generated frames to each of the title's this lifts the cap to
/// (4x).
pub(crate) const MOST: u32 = 3;

/// The bytes of the PE header read: the image's first page.
const HEADER: usize = 0x1000;

/// One place of the cap: where it is (from the image's start), the bytes the
/// known build holds there, and what is written instead for `n` generated
/// frames.
struct Site {
    name: &'static str,
    offset: u32,
    expected: &'static [u8],
    written: fn(u32) -> Vec<u8>,
}

const SITES: [Site; 5] = [
    // `jne rel32` (+0xcc) to the one-frame fallback's way round becomes a
    // `jmp rel32` (+0xcd) to the same target and a `nop`.
    Site {
        name: "frame-count fallback",
        offset: 0x0020_da4f,
        expected: &[0x0f, 0x85, 0xcc, 0x00, 0x00, 0x00],
        written: |_| vec![0xe9, 0xcd, 0x00, 0x00, 0x00, 0x90],
    },
    // `je +9` into the lighter model's choice becomes `jmp +6`, past it.
    Site { name: "model downgrade", offset: 0x001a_5de4, expected: &[0x74, 0x09], written: |_| vec![0xeb, 0x06] },
    // `mov ebx, 3`: the default ceiling.
    Site {
        name: "default ceiling",
        offset: 0x001a_517d,
        expected: &[0xbb, 0x03, 0x00, 0x00, 0x00],
        written: |n| imm32(&[0xbb], n),
    },
    // `mov dword [rdi+0x16c], 1`: the count asked at init, clamped.
    Site {
        name: "init clamp",
        offset: 0x001a_45c2,
        expected: &[0xc7, 0x87, 0x6c, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00],
        written: |n| imm32(&[0xc7, 0x87, 0x6c, 0x01, 0x00, 0x00], n),
    },
    // `mov eax, 1`: the most it reports (`maxSupportedInterpolations`).
    Site {
        name: "reported most",
        offset: 0x0020_973b,
        expected: &[0xb8, 0x01, 0x00, 0x00, 0x00],
        written: |n| imm32(&[0xb8], n),
    },
];

/// `opcode` followed by `n` as a little-endian 32-bit immediate.
fn imm32(opcode: &[u8], n: u32) -> Vec<u8> {
    [opcode, &n.to_le_bytes()].concat()
}

/// The time stamp and `SizeOfImage` of the PE32+ image whose first bytes
/// are `header`.
fn header_of(header: &[u8]) -> Result<(u32, u32), String> {
    let u16_at = |at: usize| header.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |at: usize| header.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if u16_at(0) != Some(0x5a4d) {
        return Err("not a PE image (no MZ)".to_owned());
    }
    let nt = u32_at(0x3c).ok_or("not a PE image (no header offset)")? as usize;
    if !(0x40..=HEADER - 0x60).contains(&nt) {
        return Err(format!("not a PE image (header offset {nt:#x})"));
    }
    if u32_at(nt) != Some(0x0000_4550) {
        return Err("not a PE image (no PE signature)".to_owned());
    }
    // The file header is 20 bytes; the optional header follows.
    let magic = u16_at(nt + 24).ok_or("not a PE image (cut short)")?;
    if magic != 0x020b {
        return Err(format!("not a 64-bit image (optional header magic {magic:#x})"));
    }
    let timestamp = u32_at(nt + 8).ok_or("not a PE image (cut short)")?;
    let size = u32_at(nt + 24 + 56).ok_or("not a PE image (cut short)")?;
    Ok((timestamp, size))
}

/// The image whose first bytes are `header` is the known build.
fn known_header(header: &[u8]) -> Result<(), String> {
    let (timestamp, size) = header_of(header)?;
    if (timestamp, size) != (TIMESTAMP, SIZE_OF_IMAGE) {
        return Err(format!(
            "not the known build (PE time stamp {timestamp:#010x}, SizeOfImage {size:#x}; 3x and 4x are known only for {BUILD})"
        ));
    }
    Ok(())
}

/// Every place holds the known build's bytes; `read` gives the bytes of the
/// image at an offset (`None`: not readable).
fn sites_match(read: impl Fn(u32, usize) -> Option<Vec<u8>>) -> Result<(), String> {
    for site in &SITES {
        match read(site.offset, site.expected.len()) {
            Some(got) if got == site.expected => {}
            Some(got) => {
                return Err(format!(
                    "the {} at {:#x} holds {:02x?}, not {:02x?}",
                    site.name, site.offset, got, site.expected
                ));
            }
            None => return Err(format!("the {} at {:#x} is not readable", site.name, site.offset)),
        }
    }
    Ok(())
}

/// What each place gets for `n` generated frames (2: 3x, 3: 4x).
fn writes(n: u32) -> Result<Vec<(&'static Site, Vec<u8>)>, String> {
    if !(2..=MOST).contains(&n) {
        return Err(format!("{n} generated frames are not offered (2 or 3)"));
    }
    Ok(SITES.iter().map(|site| (site, (site.written)(n))).collect())
}

/// `len` bytes at `offset` in the image at `base` can be read: committed
/// memory of that image, not a guard or no-access page.
pub(crate) fn readable(base: *const u8, offset: u32, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
    };
    let start = base.wrapping_add(offset as usize);
    // SAFETY: plain data, all zero bits valid.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: any address may be asked about; room for the answer.
    let got = unsafe { VirtualQuery(start.cast(), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
    if got == 0 || info.State != MEM_COMMIT || info.AllocationBase.cast_const() != base.cast::<c_void>() {
        return false;
    }
    if info.Protect & (PAGE_GUARD | PAGE_NOACCESS) != 0 || info.Protect == 0 {
        return false;
    }
    let end = info.BaseAddress as usize + info.RegionSize;
    (start as usize).checked_add(len).is_some_and(|e| e <= end)
}

/// A copy of `len` bytes at `offset` in the image at `base`, where they
/// can be read.
pub(crate) fn read(base: *const u8, offset: u32, len: usize) -> Option<Vec<u8>> {
    if !readable(base, offset, len) {
        return None;
    }
    // SAFETY: committed, readable memory of the image (checked above).
    Some(unsafe { std::slice::from_raw_parts(base.add(offset as usize), len) }.to_vec())
}

/// Writes `bytes` at `offset` in the image at `base` (its code: the page's
/// protection is lifted for the write and put back), then reads them back.
pub(crate) fn write(base: *const u8, offset: u32, bytes: &[u8]) -> Result<(), String> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if !readable(base, offset, bytes.len()) {
        return Err(format!("{offset:#x} is not readable"));
    }
    // SAFETY: inside the image (checked above).
    let at = unsafe { base.add(offset as usize) }.cast_mut();
    let mut old = 0u32;
    // SAFETY: a committed range of the image and room for the old protection.
    if unsafe { VirtualProtect(at.cast(), bytes.len(), PAGE_EXECUTE_READWRITE, &mut old) } == 0 {
        return Err(format!("{offset:#x} could not be made writable ({})", std::io::Error::last_os_error()));
    }
    // SAFETY: writable now; nothing runs this code yet (no context is made).
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len()) };
    let mut ignored = 0u32;
    // SAFETY: the same range, its protection put back; the instruction cache
    // told of the change.
    unsafe {
        VirtualProtect(at.cast(), bytes.len(), old, &mut ignored);
        FlushInstructionCache(GetCurrentProcess(), at.cast_const().cast(), bytes.len());
    }
    match read(base, offset, bytes.len()) {
        Some(got) if got == bytes => Ok(()),
        _ => Err(format!("{offset:#x} did not read back as written")),
    }
}

/// The module `module` (a loaded `libxess_fg.dll`) is the known build.
pub(crate) fn known_build(module: *mut c_void) -> Result<(), String> {
    if module.is_null() {
        return Err("no module".to_owned());
    }
    let base = module.cast_const().cast::<u8>();
    let header = read(base, 0, HEADER).ok_or("its PE header is not readable")?;
    known_header(&header)
}

/// Why [`apply`] did not lift the cap.
#[derive(Debug)]
pub(crate) struct NotApplied {
    pub(crate) why: String,
    /// The library holds its own bytes at every place (untouched, or put
    /// back): it runs as Intel made it, at 2x. False only where a write
    /// failed and a place could not be put back.
    pub(crate) intact: bool,
}

/// Lifts the cap of `module` (a loaded `libxess_fg.dll`, no context made
/// yet) to `n` generated frames (2: 3x, 3: 4x). Any other build, or any
/// place that does not hold the known bytes, is left untouched; a write that
/// fails puts the places already written back to the bytes read there.
pub(crate) fn apply(module: *mut c_void, n: u32) -> Result<(), NotApplied> {
    let untouched = |why: String| NotApplied { why, intact: true };
    let plan = writes(n).map_err(untouched)?;
    known_build(module).map_err(untouched)?;
    let base = module.cast_const().cast::<u8>();
    sites_match(|offset, len| read(base, offset, len)).map_err(|why| untouched(format!("{why}; left untouched")))?;
    for (done, (site, bytes)) in plan.iter().enumerate() {
        if let Err(why) = write(base, site.offset, bytes) {
            let mut intact = true;
            // (The one that failed too, should it be written in part.)
            for (earlier, _) in plan[..=done].iter().rev() {
                if read(base, earlier.offset, earlier.expected.len()).as_deref() != Some(earlier.expected) {
                    intact &= write(base, earlier.offset, earlier.expected).is_ok();
                }
            }
            let why = if intact {
                format!("the {}: {why}; the places written are put back", site.name)
            } else {
                format!("the {}: {why}; not every place written could be put back", site.name)
            };
            return Err(NotApplied { why, intact });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up PE32+ header: `nt` at 0x100, time stamp and SizeOfImage.
    fn header(timestamp: u32, size: u32) -> Vec<u8> {
        let mut h = vec![0u8; HEADER];
        h[0..2].copy_from_slice(b"MZ");
        h[0x3c..0x40].copy_from_slice(&0x100u32.to_le_bytes());
        h[0x100..0x104].copy_from_slice(b"PE\0\0");
        h[0x108..0x10c].copy_from_slice(&timestamp.to_le_bytes());
        h[0x118..0x11a].copy_from_slice(&0x020bu16.to_le_bytes());
        h[0x118 + 56..0x118 + 60].copy_from_slice(&size.to_le_bytes());
        h
    }

    #[test]
    fn only_the_known_build_is_taken() {
        assert_eq!(header_of(&header(TIMESTAMP, SIZE_OF_IMAGE)), Ok((TIMESTAMP, SIZE_OF_IMAGE)));
        assert!(known_header(&header(TIMESTAMP, SIZE_OF_IMAGE)).is_ok());
        // Another build: another time stamp, or the same with another size.
        assert!(known_header(&header(0x6900_0000, SIZE_OF_IMAGE)).is_err());
        assert!(known_header(&header(TIMESTAMP, SIZE_OF_IMAGE + 0x1000)).is_err());
    }

    #[test]
    fn a_header_that_is_not_pe32_plus_is_refused() {
        let good = header(TIMESTAMP, SIZE_OF_IMAGE);
        let mut no_mz = good.clone();
        no_mz[0] = 0;
        assert!(known_header(&no_mz).is_err());
        let mut far = good.clone();
        far[0x3c..0x40].copy_from_slice(&0x2000u32.to_le_bytes());
        assert!(known_header(&far).is_err());
        let mut no_pe = good.clone();
        no_pe[0x100] = b'X';
        assert!(known_header(&no_pe).is_err());
        let mut pe32 = good.clone();
        pe32[0x118..0x11a].copy_from_slice(&0x010bu16.to_le_bytes());
        assert!(known_header(&pe32).is_err());
        // Cut short: never read past what is there.
        assert!(header_of(&good[..0x110]).is_err());
        assert!(header_of(&[]).is_err());
    }

    /// A made-up image holding the known bytes at every place.
    fn image() -> Vec<u8> {
        let end = SITES.iter().map(|s| s.offset as usize + s.expected.len()).max().unwrap();
        let mut image = vec![0xccu8; end + 16];
        for s in &SITES {
            let at = s.offset as usize;
            image[at..at + s.expected.len()].copy_from_slice(s.expected);
        }
        image
    }

    fn reader(image: &[u8]) -> impl Fn(u32, usize) -> Option<Vec<u8>> + '_ {
        move |offset, len| image.get(offset as usize..offset as usize + len).map(<[u8]>::to_vec)
    }

    #[test]
    fn every_place_must_hold_the_known_bytes() {
        let good = image();
        assert!(sites_match(reader(&good)).is_ok());
        for s in &SITES {
            let mut changed = good.clone();
            changed[s.offset as usize + s.expected.len() - 1] ^= 0xff;
            let why = sites_match(reader(&changed)).unwrap_err();
            assert!(why.contains(s.name), "{why}");
        }
        // An image cut short before the last place.
        let short = &good[..SITES[1].offset as usize];
        assert!(sites_match(reader(short)).is_err());
    }

    #[test]
    fn the_writes_keep_each_instruction_and_set_the_count() {
        for n in [2, 3] {
            let plan = writes(n).unwrap();
            for (site, bytes) in &plan {
                assert_eq!(bytes.len(), site.expected.len(), "{}", site.name);
            }
            assert_eq!(plan[0].1, [0xe9, 0xcd, 0, 0, 0, 0x90]);
            assert_eq!(plan[1].1, [0xeb, 0x06]);
            assert_eq!(plan[2].1, [0xbb, n as u8, 0, 0, 0]);
            assert_eq!(plan[3].1, [0xc7, 0x87, 0x6c, 0x01, 0, 0, n as u8, 0, 0, 0]);
            assert_eq!(plan[4].1, [0xb8, n as u8, 0, 0, 0]);
        }
        // The jump keeps the branch's target: 6 + 0xcc = 5 + 0xcd.
        assert_eq!(6 + 0xcc, 5 + 0xcd);
        for n in [0, 1, 4, 5] {
            assert!(writes(n).is_err(), "{n}");
        }
    }

    #[test]
    fn no_module_is_refused() {
        assert!(known_build(std::ptr::null_mut()).is_err());
        assert!(apply(std::ptr::null_mut(), 2).is_err());
    }

    /// This test's own executable is a loaded image: its header is read, and
    /// it is not the known build.
    #[test]
    fn a_loaded_image_of_another_build_is_left_alone() {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        // SAFETY: the calling process's own module.
        let own = unsafe { GetModuleHandleW(std::ptr::null()) };
        assert!(read(own.cast_const().cast(), 0, HEADER).is_some());
        let why = known_build(own).unwrap_err();
        assert!(why.contains("not the known build"), "{why}");
        assert!(apply(own, 3).is_err());
        assert!(!readable(own.cast_const().cast(), 0x7fff_ffff, 16));
    }
}
