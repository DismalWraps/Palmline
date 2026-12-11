//! The program's own map of the title's pipelines ([`BUILT_IN`],
//! `assets/pipeline-map.bin`): every creation the runs it was made from
//! listed (`super::FILE`), so that a PC that never started the title can
//! make their host pipelines ahead of its first start (`super::super::warm`),
//! and whether a draw asked for a quad mask variant of each
//! (`super::QUADS_FILE`).
//!
//! It holds no shader code: a pipeline's shaders are named by stage and
//! container hash, and come from the PC's own cache of translations
//! (`crate::shader_index`), made from the PC's copy of the game
//! (`palmline shaders`). What else it holds is the description the title
//! passed with them: the subobjects of its stream the graphics state reads
//! (blend, rasterizer, depth and stencil, input layout with its semantic
//! names, topology, formats, sample count), the same on every PC, with the
//! bytes no field holds (the padding the title left as it was) zeroed
//! ([`canonical`]). They are read as a run reads its own list
//! (`Listed::graphics`), so the map keys each pipeline as a run does
//! (`make::key_of`).
//!
//! Its bytes: [`TAG`], the length of the body, and the body compressed
//! (zlib). The body: the shader hashes, the distinct descriptions, then each
//! pipeline as its flags (a description, a quad mask variant), its shaders
//! (stage and number in the hashes) and the number of its description; all
//! numbers little-endian. `palmline pipeline-map` writes it anew ([`write`]).

use std::collections::{HashMap, HashSet};

use super::{INPUT_LAYOUT, Reader, Recipe as Listed, STAGES};

/// The map built into the program.
pub(crate) const BUILT_IN: &[u8] = include_bytes!("../../../../../assets/pipeline-map.bin");

const TAG: &[u8; 8] = b"PLPMAP01";

/// A pipeline has a description (a stream's subobjects).
const STATE: u8 = 1;
/// A draw asked for a quad mask variant of it.
const QUAD: u8 = 2;

/// A pipeline of the map.
pub(crate) struct Mapped {
    pub(crate) listed: Listed,
    /// A draw of a run the map was made from asked for its quad mask variant.
    pub(crate) quad: bool,
}

/// The bytes of a subobject's data that its fields hold, by type (as
/// `GraphicsState::read` reads it): its length, and the ranges inside it
/// that no field holds. Others are kept as they are (the input layout's
/// data is written out field by field already, `Record::subobject`).
fn fields(kind: u32) -> Option<(usize, Vec<std::ops::Range<usize>>)> {
    Some(match kind {
        // D3D12_BLEND_DESC: each target's description is 40 bytes from +8,
        // its write mask a byte at +36 of it.
        8 => (328, (0..8).map(|i| 8 + i * 40 + 37..8 + i * 40 + 40).collect()),
        // D3D12_DEPTH_STENCIL_DESC(1): the two stencil masks are bytes at +16.
        11 => (52, vec![18..20]),
        21 => (56, vec![18..20]),
        // D3D12_RASTERIZER_DESC, D3D12_RT_FORMAT_ARRAY, DXGI_SAMPLE_DESC.
        10 => (44, Vec::new()),
        15 => (36, Vec::new()),
        17 => (8, Vec::new()),
        // Sample mask, strip cut value, topology, depth format.
        9 | 13 | 14 | 16 => (4, Vec::new()),
        _ => return None,
    })
}

/// A subobject's data with only what its fields hold ([`fields`]): cut
/// after its last field, and its padding zeroed.
fn canonical(kind: u32, data: &[u8]) -> Vec<u8> {
    let Some((len, padding)) = fields(kind) else { return data.to_vec() };
    let mut out = data[..data.len().min(len)].to_vec();
    for range in padding {
        let end = range.end.min(out.len());
        out[range.start.min(end)..end].fill(0);
    }
    out
}

/// The description of `listed` as the map keeps it: each subobject's type,
/// length and canonical data; `None` for a pipeline without one.
fn state_bytes(listed: &Listed) -> Option<Vec<u8>> {
    let state = listed.state.as_ref()?;
    let mut out = Vec::new();
    for (kind, data) in state {
        let data = if *kind == INPUT_LAYOUT { data.clone() } else { canonical(*kind, data) };
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
    }
    Some(out)
}

/// The map of `pipelines`, a pipeline once by its shaders and canonical
/// description; `quads` the keys of those with a quad mask variant. The
/// map's bytes and how many pipelines it holds.
pub(crate) fn encode(pipelines: &[Listed], quads: &HashSet<String>) -> (Vec<u8>, usize) {
    let mut seen = HashSet::new();
    let mut hashes: Vec<u64> = Vec::new();
    let mut by_hash: HashMap<u64, u32> = HashMap::new();
    let mut states: Vec<Vec<u8>> = Vec::new();
    let mut by_state: HashMap<Vec<u8>, u32> = HashMap::new();
    let mut entries = Vec::new();
    for listed in pipelines {
        // Told apart by what the map keeps, not by the key: a key takes in
        // what this host makes of some formats (`crate::resource::target_format`).
        let state = state_bytes(listed);
        if !seen.insert((listed.shaders.clone(), state.clone())) {
            continue;
        }
        let key = listed.key();
        let flags = u8::from(state.is_some()) * STATE | u8::from(quads.contains(&key)) * QUAD;
        entries.push(flags);
        entries.push(listed.shaders.len() as u8);
        for (stage, hash) in &listed.shaders {
            let hash = u64::from_str_radix(hash, 16).unwrap_or_default();
            let n = *by_hash.entry(hash).or_insert_with(|| {
                hashes.push(hash);
                hashes.len() as u32 - 1
            });
            entries.push(STAGES.iter().position(|s| s == stage).unwrap_or_default() as u8);
            entries.extend_from_slice(&n.to_le_bytes());
        }
        if let Some(state) = state {
            let n = *by_state.entry(state.clone()).or_insert_with(|| {
                states.push(state);
                states.len() as u32 - 1
            });
            entries.extend_from_slice(&n.to_le_bytes());
        }
    }
    let mut body = Vec::new();
    body.extend_from_slice(&(hashes.len() as u32).to_le_bytes());
    for hash in &hashes {
        body.extend_from_slice(&hash.to_le_bytes());
    }
    body.extend_from_slice(&(states.len() as u32).to_le_bytes());
    for state in &states {
        body.extend_from_slice(&(state.len() as u32).to_le_bytes());
        body.extend_from_slice(state);
    }
    body.extend_from_slice(&(seen.len() as u32).to_le_bytes());
    body.extend_from_slice(&entries);
    let mut packed = vec![0u8; zlib_rs::compress_bound(body.len())];
    let (packed, rc) = zlib_rs::compress_slice(&mut packed, &body, zlib_rs::DeflateConfig::new(9));
    debug_assert_eq!(rc, zlib_rs::ReturnCode::Ok);
    let mut out = TAG.to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(packed);
    (out, seen.len())
}

/// The pipelines of a map's bytes; `None` if they are not a whole map.
pub(crate) fn decode(bytes: &[u8]) -> Option<Vec<Mapped>> {
    let rest = bytes.strip_prefix(TAG)?;
    let (len, packed) = rest.split_first_chunk::<4>()?;
    let mut body = vec![0u8; u32::from_le_bytes(*len) as usize];
    let (unpacked, rc) = zlib_rs::decompress_slice(&mut body, packed, zlib_rs::InflateConfig::default());
    if rc != zlib_rs::ReturnCode::Ok || unpacked.len() != body.len() {
        return None;
    }
    let mut at = Reader(&body);
    let hashes: Vec<u64> = (0..at.u32()?).map(|_| at.u64()).collect::<Option<_>>()?;
    let mut states = Vec::new();
    for _ in 0..at.u32()? {
        let len = at.u32()? as usize;
        let mut state = Vec::new();
        let mut inner = Reader(at.bytes(len)?);
        while !inner.0.is_empty() {
            let kind = inner.u32()?;
            let len = inner.u32()? as usize;
            state.push((kind, inner.bytes(len)?.to_vec()));
        }
        states.push(state);
    }
    let count = at.u32()?;
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let flags = at.u8()?;
        let shaders = (0..at.u8()?)
            .map(|_| {
                let stage = *STAGES.get(usize::from(at.u8()?))?;
                Some((stage, format!("{:016x}", hashes.get(at.u32()? as usize)?)))
            })
            .collect::<Option<_>>()?;
        let state = if flags & STATE != 0 { Some(states.get(at.u32()? as usize)?.clone()) } else { None };
        out.push(Mapped { listed: Listed { shaders, state }, quad: flags & QUAD != 0 });
    }
    at.0.is_empty().then_some(out)
}

/// The pipelines of the program's map ([`BUILT_IN`]).
pub(crate) fn built_in() -> Vec<Mapped> {
    decode(BUILT_IN).unwrap_or_default()
}

/// A map anew from the lists in the folder `dir` (`super::FILE` and
/// `super::QUADS_FILE` of the runs it holds), with the pipelines of the
/// program's own map the lists lack unless `fresh`: its bytes, how many
/// pipelines it holds and how many of them the lists named.
pub fn write(dir: &std::path::Path, fresh: bool) -> std::io::Result<(Vec<u8>, usize, usize)> {
    let (mut pipelines, _) = super::parse_recipes(&std::fs::read(dir.join(super::FILE))?);
    let listed = pipelines.len();
    let mut quads = super::read_quads(dir);
    if !fresh {
        for mapped in built_in() {
            if mapped.quad {
                quads.insert(mapped.listed.key());
            }
            pipelines.push(mapped.listed);
        }
    }
    let (bytes, count) = encode(&pipelines, &quads);
    Ok((bytes, count, listed))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stream's record as `Record::subobject` takes it down: blend state
    /// with junk in its padding, a sample mask, an input layout.
    fn listed(junk: u8, hash: &str) -> Listed {
        let mut blend = vec![junk; 332];
        blend[..8].fill(0);
        for i in 0..8 {
            blend[8 + i * 40..8 + i * 40 + 37].fill(0);
            blend[8 + i * 40 + 8] = 2; // SrcBlend: D3D12_BLEND_ZERO
        }
        let mut layout = 1u32.to_le_bytes().to_vec();
        layout.extend_from_slice(&8u32.to_le_bytes());
        layout.extend_from_slice(b"POSITION");
        for field in [0u32, 6, 0, 0, 0, 0] {
            layout.extend_from_slice(&field.to_le_bytes());
        }
        Listed {
            shaders: vec![("vertex", hash.to_owned()), ("pixel", "00000000000000ff".to_owned())],
            state: Some(vec![(8, blend), (9, u32::MAX.to_le_bytes().to_vec()), (INPUT_LAYOUT, layout)]),
        }
    }

    #[test]
    fn padding_is_zeroed_and_the_key_stays() {
        let (a, b) = (listed(0xcc, "0123456789abcdef"), listed(0x00, "0123456789abcdef"));
        assert_eq!(a.key(), b.key());
        assert_ne!(a.state, b.state);
        assert_eq!(state_bytes(&a), state_bytes(&b));
        assert_eq!(canonical(8, &a.state.as_ref().unwrap()[0].1).len(), 328);
    }

    #[test]
    fn a_map_reads_back_with_its_keys_and_variants() {
        let compute = Listed { shaders: vec![("compute", "1111111111111111".to_owned())], state: None };
        let pipelines = [listed(0xcc, "0123456789abcdef"), listed(0, "0123456789abcdef"), listed(1, "2222222222222222"), compute];
        let quads: HashSet<String> = [pipelines[2].key()].into();
        let (bytes, count) = encode(&pipelines, &quads);
        // The second is the first again (only its padding differs).
        assert_eq!(count, 3);
        let read = decode(&bytes).expect("a whole map");
        let keys: Vec<String> = read.iter().map(|m| m.listed.key()).collect();
        assert_eq!(keys, [pipelines[0].key(), pipelines[2].key(), pipelines[3].key()]);
        assert_eq!(read.iter().map(|m| m.quad).collect::<Vec<_>>(), [false, true, false]);
        assert!(read[2].listed.graphics().is_none());
        assert!(decode(&bytes[..bytes.len() - 1]).is_none());
    }

    #[test]
    fn the_built_in_map_parses() {
        let map = decode(BUILT_IN).expect("assets/pipeline-map.bin is a whole map");
        assert!(map.len() > 1000, "{} pipelines", map.len());
        let mut seen = HashSet::new();
        for mapped in &map {
            assert!(!mapped.listed.shaders.is_empty());
            let compute = matches!(mapped.listed.shaders.as_slice(), [(stage, _)] if *stage == "compute");
            assert!(!compute || mapped.listed.state.is_none(), "{:?}", mapped.listed.shaders);
            assert!(seen.insert((mapped.listed.shaders.clone(), mapped.listed.state.clone())), "one pipeline once");
        }
        assert!(map.iter().any(|m| m.quad));
    }
}
