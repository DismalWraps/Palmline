//! Translated shaders kept on disk (decision 0003): under the configured
//! cache folder, keyed by the container's content, by the translator
//! that translated it (the BLAKE3 of its sources and settings, [`build`]),
//! and by the rules by hash that apply to the container's program
//! (`palmline_shader::emit::rules_for`), so a changed translator never serves
//! an old translation, one that did not change keeps its translations
//! through a rebuild, and a rule by hash edited, added or removed translates
//! again only the programs it applies to. Entries go through
//! `palmline-pipeline`'s content-addressed cache, which writes them
//! atomically; an entry that does not read back is translated again.
//!
//! The entry is our own encoding of [`HostShader`]: a field added to it
//! must be added to `encode` and `decode` too (entries of older builds
//! are ignored anyway).

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Context as _;
use palmline_pipeline::{Cache, CacheKey, Converter};
use palmline_shader::emit::{HostShader, StaticSampler, UserData};
use palmline_shader::native::StageIo;
use palmline_shader::resource::RootIndexedView;
use palmline_shader::{Container, FourCC, HwStage, NativeProgram, RootType, UsedResource};

static CACHE: OnceLock<Cache> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    match Cache::open(dir) {
        Ok(cache) => {
            let _ = CACHE.set(cache);
        }
        Err(e) => tracing::warn!(error = %e, "shader cache: cannot be opened, every shader is translated afresh"),
    }
}

/// Flushes any pending async shader cache writes to disk.
pub(crate) fn end() {
    if let Some(cache) = CACHE.get() {
        cache.flush();
    }
}

/// Waits until every translation put into the cache is on disk, however
/// long it takes: for `palmline shaders`, whose process ends once it has
/// translated them all (`crate::shader_index::save`).
pub(crate) fn flush_all() {
    if let Some(cache) = CACHE.get() {
        cache.flush_all();
    }
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), MISSES.load(Ordering::Relaxed))
}

/// What identifies this translator: the BLAKE3 of its sources
/// (`palmline_shader::sources`: the rules by hash are not among them, each
/// program's key takes its own, [`cached`]), of this file (the entries' encoding),
/// and of the translation settings it runs with (the loop limit, the view heap's null slot and the
/// end of the title's slots there, the clean-up passes, and every
/// `PALMLINE_` switch a translation reads, `palmline_shader::SWITCHES`).
fn build() -> &'static [u8; 32] {
    static BUILD: OnceLock<[u8; 32]> = OnceLock::new();
    BUILD.get_or_init(|| {
        let limit = palmline_shader::emit::loop_limit();
        if limit != palmline_shader::emit::DEFAULT_LOOP_LIMIT {
            tracing::info!(
                limit,
                "PALMLINE_SHADER_LOOP_LIMIT: translated loops stop sooner"
            );
        }
        let budget = palmline_shader::emit::loop_budget::setting();
        if budget != palmline_shader::emit::loop_budget::Setting::On(palmline_shader::emit::loop_budget::DEFAULT) {
            tracing::info!(
                ?budget,
                "PALMLINE_SHADER_LOOP_BUDGET: the loop passes of a compute invocation are not bounded as by default"
            );
        }
        let mut hash = blake3::Hasher::new();
        for source in palmline_shader::sources().iter().copied().chain([include_str!("shader_cache.rs")]) {
            hash.update(&(source.len() as u64).to_le_bytes());
            hash.update(source.as_bytes());
        }
        hash_settings(&mut hash);
        *hash.finalize().as_bytes()
    })
}

/// The digest of the settings a translation runs with ([`hash_settings`]), without the
/// translator's sources: the warm manifest's part for them (`crate::pipeline::manifest`).
/// One function feeds both, so a setting added to the shader cache's key is in the
/// manifest's identity too, and the two never disagree about what a translation was made
/// with (after larpcity/larp c01b04f3, #5926).
pub(crate) fn settings_digest() -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(b"palmline-translation-settings-v1");
    hash_settings(&mut hash);
    *hash.finalize().as_bytes()
}

/// The settings part of [`build`]: everything a translation follows from besides the
/// translator's sources, as it comes out on this host (read once the host device is made).
fn hash_settings(hash: &mut blake3::Hasher) {
    hash.update(&palmline_shader::emit::loop_limit().to_le_bytes());
    // So are the view heap's null slot (it differs by host GPU) and the
    // null slot that ends the title's slots there (it follows from the
    // host's own regions, `descriptor/host.rs`): a translation cached
    // with another clamp must not be served.
    crate::descriptor::host::probe_view_limit();
    hash.update(&palmline_shader::emit::view_heap_limit().to_le_bytes());
    hash.update(&palmline_shader::emit::view_title_limit().to_le_bytes());
    // And whether the host runs waves of 32 (wave64 programs are made
    // for them then), whether AMD BVH atomic fences are active, and the
    // switches whose default differs under Wine (`PALMLINE_LOOP_EXIT`,
    // `PALMLINE_JOIN_EDGES`): their names in `SWITCHES` below see only what
    // the environment says. Known once the host is made, as it is now.
    hash.update(&[
        u8::from(palmline_shader::emit::host_uses_wave32()),
        u8::from(palmline_shader::emit::bvh_fences_enabled()),
        u8::from(palmline_shader::emit::heap_first_lane_enabled()),
        u8::from(palmline_shader::emit::coherent_views_enabled()),
        u8::from(palmline_shader::emit::loop_exit()),
        u8::from(palmline_shader::emit::join_edges()),
    ]);
    // And whether pixel shaders keep the console's own waterfall loops (Windows
    // RDNA 1, `PALMLINE_PS_KEEP_WATERFALL`): its default comes from the host, so
    // the name in `SWITCHES` alone does not tell. Only while on, so other hosts
    // keep their key.
    if palmline_shader::emit::ps_keep_waterfall_enabled() {
        hash.update(b"ps_keep_waterfall");
    }
    // And whether functions return from one block (under Wine).
    hash.update(&[u8::from(palmline_shader::emit::single_return())]);
    // And whether the host is NVIDIA's, whose graphics stages read user data at rows
    // the driver cannot know (`palmline_shader::emit::USER_ZERO`): only on one, so the
    // keys of other hosts stay as they were.
    if palmline_shader::emit::host_nvidia() {
        hash.update(b"USER_ZERO\0");
    }
    // And a card without inline ray queries (below ray-tracing tier 1.1,
    // `crate::rt::inline_rt`): its programs keep their walks, every node test a miss.
    // Only there, so the keys of cards with the tier stay as they were.
    if !palmline_shader::emit::host_inline_rt() {
        hash.update(b"no_host_inline_rt\0");
    }
    // And the programs whose heap indices are marked non-uniform: their default list
    // depends on the host (RDNA 2), not only on PALMLINE_HEAP_NONUNIFORM. Nothing
    // where the list is empty, so other hosts keep their key.
    for program in palmline_shader::emit::heap_nonuniform_programs() {
        hash.update(&program.to_le_bytes());
    }
    // And the colour scrub and clamp and the mesh programs' exact
    // counts, as they are with the host's card maker known (they default
    // by it): each only while on, so the translations cached without
    // them keep their key.
    hash.update(&translation_switches_on());
    // And whether pixel programs read barycentrics from inputs of ours (a card
    // without them, `palmline_shader::emit::set_emulate_barycentrics`): only while
    // on, so the keys of other hosts stay as they were.
    if palmline_shader::emit::barycentrics_emulated() {
        hash.update(b"barycentrics_emulated\0");
    }
    // And `PALMLINE_HOST_FLOAT`'s float forms (NVIDIA only): only while on, so the
    // keys without them stay as they were.
    let float_bits = palmline_shader::emit::host_float_bits();
    if float_bits != 0 {
        hash.update(b"HOST_FLOAT\0");
        hash.update(&float_bits.to_le_bytes());
    }
    // So are the switches a translation reads: without them here a
    // run with a translator switch set is served the translations an
    // earlier run of the same executable cached with the switch unset.
    for name in palmline_shader::SWITCHES {
        hash.update(name.as_bytes());
        hash.update(b"=");
        if let Some(value) = std::env::var_os(name) {
            hash.update(value.as_encoded_bytes());
        }
        hash.update(&[0]);
    }
    // And `PALMLINE_NO_LIVE_QUADS` as it comes out on this host, an AMD card's default
    // included (the host device is made by now, as for the fences above): nothing when
    // it takes no program, so the keys of other hosts stay as they were.
    if let Some(value) = palmline_shader::emit::no_live_quads_key() {
        hash.update(b"PALMLINE_NO_LIVE_QUADS=");
        hash.update(value.as_bytes());
        hash.update(&[0]);
    }
    // And `PALMLINE_KILLS_GO_ON` as it comes out on this host, the guard of
    // `PALMLINE_AMD_HANG_GUARD` included: nothing where it takes no program or
    // this is no AMD card, so the keys of other hosts stay as they were.
    if let Some(value) = palmline_shader::emit::kills_go_on_key() {
        hash.update(b"PALMLINE_KILLS_GO_ON=");
        hash.update(value.as_bytes());
        hash.update(&[0]);
    }
    // And which clean-up passes ran over the translated code.
    hash.update(&palmline_shader::emit::shader_opt().to_le_bytes());
    // And whether 16-bit floats are lowered to native halves (`PALMLINE_SHADER_OPT` bit
    // 1024 on a host whose start-up probe found the console's rounding): only while
    // on, so the keys without it stay as they were.
    if palmline_shader::emit::native_f16() {
        hash.update(b"native_f16\0");
    }
}

/// The key's bytes of the translator switches that default by the host's
/// card maker (`PALMLINE_NAN_SCRUB`, `PALMLINE_HDR_CLAMP`,
/// `PALMLINE_MESH_COUNTS`, `PALMLINE_INTEL_LEGACY_MUL`,
/// `PALMLINE_INTEL_PAIRS`, `PALMLINE_HBO_PAIRED`, `PALMLINE_CLUSTER_LIGHTS`,
/// `PALMLINE_SIZE_UNIFORM`, `PALMLINE_INTEL_BARRIER_GROUP`,
/// `PALMLINE_LDS_WAVE_FENCE`, `PALMLINE_PERM_UBFE`,
/// `PALMLINE_RT_HIT_GUARD`,
/// `PALMLINE_INTEL_WAVE32`,
/// `PALMLINE_LDS_WAVE_FENCE=coalesced`,
/// `PALMLINE_TYPED_TABLE_ATOMICS`, `PALMLINE_REPEATED_TESTS`,
/// `PALMLINE_AMD_SPLIT_JOINS`, `PALMLINE_PLAIN_BRANCHES` and `PALMLINE_AMD_BUFFER_SLOTS`, on
/// for an AMD host, and `PALMLINE_AMD_TEXTURE_SIZES`, on for an AMD host that is not RDNA 2),
/// each only
/// while it is on: not in
/// `palmline_shader::SWITCHES`, whose variables are keyed set or not, as
/// these are on by default for an Intel adapter.
fn translation_switches_on() -> Vec<u8> {
    let mut bytes = Vec::new();
    for (on, name) in [
        (palmline_shader::emit::nan_scrub(), "PALMLINE_NAN_SCRUB=1"),
        (palmline_shader::emit::hdr_clamp(), "PALMLINE_HDR_CLAMP=1"),
        (palmline_shader::emit::mesh_counts(), "PALMLINE_MESH_COUNTS=exact"),
        (palmline_shader::emit::intel_legacy_mul(), "PALMLINE_INTEL_LEGACY_MUL=1"),
        (palmline_shader::emit::intel_pairs(), "PALMLINE_INTEL_PAIRS=1"),
        // (Darner rel14b's Intel switches, the same way: each only while on.)
        (palmline_shader::emit::intel_pairs_more(), "PALMLINE_INTEL_PAIRS=more"),
        (palmline_shader::emit::hbo_paired(), "PALMLINE_HBO_PAIRED=1"),
        (palmline_shader::emit::cluster_lights_paired(), "PALMLINE_CLUSTER_LIGHTS=paired"),
        (palmline_shader::emit::size_uniform(), "PALMLINE_SIZE_UNIFORM=1"),
        (palmline_shader::emit::intel_barrier_group(), "PALMLINE_INTEL_BARRIER_GROUP=1"),
        (palmline_shader::emit::lds_wave_fence_key() == Some("listed"), "PALMLINE_LDS_WAVE_FENCE=listed"),
        (palmline_shader::emit::lds_wave_fence_key() == Some("all"), "PALMLINE_LDS_WAVE_FENCE=1"),
        // (YXC0915/larp-arc's Intel switches, the same way.)
        (palmline_shader::emit::perm_ubfe(), "PALMLINE_PERM_UBFE=1"),
        (palmline_shader::emit::rt_hit_guard(), "PALMLINE_RT_HIT_GUARD=1"),
        (palmline_shader::emit::intel_wave32(), "PALMLINE_INTEL_WAVE32=1"),
        (palmline_shader::emit::lds_wave_fence_coalesced(), "PALMLINE_LDS_WAVE_FENCE=coalesced"),
        (palmline_shader::emit::typed_table_atomics(), "PALMLINE_TYPED_TABLE_ATOMICS=1"),
        // (AMD hosts only: the fold of a test made again, `bitcode::opt` `Module::thread`.)
        (palmline_shader::emit::repeated_tests(), "PALMLINE_REPEATED_TESTS=1"),
        // (AMD hosts only: joined descriptors kept per lane, `lower/descriptors.rs` `split_join`.)
        (palmline_shader::emit::amd_split_joins(), "PALMLINE_AMD_SPLIT_JOINS=1"),
        // (AMD hosts only: branches on a negation turned round, `bitcode::opt`
        // `Module::branch_on_plain_conditions`.)
        (palmline_shader::emit::plain_branches(), "PALMLINE_PLAIN_BRANCHES=1"),
        // (AMD hosts only: heap-picked buffer accesses through slots that hold no buffer view
        // read a null view, `lower/descriptors.rs` `heap_buffer_check`.)
        (palmline_shader::emit::amd_buffer_slots(), "PALMLINE_AMD_BUFFER_SLOTS=1"),
        // (AMD hosts but RDNA 2: a texture's size query through a handle of its own,
        // `lower/descriptors.rs` `size_view_handle`.)
        (palmline_shader::emit::amd_texture_sizes(), "PALMLINE_AMD_TEXTURE_SIZES=1"),
        // (AMD hosts under Windows: a pixel program's `SV_Barycentrics` no code reads left out,
        // `emit/shader.rs` `finish_with_exits`.)
        (palmline_shader::emit::unused_barycentrics_dropped(), "PALMLINE_UNUSED_BARYCENTRICS=1"),
    ] {
        if on {
            bytes.extend_from_slice(name.as_bytes());
            bytes.push(0);
        }
    }
    bytes
}

/// The translation of a console shader container, from the cache when
/// there is one.
pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| palmline_shader::emit::translate(c).map_err(|e| e.to_string());
    translation(container, PLAIN, translate)
}

/// The quad mask variant of a pixel program's translation
/// (`palmline_shader::emit::translate_quad_masked`), from the cache when there
/// is one: an entry of its own, beside the program's translation.
pub(crate) fn host_shader_quad_masked(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| palmline_shader::emit::translate_quad_masked(c).map_err(|e| e.to_string());
    translation(container, QUAD, translate)
}

/// The pixel program of `container` translated for a mesh program linked to it
/// (`palmline_shader::emit::mesh_link::pixel`, with `quad` its quad mask variant): an
/// entry of its own, which does not depend on the mesh program it is drawn with.
pub(crate) fn linked_pixel(container: &[u8], quad: bool) -> Result<HostShader, String> {
    let id = if quad { LINKED_PIXEL_QUAD } else { LINKED_PIXEL };
    translation(container, id, |c| {
        palmline_shader::emit::mesh_link::pixel(c, quad).map_err(|e| e.to_string())
    })
}

/// The rules of a linked mesh program's entry: its own, and the code of the pixel
/// program it was linked to (`None`: a draw without one), which its outputs follow.
fn mesh_rules(rules: &[u8; 32], pixel: Option<&[u8]>) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(rules);
    hash.update(&[u8::from(pixel.is_some())]);
    if let Some(ps) = pixel {
        hash.update(ps);
    }
    *hash.finalize().as_bytes()
}

/// The mesh program of `container` translated with only the outputs `pixel` (a
/// [`linked_pixel`] translation's code; `None` for a draw without a pixel program)
/// reads (`palmline_shader::emit::mesh_link::mesh`): an entry for each pixel program.
pub(crate) fn linked_mesh(container: &[u8], pixel: Option<&[u8]>) -> Result<HostShader, String> {
    let translate = |c: &[u8]| palmline_shader::emit::mesh_link::mesh(c, pixel).map_err(|e| e.to_string());
    let Some(cache) = CACHE.get() else { return translate(container) };
    cached(
        cache,
        LINKED_MESH,
        build(),
        palmline_shader::emit::host_uses_wave32(),
        palmline_shader::emit::differs_by_diagnostics(container),
        &mesh_rules(&palmline_shader::emit::rules_for(container), pixel),
        container,
        translate,
    )
}

/// A container parsed and its programs unpacked once, for its translations and their
/// entries' keys: [`host_shader`] and [`entry_key`] parse and unpack it each time they are
/// asked (and the translation once more), this does it once for all of them.
pub(crate) struct Parsed<'a> {
    container: &'a [u8],
    c: Container<'a>,
    hash: u64,
    programs: Vec<NativeProgram>,
    rules: [u8; 32],
}

impl<'a> Parsed<'a> {
    /// `container` parsed, with the programs of its DXIL part (none without one); the error of
    /// the parse or of the programs' unpacking.
    pub(crate) fn new(container: &'a [u8]) -> Result<Self, String> {
        let c = Container::parse(container).map_err(|e| e.to_string())?;
        let programs = match c.part(FourCC::DXIL) {
            Some(part) => palmline_shader::native_programs(part.data).map_err(|e| e.to_string())?,
            None => Vec::new(),
        };
        let hash = palmline_shader::emit::container_hash(&c);
        let rules =
            palmline_shader::emit::rules_for_program(&c, hash, palmline_shader::emit::translated_of(&programs));
        Ok(Parsed { container, c, hash, programs, rules })
    }

    /// The container's programs.
    pub(crate) fn programs(&self) -> &[NativeProgram] {
        &self.programs
    }

    /// [`host_shader`] (with `quad`, [`host_shader_quad_masked`]) of the container.
    pub(crate) fn host_shader(&self, quad: bool) -> Result<HostShader, String> {
        let translate = |_: &[u8]| {
            palmline_shader::emit::translate_parsed(self.container, &self.c, self.hash, &self.programs, quad)
                .map_err(|e| e.to_string())
        };
        match CACHE.get() {
            Some(cache) => cached(
                cache,
                if quad { QUAD } else { PLAIN },
                build(),
                palmline_shader::emit::host_uses_wave32(),
                palmline_shader::emit::differs_by_diagnostics_hash(self.hash),
                &self.rules,
                self.container,
                translate,
            ),
            None => translate(self.container),
        }
    }

    /// [`entry_key`] of the container.
    pub(crate) fn entry_key(&self, quad: bool) -> CacheKey {
        key_of(
            if quad { QUAD } else { PLAIN },
            build(),
            palmline_shader::emit::host_uses_wave32(),
            palmline_shader::emit::differs_by_diagnostics_hash(self.hash),
            &self.rules,
            self.container,
        )
    }
}

/// What a pipeline needs to know of a container's console programs besides their
/// translation (`crate::pipeline` `Translated`): read in one pass over their code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NativeMeta {
    pub(crate) used: Vec<UsedResource>,
    pub(crate) stores: bool,
    pub(crate) stores_by_address: bool,
    pub(crate) stores_images: bool,
    pub(crate) threads: Option<[u32; 3]>,
    pub(crate) depth_first: bool,
    pub(crate) diag: Option<(u32, [u32; 3])>,
}

/// Single-pass inspection of a console program's GFX10 ISA for buffer, raw-address,
/// and image stores/atomics.
pub(crate) fn inspect_stores(program: &NativeProgram) -> (bool, bool, bool) {
    use palmline_shader::gfx10::{Encoding, decode};
    let Ok(code) = decode(&program.code) else {
        return (true, true, true);
    };
    let (mut stores, mut by_addr, mut images) = (false, false, false);
    for i in &code {
        let name = i.name();
        match i.encoding {
            Encoding::Mubuf | Encoding::Mtbuf => {
                if name.is_none_or(|n| {
                    (n.contains("store") || n.contains("atomic")) && !n.contains("scratch")
                }) {
                    stores = true;
                }
            }
            Encoding::Smem | Encoding::Flat | Encoding::Global => {
                if name.is_none_or(|n| {
                    (n.contains("store") || n.contains("atomic")) && !n.contains("scratch")
                }) {
                    stores = true;
                    by_addr = true;
                }
            }
            Encoding::Sop1 => {
                if name.is_none_or(|n| matches!(n, "s_setpc_b64" | "s_swappc_b64")) {
                    stores = true;
                    by_addr = true;
                }
            }
            Encoding::Mimg => {
                if name.is_none_or(|n| n.contains("store") || n.contains("atomic")) {
                    images = true;
                }
            }
            _ => {}
        }
        if stores && by_addr && images {
            break;
        }
    }
    (stores, by_addr, images)
}

pub(crate) fn depth_first_of(programs: &[NativeProgram]) -> bool {
    programs.iter().any(|p| {
        matches!(
            (p.stage, &p.io),
            (HwStage::Ps, StageIo::Ps { db_shader_control, .. })
                if db_shader_control & 1 << 12 != 0 && db_shader_control & (0b111 | 1 << 8) == 0
        )
    })
}

pub(crate) fn native_meta(programs: &[NativeProgram], diag: Option<(u32, [u32; 3])>) -> NativeMeta {
    let (mut stores, mut stores_by_address, mut stores_images) = if programs.is_empty() {
        (true, true, true)
    } else {
        (false, false, false)
    };
    for p in programs {
        let (s, sa, si) = inspect_stores(p);
        stores |= s;
        stores_by_address |= sa;
        stores_images |= si;
        if stores && stores_by_address && stores_images {
            break;
        }
    }
    let threads = programs.iter().find_map(|p| match p.io {
        StageIo::Cs(cs) => Some(cs.threads),
        _ => None,
    });
    let depth_first = depth_first_of(programs);
    let used = programs
        .iter()
        .find(|p| matches!(p.stage, HwStage::Vs | HwStage::Ps | HwStage::Ms | HwStage::Cs))
        .map(|p| p.used.clone())
        .unwrap_or_default();
    NativeMeta {
        used,
        stores,
        stores_by_address,
        stores_images,
        threads,
        depth_first,
        diag,
    }
}

/// The entries' converter names: a translation, and a pixel program's quad
/// mask variant.
const PLAIN: &str = "shader.dxil";
const QUAD: &str = "shader-quad-mask.dxil";
/// A mesh program linked to the pixel program it is drawn with, and that pixel
/// program (its quad mask variant) as the link translates it.
const LINKED_MESH: &str = "mesh-linked.dxil";
const LINKED_PIXEL: &str = "mesh-pixel.dxil";
const LINKED_PIXEL_QUAD: &str = "mesh-pixel-quad.dxil";

/// The folder of the cache, if one is kept (`crate::shader_index` keeps its
/// index there).
pub(crate) fn folder() -> Option<&'static std::path::Path> {
    CACHE.get().map(Cache::root)
}

/// The key of the entry [`host_shader`] (with `quad`, [`host_shader_quad_masked`])
/// looks `container` up by: the one a run of this build on this host reads.
pub(crate) fn entry_key(container: &[u8], quad: bool) -> CacheKey {
    key_of(
        if quad { QUAD } else { PLAIN },
        build(),
        palmline_shader::emit::host_uses_wave32(),
        palmline_shader::emit::differs_by_diagnostics(container),
        &palmline_shader::emit::rules_for(container),
        container,
    )
}

/// Whether the entry with `key` is in the cache (on disk, or still to be
/// written there).
pub(crate) fn has_entry(key: &CacheKey) -> bool {
    CACHE.get().is_some_and(|cache| cache.contains(key))
}

/// The translation the entry with `key` holds; `None` if it is not there
/// or does not read.
pub(crate) fn read_entry(key: &CacheKey) -> Option<HostShader> {
    CACHE.get()?.read(key, decode)
}

/// What every entry's key holds besides its container: this translator's
/// build and the host's wave mode. An index of entries kept under another
/// is not this build's (`crate::shader_index`).
pub(crate) fn translator() -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(build());
    hash.update(&[u8::from(palmline_shader::emit::host_uses_wave32())]);
    *hash.finalize().as_bytes()
}

fn translation(
    container: &[u8],
    id: &'static str,
    translate: impl FnOnce(&[u8]) -> Result<HostShader, String>,
) -> Result<HostShader, String> {
    match CACHE.get() {
        Some(cache) => cached(
            cache,
            id,
            build(),
            palmline_shader::emit::host_uses_wave32(),
            palmline_shader::emit::differs_by_diagnostics(container),
            &palmline_shader::emit::rules_for(container),
            container,
            translate,
        ),
        None => translate(container),
    }
}

/// The cache entry's converter, for its name and version in the key alone:
/// the entries are made and read by [`cached`] (`Cache::get_or_insert_with`).
struct KeyOnly(&'static str);

impl Converter for KeyOnly {
    fn id(&self) -> &'static str {
        self.0
    }
    fn version(&self) -> u32 {
        // Version 1 did not distinguish translations made for 32-lane hosts.
        2
    }
    fn convert(&self, _input: &[u8]) -> anyhow::Result<Vec<u8>> {
        unreachable!("shader cache entries are made by `cached`")
    }
}

/// The key of an entry: the converter `id`, then the build, the host wave
/// mode, the diagnostics mark, the rules and the container, hashed one after
/// the other as one input (the key an input of all of them joined has).
fn key_of(id: &'static str, build: &[u8; 32], wave32: bool, diagnostics: bool, rules: &[u8; 32], container: &[u8]) -> CacheKey {
    CacheKey::from_parts(&KeyOnly(id), &[build, &[u8::from(wave32)], &[u8::from(diagnostics)], rules, container])
}

/// `diagnostics`: whether this build's translation of the container is one a
/// build without the diagnostics feature does not make
/// (`palmline_shader::emit::differs_by_diagnostics`). Only those entries are
/// kept apart: every other translation is the same in both builds, which
/// share them. `rules`: the digest of the rules by hash that apply to the
/// container's program (`palmline_shader::emit::rules_for`).
///
/// A translation made here is handed back as made and written to disk by the
/// cache's own thread, framed with a check of its bytes: no wait for the disk
/// on the translating thread, and no read of the entry just written.
#[allow(clippy::too_many_arguments)]
fn cached(
    cache: &Cache,
    id: &'static str,
    build: &[u8; 32],
    wave32: bool,
    diagnostics: bool,
    rules: &[u8; 32],
    container: &[u8],
    translate: impl FnOnce(&[u8]) -> Result<HostShader, String>,
) -> Result<HostShader, String> {
    let key = key_of(id, build, wave32, diagnostics, rules, container);
    let (shader, hit) = cache
        .get_or_insert_with(&key, decode, || {
            let shader = translate(container)
                .map_err(anyhow::Error::msg)
                .with_context(|| format!("converter {id} v{}", KeyOnly(id).version()))?;
            let _zone = palmline_tracy::zone!("shader cache: encode");
            let bytes = encode(&shader);
            Ok((shader, bytes))
        })
        .map_err(|e| format!("{e:#}"))?;
    let (counter, what) = if hit { (&HITS, "from the cache") } else { (&MISSES, "translated and cached") };
    counter.fetch_add(1, Ordering::Relaxed);
    tracing::trace!(key = %key.to_hex(), "shader cache: {what}");
    Ok(shader)
}

const MAGIC: &[u8; 4] = b"VSH1";
const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// Little-endian words and length-prefixed lists.
fn encode(s: &HostShader) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend(&s.dxil);
    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for value in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.half_views.len() as u32);
    for &(slot, dword) in &s.half_views {
        word(&mut out, u32::from(slot));
        word(&mut out, dword);
    }
    word(&mut out, s.half_accesses);
    for n in s.lds_meetings {
        word(&mut out, n);
    }
    word(&mut out, s.constant_reads.len() as u32);
    for &(slot, dword, end, computed) in &s.constant_reads {
        for value in [u32::from(slot), dword, end, computed] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.slot_views.len() as u32);
    for &(slot, entry) in &s.slot_views {
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
    }
    out
}

fn decode(bytes: &[u8]) -> Option<HostShader> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    let mut r = Reader(bytes);
    if r.take(4)? != MAGIC {
        return None;
    }
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_indexed_views.push(RootIndexedView {
            table_slot: u8::try_from(r.word()?).ok()?,
            constant_slot: u8::try_from(r.word()?).ok()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
        });
    }
    let n = r.word()? as usize;
    let mut half_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        half_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let half_accesses = r.word()?;
    let lds_meetings = [r.word()?, r.word()?];
    let n = r.word()? as usize;
    let mut constant_reads = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        constant_reads.push((u8::try_from(r.word()?).ok()?, r.word()?, r.word()?, r.word()?));
    }
    let n = r.word()? as usize;
    let mut slot_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        slot_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    r.0.is_empty().then_some(HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
        half_views,
        half_accesses,
        lds_meetings,
        constant_reads,
        slot_views,
    })
}

/// The colour scrub and clamp add nothing to the key while they are off (no
/// variable set, no host device made: its card maker is not known), so the
/// translations cached without them keep their key.
#[cfg(test)]
#[test]
fn translator_switches_key_only_while_on() {
    if [
        "PALMLINE_NAN_SCRUB",
        "PALMLINE_HDR_CLAMP",
        "PALMLINE_MESH_COUNTS",
        "PALMLINE_INTEL_LEGACY_MUL",
        "PALMLINE_INTEL_PAIRS",
        "PALMLINE_HBO_PAIRED",
        "PALMLINE_CLUSTER_LIGHTS",
        "PALMLINE_SIZE_UNIFORM",
        "PALMLINE_INTEL_BARRIER_GROUP",
        "PALMLINE_LDS_WAVE_FENCE",
    ]
    .iter()
        .all(|n| std::env::var_os(n).is_none())
    {
        assert!(translation_switches_on().is_empty());
    }
}

#[cfg(test)]
#[path = "../../palmline-shader/tests/page_boundaries/dispatch.rs"]
mod page_boundary;

#[cfg(test)]
#[test]
#[ignore = "requires D3D12 with shader model 6.6"]
fn page_boundary_shader_cache_replays_dispatch() {
    use palmline_shader::emit::{self, host::Host};

    let host = Host::new().expect("D3D12 host");
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("palmline-shader-boundary-{}-{unique}", std::process::id()));
    let cache = Cache::open(&dir).expect("create empty shader cache");
    let lookup = |cache: &Cache, container: &[u8], translate: fn(&[u8]) -> Result<HostShader, String>| {
        let build = build();
        cached(
            cache,
            "shader.dxil",
            build,
            emit::host_uses_wave32(),
            emit::differs_by_diagnostics(container),
            &emit::rules_for(container),
            container,
            translate,
        )
        .expect("load shader translation")
    };

    let before = counts();
    page_boundary::resident_boundary_load(&host, |container| {
        lookup(&cache, container, |bytes| emit::translate(bytes).map_err(|e| e.to_string()))
    });
    assert_eq!(counts(), (before.0, before.1 + 1), "cold dispatch must translate");

    let cache = Cache::open(&dir).expect("reopen populated shader cache");
    page_boundary::resident_boundary_load(&host, |container| {
        lookup(&cache, container, |_| panic!("disk cache did not serve the translation"))
    });
    assert_eq!(counts(), (before.0 + 1, before.1 + 1), "warm dispatch must load from disk");
    std::fs::remove_dir_all(dir).expect("remove test shader cache");
}

// (In a file of its own: this file is part of the translator's key, its tests need not be.)
#[cfg(test)]
#[path = "shader_cache_tests.rs"]
mod cached_tests;
