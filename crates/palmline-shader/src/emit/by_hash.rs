//! Rules for single programs, keyed by hash: what the general forms cannot give a program, and
//! what in its console code justifies the exception. The title is never updated, so a program's
//! code never changes and a rule here is for good. A rule belongs here when only that program
//! needs it; what many programs need is a rule of the translation itself.
//!
//! Three kinds of rule, each with the key available where it is consulted:
//!
//! - Replaced code ([`CODE`]): a stretch of the program's GFX10 code is swapped for other
//!   GFX10 code before the program is decoded (a program may have several such stretches),
//!   on a host of 32-lane waves or on every host as the rule says ([`replace_code`],
//!   consulted from [`crate::native::NativeProgram::patched_code`], which every translation
//!   path builds its IR from). What follows – IR, structurisation, lowering – then treats the
//!   program like any other. The key is the length and FNV-1a of the code, the only bytes
//!   that path holds.
//! - Lowering rules ([`Rules`], [`TABLE`]): what the lowering does differently for the
//!   program ([`rules`], entered in `emit` for every form tried). The key is the first 8
//!   bytes of the BLAKE3 hash of the container's `DXIL` part (the console code and its stage
//!   data): the 16 hex digits whose first 8 the `translate` tool prints as `~code` beside a
//!   container's `#hash`.
//!
//! - Rules by the program's own hash ([`Rule`], [`WHOLE`], [`IDLE_LDS_READS`], and the
//!   lowering lists [`ALIKE`], [`HALF_WAVE_LDS`], [`BATCHED_LANE_READS`], [`COUNTED_VIEWS`],
//!   [`CHOSEN_SAMPLERS`], [`OWN_BARRIERS`], [`ORDERED_VIEWS`], [`EXCHANGED_ADDS`],
//!   [`BOUNDED_SCALAR_READS`], [`ROUNDED_POINT_SAMPLES`], [`STRIPPED_GONE`], [`GROUP_SCANS`],
//!   [`SHARED_TEXTURE_SIZES`]): a
//!   form chosen for the program in `emit`, or a lowering detail ([`rule_of`], [`idle_lds_reads`],
//!   [`lowering_of`], [`stripped_gone`]: the lists' analyses are general, the lists say for which
//!   programs they are on). The key is the hash a program is known by ([`hash`]): the first 16 hex digits of the BLAKE3 of
//!   its container, which the saved shaders, the logs and the crash reports name it with.
//!
//! Containers that differ only around the code share either of the first two keys, so such a
//! rule holds for each of them; a rule of the third kind is for the one container.

use crate::dxbc::{Container, FourCC};
use crate::ir::Reg;

/// A stretch of one program's code replaced by other code.
pub(crate) struct Code {
    /// The key: the length in bytes and the FNV-1a (64-bit) of the program's GFX10 code as
    /// stored, which is what is replaced. (Containers that differ only around the code share a
    /// rule.)
    pub len: usize,
    pub fnv: u64,
    /// The bytes replaced, `from..to`: `words`, then `s_nop` up to `to`.
    pub from: usize,
    pub to: usize,
    pub words: &'static [u32],
    /// Whether the rule holds on every host, or only on one of 32-lane waves (code that has
    /// no form there; a host with the console's waves runs the title's code as it is).
    pub every_host: bool,
}

/// The table.
pub(crate) const CODE: &[Code] = include!("by_hash/code.rs");

/// The replacement of CS_DefragHeap_ComputeRelocations' scan (0xcc..0x5dc), for the two builds
/// of the program in [`CODE`]: see the comment of the first.
const DEFRAG_SCAN: &[u32] = include!("by_hash/defrag_scan.rs");

const S_NOP: u32 = 0xBF80_0000;

/// The rules of [`CODE`] for a program's GFX10 code as stored, on this host, in the table's
/// order: a program may have several, each a stretch of its own.
fn code_rules(code: &[u8]) -> impl Iterator<Item = &'static Code> {
    code_rules_for_key(code.len(), code_key(code))
}

/// [`code_rules`] of a program whose code has `len` bytes and [`code_key`] `fnv`.
fn code_rules_for_key(len: usize, fnv: u64) -> impl Iterator<Item = &'static Code> {
    code_rules_with(len, fnv, super::host_uses_wave32(), sun_tile_pack())
}

/// [`code_rules_for_key`] on a host of 32-lane waves or not (`wave32`), with the
/// [`SUN_TILE_PACK`] rules or without (`sun_pack`).
fn code_rules_with(len: usize, fnv: u64, wave32: bool, sun_pack: bool) -> impl Iterator<Item = &'static Code> {
    let sun: &'static [Code] = if sun_pack { SUN_TILE_PACK } else { &[] };
    CODE.iter()
        .chain(sun)
        .filter(move |r| r.every_host || wave32)
        .filter(move |r| r.len == len && r.fnv == fnv)
        .filter(|r| switched_on(r.len, r.fnv))
}

/// `deferred_tiled:CS_DepthProcessingHBO` (`#2f03a2df10503cef`, [`DEPTH_HBO`]), by the
/// length and FNV-1a of its code: two edits keep the low nibble of the OR reduction it packs
/// into its tile flags, which its packing lost, leaving black squares in sunlight. `s20` holds
/// the reduction read at 0xbe8: its low nibble is kept in `s9` before the load at 0x1334
/// replaces `s20` (nothing else uses `s9` before the pack). `s8` comes from `s21 & 15` or 2
/// through `readfirstlane`, so the shift and add cannot carry between the fields; neither SCC
/// result is read before the next shift at 0x1390. `s46` feeds `v23..v26` for the
/// `image_store` at 0x13e4. On every host, unless `PALMLINE_SUN_TILE_PACK` is `0`
/// ([`sun_tile_pack`]). From nerofrizzy/Whiskey v0.1.1 (GPL-3.0) by way of skuza-oss/vodka and
/// VGLALALA/vodka-rdna 08c8d04.
const SUN_TILE_PACK: &[Code] = &[
    Code {
        len: 7424,
        fnv: 0x7c6d_ae8c_1b0c_607b,
        from: 0x1330,
        to: 0x1334,
        words: &[0x8709_8F14], // s_and_b32 s9, s20, 15
        every_host: true,
    },
    Code {
        len: 7424,
        fnv: 0x7c6d_ae8c_1b0c_607b,
        from: 0x1354,
        to: 0x1358,
        words: &[0x98AE_0809], // s_lshl4_add_u32 s46, s9, s8
        every_host: true,
    },
];

/// Whether the [`SUN_TILE_PACK`] edits hold: unless `PALMLINE_SUN_TILE_PACK` is `0`, `off` or
/// `false` (read once). Only that program's cache key takes them ([`rules_for`]), so the switch
/// changes its key and no other.
fn sun_tile_pack() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| gi_reflect_fix_asked(std::env::var("PALMLINE_SUN_TILE_PACK").ok().as_deref()))
}

/// `code` (a program's GFX10 code as stored) with what [`CODE`] replaces in that program on
/// this host.
pub(crate) fn replace_code(code: &mut [u8]) {
    let rules: Vec<&Code> = code_rules(code).collect();
    for rule in rules {
        let words = rule.words.iter().copied().chain(std::iter::repeat(S_NOP));
        for (at, word) in (rule.from..rule.to).step_by(4).zip(words) {
            code[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
    }
}

/// The FNV-1a (64-bit) of a program's code as stored: with the code's length, the key of a
/// [`Code`] rule.
pub fn code_key(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The reflections' temporal resolves (CS_TemporalResolve2_Opaque_FrameStatistics
/// 71883e40620a567a and TemporalResolve1_Alpha 34992f2b65a789a5), by the length and FNV-1a of
/// their code: their [`CODE`] rules and [`LDS_BYTES`] entries give their cache of reflection
/// texels the room full-resolution reflections read (global illumination at ultra), and hold
/// only while [`gi_reflect_fix`] is on.
pub(super) const GI_REFLECT: [(usize, u64); 2] = [(8512, 0x425f_4f8e_ab8c_7578), (9728, 0x4a91_3b36_d8c4_f41d)];

/// Whether the reflections' temporal resolves get the cache their reads at full resolution
/// need ([`GI_REFLECT`]): on unless `PALMLINE_GI_REFLECT_FIX` is `0`, `off` or `false` (read
/// once). Each of the two programs' cache keys takes its rules ([`rules_for`]), so the switch
/// changes those two keys and no other. From ka1qux/clancy-larp 1ffaa3c (GPL-3.0-or-later);
/// NitricAcidDev/Omega-VI found the same lines (4e06bc5).
pub fn gi_reflect_fix() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_GI_REFLECT_FIX.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| gi_reflect_fix_asked(std::env::var("PALMLINE_GI_REFLECT_FIX").ok().as_deref()))
}

/// A `PALMLINE_GI_REFLECT_FIX` value: off for `0`, `off` or `false` (any case, the spaces
/// around it left out), on for anything else or none.
pub(super) fn gi_reflect_fix_asked(value: Option<&str>) -> bool {
    !value.is_some_and(|v| ["0", "off", "false"].iter().any(|off| v.trim().eq_ignore_ascii_case(off)))
}

#[cfg(test)]
thread_local! {
    /// A test's choice for [`gi_reflect_fix`], for its thread only.
    pub(super) static TEST_GI_REFLECT_FIX: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether the rules by code of the program of `len` bytes and FNV-1a `fnv` hold: all of them
/// but those [`gi_reflect_fix`] turns off.
pub(super) fn switched_on(len: usize, fnv: u64) -> bool {
    !GI_REFLECT.contains(&(len, fnv)) || gi_reflect_fix()
}

/// Group memory a program's replaced code takes beyond what its header allocates, by the same
/// key as [`CODE`] (length and FNV-1a of the code as stored): (length, FNV-1a, bytes).
pub(super) const LDS_BYTES: &[(usize, u64, u32)] = include!("by_hash/lds_bytes.rs");

/// The group memory [`LDS_BYTES`] gives the program of `len` bytes and FNV-1a `fnv`, if it
/// holds.
pub(super) fn lds_rule(len: usize, fnv: u64) -> Option<u32> {
    LDS_BYTES.iter().find(|e| e.0 == len && e.1 == fnv).map(|e| e.2).filter(|_| switched_on(len, fnv))
}

/// The group memory, in bytes, of the compute program of `code` (its GFX10 code as stored) and
/// header `cs`: [`LDS_BYTES`]' where it names the program, else the header's.
pub(super) fn lds_bytes(code: &[u8], cs: &crate::native::ComputeIo) -> u32 {
    // (the FNV only of a code of a length the table has)
    if !LDS_BYTES.iter().any(|e| e.0 == code.len()) {
        return cs.lds_bytes();
    }
    lds_rule(code.len(), code_key(code)).unwrap_or_else(|| cs.lds_bytes())
}

/// What is overridden for one program. The default overrides nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Rules {
    /// `ds_swizzle_b32` gives 0 for a source lane outside EXEC, as the ISA has it (the
    /// instruction reads `thread_valid[j] ? data[j] : 0`), where every lane of the wave walks
    /// the code and EXEC is each lane's guard. Without the rule a swizzle reads whatever the
    /// source lane's register holds.
    pub swizzle_exec: bool,
    /// Registers whose values coming into a join over one of its edges the console never
    /// reads ([`Unread`]): the lowering takes those edges for dead (`Lower::live_edges`), so a
    /// value without a host form there stops nothing. The entry's comment says why no lane
    /// that comes that way reads them.
    pub unread: &'static [Unread],
}

/// Registers no lane carries to a read over one edge into a join: the join's and the
/// predecessor's block, each by the offset of its first instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Unread {
    pub join: usize,
    pub from: usize,
    pub regs: &'static [Reg],
}

/// (code hash, the saved container and the program's name, what is overridden).
const TABLE: &[(u64, &str, Rules)] = include!("by_hash/rules.rs");

/// The key of the program in `c`: see the module notes. None without a `DXIL` part.
fn key(c: &Container) -> Option<u64> {
    let code = c.part(FourCC::DXIL)?.data;
    let hash = blake3::hash(code);
    let mut first = [0u8; 8];
    first.copy_from_slice(&hash.as_bytes()[..8]);
    Some(u64::from_be_bytes(first))
}

/// The rules of the program in `c`.
pub(super) fn rules(c: &Container) -> Rules {
    let Some(key) = key(c) else {
        return Rules::default();
    };
    let Some(row) = TABLE.iter().find(|row| row.0 == key) else {
        return Rules::default();
    };
    row.2
}

thread_local! {
    /// The rules of the program being emitted on this thread ([`enter`]).
    static CURRENT: std::cell::Cell<Rules> =
        const { std::cell::Cell::new(Rules { swizzle_exec: false, unread: &[] }) };
}

/// Restores the rules that held before [`enter`] when dropped.
pub(super) struct Entered(Rules);

impl Drop for Entered {
    fn drop(&mut self) {
        CURRENT.set(self.0);
    }
}

/// Makes `rules` the current ones on this thread until the result is dropped: the lowering
/// reads them ([`current`]) for every form of the program it tries.
pub(super) fn enter(rules: Rules) -> Entered {
    Entered(CURRENT.replace(rules))
}

/// The rules of the program being emitted on this thread; none outside [`enter`].
pub(super) fn current() -> Rules {
    CURRENT.get()
}

thread_local! {
    /// The hash of the program being emitted on this thread ([`enter_hash`]).
    static HASH: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Restores the hash that held before [`enter_hash`] when dropped.
pub(super) struct EnteredHash(u64);

impl Drop for EnteredHash {
    fn drop(&mut self) {
        HASH.set(self.0);
    }
}

/// Makes `hash` ([`hash`]) the current program's on this thread until the result is dropped.
pub(super) fn enter_hash(hash: u64) -> EnteredHash {
    EnteredHash(HASH.replace(hash))
}

/// The hash of the program being emitted on this thread; 0 outside [`enter_hash`].
pub(super) fn current_hash() -> u64 {
    HASH.get()
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: treat the program being emitted as having [`Rule::NoLdsFence`].
    pub(super) static TEST_NO_LDS_FENCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the program currently being emitted on this thread has [`Rule::NoLdsFence`].
pub(super) fn current_no_lds_fence() -> bool {
    #[cfg(test)]
    if TEST_NO_LDS_FENCE.get() {
        return true;
    }
    rule_of(current_hash()) == Some(Rule::NoLdsFence)
}

/// What is done differently for a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rule {
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: the program as it is, with the per-lane branches around its cross-lane
    /// code taken by the whole console wave (`widen` in the parent module) and the two host
    /// waves exchanging through group memory – before the forms that leave skips out and
    /// before any approximate form. For a program whose wave is its unit of work (a tile, a probe):
    /// each half-wave on its own would compute half-tile results.
    WaveWide,
    /// A console wave64 compute program on a host of 32-lane waves: before any other form
    /// for such a host, the program as the console runs it with every thread carrying two
    /// console lanes (`lane_pairs` in the parent module). A host wave then is a whole console
    /// wave and gives the wave-wide values itself: no group barrier between host waves, and
    /// no group memory but the dword the host waves count themselves with, or in a group of
    /// one console wave the program's own. The entry's comment names the wave-wide
    /// values and why each half-wave's own would be wrong.
    LanePairs,
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: before any approximate form, the program as the console runs it. The
    /// per-lane branches around its wave-wide values are taken by the whole console wave
    /// (`widen` in the parent module, on the program with every skip left in), and the two
    /// host waves exchange those values through group memory. The entry's comment names the
    /// wave-wide values and why each half-wave's own would be wrong.
    ///
    /// Unlike [`Rule::WaveWide`] it is tried after the exact forms, with the resources
    /// (waterfall proofs) tracked on the per-lane form of the program and with the lowering's
    /// rules for console branches (`lower::with_console_branches`: lane loops kept whole in
    /// their regions, values made of scalars read without an exchange).
    ConsoleBranches,
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: the program as it is, with the per-lane branches around its cross-lane
    /// code taken by the whole console wave (`widen` in the parent module) and the two host
    /// waves exchanging through group memory – before the forms that leave skips out and
    /// before any approximate form – and its first-lane reads of values made of scalars alone
    /// given as what each thread's scalars make (`lower::with_made`, `made`), with no
    /// exchange. For a program whose wave is its unit of work: each half-wave on its own would
    /// compute half-wave results.
    ///
    /// Not `emit`'s own wave-wide form, which starts from the program with its skips left
    /// out: there a wave with no lane in EXEC walks into loops the console never enters with
    /// EXEC empty, and a loop left by a VCC test (`s_cbranch_vccz` back while no lane's compare
    /// holds) never ends, since no lane's compare can hold. It runs to the iteration limit
    /// with every group barrier inside it, which is what stood on the card in four runs
    /// (`ptfx_CS_lightAtlas_Sprite`, 0x3898..0x612c, entered with the skip at 0x377c gone).
    WaveWideMade,
    /// A console wave64 compute program on a host of 32-lane waves whose only wave-wide values
    /// are the allocation idiom's (`lower::wave_local` proves it, or the rule does nothing):
    /// before any other form, each host wave as a wave of its own (`lower::with_local_waves`).
    /// Each host wave counts its own lanes and reserves its own slots with its own atomic add:
    /// no group barrier and no group memory but the dword the host waves count themselves with.
    /// For a program whose first form translates, with the two host waves exchanging lane masks
    /// and the reservation's base through group memory, and loses one host wave's slots on a
    /// host: the entry's comment says what was seen.
    LocalWaves,
    /// A compute program whose unsplit wave must not emit [`super::lower::lds_wave_fence_on`]
    /// shared-memory fences before its LDS accesses: an emergency per-hash kill-switch.
    NoLdsFence,
}

const WHOLE: &[(u64, Rule)] = include!("by_hash/whole.rs");

/// Programs first translated as lane pairs on an Intel adapter (`PALMLINE_INTEL_PAIRS`,
/// [`super::intel_pairs`]), by the 16-byte digest of the container's header
/// (`Container::digest`, bytes 4 to 20 of the `DXBC` container), which is what TrustNo1's
/// Darner keys them by: not the BLAKE3 [`hash`] the logs name a program by. Its source (build
/// rel14b) names the program: `tiled_lighting:CS_GenerateMaterialMasks`, logged as
/// `#f0c91b4d2578f5bf`, five group barriers in its plain form; the A770's frame 11.9 ms shorter
/// paired. (Part 2 of the Arc rebuild took these bytes, read from the rel10 build, for the
/// first 8 of the BLAKE3 hash, so the rule matched no program until now.)
const INTEL_PAIRS: &[[u8; 16]] = &[[
    0xe0, 0x06, 0xfc, 0x6e, 0x5e, 0x9c, 0xd5, 0xed, 0x60, 0x11, 0x32, 0xd8, 0x1d, 0x76, 0xbf, 0xc2,
]];

/// Whether the program of container digest `digest` is one of [`INTEL_PAIRS`].
pub(super) fn intel_pairs_of(digest: &[u8; 16]) -> bool {
    #[cfg(test)]
    if TEST_INTEL_PAIRS.get() == Some(*digest) {
        return true;
    }
    INTEL_PAIRS.contains(digest)
}

/// The ten programs `PALMLINE_INTEL_PAIRS=more` adds ([`super::intel_pairs_more`]), by container
/// digest, with what Darner rel14b counted for each (group barriers and instructions, plain ->
/// paired, B580 settings).
const INTEL_PAIRS_MORE: [[u8; 16]; 10] = [
    // `CS_Primary_RegisterAllocationRequests` (`#14264103296aa43a`): 23 -> 0, 722 -> 1 071.
    [0x07, 0x9d, 0xe4, 0xb2, 0x68, 0xf2, 0x89, 0x82, 0xa4, 0xe0, 0x8b, 0xda, 0x70, 0xb7, 0x21, 0x8c],
    // `CS_GenerateRayBinOffsets` (`#2809db6c31de483d`): 33 -> 0, 810 -> 1 370.
    [0x1f, 0x8a, 0xa4, 0xfa, 0x99, 0xb9, 0xf5, 0xa4, 0x6b, 0xcf, 0xa9, 0x2c, 0x05, 0x47, 0x0f, 0x38],
    // `CS_GenerateRayBinOffsets` (`#9d1d228b02e56a96`): 33 -> 0, 826 -> 1 386.
    [0x4e, 0x1c, 0xa4, 0x45, 0x70, 0x18, 0x18, 0x6f, 0xc6, 0xdd, 0xa6, 0x7b, 0x19, 0xf3, 0xf3, 0x18],
    // `CS_DenoiseShadowMaskLDSPacked` (`#0ea6fac38d096770`): 27 -> 0, 1 253 -> 2 270.
    [0x6d, 0x23, 0x36, 0x46, 0x22, 0x41, 0x88, 0x69, 0xda, 0xc8, 0xda, 0xe9, 0x19, 0x20, 0x6f, 0xde],
    // `CS_ShadowUnifiedClearRaster` (`#0c028454b58543f0`): 25 -> 1, 1 788 -> 2 868.
    [0x81, 0x93, 0x5b, 0xbf, 0xe6, 0x53, 0x00, 0xd1, 0x39, 0x5a, 0x73, 0xfc, 0xe0, 0x3d, 0xf9, 0xa4],
    // `CS_TileClassificationNeighborhood3x3` (`#2b17036bf3a1d615`): 14 -> 2, 783 -> 1 345.
    [0x80, 0x49, 0x7c, 0x4d, 0xe7, 0xa2, 0x80, 0x37, 0x9c, 0x0c, 0x67, 0xcc, 0xbf, 0x13, 0x43, 0x35],
    // `CS_ProjDecalClassify` (`#0e90505eff274aa4`): 7 -> 0, 381 -> 525.
    [0xd6, 0x78, 0x29, 0xd2, 0x96, 0xf5, 0xf6, 0x52, 0x84, 0x4a, 0x35, 0xfc, 0xee, 0xce, 0xaf, 0x97],
    // `CS_AutofocusSceneDepthScanInitialReduction` (`#4996d173208d83eb`): 7 -> 0, 339 -> 520.
    [0x33, 0x6b, 0xab, 0xd3, 0x4d, 0x62, 0x32, 0x5b, 0xc6, 0x86, 0x42, 0x31, 0xf6, 0x2b, 0x2b, 0x0d],
    // `CS_GenerateRayBins` (`#dd411d22d78b3625`): 5 -> 0, 676 -> 1 050.
    [0x95, 0x9a, 0xcb, 0x58, 0x85, 0xce, 0xae, 0x0a, 0xb3, 0xa6, 0xec, 0x03, 0x3c, 0xf2, 0x0e, 0x83],
    // `CS_RayBudgeting_Cull_RayBinning` (`#03e3e26783a5799b`): 3 -> 0, 1 558 -> 2 721.
    [0x46, 0x5a, 0x92, 0x75, 0xaf, 0x3b, 0xb2, 0xb2, 0xd1, 0x75, 0x0b, 0xf4, 0x5f, 0x96, 0x21, 0xa6],
];

/// Whether the program of container digest `digest` is one of [`INTEL_PAIRS_MORE`].
pub(super) fn intel_pairs_more_of(digest: &[u8; 16]) -> bool {
    INTEL_PAIRS_MORE.contains(digest)
}

/// `deferred_tiled:CS_DepthProcessingHBO` (`#2f03a2df10503cef`), by container digest
/// (`PALMLINE_HBO_PAIRED`, [`super::hbo_paired`]).
pub(super) const DEPTH_HBO: [u8; 16] =
    [0x6e, 0x87, 0xde, 0x15, 0xf8, 0x3d, 0xa7, 0xf6, 0x92, 0x2a, 0xba, 0xd0, 0xbb, 0x32, 0xf9, 0x8c];

/// `tiled_lighting:CS_ClusterLightsWorldSpace` (`#d3e5b737ea7cc150`), by container digest
/// (`PALMLINE_CLUSTER_LIGHTS`, [`super::cluster_lights_paired`]).
pub(super) const CLUSTER_LIGHTS: [u8; 16] =
    [0xdd, 0x60, 0x7f, 0x04, 0x36, 0xe0, 0xf3, 0x9e, 0x27, 0xc6, 0xad, 0xf6, 0xfe, 0x0c, 0xbf, 0x34];

#[cfg(test)]
thread_local! {
    /// Tests: a digest [`intel_pairs_of`] takes as listed on this thread (a synthetic program's).
    pub(super) static TEST_INTEL_PAIRS: std::cell::Cell<Option<[u8; 16]>> = const { std::cell::Cell::new(None) };
}

/// The programs an Intel adapter fences the LDS accesses of (`PALMLINE_LDS_WAVE_FENCE` unset,
/// [`super::lds_wave_fence_for`]), by their hash ([`hash`]): the shadow-mask tile chain, whose
/// one console wave of a 32x1, 4x8 or 8x4 group hands each tile's atlas slot to its lanes through
/// LDS with no barrier. On a B580 8-pixel shadow blocks were left in the lit picture until the
/// first three were fenced; the others are their builds for the other resolutions and hair
/// passes, of the same LDS size and accesses (not run on a card there yet). From TrustNo1's
/// Darner build rel14b (`INTEL_LDS_WAVE_FENCE`; GPL-3.0).
const LDS_WAVE_FENCE: [u64; 17] = [
    // tested there: CS_GenerateShadowMasks_HairOnly (32x1), 4x8 masks, TraceShadowRays_Checkerboard
    0x0a5e_cfee_6b79_e13b,
    0x5cf0_0dc3_9042_edaf,
    0x559d_9f01_84e1_5fe3,
    // the 32x1 masks' family (128 LDS dwords, two loads and two stores)
    0x12b0_005a_30bc_18a9,
    0x2889_c213_28c6_9e58,
    0x888a_f37a_584a_cf98,
    0xbc76_c37f_9fa3_672b,
    0xeb9a_057a_81d1_8c42,
    // the 4x8 masks' family (128 LDS dwords, one load and one store)
    0x208e_39fa_fbdf_639d,
    0x4760_8b6c_1315_2cd1,
    0xb53d_d5ba_ea7a_c7da,
    0xe6ac_855a_4cdd_b16d,
    // CS_TraceShadowRays_Half, _Full, _Quarter, _Eighth, TraceShadowRays_Fullres
    0x002e_93a6_cc2a_a355,
    0x07c9_3bfb_77fe_cebb,
    0x0e64_f14f_ae06_0d04,
    0x96cc_b14e_f981_fd85,
    0x4e81_6e1e_f600_ddcf,
];

/// Whether the program of hash `h` is one of [`LDS_WAVE_FENCE`].
pub(super) fn lds_wave_fence_of(h: u64) -> bool {
    LDS_WAVE_FENCE.contains(&h)
}

/// Programs whose LDS reads stay inside the group's memory in the lanes outside EXEC
/// (`lower::with_idle_lds_reads`). Each of them runs on a host of 32-lane waves in a form that
/// leaves skips or early-outs out, so that every lane walks to the group barriers its LDS
/// accesses need; the lanes the console keeps out of a region then stand at its `ds_read`s
/// with whatever their address registers last held (the places of each program with its
/// entries).
// The same holds for every program that reads LDS under a guard; the rule is by hash only so
// that the other programs' translations stay as they are.
const IDLE_LDS_READS: &[u64] = include!("by_hash/idle_lds_reads.rs");

pub(super) fn idle_lds_reads_of(h: u64) -> bool {
    IDLE_LDS_READS.contains(&h)
}

/// Programs that are one console wave per group and keep wave-uniform data in VGPRs: the
/// lowering asks [`super::alike`] what every lane of the console wave holds alike and which
/// blocks the wave reaches together, instead of the plainer `lower::lane_uniform` and
/// `lower::all_lane_blocks`. A first-lane read of a value alike in every lane is then the
/// lane's own value (no exchange), and a branch on such values is one the wave takes
/// together (the two host waves can meet behind it).
const ALIKE: &[u64] = include!("by_hash/alike.rs");

/// Programs whose LDS is read and written in one lane-branch region that only lanes of one
/// half of the console wave enter (`lower::lds_meetings` with the lane's number): one host wave
/// holds all of them, and the halves meet before and after the region.
const HALF_WAVE_LDS: &[u64] = include!("by_hash/half_wave_lds.rs");

/// Programs whose lane reads (`v_readlane_b32` at a lane of the other host wave, in a block
/// every lane runs) that stand together in one block share their two group barriers, one LDS
/// dword each (`Lower::lane_reads`).
const BATCHED_LANE_READS: &[u64] = include!("by_hash/batched_lane_reads.rs");

/// Programs that load a 4-dword buffer view from their table only to read its record count
/// (dword 2) as a number, and use the view for nothing else (`Lower::descriptor_data`): the
/// count is the host view's size over the stride of the program's used-resource entry, as for
/// a view an instruction uses.
const COUNTED_VIEWS: &[u64] = include!("by_hash/counted_views.rs");

/// Programs whose immediate sampler is one of two constants by the branch the wave took
/// (`Lower::chosen_samplers`): each constant gets a static sampler of its own, the sample is made
/// with each at the same place and coordinates, and each channel is taken from the sample of the
/// edge the wave came into the join by. The host has no sampler handle that control flow picks
/// (neither a phi nor a select of handles), so the program does not translate otherwise. What
/// the console code does, and the places of each program: with the entries.
const CHOSEN_SAMPLERS: &[u64] = include!("by_hash/chosen_samplers.rs");

/// Programs of several console waves per group, on a host of 32-lane waves, whose LDS needs no
/// barrier beyond the console's own when each host wave runs as a wave of its own (local waves,
/// `lower::with_local_waves`): between two of the console's `s_barrier`s, every LDS dword that
/// one lane writes and another lane reads is touched only by atomics, or by one lane alone. The
/// two host waves of a console wave then keep every order the program relies on without the
/// group barriers a console wave split in two otherwise gets before its LDS accesses
/// (`lower::lds_meetings`), and the wave-wide values are the allocation idiom's, whose
/// reservation may be an atomic add on a counter in LDS (`lower::wave_local`), shared by the
/// whole group as a buffer counter is by every group. These programs' local waves reserve no
/// exchange dwords. (The host waves' own count, `wave_base`, keeps its barrier in the prologue.)
///
/// The number is the LDS the program's own arrays take, in dwords (the console allocates in
/// 512-byte steps): the dword the host waves count themselves with (`wave_base`) goes after it,
/// inside the 32 KiB a host group may have. Every form of the program gets its LDS cut to that
/// number, so the program must not reach past it: say in the entry what bounds its addresses.
const OWN_BARRIERS: &[(u64, u32)] = include!("by_hash/own_barriers.rs");

/// Pixel programs whose unordered views are all rasterizer ordered on the console (its
/// primitive-ordered section, which waits for the earlier overlapping waves before it reads
/// and writes them): every UAV handle of the program is declared rasterizer ordered
/// (`Shader::heap_handle`). What in the console code shows which views the section orders:
/// with the entries.
const ORDERED_VIEWS: &[u64] = include!("by_hash/ordered_views.rs");

/// Compute programs whose LDS atomic adds (`ds_add_u32`, `ds_add_rtn_u32`) are emitted as a
/// compare-exchange loop on the dword (`lower::Lower::lds_exchanged_add`) instead of an
/// `atomicrmw add`: the same value stored, the same old value returned, for a host driver that
/// refuses the pipeline of the program with the atomic add. What the program adds and what
/// the driver refuses: with the entries.
const EXCHANGED_ADDS: &[u64] = include!("by_hash/exchanged_adds.rs");

/// Programs whose scalar buffer reads (`s_buffer_load_dword*`) of a table's SRV at an offset
/// the code computes must stop at the title's view (`Lower::smem`): each such entry is taken
/// as a slot alone (`HostShader::slot_views`), so the host binds a raw view with the title's
/// bounds and D3D12 gives zero past it, as the console's range check does. Elsewhere the
/// entry may be served from the whole-heap view (`BYTES_IN_HEAP`), which keeps the view's
/// start but not its end. What the program reads past its view: with the entries.
const BOUNDED_SCALAR_READS: &[u64] = include!("by_hash/bounded_scalar_reads.rs");

/// Programs whose point samples through an immediate sampler that rounds (truncation bit clear)
/// move their coordinates up by 1/512 of a texel, half the 1/256 grid read back on PC RDNA2 (the
/// console's own is not measured), so the host reads the texel that grid rounds to at an edge
/// (`lower`, `point_rounds`). Each entry's comment says which samples read at texel edges and
/// what reading the texel before them breaks.
const ROUNDED_POINT_SAMPLES: &[u64] = include!("by_hash/rounded_point_samples.rs");

/// Programs whose samples of the console's 2D array dimension read a cube array: the code
/// works out a face (`v_cubeid`) and adds 8 times the slice, and the title binds a cube array
/// view there. Taken as a 2D array such a read gets nothing, and the far street lamps lose
/// their light. Each entry: the program's hash and the byte offset of that sample, which the
/// lowering takes as a cube array (`lower::array_kind`). On unless `PALMLINE_CUBE_ARRAYS` is
/// `0`, `off` or `false` ([`cube_arrays_on`]).
const CUBE_ARRAYS: &[(u64, usize)] = include!("by_hash/cube_arrays.rs");

/// Whether [`CUBE_ARRAYS`] holds (read once). Only those programs' cache keys take it
/// ([`rules_for`]).
fn cube_arrays_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| gi_reflect_fix_asked(std::env::var("PALMLINE_CUBE_ARRAYS").ok().as_deref()))
}

/// Compute programs that scan a group-wide histogram after loops each lane leaves on its own
/// (`lower`): their wave reductions and prefix sums in the blocks behind such a loop go through
/// LDS over the console's wave (`Lower::lds_reduction`), a loop with one exit test takes its
/// iteration limit at that test (`lower::guard_exits`), and their LDS addresses made from the
/// group id stay inside the LDS the console allocates (`lower::group_derived`). What the
/// program sorts and how its waves part: with the entries.
const GROUP_SCANS: &[u64] = include!("by_hash/group_scans.rs");

/// Programs whose texture size queries keep the texture's own heap handle where
/// [`super::amd_texture_sizes`] gives every other program's a handle of its own
/// (`Lower::size_view_handle`). AMD's shader compiler crashes making their pipelines with the
/// handle of their own, which left their dispatches out; with the shared handle their pipelines
/// are made (an RX 7800 XT). The four ray-traced resolves of the characters' heads
/// (ped_standard_head and ped_standard_lod_head), each in two builds.
const SHARED_TEXTURE_SIZES: &[u64] = &[
    0xa126_6cc7_391a_e0d6, // ped_standard_head:CS_RaytracingResolve_b1139868
    0xa732_84b6_0aa3_03ed, // ped_standard_head:CS_RaytracingResolve_ae7b7f3c
    0x203f_78ef_ece5_bbdf, // ped_standard_lod_head:CS_RaytracingResolve_b1139868
    0x4e69_dc87_70bf_27fc, // ped_standard_lod_head:CS_RaytracingResolve_ae7b7f3c
];

/// The lowering details switched on for one program. The default switches nothing on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Lowering {
    /// [`ALIKE`].
    pub alike: bool,
    /// [`HALF_WAVE_LDS`].
    pub halves: bool,
    /// [`BATCHED_LANE_READS`].
    pub batch: bool,
    /// [`COUNTED_VIEWS`].
    pub counted: bool,
    /// [`CHOSEN_SAMPLERS`].
    pub chosen_samplers: bool,
    /// [`OWN_BARRIERS`]: the dwords of LDS the program's own arrays take.
    pub own_barriers: Option<u32>,
    /// [`ORDERED_VIEWS`].
    pub ordered_views: bool,
    /// [`EXCHANGED_ADDS`].
    pub exchanged_adds: bool,
    /// [`BOUNDED_SCALAR_READS`].
    pub bounded_scalar_reads: bool,
    /// [`ROUNDED_POINT_SAMPLES`].
    pub rounded_points: bool,
    /// Table view containing a scalar unsigned UAV: user-data index and table dword.
    pub uint_buffer: Option<(u8, u32)>,
    /// [`GROUP_SCANS`].
    pub group_scans: bool,
    /// [`SHARED_TEXTURE_SIZES`].
    pub shared_texture_sizes: bool,
    /// [`CUBE_ARRAYS`]: the byte offset of the program's cube array sample.
    pub cube_array_sample: Option<usize>,
}

#[cfg(test)]
thread_local! {
    /// What [`lowering_of`] gives every program on this thread instead ([`set_test_lowering`]).
    static TEST_LOWERING: std::cell::Cell<Option<Lowering>> = const { std::cell::Cell::new(None) };
}

/// Makes [`lowering_of`] give `l` for every program on this thread (None: by hash again); returns
/// what held before.
#[cfg(test)]
pub(super) fn set_test_lowering(l: Option<Lowering>) -> Option<Lowering> {
    TEST_LOWERING.replace(l)
}

pub(super) fn lowering_of(h: u64) -> Lowering {
    #[cfg(test)]
    if let Some(l) = TEST_LOWERING.get() {
        return l;
    }
    Lowering {
        alike: ALIKE.contains(&h),
        halves: HALF_WAVE_LDS.contains(&h),
        batch: BATCHED_LANE_READS.contains(&h),
        counted: COUNTED_VIEWS.contains(&h),
        chosen_samplers: CHOSEN_SAMPLERS.contains(&h),
        own_barriers: OWN_BARRIERS.iter().find(|e| e.0 == h).map(|e| e.1),
        ordered_views: ORDERED_VIEWS.contains(&h),
        exchanged_adds: EXCHANGED_ADDS.contains(&h),
        bounded_scalar_reads: BOUNDED_SCALAR_READS.contains(&h),
        rounded_points: ROUNDED_POINT_SAMPLES.contains(&h),
        // The shadow and raster classifiers access packed tile flags through R32_UINT.
        uint_buffer: matches!(h, 0x9991e29feaa26e3e | 0x67353810417f6c19 | 0x4e9b58cc637d9272)
            .then_some((4, 480)),
        group_scans: GROUP_SCANS.contains(&h),
        shared_texture_sizes: SHARED_TEXTURE_SIZES.contains(&h),
        cube_array_sample: CUBE_ARRAYS.iter().find(|e| e.0 == h).filter(|_| cube_arrays_on()).map(|e| e.1),
    }
}

thread_local! {
    /// The lowering details of the program being emitted on this thread ([`enter_lowering`]).
    static LOWERING: std::cell::Cell<Lowering> =
        const { std::cell::Cell::new(Lowering {
            alike: false,
            halves: false,
            batch: false,
            counted: false,
            chosen_samplers: false,
            own_barriers: None,
            ordered_views: false,
            exchanged_adds: false,
            bounded_scalar_reads: false,
            rounded_points: false,
            uint_buffer: None,
            group_scans: false,
            shared_texture_sizes: false,
            cube_array_sample: None,
        }) };
}

/// Restores the details that held before [`enter_lowering`] when dropped.
pub(super) struct EnteredLowering(Lowering);

impl Drop for EnteredLowering {
    fn drop(&mut self) {
        LOWERING.set(self.0);
    }
}

/// Makes `l` the current details on this thread until the result is dropped: the lowering
/// reads them ([`current_lowering`]) for every form of the program it tries.
pub(super) fn enter_lowering(l: Lowering) -> EnteredLowering {
    EnteredLowering(LOWERING.replace(l))
}

/// The lowering details of the program being emitted on this thread; none outside
/// [`enter_lowering`].
pub(super) fn current_lowering() -> Lowering {
    LOWERING.get()
}

/// Programs whose stripped forms (`ir::without_early_outs`, `ir::without_skips`, alone or under
/// the wave-wide branches) keep each `s_cbranch_execz` they leave out as a mark, and keep a wave
/// that has no lane left there from what the console does not run behind it (`ir::gone_on`,
/// `lower::Lower::gone`): at an early-out it ends; behind a skip it loads and stores nothing and
/// leaves every loop at its next test. What in the console code asks for it: with the entries.
///
/// Keyed by hash so that no other program reaches the code: CS_ClusterLightsWorldSpace
/// (d3e5b737ea7cc150), whose APPROXIMATE local-waves form also leaves early-outs out, chose
/// another form with it and stays as it was.
pub(super) const STRIPPED_GONE: &[u64] = include!("by_hash/stripped_gone.rs");

pub(super) fn stripped_gone_of(h: u64) -> bool {
    STRIPPED_GONE.contains(&h)
}

/// The hash `c` is known by, as a number (its 16 hex digits).
pub(super) fn hash(c: &Container) -> u64 {
    let h = blake3::hash(c.raw);
    u64::from_be_bytes(h.as_bytes()[..8].try_into().expect("8 bytes"))
}

pub(super) fn rule_of(h: u64) -> Option<Rule> {
    rule_for_host(h, super::host_nvidia())
}

fn rule_for_host(h: u64, nvidia: bool) -> Option<Rule> {
    // CS_ShadowRenderTiledCascadesAlphaCB chooses a filter for the whole console wave.
    // On NVIDIA keep both halves in that decision when targeting 32-lane waves.
    if h == 0x922e_1d0e_e1e1_9a85 && nvidia {
        return Some(Rule::LanePairs);
    }
    WHOLE.iter().find(|e| e.0 == h).map(|e| e.1)
}

/// [`rules_for`] of a program no table names.
pub const NO_RULES: [u8; 32] = [0; 32];

/// The rules by hash that apply to the program in `container`, as one digest of their values
/// (not of their source text, so that a comment or the order of a table's entries changes
/// nothing): what each lookup above gives for it, the same lookups [`super::translate`]
/// consults, and the [`super::sites`] entry ([`super::sites::feed`]), each in a canonical
/// encoding behind a tag of its own; [`NO_RULES`] when none applies. The shader cache keys
/// each translation on it (`palmline-gpu` `shader_cache`), and the tables' data files
/// (`by_hash/`, `sites/`) are not among the translator's sources ([`crate::sources`]): an
/// entry edited, added or removed changes the key of the programs it applies to and of no
/// other. What an entry's fields mean is this file's and the lowering's code, which are.
pub fn rules_for(container: &[u8]) -> [u8; 32] {
    let Ok(c) = Container::parse(container) else {
        return NO_RULES;
    };
    let program = super::translated_program(&c).ok();
    rules_for_program(&c, hash(&c), program.as_ref())
}

/// [`rules_for`] of a container already parsed (`c`), with its hash (`h`,
/// [`super::container_hash`]) and the program [`super::translate`] builds from it
/// ([`super::translated_of`]; `None` if it has none), so that a caller that has them
/// does not parse and unpack the container again.
pub fn rules_for_program(c: &Container, h: u64, program: Option<&crate::native::NativeProgram>) -> [u8; 32] {
    let mut f = Feed(blake3::Hasher::new());
    let mut any = false;
    // [`CODE`], by the code of the program `translate` builds from
    // (`NativeProgram::patched_code`), on this host
    for rule in program.iter().flat_map(|p| code_rules(&p.code)) {
        let Code { len, fnv, from, to, words, every_host } = rule;
        f.u64(1);
        f.usize(*len);
        f.u64(*fnv);
        f.usize(*from);
        f.usize(*to);
        f.list(words, |f, &w| f.u32(w));
        f.bool(*every_host);
        any = true;
    }
    // [`LDS_BYTES`], by the same code (tag 13)
    if let Some(bytes) = program.and_then(|p| lds_rule(p.code.len(), code_key(&p.code))) {
        f.u64(13);
        f.u32(bytes);
        any = true;
    }
    // [`TABLE`], by the code's key
    let r = rules(c);
    if r != Rules::default() {
        let Rules { swizzle_exec, unread } = r;
        f.u64(2);
        f.bool(swizzle_exec);
        f.list(unread, |f, u| {
            let Unread { join, from, regs } = u;
            f.usize(*join);
            f.usize(*from);
            f.list(regs, |f, &r| f.reg(r));
        });
        any = true;
    }
    // [`WHOLE`]
    if let Some(rule) = rule_of(h) {
        f.u64(3);
        f.u64(match rule {
            Rule::WaveWide => 0,
            Rule::LanePairs => 1,
            Rule::ConsoleBranches => 2,
            Rule::WaveWideMade => 3,
            Rule::LocalWaves => 4,
            Rule::NoLdsFence => 5,
        });
        any = true;
    }
    // the lowering lists
    let l = lowering_of(h);
    if l != Lowering::default() {
        let Lowering {
            alike, halves, batch, counted, chosen_samplers, own_barriers, ordered_views, exchanged_adds,
            bounded_scalar_reads, rounded_points, uint_buffer, group_scans, shared_texture_sizes,
            cube_array_sample,
        } = l;
        f.u64(4);
        for on in [alike, halves, batch, counted, chosen_samplers] {
            f.bool(on);
        }
        match own_barriers {
            None => f.u64(0),
            Some(dwords) => {
                f.u64(1);
                f.u32(dwords);
            }
        }
        f.bool(ordered_views);
        f.bool(exchanged_adds);
        if let Some((user_data, dword)) = uint_buffer {
            f.u64(8);
            f.u64(u64::from(user_data));
            f.u32(dword);
        }
        // Only when on, so that the digest of every program the list does not name stays
        // as it was.
        if bounded_scalar_reads {
            f.u64(9);
        }
        // (likewise only when on; its own marker, so a program on one list never
        // digests as a program on the other)
        if rounded_points {
            f.u64(10);
        }
        // (likewise)
        if group_scans {
            f.u64(11);
        }
        // (likewise)
        if shared_texture_sizes {
            f.u64(12);
        }
        // (likewise; tag 13 is the group memory's, above)
        if let Some(offset) = cube_array_sample {
            f.u64(14);
            f.usize(offset);
        }
        any = true;
    }
    if idle_lds_reads_of(h) {
        f.u64(5);
        any = true;
    }
    if stripped_gone_of(h) {
        f.u64(6);
        any = true;
    }
    // (tag 7)
    any |= super::sites::feed(h, &mut f);
    if any { *f.0.finalize().as_bytes() } else { NO_RULES }
}

/// The encoding [`rules_for`] digests: every number as 8 bytes little-endian, a list with its
/// length first, a choice by a number of its own.
pub(super) struct Feed(blake3::Hasher);

impl Feed {
    pub(super) fn u64(&mut self, v: u64) {
        self.0.update(&v.to_le_bytes());
    }

    pub(super) fn usize(&mut self, v: usize) {
        self.u64(v as u64);
    }

    pub(super) fn u32(&mut self, v: u32) {
        self.u64(u64::from(v));
    }

    pub(super) fn u8(&mut self, v: u8) {
        self.u64(u64::from(v));
    }

    pub(super) fn bool(&mut self, v: bool) {
        self.u64(u64::from(v));
    }

    pub(super) fn reg(&mut self, r: Reg) {
        match r {
            Reg::S(n) => {
                self.u64(0);
                self.u8(n);
            }
            Reg::Scc => self.u64(1),
            Reg::V(n) => {
                self.u64(2);
                self.u8(n);
            }
            Reg::ModeIeee => self.u64(3),
        }
    }

    pub(super) fn list<T>(&mut self, items: &[T], mut each: impl FnMut(&mut Self, &T)) {
        self.usize(items.len());
        for item in items {
            each(self, item);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The six far lamp programs take their cube array sample at its offset, while the switch
    /// is on, and no other program does.
    #[test]
    fn far_lamp_programs_sample_a_cube_array_at_their_offset() {
        assert_eq!(CUBE_ARRAYS.len(), 6);
        for &(h, offset) in CUBE_ARRAYS {
            let on = Lowering { cube_array_sample: cube_arrays_on().then_some(offset), ..Lowering::default() };
            assert_eq!(lowering_of(h), on, "{h:016x}");
        }
        assert_eq!(lowering_of(0).cube_array_sample, None);
    }

    /// The two sun tile edits hold for their program alone, on every host, and only with the
    /// switch on.
    #[test]
    fn the_sun_tile_pack_holds_for_its_program_alone() {
        const LEN: usize = 7424;
        const FNV: u64 = 0x7c6d_ae8c_1b0c_607b;
        for wave32 in [false, true] {
            let edits: Vec<_> = code_rules_with(LEN, FNV, wave32, true).map(|r| (r.from, r.to, r.words.to_vec())).collect();
            assert_eq!(edits, [(0x1330, 0x1334, vec![0x8709_8F14]), (0x1354, 0x1358, vec![0x98AE_0809])]);
            assert_eq!(code_rules_with(LEN, FNV, wave32, false).count(), 0);
            assert_eq!(code_rules_with(LEN + 4, FNV, wave32, true).count(), 0);
            assert_eq!(code_rules_with(LEN, FNV ^ 1, wave32, true).count(), 0);
        }
        // No rule of the table is for that program: the edits are its only ones.
        assert!(!CODE.iter().any(|r| r.len == LEN && r.fnv == FNV));
    }

    /// Each program [`ROUNDED_POINT_SAMPLES`] names gets the move in its lowering details, and
    /// a program it does not name does not.
    #[test]
    fn rounded_point_samples_reach_the_lowering() {
        assert!(!ROUNDED_POINT_SAMPLES.is_empty());
        for &h in ROUNDED_POINT_SAMPLES {
            assert!(lowering_of(h).rounded_points, "{h:016x}");
        }
        assert!(!lowering_of(0).rounded_points);
    }

    /// Each program once per table: of a hash [`TABLE`], [`WHOLE`] or [`OWN_BARRIERS`] names
    /// twice only the first entry would be read, and a list that names one twice holds a copy
    /// meant for another program. ([`CODE`] may hold several stretches of one program's code.)
    /// The tables are grouped by program family, not sorted; lookups and [`rules_for`] do not
    /// depend on the order.
    #[test]
    fn tables_name_each_program_once() {
        let tables: [(&str, Vec<u64>); 17] = [
            ("CUBE_ARRAYS", CUBE_ARRAYS.iter().map(|e| e.0).collect()),
            ("TABLE", TABLE.iter().map(|e| e.0).collect()),
            ("WHOLE", WHOLE.iter().map(|e| e.0).collect()),
            ("OWN_BARRIERS", OWN_BARRIERS.iter().map(|e| e.0).collect()),
            ("IDLE_LDS_READS", IDLE_LDS_READS.to_vec()),
            ("ALIKE", ALIKE.to_vec()),
            ("HALF_WAVE_LDS", HALF_WAVE_LDS.to_vec()),
            ("BATCHED_LANE_READS", BATCHED_LANE_READS.to_vec()),
            ("COUNTED_VIEWS", COUNTED_VIEWS.to_vec()),
            ("CHOSEN_SAMPLERS", CHOSEN_SAMPLERS.to_vec()),
            ("ORDERED_VIEWS", ORDERED_VIEWS.to_vec()),
            ("EXCHANGED_ADDS", EXCHANGED_ADDS.to_vec()),
            ("BOUNDED_SCALAR_READS", BOUNDED_SCALAR_READS.to_vec()),
            ("ROUNDED_POINT_SAMPLES", ROUNDED_POINT_SAMPLES.to_vec()),
            ("STRIPPED_GONE", STRIPPED_GONE.to_vec()),
            ("GROUP_SCANS", GROUP_SCANS.to_vec()),
            ("SHARED_TEXTURE_SIZES", SHARED_TEXTURE_SIZES.to_vec()),
        ];
        for (name, table) in tables {
            let mut seen = std::collections::HashSet::new();
            let twice: Vec<String> = table
                .iter()
                .filter(|&&h| !seen.insert(h))
                .map(|h| format!("{h:016x}"))
                .collect();
            assert!(twice.is_empty(), "{name} names {twice:?} more than once");
        }
    }

    /// The water culling, plane-shot, alpha resolve and RT classification programs read LDS
    /// from lanes outside EXEC (an LDS fault in Aftermath captures): their idle lanes read
    /// dword 0.
    #[test]
    fn faulting_lds_readers_have_idle_lds_reads() {
        for h in [0xcbf9b65f2249ba96, 0xbad01f53f53248e5, 0x34992f2b65a789a5, 0x67353810417f6c19] {
            assert!(idle_lds_reads_of(h), "{h:#018x}");
        }
    }

    /// The decoration blur's two programs, and no other, read their table's SRV with bounds.
    #[test]
    fn bounded_scalar_reads_name_the_decoration_blur_only() {
        for h in [0xfd67_a8f1_ed9d_bd52, 0x99c7_7b68_6a2d_332c] {
            let on = Lowering { bounded_scalar_reads: true, ..Lowering::default() };
            assert_eq!(lowering_of(h), on, "{h:016x}");
        }
        assert!(!lowering_of(0xfd67_a8f1_ed9d_bd53).bounded_scalar_reads);
        assert_eq!(BOUNDED_SCALAR_READS.len(), 2);
    }

    /// The two radix sorts, and no other program, scan through LDS behind their lane loops.
    #[test]
    fn group_scans_name_the_two_sorts_only() {
        for h in [0xa1bf_269d_5b19_f025, 0xb131_7a69_b110_72be] {
            let on = Lowering { group_scans: true, ..Lowering::default() };
            assert_eq!(lowering_of(h), on, "{h:016x}");
        }
        assert!(!lowering_of(0xa1bf_269d_5b19_f024).group_scans);
        assert_eq!(GROUP_SCANS.len(), 2);
    }

    /// The four head resolves keep the texture's handle for their size queries, and only they.
    #[test]
    fn shared_texture_sizes_are_the_head_resolves() {
        assert_eq!(SHARED_TEXTURE_SIZES.len(), 4);
        for &h in SHARED_TEXTURE_SIZES {
            let on = Lowering { shared_texture_sizes: true, ..Lowering::default() };
            assert_eq!(lowering_of(h), on, "{h:016x}");
        }
        assert!(!lowering_of(0x3f1c_61d9_54b4_6f31).shared_texture_sizes);
        assert!(!lowering_of(0).shared_texture_sizes);
    }
}

#[cfg(test)]
mod tiled_shadow_tests {
    use super::{Rule, rule_for_host, stripped_gone_of};

    /// Keep the stripped forms' marks even for programs that try lane pairs first.
    const SHADOWS: [u64; 9] = [
        0xd7db57731ada919b,
        0xb4b0427232707598,
        0xabd7a22106898c66,
        0xf133e35efed2a48a,
        0x20b78ee12ecdb57d,
        0xce79e9eba7ae0348,
        0xfa0bd10a35bfef3c,
        0x922e1d0ee1e19a85,
        0xbe6ce5d849d51127,
    ];

    #[test]
    fn cascades_alpha_pairs_on_nvidia_only() {
        let alpha = 0x922e_1d0e_e1e1_9a85;
        assert_eq!(rule_for_host(alpha, true), Some(Rule::LanePairs));
        assert_eq!(rule_for_host(alpha, false), None);
        for h in SHADOWS.into_iter().filter(|&h| h != alpha) {
            assert_eq!(rule_for_host(h, true), rule_for_host(h, false));
        }
    }

    #[test]
    fn every_shadow_program_is_stripped_gone() {
        for h in SHADOWS {
            assert!(stripped_gone_of(h), "{h:#018x}");
        }
    }
}
