//! Switches of the lowering, set per program (the host's wave width, console branches,
//! local waves, quad masks and others).


use crate::gfx10::{Dpp, Fields, NULL, Operand};
use crate::ir::{Inst, Program, Reg, Value};
use crate::native::HwStage;
use crate::structure::Structured;
use crate::structure::LaneExit;
use std::collections::HashSet;
use super::lane_analysis::all_lane_blocks;

/// The widest wave the host GPU runs (0: not known – no host-specific forms); see
/// [`set_host_max_wave`].
static HOST_MAX_WAVE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static HOST_IS_AMD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tells the translator whether the host GPU is AMD (as `palmline-gpu`'s
/// `Host::is_amd` decides), enabling AMD-only workarounds (such as BVH
/// builder atomic UAV fences) without affecting other GPUs.
pub fn set_host_amd(on: bool) {
    HOST_IS_AMD.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether [`set_host_amd`] said the host GPU is AMD.
pub(in crate::emit) fn host_is_amd() -> bool {
    HOST_IS_AMD.load(std::sync::atomic::Ordering::Relaxed)
}

/// Tells the translator whether the host GPU is Intel (`VendorId == 0x8086`): the host's
/// vendor ([`crate::emit::set_host_vendor`]) becomes Intel's, or an Intel vendor told before
/// is forgotten. The host device tells the vendor itself; this is for tools and tests.
pub fn set_host_intel(on: bool) {
    if on {
        crate::emit::set_host_vendor(crate::emit::INTEL);
    } else if crate::emit::host_vendor() == crate::emit::INTEL {
        crate::emit::set_host_vendor(0);
    }
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: override [`host_is_intel`].
    pub(crate) static TEST_HOST_INTEL: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether the host GPU is Intel's ([`crate::emit::set_host_vendor`]).
pub fn host_is_intel() -> bool {
    #[cfg(test)]
    if let Some(intel) = TEST_HOST_INTEL.get() {
        return intel;
    }
    crate::emit::host_vendor() == crate::emit::INTEL
}

/// The forms of a translation that are for Intel's driver and compiler
/// (`igc-default64.dll`; #2246), one bit each, as this translator's own switches give them:
/// see [`intel_forms`].
pub const INTEL_COMMITTED_GUARD: u8 = 1;

/// See [`table_atomics`].
pub const INTEL_TABLE_ATOMICS: u8 = 2;

/// See [`lds_wave_fence_on`].
pub const INTEL_LDS_WAVE_FENCE: u8 = 4;

/// Whether the LDS wave fence is on for some programs ([`crate::emit::lds_wave_fence_key`]):
/// which programs take it is [`crate::emit::lds_wave_fence_for`]'s.
pub fn lds_wave_fence_on() -> bool {
    intel_forms() & INTEL_LDS_WAVE_FENCE != 0
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: [`intel_forms`] as given, whatever the host and the
    /// environment say.
    pub(crate) static TEST_INTEL_FORMS: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

/// The Intel forms that are on (`INTEL_*` bits), each by this translator's switch for it: the
/// committed hit's getters behind a hit ([`crate::emit::rt_hit_guard`], `PALMLINE_RT_HIT_GUARD`:
/// on for Intel and AMD cards), typed atomics through a table's view
/// ([`crate::emit::typed_table_atomics`], `PALMLINE_TYPED_TABLE_ATOMICS`) and the LDS wave fence
/// ([`crate::emit::lds_wave_fence_key`], `PALMLINE_LDS_WAVE_FENCE`). The lowering asks those
/// switches itself; the shader cache keys them each.
pub fn intel_forms() -> u8 {
    #[cfg(test)]
    if let Some(forms) = TEST_INTEL_FORMS.get() {
        return forms;
    }
    let mut forms = 0;
    if crate::emit::rt_hit_guard() {
        forms |= INTEL_COMMITTED_GUARD;
    }
    if crate::emit::typed_table_atomics() {
        forms |= INTEL_TABLE_ATOMICS;
    }
    if crate::emit::lds_wave_fence_key().is_some() {
        forms |= INTEL_LDS_WAVE_FENCE;
    }
    forms
}

/// Whether an inline ray query reads its committed hit's getters only behind a hit
/// ([`intel_forms`], [`crate::emit::rt_hit_guard`]).
pub(super) fn committed_guard() -> bool {
    intel_forms() & INTEL_COMMITTED_GUARD != 0
}

/// Whether a `buffer_atomic_*` through a table's view of a 32-bit integer format is a typed
/// atomic ([`intel_forms`], [`crate::emit::typed_table_atomics`]).
pub fn table_atomics() -> bool {
    intel_forms() & INTEL_TABLE_ATOMICS != 0
}

/// `PALMLINE_COHERENT_VIEWS` (#1119): `1` on, `0` off; unset, on for an AMD
/// host only (a WGP's two CUs have separate vector caches; NVIDIA's SM does
/// not, and pays for globally coherent UAVs for nothing). The variable is
/// read once; the host is asked at each call (it is told when the device
/// is made).
/// `PALMLINE_GROUP_SYNC=1`: the title's `s_barrier` waits for the whole group only where every
/// thread of it is sure to arrive: in a block every lane runs, in a program no lane can leave at
/// the iteration limit ([`fence_only_barriers`]). Elsewhere it keeps its fences and does not
/// wait. A wait some thread never reaches is undefined on the host and stands until the card is
/// reset on Intel Arc A-series cards; the console's barrier is the wave's, and a wave that ended
/// is not waited for. Off by default: every barrier waits.
pub fn group_sync_reached_only() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| palmline_core::switch::asked("PALMLINE_GROUP_SYNC").unwrap_or(false))
}

/// The blocks whose `s_barrier` a thread of the group may never reach
/// ([`group_sync_reached_only`]): those some lanes do not run, and every one in a program with a
/// loop closed by a plain jump (a lane still in it at the iteration limit leaves the program).
pub(super) fn fence_only_barriers(p: &Program, st: &Structured) -> HashSet<usize> {
    if !group_sync_reached_only() {
        return HashSet::new();
    }
    barriers_a_thread_may_miss(p, st)
}

/// The blocks of [`fence_only_barriers`], whatever `PALMLINE_GROUP_SYNC` says.
pub(crate) fn barriers_a_thread_may_miss(p: &Program, st: &Structured) -> HashSet<usize> {
    let barrier = |b: usize| p.blocks[b].insts.iter().any(|i| i.name() == "s_barrier");
    if !(0..p.blocks.len()).any(barrier) {
        return HashSet::new();
    }
    let order = crate::ir::reverse_postorder(&p.blocks);
    let mut place = vec![usize::MAX; p.blocks.len()];
    for (n, &b) in order.iter().enumerate() {
        place[b] = n;
    }
    let back = |from: usize, to: usize| {
        let at = |b: usize| place.get(b).copied().unwrap_or(usize::MAX);
        at(from) != usize::MAX && at(to) <= at(from)
    };
    let cut_short = st.exits.iter().enumerate().any(|(b, e)| matches!(*e, LaneExit::Jump(t) if back(b, t)));
    let all = all_lane_blocks(st);
    (0..p.blocks.len())
        .filter(|&b| barrier(b))
        .filter(|&b| cut_short || all.as_ref().is_none_or(|all| !all.get(b).copied().unwrap_or(false)))
        .collect()
}

pub fn coherent_views_enabled() -> bool {
    static ASKED: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    let asked = *ASKED.get_or_init(|| palmline_core::switch::asked("PALMLINE_COHERENT_VIEWS"));
    asked.unwrap_or_else(host_is_amd)
}

/// Whether BVH builder (`is_spilled`) atomic instructions emit a UAV device
/// memory fence (`dx.op.barrier(2)`): on by default on AMD GPUs (port of
/// VIctory-Belobug-AMD `72e748ea` / Darner `builder_fences`), off by default
/// on NVIDIA, and overrideable via `PALMLINE_BVH_FENCES=0|1`.
pub fn bvh_fences_enabled() -> bool {
    static ASKED: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    ASKED
        .get_or_init(|| palmline_core::switch::asked("PALMLINE_BVH_FENCES"))
        .unwrap_or_else(|| HOST_IS_AMD.load(std::sync::atomic::Ordering::Relaxed))
}

/// Whether pixel-shader `heap_handle` calls without `NonUniformResourceIndex`
/// scalarize non-constant indices with `dx.op.waveReadLaneFirst.i32` before
/// the view/sampler heap clamp: on by default on Windows AMD GPUs
/// (`HOST_IS_AMD && !on_wine()`), off on NVIDIA and under Wine (vkd3d-proton),
/// and overrideable via `PALMLINE_HEAP_FIRST_LANE=0|1`.
///
/// Table-backed descriptors come from `dx.op.rawBufferLoad.f32` (a VGPR).
/// On Windows `amdxc64.dll` (RDNA 2, RDNA 3, and RDNA 4 — #151, #636),
/// passing a non-scalar VGPR into `createHandleFromHeap(..., nonuniform=false)`
/// in pixel shaders (such as `d36148c34da53e8c` / `35dff73759428365`) can
/// miscompile into an out-of-bounds view-heap address and remove the device
/// (`0x887A0006`). Limited to pixel shaders (ported from iceboerg00/palmline-amd
/// `5d7f95f`) so compute shaders keep per-lane indices intact.
pub fn heap_first_lane_enabled() -> bool {
    // Read once: this runs for every heap handle lowered. The host's vendor
    // stays live, as the device is made after the first translations.
    static ASKED: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    let asked = *ASKED.get_or_init(|| palmline_core::switch::asked("PALMLINE_HEAP_FIRST_LANE"));
    heap_first_lane_default(host_is_amd(), crate::emit::on_wine(), asked)
}

/// [`heap_first_lane_for`] with the AMD Windows defaults this build has (on: an AMD card
/// under Windows takes it unless asked otherwise).
pub(super) fn heap_first_lane_default(is_amd: bool, on_wine: bool, asked: Option<bool>) -> bool {
    heap_first_lane_for(true, is_amd, on_wine, asked)
}

/// Default for [`ps_keep_waterfall_enabled`]; set once when the host device is made (`true`
/// only on Windows AMD cards without native `SV_Barycentrics`, that is RDNA 1 / RX 5000).
static PS_KEEP_WATERFALL_DEFAULT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    /// For tests on this thread: [`ps_keep_waterfall_enabled`] as this, whatever the host and
    /// the variable.
    pub(in crate::emit) static TEST_PS_KEEP_WATERFALL: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// Sets the host's default for [`ps_keep_waterfall_enabled`].
pub fn set_ps_keep_waterfall_default(on: bool) {
    PS_KEEP_WATERFALL_DEFAULT.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether pixel shaders keep the console's own bounded waterfall loops instead of collapsing
/// `offset_at` loops into `createHandleFromHeap(..., nonUniform=true)`
/// (`crate::resource::track`).
///
/// On Windows AMD RDNA 1 (`amdxc64.dll`), `createHandleFromHeap(..., nonUniform=true)` feeding
/// implicit-LOD `dx.op.sample` / `sampleBias` hangs the device (`0x887A0006`, page fault none:
/// a WQM waterfall deadlock in the driver). Keeping the console's bounded loop keeps
/// `nonUniform=false` with per-lane sampling. On by default on Windows AMD without native
/// `SV_Barycentrics` (RDNA 1), off elsewhere; `PALMLINE_PS_KEEP_WATERFALL=0|1` (or
/// `off`/`on`, `false`/`true`) says it for the run.
pub fn ps_keep_waterfall_enabled() -> bool {
    #[cfg(test)]
    if let Some(v) = TEST_PS_KEEP_WATERFALL.get() {
        return v;
    }
    static ASKED: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    let asked = *ASKED
        .get_or_init(|| parse_ps_keep_waterfall(std::env::var("PALMLINE_PS_KEEP_WATERFALL").ok().as_deref()));
    asked.unwrap_or_else(|| PS_KEEP_WATERFALL_DEFAULT.load(std::sync::atomic::Ordering::Relaxed))
}

/// `PALMLINE_PS_KEEP_WATERFALL`'s value as on, off, or none (unset, empty or not understood:
/// the host's default).
fn parse_ps_keep_waterfall(value: Option<&str>) -> Option<bool> {
    match value.map(str::trim) {
        Some(v) if v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true") => Some(true),
        Some(v) if v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

/// [`ps_keep_waterfall_enabled`] for a host default `default` and the variable's value.
#[cfg(test)]
pub(in crate::emit) fn ps_keep_waterfall_for(default: bool, value: Option<&str>) -> bool {
    parse_ps_keep_waterfall(value).unwrap_or(default)
}

static HOST_RDNA2: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tells the translator whether the host GPU looks like AMD RDNA 2 under Windows: an AMD card
/// whose driver reports no byte offset views (`D3D12_OPTIONS22`), which every RDNA 2 card that
/// lost the device did and no RDNA 3 or 4 card does (iceboerg00/larp-amd 39da78c).
pub fn set_host_rdna2(on: bool) {
    HOST_RDNA2.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether [`set_host_rdna2`] said the host GPU looks like AMD RDNA 2.
pub(in crate::emit) fn host_rdna2() -> bool {
    HOST_RDNA2.load(std::sync::atomic::Ordering::Relaxed)
}

/// Programs whose every non-constant heap index is marked non-uniform (`NonUniformResourceIndex`)
/// in `Shader::heap_handle`, by the 16-hex-digit hash the log names them by
/// (iceboerg00/larp-amd 39da78c, GPL-3.0).
///
/// Why: in these compute programs the lowering gives the lanes of one wave different indices
/// (a scalar joined behind a per-lane branch: the slot index in some lanes, 0 in the others)
/// without the mark, so the index may be read from one lane, ours or the driver's. On RDNA 2
/// the wave then samples a slot that holds another kind of view: a page fault outside every
/// resource. 3e28ebd6128bd351 is the first-cutscene and damage-effect crash (larp-amd issue
/// #13, where an RX 6650 XT compiled and ran it marked without the fault; the same program in
/// testers' Radeon GPU Detective captures).
///
/// On by default on [`set_host_rdna2`] AMD hosts with that one program. 3e7c51f5a390d0f0
/// (indirect light) is not in the default: one RX 6800 XT run with it marked is all there is,
/// so testers opt in. `PALMLINE_HEAP_NONUNIFORM`: unset, empty or `default` the host's default;
/// `on`/`1` the default list on any host; `off`/`0`/`none` none; or hashes of 16 hex digits
/// (`0x` allowed) separated by commas, which replace the list (`default` among them adds the
/// default list). A value with none of these keeps the default. Marking every index of
/// non-pixel programs made amdxc64 crash on an RX 7800 XT, so it stays a short list.
pub fn heap_nonuniform_programs() -> Vec<u64> {
    const RDNA2: &[u64] = &[0x3e28_ebd6_128b_d351];
    let host = || {
        if HOST_IS_AMD.load(std::sync::atomic::Ordering::Relaxed)
            && HOST_RDNA2.load(std::sync::atomic::Ordering::Relaxed)
        {
            RDNA2.to_vec()
        } else {
            Vec::new()
        }
    };
    let value = std::env::var("PALMLINE_HEAP_NONUNIFORM").unwrap_or_default();
    parse_heap_nonuniform(&value, host(), RDNA2)
}

/// [`heap_nonuniform_programs`] of the value `value`, with `host` the host's default list and
/// `forced` the list `on` gives.
fn parse_heap_nonuniform(value: &str, host: Vec<u64>, forced: &[u64]) -> Vec<u64> {
    let value = value.trim().to_ascii_lowercase();
    match value.as_str() {
        "" | "default" => host,
        "off" | "0" | "none" | "false" | "no" => Vec::new(),
        "on" | "1" | "true" | "yes" => forced.to_vec(),
        list => {
            let mut programs = Vec::new();
            let mut understood = false;
            for token in list.split(',').map(str::trim) {
                if token == "default" {
                    programs.extend(host.iter().copied());
                    understood = true;
                    continue;
                }
                let digits = token.strip_prefix("0x").unwrap_or(token);
                if digits.len() == 16 {
                    if let Ok(h) = u64::from_str_radix(digits, 16) {
                        programs.push(h);
                        understood = true;
                    }
                }
            }
            if understood { programs } else { host }
        }
    }
}

/// Whether the program being emitted (`by_hash`'s current hash) is one of
/// [`heap_nonuniform_programs`].
pub(in crate::emit) fn heap_nonuniform_here() -> bool {
    let hash = crate::emit::by_hash::current_hash();
    hash != 0 && heap_nonuniform_programs().contains(&hash)
}

#[cfg(test)]
mod heap_nonuniform_tests {
    use super::parse_heap_nonuniform as parse;
    const A: u64 = 0x3e28_ebd6_128b_d351;
    const B: u64 = 0x3e7c_51f5_a390_d0f0;

    #[test]
    fn default_and_off() {
        assert_eq!(parse("", vec![A], &[A]), vec![A]);
        assert_eq!(parse(" Default ", vec![A], &[A]), vec![A]);
        assert_eq!(parse("", vec![], &[A]), Vec::<u64>::new());
        for off in ["off", "0", "NONE", "false", "no"] {
            assert!(parse(off, vec![A], &[A]).is_empty(), "{off}");
        }
        for on in ["on", "1", "TRUE", "yes"] {
            assert_eq!(parse(on, vec![], &[A]), vec![A], "{on}");
        }
    }

    #[test]
    fn lists_and_junk() {
        assert_eq!(parse("3e28ebd6128bd351,3e7c51f5a390d0f0", vec![A], &[A]), vec![A, B]);
        assert_eq!(parse("0x3E7C51F5A390D0F0", vec![A], &[A]), vec![B]);
        assert_eq!(parse("default, 3e7c51f5a390d0f0", vec![A], &[A]), vec![A, B]);
        // nothing understood: the host's default stays
        assert_eq!(parse("compute", vec![A], &[A]), vec![A]);
        assert_eq!(parse("all", vec![A], &[A]), vec![A]);
        assert_eq!(parse("3e28ebd6", vec![A], &[A]), vec![A]);
    }
}

/// [`heap_first_lane_enabled`]'s rule: as `asked` says, else on an AMD host
/// outside Wine when the AMD Windows defaults (`defaults`) are on.
pub(in crate::emit) fn heap_first_lane_for(
    defaults: bool,
    is_amd: bool,
    on_wine: bool,
    asked: Option<bool>,
) -> bool {
    asked.unwrap_or(defaults && is_amd && !on_wine)
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: [`host_uses_wave32`] as if the host's widest wave were 32
    /// lanes (`Some(true)`) or 64 (`Some(false)`), whatever [`set_host_max_wave`] said.
    pub(in crate::emit) static TEST_HOST_WAVE32: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// For tests on this thread: whether user-data rows add the host's zero
    /// ([`user_zero_wanted`]), whatever the host and the stage.
    pub(in crate::emit) static TEST_USER_ZERO: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// For tests on this thread: whether the host is NVIDIA's for [`user_zero_wanted`], whatever
    /// `set_host_vendor` said (the stage still decides, as on a real host).
    pub(in crate::emit) static TEST_HOST_NVIDIA: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether a program of `stage` adds the host's zero to its user-data rows: on NVIDIA
/// (`crate::emit::host_nvidia`), in the stages of a graphics pipeline
/// (`crate::emit::USER_ZERO` says why); compute programs and other card makers read their
/// rows as before.
pub(super) fn user_zero_wanted(stage: HwStage) -> bool {
    #[cfg(test)]
    if let Some(wanted) = TEST_USER_ZERO.get() {
        return wanted;
    }
    #[cfg(test)]
    if let Some(nvidia) = TEST_HOST_NVIDIA.get() {
        return user_zero_for(nvidia, stage);
    }
    user_zero_for(crate::emit::host_nvidia(), stage)
}

/// [`user_zero_wanted`] on a host that is NVIDIA's (`nvidia`) or not.
pub(super) fn user_zero_for(nvidia: bool, stage: HwStage) -> bool {
    nvidia && stage != HwStage::Cs
}

#[cfg(test)]
thread_local! {
    static TEST_HOST_FLOAT_BITS: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// For tests on this thread: [`host_float_bits`] as `bits`, whatever the host and the
/// variable; returns what was set before.
#[cfg(test)]
pub(crate) fn set_test_host_float_bits(bits: Option<u32>) -> Option<u32> {
    TEST_HOST_FLOAT_BITS.replace(bits)
}

/// The bits of `PALMLINE_HOST_FLOAT` (`raw_bits`) that act: all on NVIDIA's host, none on
/// another.
pub(crate) fn resolve_host_float_bits(raw_bits: u32, is_nvidia: bool) -> u32 {
    if is_nvidia { raw_bits & 0b111 } else { 0 }
}

/// Bitmask of enabled host float fast-paths (bit 0: FMax/FMin, bit 1: legacy_mul,
/// bit 2: med3 clamp). Defaults to `7` (`0b111`) on NVIDIA (and `0` on non-NVIDIA
/// via [`resolve_host_float_bits`]); override with `PALMLINE_HOST_FLOAT=0` (off) or `1..7`.
pub fn host_float_bits() -> u32 {
    #[cfg(test)]
    if let Some(bits) = TEST_HOST_FLOAT_BITS.get() {
        return bits & 0b111;
    }
    static ASKED: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    let bits = *ASKED.get_or_init(|| {
        std::env::var("PALMLINE_HOST_FLOAT").ok().and_then(|v| {
            let s = v.trim();
            if s == "0" || s.eq_ignore_ascii_case("off") {
                Some(0)
            } else if s == "1" || s.eq_ignore_ascii_case("on") {
                Some(0b111)
            } else {
                s.parse::<u32>().ok().map(|b| b & 0b111)
            }
        }).unwrap_or(0b111)
    });
    resolve_host_float_bits(bits, crate::emit::host_nvidia())
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: whether barycentrics are emulated ([`barycentrics_emulated`]),
    /// whatever [`set_emulate_barycentrics`] said.
    pub(crate) static TEST_EMULATE_BARYCENTRICS: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}


/// The host GPU's `WaveLaneCountMax`: 32 lets console wave64 compute programs whose cross-lane
/// code stays inside 32-lane halves run in waves of 32 instead of being refused.
pub fn set_host_max_wave(lanes: u32) {
    HOST_MAX_WAVE.store(lanes, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the host runs inline ray queries (DXR tier 1.1); see [`set_host_inline_rt`].
/// True until the host says otherwise, so a translation without a host (`palmline translate`,
/// tests) is as it was.
static HOST_INLINE_RT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

#[cfg(test)]
thread_local! {
    /// For tests on this thread: [`host_inline_rt`] as given, whatever [`set_host_inline_rt`]
    /// said.
    pub(crate) static TEST_HOST_INLINE_RT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether the host GPU runs inline ray queries (DXR tier 1.1), said once the host is made and
/// before any program is translated. Without them no program is translated with host queries
/// (`emit::sites`): a query would not compile there, and the dispatch of one would be dropped,
/// leaving what it writes as garbage. Every program then keeps its walks, and each node test of
/// a walk misses without reading the node ([`host_inline_rt`], `intersect.rs`): nothing builds
/// the console's structures for it to read, so every ray misses, a defined result.
pub fn set_host_inline_rt(on: bool) {
    HOST_INLINE_RT.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// See [`set_host_inline_rt`].
pub fn host_inline_rt() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_HOST_INLINE_RT.get() {
        return on;
    }
    HOST_INLINE_RT.load(std::sync::atomic::Ordering::Relaxed)
}

/// See [`set_host_native16`].
static HOST_NATIVE16: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether shaders may compute 16-bit floats in SM 6.2 `half`: the host device has native 16-bit
/// operations and rounds them as the console does, which its feature bit alone does not say
/// ([`super::fp16_probe`] asks the device). Off until a host is known.
pub fn set_host_native16(on: bool) {
    HOST_NATIVE16.store(on, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
thread_local! {
    static TEST_NATIVE16: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// The answer of [`set_host_native16`].
pub fn host_native16() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_NATIVE16.with(std::cell::Cell::get) {
        return on;
    }
    HOST_NATIVE16.load(std::sync::atomic::Ordering::Relaxed)
}

/// Runs `f` as on a host whose native 16-bit operations may (`on`) or may not be used, with the
/// opt-in pass bit set when on.
#[cfg(test)]
pub(in crate::emit) fn with_host_native16<R>(on: bool, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<bool>);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_NATIVE16.with(|c| c.set(self.0));
        }
    }
    let prev = TEST_NATIVE16.with(|c| c.replace(Some(on)));
    let _guard = Reset(prev);
    let bit = if on { crate::emit::bitcode::opt::NATIVE_F16 } else { 0 };
    crate::emit::with_shader_opt(crate::emit::shader_opt() | bit, f)
}

thread_local! {
    /// See [`take_needs`].
    pub(super) static NEEDS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
    /// See [`with_console_branches`].
    pub(super) static CONSOLE_BRANCHES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// See [`with_local_waves`].
    pub(super) static LOCAL_WAVES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// See [`with_idle_lds_reads`].
    pub(super) static IDLE_LDS_READS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// See [`with_local_waves_any`].
    pub(super) static LOCAL_ANY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// See [`with_made`].
    pub(super) static MADE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with console wave64 programs on 32-lane hosts lowered with their first-lane
/// reads of values made of scalars alone given as what the scalars make ([`crate::emit::made`]):
/// no wave operation and no exchange between the two host waves for those. Exact; asked for
/// per program (`crate::emit::by_hash`), so that every other program's translation stays as it is.
pub(in crate::emit) fn with_made<R>(f: impl FnOnce() -> R) -> R {
    crate::scope::with_cell(&MADE, true, f)
}

/// Whether [`with_made`] holds on this thread.
pub(in crate::emit) fn made_on() -> bool {
    MADE.get()
}

/// Runs `f` with the lowering of a program taken as the console runs it
/// ([`crate::emit::by_hash::Rule::ConsoleBranches`]): a console wave as two host waves that exchange,
/// with the rules that keep the exchanges (two group barriers each) to the values that do
/// depend on the other half. Those rules are only on here, so every other program is lowered
/// as before.
pub(in crate::emit) fn with_console_branches<R>(f: impl FnOnce() -> R) -> R {
    crate::scope::with_cell(&CONSOLE_BRANCHES, true, f)
}

/// As [`with_local_waves`], with every other use of a lane mask as a number
/// and every lane read and write taken per host wave too: the program runs
/// as it would on a console of 32-lane waves, lanes numbered 0..31 or
/// 32..63 by half. Right for code that only relies on what HLSL's wave
/// operations promise; a program that takes one wave to be its whole
/// thread group gets per-half results. The last resort for programs that
/// do not translate otherwise.
pub(in crate::emit) fn with_local_waves_any<R>(f: impl FnOnce() -> R) -> R {
    crate::scope::with_cell(&LOCAL_ANY, true, || with_local_waves(f))
}

/// Runs `f` with (`on`) the LDS reads of lanes outside EXEC kept inside the group's memory:
/// such a lane reads dword 0, where it otherwise reads at whatever its address register
/// holds (the result is dropped either way; `Lower::ds`). For the programs
/// [`crate::emit::by_hash::idle_lds_reads`] names, so that every other program is lowered as
/// before.
pub(in crate::emit) fn with_idle_lds_reads<R>(on: bool, f: impl FnOnce() -> R) -> R {
    crate::scope::with_cell(&IDLE_LDS_READS, on, f)
}

/// Runs `f` with console wave64 programs on 32-lane hosts lowered with each
/// host wave as a wave of its own ("local"): no exchange between the two
/// halves of a console wave, so no barriers and no need for every lane to
/// reach the code. What HLSL's wave operations promise holds for any
/// division of the threads into waves, and the idiom the title's compute
/// programs use them for does not care which wave a thread is in: count or
/// sum over the wave, the first lane reserves that many slots with an atomic
/// add, every lane takes the base (`WaveReadLaneFirst`) plus its prefix.
/// Each lane still gets a slot of its own; only the order differs.
/// Only that idiom's operations are lowered this way: a lane mask read as
/// a number by anything but a bit count, a first-set-bit or `v_mbcnt`, and
/// lane reads and writes outside whole-wave sections, stop the translation.
/// shortcut: where a count or sum goes is not checked. A program that uses
/// a wave-wide result as data for the whole console wave (a tile's maximum,
/// say, with one wave per thread group) gets its half's result. It is used
/// only for programs that do not translate otherwise.
pub(in crate::emit) fn with_local_waves<R>(f: impl FnOnce() -> R) -> R {
    crate::scope::with_cell(&LOCAL_WAVES, true, f)
}

/// The refusal of a descriptor load that no instruction uses.
pub(in crate::emit) const ONLY_DATA: &str = "a descriptor read only as data";

thread_local! {
    /// See [`with_measured_descriptors`].
    pub(super) static MEASURED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with eight-dword descriptor loads no instruction uses taken for 2D images
/// whose size the program reads (Trexies/VIwork c62ce6f6, 5b18c7ed: the title's
/// PS_PuddleDetect programs). Only for programs refused otherwise: a refused load is
/// harmless where nothing needs its dwords, and those programs must keep translating as
/// they did.
pub(in crate::emit) fn with_measured_descriptors<R>(f: impl FnOnce() -> R) -> R {
    crate::scope::with_cell(&MEASURED, true, f)
}

thread_local! {
    /// See [`with_lane_pairs`].
    pub(super) static LANE_PAIRS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// See [`with_quad_mask`].
    pub(super) static QUAD_MASK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with pixel programs lowered as their quad mask variant
/// ([`crate::emit::translate_quad_masked`]): the program begins by killing the pixel
/// whose bit of the [`crate::emit::shader::USER_QUAD_MASK`] dword is clear, reads
/// `SV_Position` for it (declared if the program does not), and is not
/// depth-tested before it runs (a killed pixel must not write depth or
/// stencil). Every other translation is as before.
pub(in crate::emit) fn with_quad_mask<R>(f: impl FnOnce() -> R) -> R {
    crate::scope::with_cell(&QUAD_MASK, true, f)
}

/// Runs `f` with console wave64 compute programs lowered as for a host of 64-lane waves and
/// then rewritten so that every host thread carries console lanes `n` and `n + 32`
/// ([`crate::emit::shader::Shader::pair_lanes`]): a host wave of 32 then is a whole console wave.
/// For the program as the console runs it (every branch on a lane mask taken by the wave,
/// [`crate::structure::structure_wide`]); other programs are refused by the rewrite.
pub(in crate::emit) fn with_lane_pairs<R>(f: impl FnOnce() -> R) -> R {
    crate::scope::with_cell(&LANE_PAIRS, true, f)
}

pub(in crate::emit) fn in_lane_pairs() -> bool {
    LANE_PAIRS.get()
}

/// Whether an instruction of this name samples with implicit derivatives, which the console
/// takes from the lanes of a quad (in a compute program: [`Lower::quad_lanes`]).
pub(super) fn implicit_derivatives(name: &str) -> bool {
    matches!(name, "image_sample" | "image_sample_o" | "image_sample_cl" | "image_sample_b" | "image_sample_b_cl")
}

/// Whether a `ds_swizzle_b32` of this offset reads within each quad: its 2-bit selectors, or
/// and/or/xor masks that keep a lane's quad bits (2..4) and change only the two below.
pub(super) fn quad_swizzle(offset: u32) -> bool {
    offset & 0x8000 != 0 || offset & 0x1C == 0x1C && offset & 0x380 == 0 && offset >> 10 & 0x1F < 4
}

/// The instructions of `p` (a program of `stage`) that read other lanes as the console's
/// lanes, by kind: a pixel program's reads within its quads (`ds_swizzle` and DPP quad
/// permutations: [`Lower::quad_read`]); a compute program's samples with implicit derivatives
/// ([`Lower::quad_lanes`]); its `ds_bpermute_b32` in a wave of 64 (each half on its own).
pub(in crate::emit) fn lane_reads(p: &Program, stage: HwStage, wave64: bool) -> [usize; 3] {
    let mut n = [0; 3];
    for inst in p.blocks.iter().flat_map(|b| &b.insts) {
        let name = inst.name();
        match (stage, &inst.fields) {
            (HwStage::Ps, Fields::Ds { offset0, offset1, .. }) if name == "ds_swizzle_b32" => {
                n[0] += usize::from(quad_swizzle(u32::from(*offset0) | u32::from(*offset1) << 8));
            }
            (HwStage::Ps, Fields::Valu(v)) => {
                n[0] += usize::from(matches!(v.dpp, Some(Dpp::Row { ctrl: 0..=0xFF, .. })));
            }
            (HwStage::Cs, _) if implicit_derivatives(name) => n[1] += 1,
            (HwStage::Cs, _) if wave64 && name == "ds_bpermute_b32" => n[2] += 1,
            _ => {}
        }
    }
    n
}

pub(super) static EMULATE_BARYCENTRICS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Tells the translator that the host has no `SV_Barycentrics` (and so no
/// `attributeAtVertex`), as GTX 10 series cards and RDNA 1 under Windows: a pixel program
/// then reads them from inputs of ours instead ([`EMULATED_BARYCENTRICS`],
/// [`EMULATED_CORNER`]), which the geometry stage `crate::emit::bary_gs::barycentric_gs` writes
/// between the title's vertex shader and it. After GabrieelDuart's fork, commit da2af1f.
pub fn set_emulate_barycentrics(on: bool) {
    EMULATE_BARYCENTRICS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether barycentrics are read from inputs of ours ([`set_emulate_barycentrics`]).
pub fn barycentrics_emulated() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_EMULATE_BARYCENTRICS.get() {
        return on;
    }
    EMULATE_BARYCENTRICS.load(std::sync::atomic::Ordering::Relaxed)
}

/// The input of ours that stands for `SV_Barycentrics` (x, y, z: the weights of the
/// triangle's corners 0, 1, 2) where they are emulated.
pub const EMULATED_BARYCENTRICS: &str = "PALMLINEBARY";

/// Prefix of an input of ours holding another input's value at a triangle's corner 0, 1 or
/// 2 (`PALMLINEV1_` then that input's name, the same index), constant, where
/// `attributeAtVertex` is emulated.
pub const EMULATED_CORNER: &str = "PALMLINEV";

/// Whether the host's own widest waves are 32 lanes: [`host_uses_wave32`] without the forms
/// for 32 lanes that a 64-lane host also tries ([`with_forced_wave32`]) and without lane pairs.
pub(in crate::emit) fn host_max_wave_is_32() -> bool {
    #[cfg(test)]
    if let Some(wave32) = TEST_HOST_WAVE32.get() {
        return wave32;
    }
    HOST_MAX_WAVE.load(std::sync::atomic::Ordering::Relaxed) == 32
}

/// Whether lowering uses the forms for an adapter limited to 32 lanes.
pub fn host_uses_wave32() -> bool {
    // (lane pairs: lowered for waves of 64, which the pairing then makes of the host's)
    if LANE_PAIRS.get() {
        return false;
    }
    #[cfg(test)]
    if let Some(wave32) = TEST_HOST_WAVE32.get() {
        return wave32;
    }
    FORCED_WAVE32.get() || HOST_MAX_WAVE.load(std::sync::atomic::Ordering::Relaxed) == 32
}

thread_local! {
    /// See [`with_forced_wave32`].
    static FORCED_WAVE32: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the host runs waves of 64 lanes as its widest, and so (AMD RDNA) waves of 32
/// too: a program may then also be translated with the forms for 32 lanes
/// ([`with_forced_wave32`]).
pub(in crate::emit) fn host_runs_wave64() -> bool {
    HOST_MAX_WAVE.load(std::sync::atomic::Ordering::Relaxed) == 64
}

/// Runs `f` (one program's translation) with the forms for a host of 32-lane waves, on a
/// host whose widest waves are 64 lanes: for a program that does not translate for 64
/// lanes. What it makes declares its wave size (`WaveSize(32)`, or 64 where it still needs
/// them), which such a host takes either way.
pub(in crate::emit) fn with_forced_wave32<R>(f: impl FnOnce() -> R) -> R {
    crate::scope::with_cell(&FORCED_WAVE32, true, f)
}

pub(in crate::emit) fn reads_mask_as_data(st: &Structured, i: &Inst) -> bool {
    let is_mask = |v: Value| st.masks.contains_key(&v) || st.highs.contains_key(&v);
    let ops: Vec<&Operand> = match &i.fields {
        // A mask operation (its result a mask) is no data use.
        Fields::Sop { .. }
            if i.writes
                .iter()
                .any(|&(r, w)| matches!(r, Reg::S(_)) && is_mask(w)) =>
        {
            return false;
        }
        Fields::Sop { src, .. } => src.iter().collect(),
        Fields::Valu(v)
            if !matches!(i.name(), "v_cndmask_b32") && !i.name().contains("_co_ci_") =>
        {
            v.src.iter().collect()
        }
        _ => return false,
    };
    ops.into_iter().any(|op| match *op {
        Operand::Scalar { code, .. } if code != NULL => i.read(Reg::S(code)).is_some_and(is_mask),
        _ => false,
    })
}

/// A pipeline worker that caught a panic in one program's translation goes on with the next
/// (`palmline-gpu` `pipeline`): no lowering switch the unwound program set may stay on for it.
#[cfg(test)]
mod panic_restore_tests {
    use super::*;

    fn unwinds(f: impl FnOnce()) {
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err());
    }

    #[test]
    pub(super) fn lowering_modes_restore_their_thread_local_flags_after_unwind() {
        unwinds(|| with_made(|| panic!("made")));
        assert!(!MADE.get());

        unwinds(|| with_console_branches(|| panic!("console branches")));
        assert!(!CONSOLE_BRANCHES.get());

        unwinds(|| with_local_waves_any(|| panic!("local waves any")));
        assert!(!LOCAL_ANY.get());
        assert!(!LOCAL_WAVES.get());

        unwinds(|| with_idle_lds_reads(true, || panic!("idle LDS reads")));
        assert!(!IDLE_LDS_READS.get());

        unwinds(|| with_local_waves(|| panic!("local waves")));
        assert!(!LOCAL_WAVES.get());

        unwinds(|| with_measured_descriptors(|| panic!("measured descriptors")));
        assert!(!MEASURED.get());

        unwinds(|| with_quad_mask(|| panic!("quad mask")));
        assert!(!QUAD_MASK.get());

        unwinds(|| with_lane_pairs(|| panic!("lane pairs")));
        assert!(!LANE_PAIRS.get());

        unwinds(|| with_forced_wave32(|| panic!("forced wave32")));
        assert!(!FORCED_WAVE32.get());
    }

    #[test]
    pub(super) fn nested_lowering_modes_restore_the_previous_value_after_unwind() {
        with_made(|| {
            assert!(made_on());
            unwinds(|| with_made(|| panic!("nested made")));
            assert!(made_on());
        });
        assert!(!made_on());
    }

    #[test]
    fn lowering_switches_are_back_off_after_an_unwind() {
        unwinds(|| with_made(|| panic!("made")));
        assert!(!MADE.get());

        unwinds(|| with_console_branches(|| panic!("console branches")));
        assert!(!CONSOLE_BRANCHES.get());

        unwinds(|| with_local_waves_any(|| panic!("local waves any")));
        assert!(!LOCAL_ANY.get());
        assert!(!LOCAL_WAVES.get());

        unwinds(|| with_idle_lds_reads(true, || panic!("idle LDS reads")));
        assert!(!IDLE_LDS_READS.get());

        unwinds(|| with_local_waves(|| panic!("local waves")));
        assert!(!LOCAL_WAVES.get());

        unwinds(|| with_measured_descriptors(|| panic!("measured descriptors")));
        assert!(!MEASURED.get());

        unwinds(|| with_quad_mask(|| panic!("quad mask")));
        assert!(!QUAD_MASK.get());

        unwinds(|| with_lane_pairs(|| panic!("lane pairs")));
        assert!(!LANE_PAIRS.get());

        unwinds(|| with_forced_wave32(|| panic!("forced wave32")));
        assert!(!FORCED_WAVE32.get());
    }

    #[test]
    fn a_nested_switch_leaves_the_outer_one_on_after_an_unwind() {
        with_made(|| {
            assert!(made_on());
            unwinds(|| with_made(|| panic!("nested made")));
            assert!(made_on());
        });
        assert!(!made_on());
    }
}

#[cfg(test)]
mod norm_quotient_tests {
    use crate::emit::lower::norm_quotient_consts;

    /// Exhaustive 0-bit-error check of `norm_quotient_consts` for ALL 131,068 codes
    /// across `w = 2..=16`, under BOTH fused FMA and unfused mul+add, plus SNORM symmetry.
    #[test]
    fn norm_quotient_exact_product_split_is_bit_exact_for_all_widths_2_to_16() {
        let mut checked = 0usize;
        for w in 2..=16u32 {
            let d = (1u64 << w) - 1;
            let (hi_bits, lo_bits) = norm_quotient_consts(w);
            let hi = f32::from_bits(hi_bits);
            let lo = f32::from_bits(lo_bits);
            for a in 0..=d {
                let fa = a as f32;
                let exact = ((a as f64) / (d as f64)) as f32;
                // Fused FMA (`v_fma_f32`)
                let fused = fa.mul_add(hi, fa * lo);
                // Unfused mul+add (`v_mad_f32` / WARP)
                let unfused = (fa * hi) + (fa * lo);
                assert_eq!(
                    fused.to_bits(),
                    exact.to_bits(),
                    "w={w} a={a} fused mismatch: got {:#010x}, want {:#010x}",
                    fused.to_bits(),
                    exact.to_bits()
                );
                assert_eq!(
                    unfused.to_bits(),
                    exact.to_bits(),
                    "w={w} a={a} unfused mismatch: got {:#010x}, want {:#010x}",
                    unfused.to_bits(),
                    exact.to_bits()
                );
                // Negative SNORM symmetry (`-a / d == -(a / d)`)
                if a > 0 {
                    let nfa = -(a as f32);
                    let nexact = -exact;
                    assert_eq!(nfa.mul_add(hi, nfa * lo).to_bits(), nexact.to_bits());
                    assert_eq!(((nfa * hi) + (nfa * lo)).to_bits(), nexact.to_bits());
                }
                checked += 1;
            }
        }
        assert_eq!(checked, 131_068);
    }
}

/// Golden check of the SCC that `s_add_i32` and `s_sub_i32` emit: with
/// constant operands, the cleaned-up module of a program that picks 1 or 0
/// by that SCC and stores it lists exactly as the one that stores the
/// constant signed overflow (not whether the result is nonzero).
#[cfg(test)]
mod scalar_scc_tests {
    use crate::native::{ComputeIo, HwStage, NativeProgram, RootParam, RootType, StageIo};
    use crate::{io, ir, resource, structure};

    const S_ADD_I32: u32 = 0x02;
    const S_SUB_I32: u32 = 0x03;
    /// SOPK opcode.
    const S_ADDK_I32: u32 = 0x0f;
    const S_MOV_B32: u32 = 0xBE80_0300;
    /// The 32-bit literal after the instruction.
    const LITERAL: u32 = 255;
    /// Inline constants 1 and 0.
    const ONE: u32 = 129;
    const ZERO: u32 = 128;

    const fn sop2(opcode: u32, dst: u32, src0: u32, src1: u32) -> u32 {
        0x8000_0000 | opcode << 23 | dst << 16 | src1 << 8 | src0
    }

    /// The listing of the program `make` followed by: s5 = the value it
    /// left (`s_mov_b32`'s or `s_cselect_b32`'s), stored at the address in s[2:3].
    fn listing(make: &[u32]) -> String {
        let mut words = make.to_vec();
        // v_mov_b32 v0, s2; v1, s3; v2, s5
        words.extend([0x7E00_0202, 0x7E02_0203, 0x7E04_0205]);
        // global_store_dword v[0:1], v2, off
        words.extend([0xDC00_8000 | 0x1C << 18, 125 << 16 | 2 << 8]);
        words.push(0xBF81_0000);
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 3,
            layout: vec![RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            }],
            used: Vec::new(),
            io: StageIo::Cs(ComputeIo { rsrc2: 4 << 1, threads: [1, 1, 1] }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
        let stage_io = io::raise(&p, &native).expect("io::raise");
        crate::emit::lower::lower(&crate::emit::lower::Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &stage_io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        })
        .expect("lower");
        crate::emit::shader::LISTING.with(|l| l.take())
    }

    /// `op s4, a, b` (a and b put in s6 and s7 first), then `s_cselect_b32 s5, 1, 0`.
    fn picked(op: u32, a: i32, b: i32) -> String {
        listing(&[
            S_MOV_B32 | 6 << 16 | LITERAL,
            a as u32,
            S_MOV_B32 | 7 << 16 | LITERAL,
            b as u32,
            sop2(op, 4, 6, 7),
            sop2(0x0a, 5, ONE, ZERO),
        ])
    }

    /// `s4 = a`, then `s_addk_i32 s4, k` (k sign-extended from 16 bits),
    /// then `s_cselect_b32 s5, 1, 0`.
    fn picked_addk(a: i32, k: u16) -> String {
        listing(&[
            S_MOV_B32 | 4 << 16 | LITERAL,
            a as u32,
            0xB000_0000 | S_ADDK_I32 << 23 | 4 << 16 | u32::from(k),
            sop2(0x0a, 5, ONE, ZERO),
        ])
    }

    #[test]
    fn emitted_scc_is_the_signed_overflow() {
        let one = listing(&[S_MOV_B32 | 5 << 16 | ONE]);
        let zero = listing(&[S_MOV_B32 | 5 << 16 | ZERO]);
        assert_ne!(one, zero);
        let cases = [
            // s_add_i32, overflowing.
            (S_ADD_I32, i32::MAX, 1, true),
            (S_ADD_I32, i32::MIN, -1, true),
            (S_ADD_I32, i32::MAX, i32::MAX, true),
            (S_ADD_I32, i32::MIN, i32::MIN, true),
            // s_add_i32, not overflowing: nonzero results among them.
            (S_ADD_I32, i32::MAX, 0, false),
            (S_ADD_I32, i32::MIN, i32::MAX, false),
            (S_ADD_I32, i32::MIN, 1, false),
            (S_ADD_I32, 1, 2, false),
            (S_ADD_I32, -1, 1, false),
            // s_sub_i32, overflowing.
            (S_SUB_I32, i32::MIN, 1, true),
            (S_SUB_I32, i32::MAX, -1, true),
            (S_SUB_I32, 0, i32::MIN, true),
            (S_SUB_I32, i32::MAX, i32::MIN, true),
            // s_sub_i32, not overflowing: nonzero results among them.
            (S_SUB_I32, i32::MIN, 0, false),
            (S_SUB_I32, i32::MAX, 1, false),
            (S_SUB_I32, -1, i32::MIN, false),
            (S_SUB_I32, i32::MIN, i32::MIN, false),
            (S_SUB_I32, 5, 3, false),
        ];
        for (op, a, b, overflow) in cases {
            let name = if op == S_ADD_I32 { "s_add_i32" } else { "s_sub_i32" };
            let want = if overflow { &one } else { &zero };
            let got = picked(op, a, b);
            assert!(
                got == *want,
                "{name} {a}, {b}: SCC should be {}\n--- got\n{got}--- want\n{want}",
                u8::from(overflow)
            );
        }
        // s_addk_i32 at both ends of its 16-bit constant: 0x8000 is -32768
        // and 0x7fff is 32767, so a zero-extended 0x8000 would get these wrong.
        let addk = [
            (i32::MAX, 0x7fff, true),
            (i32::MIN, 0x8000, true),
            (i32::MIN + 0x7fff, 0x8000, true),
            (i32::MAX, 0x8000, false),
            (i32::MIN, 0x7fff, false),
            (i32::MAX - 0x7fff, 0x7fff, false),
            (0, 0x8000, false),
        ];
        for (a, k, overflow) in addk {
            let want = if overflow { &one } else { &zero };
            let got = picked_addk(a, k);
            assert!(
                got == *want,
                "s_addk_i32 {a}, {k:#x}: SCC should be {}
--- got
{got}--- want
{want}",
                u8::from(overflow)
            );
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/support/dxc.rs"]
mod test_dxc;

#[cfg(test)]
mod cube_least_level_tests {
    use crate::native::{
        ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
    };
    use crate::{io, ir, resource, structure};

    /// The compute shader samples a cube with zero gradients in v5..v8, then stores
    /// the sampled value. v9..v12 supply the coordinates and optional least level.
    fn sample_dxil(sample: [u32; 2], level_source: u32, wave64: bool) -> Vec<u8> {
        let root = |user_data, slot| RootParam {
            root: RootType::Table,
            table_offset_dwords: 0,
            sgprs: 1,
            base_register: 0,
            user_data,
            slot,
        };
        let range = |kind, table_offset_dwords, dwords, user_data, slot| UsedResource {
            kind,
            root: RootType::Table,
            table_offset_dwords,
            lower_bound: 0,
            stride: 0,
            dwords,
            user_data,
            slot,
        };
        // Keep both least levels in both programs. Only the source of v12 changes.
        let select_level = 0x7E18_0300 | level_source; // v_mov_b32 v12, v13/v14
        let words = [
            0xBE84_0300u32, // s_mov_b32 s4, s0
            0xBE85_0380,    // s_mov_b32 s5, 0
            0xBE86_0301,    // s_mov_b32 s6, s1
            0xBE87_0380,    // s_mov_b32 s7, 0
            0xF40C_0202,
            0xFA00_0000, // s_load_dwordx8 s[8:15], s[4:5], 0
            0xF408_0403,
            0xFA00_0000, // s_load_dwordx4 s[16:19], s[6:7], 0
            0xF408_0502,
            0xFA00_0040, // s_load_dwordx4 s[20:23], s[4:5], 64
            0x7E0A_0280, // v_mov_b32 v5, 0
            0x7E0C_0280, // v_mov_b32 v6, 0
            0x7E0E_0280, // v_mov_b32 v7, 0
            0x7E10_0280, // v_mov_b32 v8, 0
            0x7E12_02FF,
            1.5f32.to_bits(), // v9: coordinates
            0x7E14_02FF,
            1.5f32.to_bits(), // v10: second coordinate
            0x7E16_02FF,
            2.0f32.to_bits(), // v11: face
            0x7E1A_02FF,
            1.0f32.to_bits(), // v13: low least level
            0x7E1C_02FF,
            4.0f32.to_bits(), // v14: high least level
            select_level,
            sample[0],
            sample[1],
            0xE070_0000,
            0x8005_0400, // buffer_store_dword v4, off, s[20:23], 0
            0xBF81_0000, // s_endpgm
        ];
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64,
            vgprs: 16,
            layout: vec![root(0, 0), root(1, 1)],
            used: vec![
                range(ResourceType::Srv, 0, 8, 0, 0),
                range(ResourceType::Sampler, 0, 4, 1, 1),
                range(ResourceType::Uav, 16, 4, 0, 0),
            ],
            io: StageIo::Cs(ComputeIo {
                rsrc2: 2 << 1,
                threads: [1, 1, 1],
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res =
            resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
        let stage_io = io::raise(&p, &native).expect("io::raise");
        #[allow(unused_mut)]
        let mut l = crate::emit::lower::lower(&crate::emit::lower::Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &stage_io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        })
        .expect("lower");
        #[cfg(windows)]
        if let Ok(mut v) = crate::emit::validator::Validator::load(
            crate::emit::validator::Validator::default_path().as_deref(),
        ) {
            v.validate(&mut l.dxil).expect("DXIL validation failed");
        }
        l.dxil
    }

    const SAMPLE_D: u32 = 0xF088_0118;
    const SAMPLE_D_CL: u32 = 0xF08C_0118;
    const A32: u32 = 0x0082_0405;

    #[test]
    fn a_cube_sample_with_gradients_applies_its_least_level() {
        for wave64 in [false, true] {
            let sample = |opcode, source| sample_dxil([opcode, A32], source, wave64);
            assert!(
                sample(SAMPLE_D, 13) == sample(SAMPLE_D, 14),
                "plain sample, wave64={wave64}"
            );
            assert!(
                sample(SAMPLE_D_CL, 13) != sample(SAMPLE_D_CL, 14),
                "ignored clamp, wave64={wave64}"
            );
        }
    }

    #[test]
    #[ignore = "requires dxc on PATH to disassemble emitted DXIL"]
    fn cube_sample_level_uses_the_maximum_of_log_lod_and_the_selected_clamp() {
        fn result_of<'a>(dump: &'a str, call: &str) -> Option<&'a str> {
            dump.lines()
                .filter_map(|line| line.trim().split_once(" = "))
                .find_map(|(result, instruction)| instruction.contains(call).then_some(result))
        }

        for wave64 in [false, true] {
            for (source, clamp) in [(13, "1.000000e+00"), (14, "4.000000e+00")] {
                for opcode in [SAMPLE_D, SAMPLE_D_CL] {
                    let bytes = sample_dxil([opcode, A32], source, wave64);
                    let dump = super::test_dxc::disassemble(&bytes);
                    let log = result_of(&dump, "@dx.op.unary.f32(i32 23,").expect("log2 LOD");
                    let lod = if opcode == SAMPLE_D_CL {
                        let fmax =
                            |x, y| format!("@dx.op.binary.f32(i32 35, float {x}, float {y})");
                        result_of(&dump, &fmax(log, clamp))
                            .or_else(|| result_of(&dump, &fmax(clamp, log)))
                            .expect("FMax of the log2 LOD and selected least level")
                    } else {
                        log
                    };
                    assert!(
                        dump.lines().any(|line| {
                            line.contains("@dx.op.sampleLevel.f32(i32 62,")
                                && line.contains(&format!(", float {lod})"))
                        }),
                        "expected SampleLevel to consume {lod}"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod intel_form_tests {
    use super::{INTEL_COMMITTED_GUARD, TEST_INTEL_FORMS, committed_guard};

    #[test]
    fn the_committed_guard_is_its_bit_of_the_forms() {
        let was = TEST_INTEL_FORMS.replace(Some(0));
        assert!(!committed_guard());
        TEST_INTEL_FORMS.set(Some(INTEL_COMMITTED_GUARD));
        assert!(committed_guard());
        TEST_INTEL_FORMS.set(was);
    }
}
