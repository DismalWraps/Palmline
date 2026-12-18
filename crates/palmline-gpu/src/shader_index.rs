//! The translated shaders' cache entries by their container's hash alone
//! (the 16 hex digits a pipeline names a shader by), for what makes host
//! pipelines without the title's containers at hand (`pipeline::warm`, from
//! the program's own map of pipelines, which holds no shader code).
//!
//! The cache (`crate::shader_cache`) keys an entry by the container's bytes,
//! the translator's build and the host's wave mode: a run finds its
//! translations by the containers the title passes. `palmline shaders`
//! translates every container of the game's files into it ([`precompile`])
//! and notes, by each container's hash, the keys of its entries; [`save`]
//! writes them to [`FILE`] in the cache folder, behind what they were kept
//! under ([`crate::shader_cache::translator`]). An index kept under another
//! build or host is not read ([`Index::load`]): its entries are another
//! translator's.

use std::collections::HashMap;
use std::io;
use std::sync::Mutex;

use palmline_pipeline::CacheKey;
use palmline_shader::emit::HostShader;

use crate::shader_cache;

/// The index's file, beside the entries.
const FILE: &str = "by-container.bin";
/// [`FILE`]'s first bytes; the translator ([`shader_cache::translator`]) follows.
const TAG: &[u8; 8] = b"PLSHIX01";

/// A container's entries: its translation, and its quad mask variant's.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Entry {
    plain: Option<[u8; 32]>,
    quad: Option<[u8; 32]>,
}

impl Entry {
    /// Both entries, `other`'s where it has one.
    fn merged(self, other: Entry) -> Entry {
        Entry { plain: other.plain.or(self.plain), quad: other.quad.or(self.quad) }
    }
}

/// The entries noted by this process, by container hash.
static NOTED: Mutex<Option<HashMap<u64, Entry>>> = Mutex::new(None);

/// A container's hash as pipelines name it: the first 8 bytes of its BLAKE3
/// (`crate::pipeline::Shader::hash`, as a number).
pub fn short_hash(container: &[u8]) -> u64 {
    let full = blake3::hash(container);
    u64::from_be_bytes(full.as_bytes()[..8].try_into().unwrap_or_default())
}

/// Makes the host device and has the translator set for it as a run does
/// (its wave size, the view heap's clamp: `crate::descriptor::host::probe_view_limit`),
/// so that [`precompile`] keys its entries as a run on this PC does. An
/// error without a D3D12 device.
pub fn ready() -> Result<(), String> {
    crate::host::host().ok_or("no D3D12 device on this PC")?;
    crate::descriptor::host::probe_view_limit();
    Ok(())
}

/// Puts the translation of `container` into the cache unless it is there,
/// and with `quad` the quad mask variant of it too (a pixel program a quad
/// mask pipeline is made of), and notes their entries for [`save`]. Whether
/// all were there already; the translation's error if it does not
/// translate (a variant that does not translate is left out, as a run
/// leaves it out).
pub fn precompile(container: &[u8], quad: bool) -> Result<bool, String> {
    // (Parsed and unpacked once for both entries; one that does not parse or unpack fails
    // below as before, with the cache's word for it.)
    let parsed = shader_cache::Parsed::new(container).ok();
    let key = |quad| match &parsed {
        Some(p) => p.entry_key(quad),
        None => shader_cache::entry_key(container, quad),
    };
    let translate = |quad| match &parsed {
        Some(p) => p.host_shader(quad),
        None if quad => shader_cache::host_shader_quad_masked(container),
        None => shader_cache::host_shader(container),
    };
    let plain = key(false);
    let mut there = shader_cache::has_entry(&plain);
    if !there {
        translate(false)?;
    }
    let mut entry = Entry { plain: Some(*plain.as_bytes()), quad: None };
    if quad {
        let key = key(true);
        let had = shader_cache::has_entry(&key);
        there &= had;
        if had || translate(true).is_ok() {
            entry.quad = Some(*key.as_bytes());
        }
    }
    let mut noted = NOTED.lock().unwrap_or_else(|e| e.into_inner());
    let noted = noted.get_or_insert_with(HashMap::new);
    let was = noted.get(&short_hash(container)).copied().unwrap_or_default();
    noted.insert(short_hash(container), was.merged(entry));
    Ok(there)
}

/// Writes the entries noted with those of [`FILE`] kept under this
/// translator, to a temporary name renamed over it; how many it holds.
/// The translations it names are on disk first (the cache writes them on a
/// thread of its own).
pub fn save() -> io::Result<usize> {
    let Some(folder) = shader_cache::folder() else {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no shader cache"));
    };
    shader_cache::flush_all();
    let translator = shader_cache::translator();
    let path = folder.join(FILE);
    let mut all = std::fs::read(&path).ok().and_then(|b| parse(&b, &translator)).unwrap_or_default();
    if let Some(noted) = NOTED.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        for (&hash, &entry) in noted {
            let was = all.get(&hash).copied().unwrap_or_default();
            all.insert(hash, was.merged(entry));
        }
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, encode(&all, &translator)).and_then(|()| std::fs::rename(&tmp, &path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(all.len())
}

/// [`FILE`]'s bytes: [`TAG`], the translator, then per container its hash,
/// which entries follow (bit 0 the translation's, bit 1 the variant's) and
/// their keys.
fn encode(all: &HashMap<u64, Entry>, translator: &[u8; 32]) -> Vec<u8> {
    let mut hashes: Vec<_> = all.keys().copied().collect();
    hashes.sort_unstable();
    let mut out = TAG.to_vec();
    out.extend_from_slice(translator);
    for hash in hashes {
        let entry = all[&hash];
        out.extend_from_slice(&hash.to_le_bytes());
        out.push(u8::from(entry.plain.is_some()) | u8::from(entry.quad.is_some()) << 1);
        for key in [entry.plain, entry.quad].into_iter().flatten() {
            out.extend_from_slice(&key);
        }
    }
    out
}

/// The entries of [`FILE`]'s bytes if it was kept under `translator`; what
/// precedes a record cut short.
fn parse(bytes: &[u8], translator: &[u8; 32]) -> Option<HashMap<u64, Entry>> {
    let mut at = bytes.strip_prefix(TAG)?.strip_prefix(translator)?;
    let mut all = HashMap::new();
    while let Some((hash, rest)) = at.split_first_chunk::<8>() {
        let Some((&flags, mut rest)) = rest.split_first() else { break };
        let mut key = |bit: u8| -> Option<Option<[u8; 32]>> {
            if flags & bit == 0 {
                return Some(None);
            }
            let (key, tail) = rest.split_first_chunk::<32>()?;
            rest = tail;
            Some(Some(*key))
        };
        let (Some(plain), Some(quad)) = (key(1), key(2)) else { break };
        all.insert(u64::from_le_bytes(*hash), Entry { plain, quad });
        at = rest;
    }
    Some(all)
}

/// The index as [`FILE`] holds it for this translator (empty if it holds
/// another's, or there is none).
pub(crate) struct Index(HashMap<u64, Entry>);

impl Index {
    pub(crate) fn load() -> Index {
        let translator = shader_cache::translator();
        let read = shader_cache::folder().and_then(|folder| std::fs::read(folder.join(FILE)).ok());
        Index(read.and_then(|bytes| parse(&bytes, &translator)).unwrap_or_default())
    }

    /// Containers it names.
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// The translation of the container with `hash` (with `quad`, its quad
    /// mask variant) from its entry; `None` if the index has none or the
    /// entry is gone.
    pub(crate) fn translation(&self, hash: u64, quad: bool) -> Option<HostShader> {
        let entry = self.0.get(&hash)?;
        let key = if quad { entry.quad } else { entry.plain }?;
        shader_cache::read_entry(&CacheKey::from_bytes(key))
    }

    /// Whether it names the variant's entry of the container with `hash`.
    pub(crate) fn has_quad(&self, hash: u64) -> bool {
        self.0.get(&hash).is_some_and(|e| e.quad.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_reads_back_and_only_under_its_translator() {
        let mut all = HashMap::new();
        all.insert(1, Entry { plain: Some([7; 32]), quad: None });
        all.insert(0xfeed_beef_0000_0001, Entry { plain: Some([8; 32]), quad: Some([9; 32]) });
        let bytes = encode(&all, &[3; 32]);
        assert_eq!(parse(&bytes, &[3; 32]), Some(all.clone()));
        assert_eq!(parse(&bytes, &[4; 32]), None);
        // A record cut short: those before it stay.
        let cut = parse(&bytes[..bytes.len() - 5], &[3; 32]).unwrap();
        assert_eq!(cut.len(), 1);
        assert_eq!(cut[&1], all[&1]);
    }

    #[test]
    fn a_later_note_adds_to_what_was_noted() {
        let plain = Entry { plain: Some([1; 32]), quad: None };
        let quad = Entry { plain: None, quad: Some([2; 32]) };
        assert_eq!(plain.merged(quad), Entry { plain: Some([1; 32]), quad: Some([2; 32]) });
        assert_eq!(quad.merged(plain), Entry { plain: Some([1; 32]), quad: Some([2; 32]) });
    }

    #[test]
    fn the_short_hash_is_the_one_pipelines_print() {
        let data = b"synthetic container";
        let hex = &blake3::hash(data).to_hex()[..16];
        assert_eq!(format!("{:016x}", short_hash(data)), hex);
    }
}
