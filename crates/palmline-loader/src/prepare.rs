//! Turns a title's image into something the Windows loader maps but does
//! not run. Pure byte manipulation, so it is testable on any host.

use palmline_pe::layout::{self, dir, dll_flags, file_flags};
use palmline_pe::{ImageInfo, PeError};

#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    #[error(transparent)]
    Pe(#[from] PeError),
    #[error("cannot patch image: {0}")]
    Patch(&'static str),
}

/// A patched copy of an image plus everything we need from the original.
#[derive(Debug, Clone)]
pub struct PreparedImage {
    /// Parsed from the *original* bytes: imports, TLS callbacks and entry
    /// point as the title expects them.
    pub info: ImageInfo,
    /// The patched bytes to hand to the Windows loader.
    pub bytes: Vec<u8>,
    /// BLAKE3 of the original bytes: identifies the exact build.
    pub original_hash: blake3::Hash,
}

impl PreparedImage {
    /// File name for the patched copy, unique per original build.
    pub fn file_name(&self) -> String {
        format!("palmline-image-{}.dll", &self.original_hash.to_hex()[..16])
    }
}

/// Produces the patched copy. The changes are:
///
/// * `IMAGE_FILE_DLL` set, entry point cleared: the OS maps it like a DLL
///   and calls nothing;
/// * import directory points to its empty terminator and the bound-import
///   directory is cleared: we bind the original slots using `info.imports`;
/// * TLS callback pointer cleared: the OS still allocates static TLS for
///   the image, but callbacks only run when we call them (after binding);
///   its base relocation is made a no-op so the 0 survives a rebase;
/// * `FORCE_INTEGRITY` cleared, checksum zeroed: the copy is unsigned.
pub fn prepare(original: &[u8]) -> Result<PreparedImage, PrepareError> {
    let info = ImageInfo::parse(original)?;
    let original_hash = blake3::hash(original);
    prepare_parsed(original.to_vec(), info, original_hash)
}

/// [`prepare`] of an owned image, patched in place, avoiding a second
/// full-size allocation (vanya890, larpcity/larp b201220).
pub fn prepare_owned(original: Vec<u8>) -> Result<PreparedImage, PrepareError> {
    let info = ImageInfo::parse(&original)?;
    let original_hash = blake3::hash(&original);
    prepare_parsed(original, info, original_hash)
}

/// [`prepare`] of an image whose parse (`info`) and BLAKE3 (`original_hash`)
/// were made already, by the start's check of the chosen file: the file is
/// neither parsed nor hashed a second time. Both must come from `original`.
pub fn prepare_checked(
    original: &[u8],
    info: ImageInfo,
    original_hash: blake3::Hash,
) -> Result<PreparedImage, PrepareError> {
    debug_assert_eq!(blake3::hash(original), original_hash, "the hash of another image");
    prepare_parsed(original.to_vec(), info, original_hash)
}

/// The patching of [`prepare`] on `bytes`, a copy of the original whose
/// parse is `info` and hash `original_hash`.
fn prepare_parsed(
    mut bytes: Vec<u8>,
    info: ImageInfo,
    original_hash: blake3::Hash,
) -> Result<PreparedImage, PrepareError> {
    let fh = layout::file_header_offset(&bytes).ok_or(PrepareError::Patch("no file header"))?;
    let opt =
        layout::optional_header_offset(&bytes).ok_or(PrepareError::Patch("no optional header"))?;

    let characteristics = info.characteristics | file_flags::DLL;
    write_u16(
        &mut bytes,
        fh + layout::FILE_HEADER_CHARACTERISTICS,
        characteristics,
    )?;
    write_u32(&mut bytes, opt + layout::OPT_ADDRESS_OF_ENTRY_POINT, 0)?;
    write_u32(&mut bytes, opt + layout::OPT_CHECKSUM, 0)?;
    let dll_characteristics = info.dll_characteristics & !dll_flags::FORCE_INTEGRITY;
    write_u16(
        &mut bytes,
        opt + layout::OPT_DLL_CHARACTERISTICS,
        dll_characteristics,
    )?;

    // Windows 10 assigns static TLS to the prepared DLL when its empty
    // import table is present. The parser has already walked one descriptor
    // per module up to the null terminator, regardless of the recorded Size.
    if let Some(at) = layout::data_directory_offset(&bytes, dir::IMPORT) {
        let rva = layout::read_u32(&bytes, at).ok_or(PrepareError::Patch("no import RVA"))?;
        if rva != 0 {
            let terminator = u32::try_from(info.imports.len())
                .ok()
                .and_then(|count| count.checked_mul(IMPORT_DESCRIPTOR_SIZE))
                .and_then(|offset| rva.checked_add(offset))
                .ok_or(PrepareError::Patch("import terminator RVA overflow"))?;
            write_u32(&mut bytes, at, terminator)?;
            write_u32(&mut bytes, at + 4, IMPORT_DESCRIPTOR_SIZE)?;
        }
    }
    if let Some(at) = layout::data_directory_offset(&bytes, dir::BOUND_IMPORT) {
        write(&mut bytes, at, &[0; layout::DATA_DIRECTORY_SIZE])?;
    }

    if let Some(tls) = &info.tls
        && tls.callbacks_va != 0
    {
        let at = info
            .rva_to_file_offset(tls.directory_rva)
            .ok_or(PrepareError::Patch("TLS directory is not file-backed"))?;
        write_u64(
            &mut bytes,
            at as usize + layout::TLS64_ADDRESS_OF_CALLBACKS,
            0,
        )?;
        // The field's base relocation would turn the 0 into `delta` whenever
        // the loader maps the copy away from its preferred base (Wine always
        // does for DYNAMIC_BASE images), and the loader then reads callbacks
        // from there. Make that entry a no-op.
        let field_rva = tls_callbacks_rva(tls.directory_rva)
            .ok_or(PrepareError::Patch("TLS callback RVA overflow"))?;
        for (entry, target) in dir64_relocations(&bytes, &info) {
            if target == field_rva {
                write_u16(&mut bytes, entry, 0)?; // IMAGE_REL_BASED_ABSOLUTE
            }
        }
    }

    Ok(PreparedImage {
        info,
        bytes,
        original_hash,
    })
}

/// Size of an IMAGE_IMPORT_DESCRIPTOR in the PE file.
const IMPORT_DESCRIPTOR_SIZE: u32 = 20;
const DIR64: u16 = 10;

fn dir64_target(page: u32, entry: u16) -> Option<u32> {
    (entry >> 12 == DIR64)
        .then(|| page.checked_add(u32::from(entry & 0xFFF)))
        .flatten()
}

fn tls_callbacks_rva(directory_rva: u32) -> Option<u32> {
    directory_rva.checked_add(layout::TLS64_ADDRESS_OF_CALLBACKS as u32)
}

/// Every `IMAGE_REL_BASED_DIR64` base relocation: (file offset of its entry,
/// RVA it patches). Empty if the image has no readable relocation table.
fn dir64_relocations(bytes: &[u8], info: &ImageInfo) -> Vec<(usize, u32)> {
    let mut out = Vec::new();
    let Some(d) = layout::data_directory_offset(bytes, dir::BASERELOC) else {
        return out;
    };
    let (Some(rva), Some(size)) = (layout::read_u32(bytes, d), layout::read_u32(bytes, d + 4))
    else {
        return out;
    };
    let Some(start) = info.rva_to_file_offset(rva).filter(|_| size != 0) else {
        return out;
    };
    let (mut at, end) = (start as usize, start as usize + size as usize);
    while at + 8 <= end {
        let (Some(page), Some(block)) =
            (layout::read_u32(bytes, at), layout::read_u32(bytes, at + 4))
        else {
            break;
        };
        let block = block as usize;
        if block < 8 || at + block > end {
            break;
        }
        for entry in (at + 8..at + block).step_by(2) {
            let Some(e) = bytes.get(entry..entry + 2) else {
                break;
            };
            let e = u16::from_le_bytes([e[0], e[1]]);
            if let Some(target) = dir64_target(page, e) {
                out.push((entry, target));
            }
        }
        at += block;
    }
    out
}

fn write_u16(bytes: &mut [u8], at: usize, v: u16) -> Result<(), PrepareError> {
    write(bytes, at, &v.to_le_bytes())
}
fn write_u32(bytes: &mut [u8], at: usize, v: u32) -> Result<(), PrepareError> {
    write(bytes, at, &v.to_le_bytes())
}
fn write_u64(bytes: &mut [u8], at: usize, v: u64) -> Result<(), PrepareError> {
    write(bytes, at, &v.to_le_bytes())
}
fn write(bytes: &mut [u8], at: usize, v: &[u8]) -> Result<(), PrepareError> {
    bytes
        .get_mut(at..at + v.len())
        .ok_or(PrepareError::Patch("header field outside of file"))?
        .copy_from_slice(v);
    Ok(())
}

// vanya890, larpcity/larp b201220
#[cfg(test)]
mod tests {
    use super::{prepare, prepare_owned};

    fn put_u16(bytes: &mut [u8], at: usize, value: u16) {
        bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u64(bytes: &mut [u8], at: usize, value: u64) {
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn minimal_pe() -> Vec<u8> {
        const PE: usize = 0x80;
        const FILE: usize = PE + 4;
        const OPTIONAL: usize = FILE + 20;
        const SECTION: usize = OPTIONAL + 0xF0;

        let mut bytes = vec![0; 0x400];
        bytes[..2].copy_from_slice(b"MZ");
        put_u32(&mut bytes, 0x3C, PE as u32);
        bytes[PE..PE + 4].copy_from_slice(b"PE\0\0");

        put_u16(&mut bytes, FILE, 0x8664);
        put_u16(&mut bytes, FILE + 2, 1);
        put_u16(&mut bytes, FILE + 16, 0xF0);
        put_u16(&mut bytes, FILE + 18, 0x0022);

        put_u16(&mut bytes, OPTIONAL, 0x020B);
        put_u32(&mut bytes, OPTIONAL + 4, 0x200);
        put_u32(&mut bytes, OPTIONAL + 16, 0x1000);
        put_u32(&mut bytes, OPTIONAL + 20, 0x1000);
        put_u64(&mut bytes, OPTIONAL + 24, 0x140000000);
        put_u32(&mut bytes, OPTIONAL + 32, 0x1000);
        put_u32(&mut bytes, OPTIONAL + 36, 0x200);
        put_u32(&mut bytes, OPTIONAL + 56, 0x2000);
        put_u32(&mut bytes, OPTIONAL + 60, 0x200);
        put_u16(&mut bytes, OPTIONAL + 68, 3);
        put_u16(&mut bytes, OPTIONAL + 70, 0x0140);
        put_u64(&mut bytes, OPTIONAL + 72, 0x100000);
        put_u64(&mut bytes, OPTIONAL + 80, 0x1000);
        put_u64(&mut bytes, OPTIONAL + 88, 0x100000);
        put_u64(&mut bytes, OPTIONAL + 96, 0x1000);
        put_u32(&mut bytes, OPTIONAL + 108, 16);

        bytes[SECTION..SECTION + 5].copy_from_slice(b".text");
        put_u32(&mut bytes, SECTION + 8, 0x200);
        put_u32(&mut bytes, SECTION + 12, 0x1000);
        put_u32(&mut bytes, SECTION + 16, 0x200);
        put_u32(&mut bytes, SECTION + 20, 0x200);
        put_u32(&mut bytes, SECTION + 36, 0x60000020);
        bytes
    }

    #[test]
    fn prepare_owned_reuses_input_allocation_and_matches_borrowed_output() {
        let original = minimal_pe();
        let borrowed = prepare(&original).expect("borrowed preparation should accept the fixture");

        let owned_input = original.clone();
        let input_ptr = owned_input.as_ptr();
        let owned = prepare_owned(owned_input).expect("owned preparation should accept the fixture");

        assert_eq!(owned.bytes.as_ptr(), input_ptr, "owned preparation must reuse the input allocation");
        assert_eq!(owned.bytes, borrowed.bytes, "owned and borrowed paths must produce identical patched bytes");
        assert_eq!(owned.original_hash, blake3::hash(&original), "hash must identify the unmodified image");
        assert_eq!(owned.original_hash, borrowed.original_hash);
        assert_eq!(owned.info.machine, borrowed.info.machine);
        assert_eq!(owned.info.size_of_image, borrowed.info.size_of_image);
        assert_eq!(owned.info.sections.len(), borrowed.info.sections.len());
    }
}
