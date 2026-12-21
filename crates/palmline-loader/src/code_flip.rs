//! A bit flip in the title's code. On an illegal instruction or an access violation inside the
//! title's image, the code bytes around the faulting address in memory are compared with the
//! same bytes of the image's file on disk ([`near`]). One to three bits in one or two bytes is
//! what a memory (RAM) fault leaves. The runtime's own writes to the title's code are whole
//! instructions (calls, jumps, their stubs) that differ in many bits, and a relocated word
//! differs by the image's move, which is taken out first ([`compare`]).
//!
//! Testers' reports had `48 8f 0e` (an instruction no processor has) where the file has
//! `48 8b 0e`: one bit, at the same place in four runs, as Windows kept the file's page in
//! memory between them. Nothing else had told such a PC's memory fault from the runtime's.
//!
//! Called from the crash report: the file is read with fixed buffers on the stack, a check
//! costs two small reads, and a run makes at most [`CHECKS`] of them.

use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicU32, Ordering};

/// What the crash line and the crash report say when the code differs by a flip.
pub(crate) const MESSAGE: &str =
    "the program's code in memory differs from the file: likely a memory (RAM) fault; test the memory, turn XMP/EXPO off";

/// Bytes compared on each side of the faulting address.
const SIDE: usize = 16;
/// A relocated word's width (`IMAGE_REL_BASED_DIR64`): read beyond [`SIDE`] on each side, so
/// that a word across the compared bytes' edge is still seen whole.
const WORD: usize = 8;
/// The most bytes read on each side of the faulting address.
const REACH: usize = SIDE + WORD - 1;
/// The bytes read at most.
const SPAN: usize = 2 * REACH;
/// At most this many bits, in at most [`MAX_BYTES`] bytes, are taken for a flip.
const MAX_BITS: u32 = 3;
const MAX_BYTES: usize = 2;
/// The file's headers read: the section table of an image with up to some 90 sections.
const HEADERS: usize = 0x1000;
/// Checks a run makes: a title that faults again and again is not held up by them.
const CHECKS: u32 = 4;

/// A difference of a few bits between the code in memory and the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Flip {
    /// The first differing byte's offset in the image.
    pub(crate) rva: usize,
    /// That byte in memory and in the file (moved as the loader moves it, in a relocated word).
    pub(crate) memory: u8,
    pub(crate) file: u8,
    /// The bytes that differ, and their bits.
    pub(crate) bytes: usize,
    pub(crate) bits: u32,
}

impl Flip {
    /// The difference in words, for the crash report.
    pub(crate) fn detail(&self) -> String {
        format!(
            "at +{:#x} {:02x} in memory, {:02x} in the file; {} bit(s) in {} byte(s) of {} compared",
            self.rva,
            self.memory,
            self.file,
            self.bits,
            self.bytes,
            2 * SIDE
        )
    }
}

/// Compares `memory` with `file`, the same bytes of the image, at `inner` (indices into both).
/// `delta` is the image's move from its preferred base: an 8-byte word whose file value plus
/// `delta` is (nearly) its value in memory is a relocation, compared moved. `Some` for
/// 1 to [`MAX_BITS`] bits in 1 to [`MAX_BYTES`] bytes, with the first one's index as `rva`;
/// `None` when they are the same or differ more (the runtime's own write, another file).
pub(crate) fn compare(memory: &[u8], file: &[u8], delta: u64, inner: std::ops::Range<usize>) -> Option<Flip> {
    let n = memory.len();
    if n != file.len() || n > SPAN || inner.start >= inner.end || inner.end > n {
        return None;
    }
    // What memory should hold: the file's bytes, with each word the loader moved moved too. A
    // word is taken for moved where its file value plus `delta` is nearer its value in memory
    // (by bits) than the file value is, and near enough for a flip (one inside a moved word).
    let mut expected = [0u8; SPAN];
    expected[..n].copy_from_slice(file);
    if delta != 0 && n >= WORD {
        let mut i = 0;
        while i + WORD <= n {
            let word = |bytes: &[u8]| u64::from_le_bytes(bytes[i..i + WORD].try_into().unwrap_or([0; WORD]));
            let (m, f) = (word(memory), word(file));
            let moved = f.wrapping_add(delta);
            if m != f && (m ^ moved).count_ones() < (m ^ f).count_ones() && (m ^ moved).count_ones() <= MAX_BITS {
                expected[i..i + WORD].copy_from_slice(&moved.to_le_bytes());
                i += WORD;
            } else {
                i += 1;
            }
        }
    }
    let mut first = None;
    let (mut bytes, mut bits) = (0, 0);
    for i in inner {
        if memory[i] != expected[i] {
            first.get_or_insert(i);
            bytes += 1;
            bits += (memory[i] ^ expected[i]).count_ones();
        }
    }
    let first = first?;
    (bytes <= MAX_BYTES && bits <= MAX_BITS)
        .then_some(Flip { rva: first, memory: memory[first], file: expected[first], bytes, bits })
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

/// A code section of the file: where it lies in the image and in the file, and the bytes the
/// file holds of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Section {
    rva: usize,
    raw: u64,
    len: usize,
}

/// The preferred base of the PE32+ image whose first bytes are `headers`, and its code section
/// that holds `rva`; `None` for another kind of file or an address outside its code.
fn layout(headers: &[u8], rva: usize) -> Option<(u64, Section)> {
    const CODE: u32 = 0x20; // IMAGE_SCN_CNT_CODE
    const EXECUTE: u32 = 0x2000_0000; // IMAGE_SCN_MEM_EXECUTE
    if headers.get(..2)? != b"MZ" {
        return None;
    }
    let nt = u32_at(headers, 0x3c)? as usize;
    if headers.get(nt..nt.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let sections = u16_at(headers, nt + 6)? as usize;
    let optional = nt + 24;
    if u16_at(headers, optional)? != 0x20b {
        return None;
    }
    let base = u64_at(headers, optional + 24)?;
    let table = optional + u16_at(headers, nt + 20)? as usize;
    (0..sections).find_map(|i| {
        let s = table + i * 40;
        let virtual_size = u32_at(headers, s + 8)? as usize;
        let start = u32_at(headers, s + 12)? as usize;
        let raw_size = u32_at(headers, s + 16)? as usize;
        let raw = u32_at(headers, s + 20)?;
        let flags = u32_at(headers, s + 36)?;
        let len = virtual_size.min(raw_size);
        (flags & (CODE | EXECUTE) != 0 && raw != 0 && rva >= start && rva - start < len)
            .then_some((base, Section { rva: start, raw: raw.into(), len }))
    })
}

/// The flip around `at_rva` in the image mapped at `base` from `file`, whose bytes in memory
/// `memory` reads (`memory(rva, buffer)`, false where they cannot be read). `None` where the
/// bytes are the same, differ more than a flip, or cannot be read.
fn check(
    base: usize,
    at_rva: usize,
    memory: impl FnOnce(usize, &mut [u8]) -> bool,
    file: &mut (impl Read + Seek),
) -> Option<Flip> {
    let mut headers = [0u8; HEADERS];
    file.seek(SeekFrom::Start(0)).ok()?;
    let got = read_up_to(file, &mut headers)?;
    let (preferred, section) = layout(&headers[..got], at_rva)?;
    let low = at_rva.saturating_sub(REACH).max(section.rva);
    let high = at_rva.saturating_add(REACH).min(section.rva + section.len);
    if low >= high || high - low > SPAN {
        return None;
    }
    let n = high - low;
    let (mut in_memory, mut in_file) = ([0u8; SPAN], [0u8; SPAN]);
    if !memory(low, &mut in_memory[..n]) {
        return None;
    }
    file.seek(SeekFrom::Start(section.raw + (low - section.rva) as u64)).ok()?;
    file.read_exact(&mut in_file[..n]).ok()?;
    let inner = at_rva.saturating_sub(SIDE).max(low) - low..at_rva.saturating_add(SIDE).min(high) - low;
    let delta = (base as u64).wrapping_sub(preferred);
    compare(&in_memory[..n], &in_file[..n], delta, inner).map(|flip| Flip { rva: flip.rva + low, ..flip })
}

/// Reads into `buffer` until it is full or the file ends; the bytes read.
fn read_up_to(file: &mut impl Read, buffer: &mut [u8]) -> Option<usize> {
    let mut got = 0;
    while got < buffer.len() {
        match file.read(&mut buffer[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    Some(got)
}

/// Whether the module file named `name` is the title's image (`PreparedImage::file_name`).
fn is_title_image(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("palmline-image-") && name.ends_with(".dll")
}

/// The flip in the title's code around `at`, a faulting instruction's address: its bytes in
/// memory against the image's file on disk. `None` outside the title's image, where nothing
/// differs or more than a flip does, where anything cannot be read, and after [`CHECKS`].
pub(crate) fn near(at: usize) -> Option<Flip> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
        GetModuleHandleExW,
    };
    static DONE: AtomicU32 = AtomicU32::new(0);
    if DONE.load(Ordering::Relaxed) >= CHECKS {
        return None;
    }
    let mut module: HMODULE = std::ptr::null_mut();
    // SAFETY: looks up the module holding `at`; no reference is taken.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            at as *const u16,
            &mut module,
        )
    };
    if found == 0 {
        return None;
    }
    let mut path = [0u16; 1024];
    // SAFETY: `module` is a loaded module; the buffer's length is passed.
    let len = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) } as usize;
    if len == 0 || len >= path.len() {
        return None;
    }
    let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&path[..len]));
    if !path.file_name().and_then(|n| n.to_str()).is_some_and(is_title_image) {
        return None;
    }
    if DONE.fetch_add(1, Ordering::Relaxed) >= CHECKS {
        return None;
    }
    let base = module as usize;
    let mut file = std::fs::File::open(&path).ok()?;
    let read = |rva: usize, buffer: &mut [u8]| {
        let Some(from) = base.checked_add(rva) else { return false };
        if !crate::crash::readable(from, buffer.len()) {
            return false;
        }
        // SAFETY: the bytes are committed readable memory, checked above.
        unsafe { std::ptr::copy_nonoverlapping(from as *const u8, buffer.as_mut_ptr(), buffer.len()) };
        true
    };
    check(base, at - base, read, &mut file)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic PE32+ file: headers, then one code section at RVA 0x1000 from file offset
    /// 0x400, 0x200 bytes of made-up code with an 8-byte address in it at +0x40.
    fn image(preferred: u64) -> Vec<u8> {
        let mut f = vec![0u8; 0x600];
        f[..2].copy_from_slice(b"MZ");
        f[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        f[0x80..0x84].copy_from_slice(b"PE\0\0");
        f[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        f[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        f[0x94..0x96].copy_from_slice(&240u16.to_le_bytes());
        let opt = 0x98;
        f[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        f[opt + 24..opt + 32].copy_from_slice(&preferred.to_le_bytes());
        let s = opt + 240;
        f[s..s + 5].copy_from_slice(b".text");
        f[s + 8..s + 12].copy_from_slice(&0x200u32.to_le_bytes());
        f[s + 12..s + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        f[s + 16..s + 20].copy_from_slice(&0x200u32.to_le_bytes());
        f[s + 20..s + 24].copy_from_slice(&0x400u32.to_le_bytes());
        f[s + 36..s + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes());
        for (i, b) in f[0x400..0x600].iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(37).wrapping_add(11);
        }
        // `mov rcx, [rsi]; mov r10, [rsi+8]`, then an absolute address the loader relocates.
        f[0x420..0x427].copy_from_slice(&[0x48, 0x8b, 0x0e, 0x4c, 0x8b, 0x56, 0x08]);
        f[0x440..0x448].copy_from_slice(&(preferred + 0x1234).to_le_bytes());
        f
    }

    /// The image as mapped at `base`: its code at its RVA, the address in it moved.
    fn mapped(file: &[u8], preferred: u64, base: u64) -> Vec<u8> {
        let mut m = vec![0u8; 0x1200];
        m[0x1000..0x1200].copy_from_slice(&file[0x400..0x600]);
        let word = u64::from_le_bytes(m[0x1040..0x1048].try_into().unwrap());
        m[0x1040..0x1048].copy_from_slice(&(word - preferred + base).to_le_bytes());
        m
    }

    fn run(file: &[u8], memory: &[u8], base: u64, at: usize) -> Option<Flip> {
        let read = |rva: usize, buffer: &mut [u8]| match memory.get(rva..rva + buffer.len()) {
            Some(bytes) => {
                buffer.copy_from_slice(bytes);
                true
            }
            None => false,
        };
        check(base as usize, at, read, &mut std::io::Cursor::new(file))
    }

    const PREFERRED: u64 = 0x1_4000_0000;
    const BASE: u64 = 0x7ff6_1230_0000;

    #[test]
    fn the_same_code_moved_by_the_loader_is_no_flip() {
        let file = image(PREFERRED);
        let memory = mapped(&file, PREFERRED, BASE);
        for at in [0x1000, 0x1020, 0x1038, 0x1044, 0x1050, 0x11ff] {
            assert_eq!(run(&file, &memory, BASE, at), None, "{at:#x}");
        }
        // Mapped at its preferred base nothing moves.
        assert_eq!(run(&file, &mapped(&file, PREFERRED, PREFERRED), PREFERRED, 0x1040), None);
    }

    #[test]
    fn one_bit_in_the_code_is_a_flip() {
        let file = image(PREFERRED);
        let mut memory = mapped(&file, PREFERRED, BASE);
        // `48 8b 0e` became `48 8f 0e`, as in the testers' reports.
        memory[0x1021] = 0x8f;
        let flip = run(&file, &memory, BASE, 0x1020).expect("a flip");
        assert_eq!(flip, Flip { rva: 0x1021, memory: 0x8f, file: 0x8b, bytes: 1, bits: 1 });
        assert!(flip.detail().starts_with("at +0x1021 8f in memory, 8b in the file; 1 bit(s) in 1 byte(s)"), "{}", flip.detail());
        // Beside a relocated word, and with the fault a few bytes off the flip.
        assert_eq!(run(&file, &memory, BASE, 0x1030).map(|f| f.rva), Some(0x1021));
        // Too far from the fault it is not looked at.
        assert_eq!(run(&file, &memory, BASE, 0x1060), None);
    }

    #[test]
    fn a_flip_inside_a_relocated_word_is_still_seen() {
        let file = image(PREFERRED);
        let mut memory = mapped(&file, PREFERRED, BASE);
        memory[0x1046] ^= 0x04;
        let flip = run(&file, &memory, BASE, 0x1040).expect("a flip");
        assert_eq!((flip.rva, flip.bits, flip.bytes), (0x1046, 1, 1));
    }

    #[test]
    fn the_runtimes_own_writes_are_no_flip() {
        let file = image(PREFERRED);
        let mut memory = mapped(&file, PREFERRED, BASE);
        // A call over the first five bytes, as a detour writes.
        memory[0x1020..0x1025].copy_from_slice(&[0xe8, 0x10, 0x32, 0x54, 0x76]);
        assert_eq!(run(&file, &memory, BASE, 0x1020), None);
        // Three bits in three bytes: more bytes than a flip.
        let mut memory = mapped(&file, PREFERRED, BASE);
        for at in [0x1010, 0x1018, 0x1028] {
            memory[at] ^= 1;
        }
        assert_eq!(run(&file, &memory, BASE, 0x1020), None);
        // Four bits in one byte: more bits than a flip.
        let mut memory = mapped(&file, PREFERRED, BASE);
        memory[0x1022] ^= 0x0f;
        assert_eq!(run(&file, &memory, BASE, 0x1020), None);
    }

    #[test]
    fn what_cannot_be_read_says_nothing() {
        let file = image(PREFERRED);
        let memory = mapped(&file, PREFERRED, BASE);
        // Outside the code section, or memory that cannot be read.
        assert_eq!(run(&file, &memory, BASE, 0x800), None);
        assert_eq!(run(&file, &memory[..0x1010], BASE, 0x1020), None);
        // A file that is no PE32+, or one cut short.
        assert_eq!(run(&[0u8; 0x600], &memory, BASE, 0x1020), None);
        assert_eq!(run(&file[..0x410], &memory, BASE, 0x1020), None);
    }

    #[test]
    fn only_the_titles_image_is_compared() {
        assert!(is_title_image("palmline-image-b99f876b74d4a77f.dll"));
        assert!(is_title_image("PALMLINE-IMAGE-0000000000000000.DLL"));
        assert!(!is_title_image("ntdll.dll"));
        assert!(!is_title_image("palmline-image-b99f876b74d4a77f.dll.bak"));
    }

    #[test]
    fn the_message_says_what_the_brief_wants_said() {
        assert_eq!(
            MESSAGE,
            "the program's code in memory differs from the file: likely a memory (RAM) fault; test the memory, turn XMP/EXPO off"
        );
    }

    #[test]
    fn compare_takes_out_a_relocated_word_only_by_the_move() {
        let file = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let mut memory = file;
        let word = u64::from_le_bytes(file[1..9].try_into().unwrap()).wrapping_add(0x10000);
        memory[1..9].copy_from_slice(&word.to_le_bytes());
        assert_eq!(compare(&memory, &file, 0x10000, 0..10), None);
        // The same bytes with no move are one bit: a flip.
        assert_eq!(compare(&memory, &file, 0, 0..10).map(|f| (f.bits, f.bytes)), Some((1, 1)));
        assert_eq!(compare(&file, &file, 0, 0..10), None);
        assert_eq!(compare(&file, &file[..9], 0, 0..9), None);
    }
}
