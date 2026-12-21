//! IR to DXIL, one machine instruction at a time (decision 0003).
//!
//! Every register dword is an `i32` (SCC an `i1`); float operations bitcast
//! their operands. Lane masks exist only as the per-lane booleans of
//! structurisation; branches and guards are built from them. A value the
//! emitter cannot express is `Missing` with a reason, and only fails the
//! program when something with an effect (an export, a branch) needs it.
//!
//! This file holds [`Lower`] and [`lower`]; the parts:
//!
//! - before the lowering starts: [`lane_analysis`], [`waves`], [`io_layout`],
//!   [`switches`]
//! - making and running it: [`setup`], [`inst`] (one instruction), [`flow`],
//!   [`control`], [`writes`], [`operands`], [`inputs`]
//! - by kind of instruction: [`scalar`], [`vector`], [`integer`], [`double`],
//!   [`packed`], [`memory`], [`lds`], [`threads`], [`constants`], [`descriptors`],
//!   [`buffer`], [`image`], [`interp`], [`export`]; and the child modules
//!   [`intersect`], [`rayquery`], [`halves`]

use std::collections::{BTreeMap, HashMap, HashSet};

use super::UserData;
use super::bitcode::{Attr, Bin, Cast, Term, V, pred};
use super::container::SigElement;
use super::shader::{Shader, flags};
use crate::ShaderError;
use crate::gfx10::{Fields, Operand};
use crate::io::{Export, Interp, Io};
use crate::ir::{Inst, Program, Reg, Value};
use crate::native::{NativeProgram, RootType};
use crate::resource::{Address, Resources, Role, Site, Source};
use crate::structure::{Bool, Reordered, Structured};
use crate::emit::bitcode::FxHashMap;
use crate::gfx10::MODE_IEEE;
use crate::gfx10::NULL;
use crate::gfx10::mode_bits;
use crate::io::Input;
use crate::io::Target;
use crate::ir::EXEC;
use crate::native::HwStage;
use crate::native::ResourceType;
use crate::native::StageIo;
use crate::native::UsedResource;
use crate::resource::MEMORY;
use crate::structure::Atom;
use crate::structure::LaneExit;
use lane_analysis::{has_two_shared_returning_lds_atomics, is_lane_branch};
use switches::CONSOLE_BRANCHES;
use switches::LANE_PAIRS;
use switches::LOCAL_WAVES;
use switches::NEEDS;

mod buffer;
mod constants;
mod control;
mod descriptors;
mod double;
mod export;
mod flow;
mod image;
mod inputs;
mod inst;
mod integer;
mod interp;
mod io_layout;
mod lane_analysis;
mod lds;
mod memory;
mod operands;
mod packed;
mod rcp;
mod scalar;
mod setup;
mod switches;
mod threads;
mod vector;
mod waves;
mod writes;

/// The ray-tracing node test (`image_bvh_intersect_ray`), a child module so
/// it shares the emitter's state.
pub(super) mod intersect;
/// Host ray queries in place of structure walks (`emit::sites`), a child module likewise.
mod rayquery;
/// Typed buffer accesses that move 16-bit halves, a child module likewise.
mod halves;
/// `v_perm_b32` and `v_movrels_b32` lowering, a child module likewise.
mod perm;
/// Native 16-bit float (`half`) lowering, a child module likewise.
#[path = "lower/fp16.rs"]
mod fp16;
/// `v_dot4_i32_i8` and `v_dot4c_i32_i8` lowering, a child module likewise.
mod dot;

// What the rest of the crate and of `emit` takes from here.
pub use switches::{
    EMULATED_BARYCENTRICS, EMULATED_CORNER, INTEL_COMMITTED_GUARD, INTEL_LDS_WAVE_FENCE, INTEL_TABLE_ATOMICS,
    barycentrics_emulated, host_is_intel, intel_forms, lds_wave_fence_on, set_emulate_barycentrics, set_host_intel,
    table_atomics,
    bvh_fences_enabled, coherent_views_enabled, heap_first_lane_enabled, heap_nonuniform_programs, host_float_bits,
    host_native16, host_uses_wave32, ps_keep_waterfall_enabled, set_host_amd, set_host_max_wave, set_host_native16,
    set_host_rdna2,
    set_ps_keep_waterfall_default,
    host_inline_rt, set_host_inline_rt,
};
#[cfg(test)]
pub(super) use switches::{TEST_PS_KEEP_WATERFALL, ps_keep_waterfall_for};
#[cfg(test)]
pub(crate) use switches::resolve_host_float_bits;
#[cfg(test)]
pub(crate) use switches::set_test_host_float_bits;
pub(super) use switches::{heap_nonuniform_here, host_is_amd, host_rdna2, host_runs_wave64, in_lane_pairs, with_forced_wave32};
#[cfg(test)]
pub(super) use switches::heap_first_lane_for;
pub(super) use lane_analysis::{
    LANE_MASK, LOOP_LIMIT, MASK_ELSEWHERE, branch_regions, branches_around_of, lane_regions,
    needs_every_lane, scalar_escapes, take_live_quads, take_needs, with_kills_going_on,
};
pub(super) use lane_analysis::{escaping_execz_branches, take_loop_barriers, unsafe_scalar_widening};
#[cfg(test)]
pub(super) use lane_analysis::{after_own_loops, group_derived, guard_exits};
pub(super) use switches::host_max_wave_is_32;
pub(super) use switches::{
    ONLY_DATA, lane_reads, made_on, reads_mask_as_data, with_console_branches, with_idle_lds_reads,
    with_lane_pairs, with_local_waves, with_local_waves_any, with_made, with_measured_descriptors,
    with_quad_mask,
};
pub(super) use waves::wave_local;

// What this file uses of its parts itself.
use lane_analysis::{Gone, LIVE_QUADS, Made, MaskData, Span, all_lane_blocks};
pub(super) use lane_analysis::with_split_joins;
#[cfg(test)]
pub(super) use switches::TEST_HOST_WAVE32;
#[cfg(test)]
pub(super) use switches::TEST_HOST_INLINE_RT;
#[cfg(test)]
pub(crate) use switches::{TEST_EMULATE_BARYCENTRICS, TEST_HOST_INTEL, barriers_a_thread_may_miss};
#[cfg(test)]
pub(crate) use lane_analysis::{TEST_DISABLE_UNIFORM_JOINS, push_need_for_test};
#[cfg(test)]
pub(in crate::emit) use lane_analysis::lane_uniform;
pub(crate) use rcp::f16_bits_rne_model;
#[cfg(test)]
pub(super) use switches::with_host_native16;
#[cfg(test)]
pub(super) use switches::{TEST_HOST_NVIDIA, TEST_USER_ZERO};
#[cfg(test)]
use switches::user_zero_for;
#[cfg(test)]
pub(super) use operands::{Factor, LegacyTest, legacy_test};
use io_layout::half_outputs;
use waves::{LdsFences, LdsLeft, Meetings};

type Why = &'static str;

/// Whether an instruction writes a view or title memory, so that a group barrier also fences
/// UAV memory (`dx.op.barrier` mode 2). FLAT, GLOBAL and SCRATCH share `Fields::Flat`; only
/// GLOBAL accesses reach the title's memory, and LDS-backed flat operations write no view
/// (vanya890, larpcity/larp e60de8a: a global store before a barrier was not fenced).
fn writes_uav(fields: &Fields, name: &str) -> bool {
    let uav = matches!(fields, Fields::Image { .. } | Fields::Buffer { .. })
        || (matches!(fields, Fields::Flat { lds: false, .. }) && name.starts_with("global_"));
    uav && (name.contains("store") || name.contains("atomic"))
}

/// How an interpolation evaluates an input channel.
#[derive(Debug, Clone, Copy)]
enum Eval {
    /// Loaded with this DXIL interpolation mode (1: constant, P0).
    Mode(u8),
    /// From the vertex values of a constant element: P0 when `p0`, plus
    /// i (P1 - P0), plus j (P2 - P0), weights as floats.
    Weights {
        p0: bool,
        i: Option<V>,
        j: Option<V>,
    },
}

#[derive(Debug, Clone, Copy)]
enum Val {
    I32(V),
    Bit(V),
    Missing(Why),
}

pub(crate) struct Lowered {
    pub dxil: Vec<u8>,
    #[cfg(all(test, windows))]
    pub(super) blocks_and_phis: (usize, usize),
    #[cfg(all(test, windows))]
    pub(super) typed_buffer_accesses: Vec<(String, [i64; 2], Option<i64>)>,
    /// For tests: each user-data `cbufferLoadLegacy` of the lowered IR, before clean-up, as
    /// (constant row, the value added to it if any; see `bitcode::Module::cbuffer_rows`).
    #[cfg(test)]
    pub(super) user_rows: Vec<(i64, Option<V>)>,
    /// For tests: count of composite `SLOT_STRIDES` selects/phis emitted.
    #[cfg(test)]
    pub(super) slot_word_composites_emitted: u32,
    /// For tests: count of `SLOT_STRIDES` rawBufferLoad calls emitted.
    #[cfg(test)]
    pub(super) slot_word_loads_emitted: u32,
    /// For tests: barrier modes emitted by `s_barrier` calls before clean-up.
    #[cfg(test)]
    pub(super) barrier_modes: Vec<u32>,
    /// For tests: handles made with the check of `heap_buffer_check`.
    #[cfg(test)]
    pub(super) checked_heap_handles: u32,
    /// Bit n: immediate sampler n is used for comparisons.
    pub cmp_samplers: u64,
    pub root_cbvs: Vec<u8>,
    pub root_srvs: Vec<u8>,
    pub root_uavs: Vec<u8>,
    /// See [`super::HostShader::half_views`].
    pub half_views: Vec<(u8, u32)>,
    /// See [`super::HostShader::half_accesses`].
    pub half_accesses: u32,
    /// See [`super::HostShader::constant_reads`].
    pub constant_reads: Vec<(u8, u32, u32, u32)>,
    /// See [`super::HostShader::slot_views`].
    pub slot_views: Vec<(u8, u32)>,
    /// See [`super::HostShader::lds_meetings`].
    pub lds_meetings: [u32; 2],
    /// The two host waves can disagree on lane order across returning counters.
    pub split_lds_atomics: bool,
    /// Shared-memory fences emitted before LDS accesses of an unsplit compute wave
    /// ([`lds_wave_fence_on`]). For tests: nothing else reads it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub lds_fences: u32,
    /// Total threads in the compute threadgroup (`x * y * z`), or 0 for non-compute stages.
    /// For tests, as `lds_fences`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub cs_group_size: u32,
    pub user_data: Vec<UserData>,
    pub samplers: Vec<[u32; 4]>,
    /// The wave size the shader requires of the host, if any.
    pub wave_size: Option<u32>,
}

pub(crate) struct Parts<'a> {
    pub native: &'a NativeProgram,
    pub p: &'a Program,
    pub st: &'a Structured,
    pub io: &'a Io,
    pub res: &'a Resources,
    pub inputs: Vec<SigElement>,
    pub outputs: Vec<SigElement>,
    pub prims: Vec<SigElement>,
    /// Mesh: what the group id arrives multiplied by.
    pub mesh_stride: u32,
}

enum Stop {
    /// One or more phis whose incoming value has no DXIL form were read: redo with them missing.
    Retry(Vec<(Value, Why)>),
    /// Branches a stripped form left out (by block) with a meeting of the group behind
    /// them: redo with the whole group asked there whether a lane is left ([`Lower::gone`]);
    /// and those behind which lanes may not leave loops on their own ([`Lower::exit`]);
    /// and those of the first where each console wave can answer for itself
    /// ([`Lower::gone`]).
    Ask(Vec<usize>, Vec<usize>, Vec<usize>),
    Fail(ShaderError),
}

/// Pure, deterministic scalar instructions whose outputs are provably wave-uniform whenever
/// every scalar operand they read is wave-uniform (and the site is not a waterfall load).
/// Any scalar instruction not in this explicit allowlist fails closed as non-uniform.
fn is_uniform_scalar_op(inst: &Inst) -> bool {
    match inst.fields {
        Fields::Sop { .. } => matches!(
            inst.name(),
            "s_getpc_b64"
                | "s_mov_b32"
                | "s_movk_i32"
                | "s_cselect_b32"
                | "s_cselect_b64"
                | "s_sext_i32_i8"
                | "s_sext_i32_i16"
                | "s_brev_b32"
                | "s_not_b32"
                | "s_not_b64"
                | "s_add_u32"
                | "s_add_i32"
                | "s_addk_i32"
                | "s_sub_u32"
                | "s_sub_i32"
                | "s_addc_u32"
                | "s_subb_u32"
                | "s_mul_i32"
                | "s_mulk_i32"
                | "s_mul_hi_u32"
                | "s_mul_hi_i32"
                | "s_flbit_i32_b32"
                | "s_flbit_i32"
                | "s_bcnt0_i32_b32"
                | "s_bcnt1_i32_b32"
                | "s_ff1_i32_b32"
                | "s_bcnt0_i32_b64"
                | "s_bcnt1_i32_b64"
                | "s_ff1_i32_b64"
                | "s_bfe_u32"
                | "s_bfe_i32"
                | "s_bfm_b32"
                | "s_bitset0_b32"
                | "s_bitset1_b32"
                | "s_and_b32"
                | "s_or_b32"
                | "s_xor_b32"
                | "s_andn2_b32"
                | "s_orn2_b32"
                | "s_nand_b32"
                | "s_nor_b32"
                | "s_xnor_b32"
                | "s_and_b64"
                | "s_or_b64"
                | "s_xor_b64"
                | "s_andn2_b64"
                | "s_orn2_b64"
                | "s_nand_b64"
                | "s_nor_b64"
                | "s_xnor_b64"
                | "s_lshl_b32"
                | "s_lshr_b32"
                | "s_ashr_i32"
                | "s_lshl_b64"
                | "s_lshr_b64"
                | "s_ashr_i64"
                | "s_lshl1_add_u32"
                | "s_lshl2_add_u32"
                | "s_lshl3_add_u32"
                | "s_lshl4_add_u32"
                | "s_min_u32"
                | "s_max_u32"
                | "s_min_i32"
                | "s_max_i32"
                | "s_abs_i32"
                | "s_bitcmp0_b32"
                | "s_bitcmp1_b32"
                | "s_bitcmp0_b64"
                | "s_bitcmp1_b64"
                | "s_cmp_eq_u64"
                | "s_cmp_lg_u64"
                | "s_cmp_eq_i32"
                | "s_cmp_lg_i32"
                | "s_cmp_gt_i32"
                | "s_cmp_ge_i32"
                | "s_cmp_lt_i32"
                | "s_cmp_le_i32"
                | "s_cmp_eq_u32"
                | "s_cmp_lg_u32"
                | "s_cmp_gt_u32"
                | "s_cmp_ge_u32"
                | "s_cmp_lt_u32"
                | "s_cmp_le_u32"
                | "s_cmpk_eq_i32"
                | "s_cmpk_lg_i32"
                | "s_cmpk_gt_i32"
                | "s_cmpk_ge_i32"
                | "s_cmpk_lt_i32"
                | "s_cmpk_le_i32"
                | "s_cmpk_eq_u32"
                | "s_cmpk_lg_u32"
                | "s_cmpk_gt_u32"
                | "s_cmpk_ge_u32"
                | "s_cmpk_lt_u32"
                | "s_cmpk_le_u32"
        ),
        Fields::Smem { .. } => matches!(
            inst.name(),
            "s_load_dword"
                | "s_load_dwordx2"
                | "s_load_dwordx4"
                | "s_load_dwordx8"
                | "s_load_dwordx16"
                | "s_buffer_load_dword"
                | "s_buffer_load_dwordx2"
                | "s_buffer_load_dwordx4"
                | "s_buffer_load_dwordx8"
                | "s_buffer_load_dwordx16"
        ),
        _ => false,
    }
}

/// Pure, deterministic, lane-independent vector ALU instructions whose full VGPR destination
/// is provably identical across every lane whenever all read operands are wave-uniform (no
/// DPP/SDWA, no carry-out/VCC/M0/EXEC dependency, no partial 16-bit destination preservation,
/// and no cross-lane/interpolation/movrel/memory/LDS op).
fn is_uniform_valu_op(inst: &Inst) -> bool {
    let Fields::Valu(v) = &inst.fields else {
        return false;
    };
    if v.dpp.is_some()
        || v.sdwa.is_some()
        || v.carry.is_some()
        || (v.opsel & 8) != 0
        || !matches!(v.dst, Some(Operand::Vector { .. }))
    {
        return false;
    }
    matches!(
        inst.name(),
        "v_mov_b32"
            | "v_add_f32"
            | "v_sub_f32"
            | "v_subrev_f32"
            | "v_mul_f32"
            | "v_mul_legacy_f32"
            | "v_rcp_f32"
            | "v_rcp_iflag_f32"
            | "v_rsq_f32"
            | "v_sqrt_f32"
            | "v_exp_f32"
            | "v_log_f32"
            | "v_sin_f32"
            | "v_cos_f32"
            | "v_ldexp_f32"
            | "v_max_f32"
            | "v_min_f32"
            | "v_min3_f32"
            | "v_max3_f32"
            | "v_med3_f32"
            | "v_fma_f32"
            | "v_mad_f32"
            | "v_mad_legacy_f32"
            | "v_madmk_f32"
            | "v_madak_f32"
            | "v_fmamk_f32"
            | "v_fmaak_f32"
            | "v_fma_mix_f32"
            | "v_floor_f32"
            | "v_trunc_f32"
            | "v_rndne_f32"
            | "v_ceil_f32"
            | "v_fract_f32"
            | "v_frexp_exp_i32_f32"
            | "v_frexp_mant_f32"
            | "v_cvt_f32_u32"
            | "v_cvt_f32_i32"
            | "v_cvt_u32_f32"
            | "v_cvt_i32_f32"
            | "v_cvt_rpi_i32_f32"
            | "v_cvt_flr_i32_f32"
            | "v_cvt_f32_f16"
            | "v_cvt_f32_ubyte0"
            | "v_cvt_f32_ubyte1"
            | "v_cvt_f32_ubyte2"
            | "v_cvt_f32_ubyte3"
            | "v_cvt_pkrtz_f16_f32"
            | "v_cvt_pknorm_i16_f32"
            | "v_cvt_pknorm_u16_f32"
            | "v_cvt_pk_u16_u32"
            | "v_cvt_pk_i16_i32"
            | "v_pack_b32_f16"
            | "v_add_nc_u32"
            | "v_sub_nc_u32"
            | "v_subrev_nc_u32"
            | "v_add_nc_i32"
            | "v_sub_nc_i32"
            | "v_mul_lo_u32"
            | "v_mul_hi_u32"
            | "v_mul_lo_i32"
            | "v_mul_hi_i32"
            | "v_mul_i32_i24"
            | "v_mul_hi_i32_i24"
            | "v_mul_u32_u24"
            | "v_mul_hi_u32_u24"
            | "v_mad_i32_i24"
            | "v_mad_u32_u24"
            | "v_mad_u32_u16"
            | "v_mad_i32_i16"
            | "v_lshlrev_b32"
            | "v_lshrrev_b32"
            | "v_ashrrev_i32"
            | "v_and_b32"
            | "v_or_b32"
            | "v_xor_b32"
            | "v_xnor_b32"
            | "v_not_b32"
            | "v_bfrev_b32"
            | "v_bfe_u32"
            | "v_bfe_i32"
            | "v_bfi_b32"
            | "v_bfm_b32"
            | "v_alignbit_b32"
            | "v_alignbyte_b32"
            | "v_perm_b32"
            | "v_xad_u32"
            | "v_lshl_add_u32"
            | "v_add_lshl_u32"
            | "v_add3_u32"
            | "v_lshl_or_b32"
            | "v_and_or_b32"
            | "v_or3_b32"
            | "v_xor3_b32"
            | "v_min_u32"
            | "v_max_u32"
            | "v_min_i32"
            | "v_max_i32"
            | "v_min3_u32"
            | "v_max3_u32"
            | "v_med3_u32"
            | "v_min3_i32"
            | "v_max3_i32"
            | "v_med3_i32"
            | "v_ffbh_u32"
            | "v_ffbl_b32"
            | "v_ffbh_i32"
            | "v_bcnt_u32_b32"
            | "v_add_f64"
            | "v_mul_f64"
            | "v_fma_f64"
            | "v_min_f64"
            | "v_max_f64"
            | "v_lshlrev_b64"
            | "v_lshrrev_b64"
            | "v_ashrrev_i64"
            | "v_cvt_f64_i32"
            | "v_cvt_f64_u32"
            | "v_cvt_f64_f32"
            | "v_cvt_i32_f64"
            | "v_cvt_u32_f64"
            | "v_cvt_f32_f64"
    )
}

/// The [`UsedResource`] entry for a leaf descriptor [`Source`] (`Built`, `Loaded`, or `Fetched`).
fn used_kind_of_leaf<'a>(
    x: &'a Parts<'a>,
    scalar: &HashMap<Site, Address>,
    leaf: &Source,
) -> Option<&'a UsedResource> {
    if let Source::Built { address, .. } = leaf {
        let rp = x.native.layout.get(address.param)?;
        return x
            .native
            .used
            .iter()
            .find(|u| u.root == RootType::Descriptor && u.user_data == rp.user_data);
    }
    let (Source::Loaded { load, first } | Source::Fetched { load, first }) = leaf else {
        return None;
    };
    let a = scalar.get(load)?;
    let rp = x.native.layout.get(a.param)?;
    if rp.root != RootType::Table {
        return None;
    }
    let dword = (a.offset / 4) + u32::from(*first);
    x.native
        .used
        .iter()
        .filter(|u| {
            u.root == RootType::Table
                && u.user_data == rp.user_data
                && u.table_offset_dwords <= dword
        })
        .max_by_key(|u| u.table_offset_dwords)
}

/// Whether `x` is being lowered in its plain, one-host-wave-per-console-wave form (no stripped
/// branches, no wave64-on-wave32 emulation, no lane pairs, no local-waves mode, and no
/// console-branch/made rewrite). Shared by [`Fixed::uniform_joins`] and [`Lower::split_join`].
fn plain_wave_form(x: &Parts) -> bool {
    x.st.left.is_empty()
        && !(x.native.wave64 && host_uses_wave32())
        && !LANE_PAIRS.get()
        && !LOCAL_WAVES.get()
        && !made_on()
        && !CONSOLE_BRANCHES.get()
}

/// Control-flow and scalar-uniformity facts proving that an acyclic [`Source::Phi`] inside an
/// outer per-lane region still resolves to a single wave-wide descriptor across every lane
/// reaching its use ([`Lower::joined_alike_at`]).
struct UniformJoins {
    rpo: Vec<usize>,
    idom: Vec<usize>,
    succ: Vec<Vec<usize>>,
    /// SGPR and SCC values computed solely from uniform inputs, constants, allowlisted uniform
    /// scalar operations/loads, and uniform joins.
    wave_uniform: HashSet<Value>,
}

impl UniformJoins {
    fn of<'a>(
        x: &'a Parts<'a>,
        scalar: &HashMap<Site, Address>,
        descriptors: &HashMap<(Site, bool), &'a Source>,
    ) -> Self {
        let (p, st, res) = (x.p, x.st, x.res);
        let n = p.blocks.len();
        let order = crate::ir::reverse_postorder(&p.blocks);
        let mut rpo = vec![usize::MAX; n];
        for (idx, &b) in order.iter().enumerate() {
            rpo[b] = idx;
        }
        let idom = crate::ir::idoms(&p.blocks, &order, &rpo);
        let mut succ = vec![Vec::new(); n];
        for (b, e) in st.exits.iter().enumerate() {
            match *e {
                LaneExit::Jump(t) => succ[b].push(t),
                LaneExit::Branch { taken, not_taken, .. } => {
                    succ[b].push(taken);
                    if not_taken != taken {
                        succ[b].push(not_taken);
                    }
                }
                LaneExit::End | LaneExit::Indirect => {}
            }
        }
        let in_loop: Vec<bool> = (0..n).map(|b| Self::can_reach(b, b, &succ)).collect();
        let is_mask = |v: Value| st.masks.contains_key(&v) || st.highs.contains_key(&v);
        let is_scalar_val = |reg: Reg, v: Value| {
            (matches!(reg, Reg::S(c) if c != EXEC && c != EXEC + 1) || reg == Reg::Scc)
                && !is_mask(v)
                && !st.scc_some.contains_key(&v)
        };
        let mut wave_uniform = HashSet::new();
        for &(reg, v) in &p.inputs {
            if matches!(reg, Reg::S(c) if c != EXEC && c != EXEC + 1 && c != 106 && c != 107 && c != 124)
                && !is_mask(v)
                && !st.scc_some.contains_key(&v)
                && !x
                    .io
                    .inputs
                    .iter()
                    .any(|&(iv, kind)| {
                        iv == v && matches!(kind, Input::MergedWaveInfo | Input::GroupInfo)
                    })
            {
                wave_uniform.insert(v);
            }
        }
        let mut vgpr_uniform = HashSet::new();
        for &(_, v) in &p.inputs {
            if x.io
                .inputs
                .iter()
                .any(|&(iv, kind)| iv == v && matches!(kind, Input::MeshGroup))
            {
                vgpr_uniform.insert(v);
            }
        }
        // Fail closed on any lane-mask read (`EXEC`, `VCC`, `st.masks`, `st.highs`, `st.scc_some`).
        let read_is_uniform = |reg: Reg, rv: Value, wu: &HashSet<Value>| -> bool {
            is_scalar_val(reg, rv) && wu.contains(&rv)
        };
        let scalar_op_is_uniform = |inst: &Inst, op: &Operand, wu: &HashSet<Value>| -> bool {
            match *op {
                Operand::Scalar { code, .. } if code == NULL => true,
                Operand::Scalar { code, dwords } => (0..dwords).all(|k| {
                    inst.read(Reg::S(code + k))
                        .is_some_and(|rv| read_is_uniform(Reg::S(code + k), rv, wu))
                }),
                Operand::Const(253) => inst
                    .read(Reg::Scc)
                    .is_some_and(|rv| read_is_uniform(Reg::Scc, rv, wu)),
                Operand::Const(k) => crate::resource::inline(k).is_some(),
                Operand::Literal(_) => true,
                _ => false,
            }
        };
        let ps_src0_is_uniform = |inst: &Inst,
                                  op: &Operand,
                                  wu: &HashSet<Value>,
                                  vu: &HashSet<Value>|
         -> bool {
            match *op {
                Operand::Vector { reg, dwords } => (0..dwords).all(|k| {
                    inst.read(Reg::V(reg + k))
                        .is_some_and(|rv| vu.contains(&rv))
                }),
                _ => scalar_op_is_uniform(inst, op, wu),
            }
        };
        fn smem_src_ok(x: &Parts, scalar: &HashMap<Site, Address>, src: &Source) -> bool {
            match src {
                Source::Phi { args, .. } | Source::Select { args, .. } => {
                    !args.is_empty() && args.iter().all(|a| smem_src_ok(x, scalar, a))
                }
                Source::Fetched { .. } | Source::Lanes { .. } | Source::LanePhi { .. } => false,
                Source::Loaded { .. } | Source::Built { .. } | Source::Constant(_) => {
                    used_kind_of_leaf(x, scalar, src).is_none_or(|u| u.kind != ResourceType::Uav)
                }
            }
        }
        loop {
            let mut changed = false;
            for &b in &order {
                for phi in &p.blocks[b].phis {
                    if !wave_uniform.contains(&phi.value) && is_scalar_val(phi.reg, phi.value) {
                        let args_ok = p.blocks[b]
                            .preds
                            .iter()
                            .enumerate()
                            .filter(|&(_, &q)| rpo[q] != usize::MAX)
                            .all(|(k, _)| read_is_uniform(phi.reg, phi.args[k], &wave_uniform));
                        if args_ok
                            && Self::hammock_is_uniform(
                                p,
                                st,
                                &rpo,
                                &idom,
                                &succ,
                                &wave_uniform,
                                b,
                                None,
                            )
                        {
                            changed |= wave_uniform.insert(phi.value);
                        }
                    } else if !vgpr_uniform.contains(&phi.value) && matches!(phi.reg, Reg::V(_)) {
                        let args_ok = p.blocks[b]
                            .preds
                            .iter()
                            .enumerate()
                            .filter(|&(_, &q)| rpo[q] != usize::MAX)
                            .all(|(k, _)| vgpr_uniform.contains(&phi.args[k]));
                        if args_ok
                            && Self::hammock_is_uniform(
                                p,
                                st,
                                &rpo,
                                &idom,
                                &succ,
                                &wave_uniform,
                                b,
                                None,
                            )
                        {
                            changed |= vgpr_uniform.insert(phi.value);
                        }
                    }
                }
                for (i, inst) in p.blocks[b].insts.iter().enumerate() {
                    let name = inst.name();
                    if let Fields::Sop { src, .. } = &inst.fields
                        && name == "s_mov_b64"
                        && inst.writes.len() == 2
                    {
                        if let Some(&Operand::Scalar { code, .. }) = src.first()
                            && code != NULL
                        {
                            if code != EXEC && code != EXEC + 1 {
                                for (h, &(wreg, wv)) in inst.writes.iter().enumerate() {
                                    let src_reg = Reg::S(code + h as u8);
                                    if is_scalar_val(wreg, wv)
                                        && inst
                                            .read(src_reg)
                                            .is_some_and(|rv| read_is_uniform(src_reg, rv, &wave_uniform))
                                    {
                                        changed |= wave_uniform.insert(wv);
                                    }
                                }
                            }
                        } else if src
                            .first()
                            .is_some_and(|op| scalar_op_is_uniform(inst, op, &wave_uniform))
                            && inst
                                .reads
                                .iter()
                                .all(|&(reg, rv)| read_is_uniform(reg, rv, &wave_uniform))
                        {
                            for &(wreg, wv) in &inst.writes {
                                if is_scalar_val(wreg, wv) {
                                    changed |= wave_uniform.insert(wv);
                                }
                            }
                        }
                        continue;
                    }
                    let smem_ok = |cache: &crate::gfx10::Cache| -> bool {
                        if cache.glc {
                            return false;
                        }
                        if name.starts_with("s_buffer_load_") {
                            let Some(&src) = descriptors.get(&((b, i), false)) else {
                                return false;
                            };
                            return smem_src_ok(x, scalar, src);
                        }
                        let Some(a) = scalar.get(&(b, i)) else {
                            return false;
                        };
                        if a.param == MEMORY {
                            return false;
                        }
                        if let Some(rp) = x.native.layout.get(a.param)
                            && rp.root == RootType::Descriptor
                            && x.native.used.iter().any(|u| {
                                u.root == RootType::Descriptor
                                    && u.user_data == rp.user_data
                                    && u.kind == ResourceType::Uav
                            })
                        {
                            return false;
                        }
                        true
                    };
                    let sop_or_smem = is_uniform_scalar_op(inst)
                        && !res.waterfall.loads.contains(&(b, i))
                        && !inst
                            .writes
                            .iter()
                            .any(|&(r, _)| matches!(r, Reg::S(c) if c == EXEC || c == EXEC + 1))
                        && match &inst.fields {
                            Fields::Sop { src, .. } => src
                                .iter()
                                .all(|op| scalar_op_is_uniform(inst, op, &wave_uniform)),
                            Fields::Smem { cache, .. } => smem_ok(cache),
                            _ => false,
                        }
                        && inst
                            .reads
                            .iter()
                            .all(|&(reg, rv)| read_is_uniform(reg, rv, &wave_uniform));
                    let lane_to_scalar = match &inst.fields {
                        Fields::Valu(v)
                            if v.dpp.is_none()
                                && v.sdwa.is_none()
                                && name == "v_readfirstlane_b32" =>
                        {
                            !inst
                                .writes
                                .first()
                                .is_some_and(|w| res.waterfall.reads.contains(&w.1))
                                && ((x.native.stage != HwStage::Ps && !in_loop[b])
                                    || v.src.first().is_some_and(|op| {
                                        ps_src0_is_uniform(inst, op, &wave_uniform, &vgpr_uniform)
                                    }))
                        }
                        Fields::Valu(v)
                            if v.dpp.is_none()
                                && v.sdwa.is_none()
                                && name == "v_readlane_b32" =>
                        {
                            !inst
                                .writes
                                .first()
                                .is_some_and(|w| res.waterfall.reads.contains(&w.1))
                                && v.src.get(1).is_some_and(|op| {
                                    scalar_op_is_uniform(inst, op, &wave_uniform)
                                })
                                && ((x.native.stage != HwStage::Ps && !in_loop[b])
                                    || v.src.first().is_some_and(|op| {
                                        ps_src0_is_uniform(inst, op, &wave_uniform, &vgpr_uniform)
                                    }))
                        }
                        _ => false,
                    };
                    if sop_or_smem || lane_to_scalar {
                        for &(wreg, wv) in &inst.writes {
                            if is_scalar_val(wreg, wv) {
                                changed |= wave_uniform.insert(wv);
                            }
                        }
                    } else if let Fields::Valu(v) = &inst.fields
                        && st.guards[b][i].is_none()
                        && is_uniform_valu_op(inst)
                        && !inst.writes.is_empty()
                        && inst.writes.iter().all(|&(wreg, _)| matches!(wreg, Reg::V(_)))
                        && v.src.iter().all(|op| {
                            ps_src0_is_uniform(inst, op, &wave_uniform, &vgpr_uniform)
                        })
                        && inst.reads.iter().all(|&(reg, rv)| match reg {
                            Reg::V(r) => {
                                let is_dst_only = matches!(
                                    v.dst,
                                    Some(Operand::Vector { reg: d, dwords })
                                        if r >= d && r - d < dwords
                                ) && !v.src.iter().any(|op| {
                                    matches!(
                                        *op,
                                        Operand::Vector { reg: s, dwords }
                                            if r >= s && r - s < dwords
                                    )
                                });
                                is_dst_only || vgpr_uniform.contains(&rv)
                            }
                            Reg::S(c) if c == EXEC || c == EXEC + 1 => true,
                            Reg::S(106 | 107 | 124) => false,
                            _ => read_is_uniform(reg, rv, &wave_uniform),
                        })
                    {
                        for &(_, wv) in &inst.writes {
                            changed |= vgpr_uniform.insert(wv);
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        UniformJoins {
            rpo,
            idom,
            succ,
            wave_uniform,
        }
    }

    fn can_reach(from: usize, target: usize, succ: &[Vec<usize>]) -> bool {
        let mut seen = vec![false; succ.len()];
        let mut stack: Vec<usize> = succ[from].clone();
        while let Some(b) = stack.pop() {
            if b == target {
                return true;
            }
            if !std::mem::replace(&mut seen[b], true) {
                stack.extend_from_slice(&succ[b]);
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn hammock_is_uniform(
        p: &Program,
        st: &Structured,
        rpo: &[usize],
        idom: &[usize],
        succ: &[Vec<usize>],
        wave_uniform: &HashSet<Value>,
        join: usize,
        use_block: Option<usize>,
    ) -> bool {
        let mut preds = Vec::new();
        for &q in &p.blocks[join].preds {
            if rpo[q] != usize::MAX {
                if rpo[q] >= rpo[join] {
                    return false;
                }
                preds.push(q);
            }
        }
        if preds.len() <= 1 {
            return true;
        }
        if preds.len() > 64 {
            return false;
        }
        let dom = idom[join];
        if dom == join || dom == usize::MAX {
            return false;
        }
        let mut masks: HashMap<usize, u64> = HashMap::new();
        let mut stack = Vec::new();
        for (k, &q) in preds.iter().enumerate() {
            let bit = 1u64 << k;
            if masks.get(&q).copied().unwrap_or(0) & bit == 0 {
                *masks.entry(q).or_insert(0) |= bit;
                stack.push(q);
            }
            while let Some(b) = stack.pop() {
                if b == dom {
                    continue;
                }
                if b == join {
                    return false;
                }
                for &pred in &p.blocks[b].preds {
                    if rpo[pred] == usize::MAX {
                        continue;
                    }
                    let entry = masks.entry(pred).or_insert(0);
                    if *entry & bit == 0 {
                        *entry |= bit;
                        stack.push(pred);
                    }
                }
            }
        }
        // Strict acyclicity: reject any cycle inside the hammock (including self-loops,
        // back-edges to `dom`, and internal cycles not passing through `dom` or `join`)
        // via 3-color DFS (1 = visiting/on-stack, 2 = done) over nodes in `masks`.
        let mut color: HashMap<usize, u8> = HashMap::with_capacity(masks.len());
        let mut dfs: Vec<(usize, usize)> = Vec::new();
        for &start in masks.keys() {
            if color.contains_key(&start) {
                continue;
            }
            color.insert(start, 1);
            dfs.push((start, 0));
            while let Some((u, idx)) = dfs.last_mut() {
                let u_node = *u;
                if *idx < succ[u_node].len() {
                    let s = succ[u_node][*idx];
                    *idx += 1;
                    if !masks.contains_key(&s) {
                        continue;
                    }
                    match color.get(&s).copied() {
                        Some(1) => return false,
                        Some(2) => {}
                        _ => {
                            color.insert(s, 1);
                            dfs.push((s, 0));
                        }
                    }
                } else {
                    color.insert(u_node, 2);
                    dfs.pop();
                }
            }
        }
        // Reject side-exit cycles leaving the hammock (`dom ->* b -> s ->* dom`, `s ∉ masks`,
        // `s != join`): lanes taking the side exit can re-enter `dom` and diverge.
        for &b in masks.keys() {
            for &s in &succ[b] {
                if !masks.contains_key(&s)
                    && s != join
                    && (s == dom || Self::can_reach(s, dom, succ))
                {
                    return false;
                }
            }
        }
        if Self::can_reach(join, dom, succ) {
            let Some(u) = use_block else {
                return false;
            };
            if u != join {
                if rpo[u] == usize::MAX || rpo[join] >= rpo[u] {
                    return false;
                }
                let mut between = HashSet::from([u]);
                let mut back = vec![u];
                while let Some(b) = back.pop() {
                    if b == join {
                        continue;
                    }
                    for &pred in &p.blocks[b].preds {
                        if rpo[pred] == usize::MAX {
                            continue;
                        }
                        if rpo[pred] >= rpo[b] {
                            return false;
                        }
                        if between.insert(pred) {
                            back.push(pred);
                        }
                    }
                }
                for &b in &between {
                    if b == u {
                        continue;
                    }
                    for &s in &succ[b] {
                        if !between.contains(&s) && (s == dom || Self::can_reach(s, dom, succ)) {
                            return false;
                        }
                    }
                }
            }
        }
        for (&b, &mask) in &masks {
            if mask.count_ones() <= 1 {
                continue;
            }
            match st.exits[b] {
                LaneExit::Branch { when, .. } => {
                    let uniform_branch = st.wide.contains(&b)
                        || st.bools.support(when).into_iter().all(|a| {
                            matches!(a, Atom::Uniform(v) if wave_uniform.contains(&v))
                        });
                    if !uniform_branch {
                        return false;
                    }
                }
                LaneExit::Jump(_) => {}
                LaneExit::End | LaneExit::Indirect => return false,
            }
        }
        true
    }

    fn is_uniform_join(&self, p: &Program, st: &Structured, join: usize, use_block: usize) -> bool {
        Self::hammock_is_uniform(
            p,
            st,
            &self.rpo,
            &self.idom,
            &self.succ,
            &self.wave_uniform,
            join,
            Some(use_block),
        )
    }
}

/// A packed pixel input register has one interpolation mode in DXIL, but each
/// input of the console's signature in it keeps its own: an unused float input
/// sharing a register with live ones whose mode differs gives the register two,
/// and the pixel stage's signature then does not match the stage before it at
/// pipeline creation. Once lowering has recorded every read, an unused float
/// input takes the mode of the live inputs of its register, where they are all
/// floats of one defined mode; a register with live inputs of more than one
/// mode, an integer or system-value input, or an input without a register keeps
/// what it has. No read changes: the unused input is never evaluated.
pub(super) fn match_unused_interpolation(inputs: &mut [SigElement]) {
    for i in 0..inputs.len() {
        let e = &inputs[i];
        if e.usage != 0 || e.kind != 0 || e.comp != 9 || e.row.is_none() || e.interp == 0 {
            continue;
        }
        let mut live = inputs.iter().filter(|v| v.row == e.row && v.usage != 0);
        let Some(first) = live.next() else { continue };
        let mode = first.interp;
        if first.kind == 0 && first.comp == 9 && mode != 0 && live.all(|v| v.kind == 0 && v.comp == 9 && v.interp == mode) {
            inputs[i].interp = mode;
        }
    }
}

pub(crate) fn lower(parts: &Parts) -> Result<Lowered, ShaderError> {
    let _zone = palmline_tracy::zone!("shader: lower");
    // (the loop budget held back for this program's lowering alone, once it is: below)
    let _budget = super::loop_budget::lowering();
    let fixed = Fixed::new(parts);
    let exact = lower_with_ieee(parts, &fixed, &fixed.ieee);
    if parts.native.stage != HwStage::Cs
        && fixed.ieee.runtime_med3
        && matches!(&exact, Err(ShaderError::Unsupported { .. }))
    {
        // Graphics stages cannot widen branches to a console wave. Also, a runtime MODE
        // update inside a whole-wave section can prevent its usual reduction from lowering.
        // Keep the previous MED3 in those shaders. Exact s_getreg reads still need a value.
        let ieee = IeeeUses::find(
            parts.p, &fixed.float_modes, &fixed.phi_at, &fixed.readers, false,
        );
        take_needs();
        if let Ok(shader) = lower_with_ieee(parts, &fixed, &ieee) {
            return Ok(shader);
        }
    }
    exact
}

fn lower_with_ieee(parts: &Parts, fixed: &Fixed, ieee: &IeeeUses) -> Result<Lowered, ShaderError> {
    let mut bad = HashMap::new();
    let (mut ask, mut together, mut wavewise) = (HashSet::new(), HashSet::new(), HashSet::new());
    NEEDS.take();
    loop {
        // The kills are counted for the attempt that stands, not for each one tried.
        // Keep NEEDS accumulated across Stop::Retry attempts so a cached `bad` entry
        // failing with LANE_MASK does not lose the block recorded before the retry.
        LIVE_QUADS.set([0; 2]);
        match Lower::new(parts, fixed, ieee, &bad, &ask, &together, &wavewise).run() {
            Ok(l) => return Ok(l),
            Err(Stop::Retry(more)) => {
                let before = bad.len();
                for (v, why) in more {
                    bad.entry(v).or_insert(why);
                }
                if bad.len() == before {
                    return Err(ShaderError::Unsupported {
                        offset: 0,
                        what: "a phi that does not settle",
                    });
                }
            }
            Err(Stop::Ask(sites, held, own)) => {
                let before = ask.len() + together.len() + wavewise.len();
                ask.extend(sites);
                together.extend(held);
                wavewise.extend(own);
                if ask.len() + together.len() + wavewise.len() == before {
                    return Err(ShaderError::Unsupported {
                        offset: 0,
                        what: "branches left out that do not settle",
                    });
                }
            }
            // A lowering that spent from the loop budget and stopped (a group barrier can follow
            // it, or anything else, as lane pairs that could not carry it): again, without it.
            Err(Stop::Fail(_)) if super::loop_budget::spent() && super::loop_budget::hold() => {}
            Err(Stop::Fail(e)) => return Err(e),
        }
    }
}

const TWO_PI: f32 = std::f32::consts::TAU;
/// `s_sendmsg` id of a mesh or NGG stage's output allocation request.
const GS_ALLOC_REQ: u16 = 9;

/// Exact-product split constants `(hi_bits, lo_bits)` for `a / (2^w - 1)` (`2 <= w <= 16`).
///
/// `hi` drops the low `w` mantissa bits of `f32(1 / d)`, leaving `24 - w` significand
/// bits so `f32(a) * hi` has at most 24 bits (exact, zero rounding error) for every
/// `|a| < 2^w`. `lo = f32(1.0_f64 / d - f64(hi))`. Together `FMad(fa, hi, fa * lo)`
/// produces the exact IEEE-754 rounded `a / d` on both fused FMA and unfused mul+add.
pub(crate) fn norm_quotient_consts(w: u32) -> (u32, u32) {
    debug_assert!((2..=16).contains(&w));
    let d = (1u64 << w) - 1;
    let inv = 1.0_f64 / (d as f64);
    let hi_bits = (inv as f32).to_bits() & !((1u32 << w) - 1);
    let hi_f = f32::from_bits(hi_bits);
    let lo_f = (inv - f64::from(hi_f)) as f32;
    (hi_bits, lo_f.to_bits())
}
/// A mesh group's shared memory, its outputs' included (D3D12: 28 KiB): the room
/// [`crate::emit::mesh_counts`] needs for its two dwords.
const MESH_GROUP_DWORDS: u32 = 28 * 1024 / 4;

#[cfg(test)]
thread_local! {
    /// Tests: the times [`Lower::mesh_counts_now`] declared requested counts, on this thread.
    pub(super) static TEST_MESH_COUNTS_SET: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// Tests: leave out the deferred counts of `find_mesh_alloc`, so that
    /// `PALMLINE_MESH_COUNTS`'s path is the one that takes a program, on this thread.
    pub(super) static TEST_NO_MESH_ALLOC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The f16 bits of inline float constant `c` (240..=248: 0.5, -0.5, 1.0,
/// -1.0, 2.0, -2.0, 4.0, -4.0, 1/(2 pi)).
fn inline_f16(c: u8) -> u32 {
    [
        0x3800, 0xB800, 0x3C00, 0xBC00, 0x4000, 0xC000, 0x4400, 0xC400, 0x3118,
    ][usize::from(c - 240)]
}

/// The bits of inline constant `c` as a 64-bit operand reads it: the integers
/// (128..=208) sign-extended, the floats (240..=248) as doubles, not as the f32
/// bits a 32-bit operand reads (`s_mov_b64 s[0:1], 1.0` sets s1 to 0x3FF00000;
/// LLVM's `getInlineImmVal64`). The hardware's 1/(2 pi) is 0x3FC45F306DC9C882,
/// one below the nearest double.
fn inline64(c: u8) -> Option<u64> {
    const FLOATS: [u64; 9] = [
        0x3FE0_0000_0000_0000,
        0xBFE0_0000_0000_0000,
        0x3FF0_0000_0000_0000,
        0xBFF0_0000_0000_0000,
        0x4000_0000_0000_0000,
        0xC000_0000_0000_0000,
        0x4010_0000_0000_0000,
        0xC010_0000_0000_0000,
        0x3FC4_5F30_6DC9_C882,
    ];
    match c {
        128..=208 => crate::resource::inline(c).map(|x| i64::from(x as i32) as u64),
        240..=248 => Some(FLOATS[usize::from(c - 240)]),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Numeric {
    Unorm,
    Snorm,
    Uscaled,
    Sscaled,
    Uint,
    Sint,
    Float,
}

/// A GFX10 buffer format (the unified format of typed buffer loads): the
/// channel widths from the lowest bits up, and how the channels convert.
/// Formats are numbered in families (`8`, `16`, `8_8`, ...: AMD names
/// list channels from the highest bits), each with its numeric formats in
/// the order unorm, snorm, uscaled, sscaled, uint, sint, float.
fn buffer_format(format: u8) -> Option<(&'static [u32], Numeric)> {
    use Numeric::*;
    const NORM: &[Numeric] = &[Unorm, Snorm, Uscaled, Sscaled, Uint, Sint];
    const ALL: &[Numeric] = &[Unorm, Snorm, Uscaled, Sscaled, Uint, Sint, Float];
    const WIDE: &[Numeric] = &[Uint, Sint, Float];
    // Numbers and order from LLVM's `UfmtGFX10` (`SIDefines.h`); the GFX10
    // buffer formats have no 5_9_9_9. Channel order from Mesa
    // (`ac_formats.c`): R11G11B10_FLOAT is 10_11_11, and 10_10_10_2 has
    // its 2-bit channel in the lowest bits.
    const FAMILIES: [(&[u32], &[Numeric]); 14] = [
        (&[8], NORM),
        (&[16], ALL),
        (&[8, 8], NORM),
        (&[32], WIDE),
        (&[16, 16], ALL),
        (&[11, 11, 10], ALL),     // 10_11_11
        (&[10, 11, 11], ALL),     // 11_11_10
        (&[2, 10, 10, 10], NORM), // 10_10_10_2
        (&[10, 10, 10, 2], NORM), // 2_10_10_10
        (&[8, 8, 8, 8], NORM),
        (&[32, 32], WIDE),
        (&[16, 16, 16, 16], ALL),
        (&[32, 32, 32], WIDE),
        (&[32, 32, 32, 32], WIDE),
    ];
    let mut n = usize::from(format.checked_sub(1)?);
    for (bits, numerics) in FAMILIES {
        if n < numerics.len() {
            return Some((bits, numerics[n]));
        }
        n -= numerics.len();
    }
    None
}

/// How far a float channel of `width` bits (16, or the unsigned 11- and
/// 10-bit floats of the packed formats) shifts up to be a half:
/// the small floats are a half's exponent (5 bits, biased 15) and the top
/// of its mantissa, without the sign, so `legacyF16ToF32` widens them
/// exactly, denormals, infinities and NaNs included.
fn half_shift(width: u32) -> u32 {
    debug_assert!(matches!(width, 10 | 11 | 16), "{width}-bit float");
    if width == 16 { 0 } else { 15 - width }
}

/// Who reads each value of a program, and which descriptors each load's dwords make; built once
/// per lowering for [`Lower::read_as_numbers`], which asks it at every descriptor load. Walking
/// the whole program there instead (every phi until nothing changes, then every descriptor and
/// every instruction) made the question grow with the square of the program's size: over half of
/// all translation time.
struct Readers {
    /// The phis a value is an argument of.
    pub(super) phis: FxHashMap<Value, Vec<Value>>,
    /// The instructions that read a value.
    pub(super) insts: FxHashMap<Value, Vec<Site>>,
    /// The descriptors built from what a load loads.
    taken: HashMap<Site, HashSet<Site>>,
    /// Per scalar load, the resource descriptors with a leaf made of its dwords: (descriptor,
    /// first dword of its first such leaf), in descriptor order ([`Lower::descriptor_data`]).
    pub(super) loaded_uses: HashMap<Site, Vec<(Site, u8)>>,
    /// The scalar loads whose dwords make a leaf of a sampler's descriptor.
    pub(super) sampler_loads: HashSet<Site>,
}

impl Readers {
    fn has_read(&self, value: Value) -> bool {
        self.insts.contains_key(&value) || self.phis.contains_key(&value)
    }

    fn of(p: &Program, res: &Resources) -> Self {
        let mut r = Readers {
            phis: FxHashMap::default(),
            insts: FxHashMap::default(),
            taken: HashMap::new(),
            loaded_uses: HashMap::new(),
            sampler_loads: HashSet::new(),
        };
        for (b, block) in p.blocks.iter().enumerate() {
            for phi in &block.phis {
                for &a in &phi.args {
                    r.phis.entry(a).or_default().push(phi.value);
                }
            }
            for (i, at) in block.insts.iter().enumerate() {
                for &(_, v) in &at.reads {
                    r.insts.entry(v).or_default().push((b, i));
                }
            }
        }
        for d in &res.descriptors {
            let mut mine: Vec<Site> = Vec::new();
            for leaf in d.source.leaves() {
                if let Source::Loaded { load, .. } | Source::Fetched { load, .. } = leaf {
                    r.taken.entry(*load).or_default().insert(d.site);
                }
                if let Source::Loaded { load, first } = *leaf {
                    match d.role {
                        Role::Resource if !mine.contains(&load) => {
                            mine.push(load);
                            r.loaded_uses.entry(load).or_default().push((d.site, first));
                        }
                        Role::Sampler => {
                            r.sampler_loads.insert(load);
                        }
                        _ => {}
                    }
                }
            }
        }
        r
    }

    #[cfg(test)]
    pub(super) fn from_program(p: &Program) -> Self {
        let mut r = Readers {
            phis: FxHashMap::default(),
            insts: FxHashMap::default(),
            taken: HashMap::new(),
            loaded_uses: HashMap::new(),
            sampler_loads: HashSet::new(),
        };
        for (b, block) in p.blocks.iter().enumerate() {
            for phi in &block.phis {
                for &a in &phi.args {
                    r.phis.entry(a).or_default().push(phi.value);
                }
            }
            for (i, at) in block.insts.iter().enumerate() {
                for &(_, v) in &at.reads {
                    r.insts.entry(v).or_default().push((b, i));
                }
            }
        }
        r
    }
}

/// What [`Lower::new`] takes from the program alone: the same for every attempt of [`lower`],
/// which differ only in what the attempts before found (`bad`, `ask`, `together`, `wavewise`),
/// so made once and borrowed by each (each field is the [`Lower`] field of its name). A program
/// that needs many attempts spent a large part of its lowering building these again for each.
struct Fixed<'a> {
    phi_at: FxHashMap<Value, (usize, usize)>,
    readers: Readers,
    params: FxHashMap<Value, (usize, u32)>,
    descriptors: HashMap<(Site, bool), &'a Source>,
    scalar: HashMap<Site, Address>,
    exports: HashMap<Site, &'a Export>,
    color_outputs: [Option<usize>; 8],
    interps: HashMap<Site, &'a Interp>,
    def_block: FxHashMap<Value, usize>,
    float_modes: Vec<FloatMode>,
    ieee: IeeeUses,
    /// [`all_lane_blocks`], made at the first attempt that needs it ([`Fixed::whole_blocks`]):
    /// a program with no descriptor join and no left-out branch never pays for it.
    whole_blocks: std::cell::OnceCell<Option<Vec<bool>>>,
    /// [`UniformJoins`], made at the first descriptor join whose predecessors are not all in
    /// [`Fixed::whole_blocks`] ([`Fixed::uniform_joins`]).
    uniform_joins: std::cell::OnceCell<Option<UniformJoins>>,
    /// Unsatisfiable condition sets of `x.st.bools`, shared across [`Lower::live_edges`] runs.
    meets: std::cell::RefCell<crate::structure::Meets>,
    every: Option<Vec<bool>>,
    left: Vec<crate::ir::Left>,
    half_outputs: HashMap<u8, (bool, Option<u8>)>,
    writes_uavs: bool,
    /// [`uav_regions`] of a program that writes UAVs and has a group barrier: a barrier
    /// before the first possibly aliasing access of its block leaves out the UAV fence.
    uav_regions: Option<Vec<usize>>,
}

/// DXIL signature element for each hardware color export. The full-width
/// patches can number EXPs densely across the nonzero CB_SHADER_MASK nibbles.
/// Decide for the whole program: a compact slot can itself be a valid row.
///
/// The compact mapping is taken only when the exports cover exactly
/// `mrt0..mrtN-1` for the N enabled rows. A program that exports a strict
/// subset of its enabled rows (e.g. the mask enables rows 0 and 2 but only
/// `mrt0` is written) deliberately keeps the direct mapping: such slots fit
/// either numbering, and the direct one is what every program used before,
/// so an ambiguous program translates as it always did.
fn color_outputs(stage: &StageIo, outputs: &[SigElement], exports: &[Export]) -> [Option<usize>; 8] {
    let mut direct = [None; 8];
    let StageIo::Ps { cb_shader_mask, .. } = stage else {
        return direct;
    };
    for (id, output) in outputs.iter().enumerate() {
        if output.kind == 16 && let Some(row @ 0..=7) = output.row {
            direct[row as usize].get_or_insert(id);
        }
    }
    let mut compact = [None; 8];
    let mut count = 0;
    for (row, id) in direct.iter().enumerate() {
        if (cb_shader_mask >> (4 * row)) & 0xf != 0 {
            let Some(id) = *id else { return direct };
            compact[count] = Some(id);
            count += 1;
        }
    }
    let mut slots = 0u16;
    for export in exports {
        if let Target::Color(n @ 0..=7) = export.target {
            slots |= 1 << n;
        }
    }
    if slots == (1 << count) - 1 { compact } else { direct }
}

/// First possibly aliasing access in each block, or zero when a predecessor
/// can touch a view. Include reads (a later write may alias), atomics and
/// back edges. Any barrier inside a branch/loop or reachable-skip falls back
/// to fencing every barrier because console `s_barrier` counts per wave.
fn uav_regions(p: &Program, st: &Structured) -> Vec<usize> {
    let has_barrier = |b: usize| p.blocks[b].insts.iter().any(|i| i.name() == "s_barrier");
    let all_barriers_unconditional = switches::barriers_a_thread_may_miss(p, st).is_empty()
        && branch_regions(st, true).is_some_and(|regions| {
            !(0..p.blocks.len())
                .filter(|&b| has_barrier(b))
                .any(|b| regions.iter().any(|(_, r)| r.get(b).copied().unwrap_or(false)))
        });
    if !all_barriers_unconditional {
        return vec![0; p.blocks.len()];
    }
    let mut first: Vec<_> = p.blocks.iter().map(|block| {
        block.insts.iter().position(|i| matches!(i.fields,
            Fields::Image { .. } | Fields::Buffer { .. } | Fields::Flat { .. } | Fields::Smem { .. }
        )).unwrap_or(usize::MAX)
    }).collect();
    let mut work: Vec<_> = (0..first.len()).filter(|&b| first[b] != usize::MAX).collect();
    while let Some(b) = work.pop() {
        for &next in p.blocks[b].exit.successors().iter() {
            if first[next] == usize::MAX {
                work.push(next);
            }
            first[next] = 0;
        }
    }
    first
}

impl<'a> Fixed<'a> {
    fn new(x: &'a Parts<'a>) -> Self {
        let p = x.p;
        let mut phi_at = FxHashMap::default();
        for (b, block) in p.blocks.iter().enumerate() {
            for (i, phi) in block.phis.iter().enumerate() {
                phi_at.insert(phi.value, (b, i));
            }
        }
        let whole_blocks = std::cell::OnceCell::new();
        let left = crate::ir::left(p);
        let readers = Readers::of(p, x.res);
        let mut has_ieee_write = false;
        let mut defs = FxHashMap::default();
        for (b, block) in p.blocks.iter().enumerate() {
            for &(reg, value) in block.insts.iter().flat_map(|inst| &inst.writes) {
                has_ieee_write |= reg == Reg::ModeIeee;
                defs.insert(value, b);
            }
            defs.extend(block.phis.iter().map(|phi| (phi.value, b)));
        }
        let float_modes = float_modes(p);
        let ieee = if has_ieee_write {
            IeeeUses::find(p, &float_modes, &phi_at, &readers, true)
        } else {
            IeeeUses::default()
        };
        let writes_uavs = p.blocks.iter().flat_map(|b| &b.insts).any(|i| writes_uav(&i.fields, i.name()));
        Fixed {
            phi_at,
            readers,
            params: x.res.params.iter().map(|&(v, p, d)| (v, (p, d))).collect(),
            descriptors: x
                .res
                .descriptors
                .iter()
                .map(|d| ((d.site, d.role == Role::Sampler), &d.source))
                .collect(),
            scalar: x.res.scalar.iter().copied().collect(),
            exports: x.io.exports.iter().map(|e| (e.site, e)).collect(),
            color_outputs: color_outputs(&x.native.io, &x.outputs, &x.io.exports),
            interps: {
                let mut m: HashMap<Site, &Interp> =
                    x.io.interps.iter().map(|(s, i)| (*s, i)).collect();
                // A first half whose result is also read as data (an f16 second half keeps
                // the other half of its dst, PS_DeferredTextured): evaluated as the pair it
                // starts. Approximate for those other bits (P0 + i P10 on the console); a
                // first half only the second half reads is gone before lowering.
                for (_, i) in &x.io.interps {
                    if let Interp::Interpolated { first, .. } = i {
                        for s in first {
                            m.entry(*s).or_insert(i);
                        }
                    }
                }
                m
            },
            def_block: defs,
            float_modes,
            ieee,
            every: if left.is_empty() {
                None
            } else {
                whole_blocks.get_or_init(|| all_lane_blocks(x.st)).clone()
            },
            whole_blocks,
            uniform_joins: std::cell::OnceCell::new(),
            meets: std::cell::RefCell::new(crate::structure::Meets::default()),
            left: if crate::ir::gone_on() { left } else { Vec::new() },
            half_outputs: half_outputs(&x.native.io, &x.outputs),
            writes_uavs,
            uav_regions: (writes_uavs && p.blocks.iter().flat_map(|b| &b.insts).any(|i| i.name() == "s_barrier"))
                .then(|| uav_regions(p, x.st)),
        }
    }

    /// [`all_lane_blocks`] of `st` (the program's structure), made once for every attempt.
    fn whole_blocks(&self, st: &Structured) -> Option<&[bool]> {
        self.whole_blocks.get_or_init(|| all_lane_blocks(st)).as_deref()
    }

    /// [`UniformJoins`] of `x`, excluded for stripped forms, wave64-on-wave32 per-lane forms,
    /// lane pairs, local waves, and console-branch/made forms (aligned with [`Lower::split_join`]).
    fn uniform_joins(&self, x: &'a Parts<'a>) -> Option<&UniformJoins> {
        #[cfg(test)]
        if TEST_DISABLE_UNIFORM_JOINS.get() {
            return None;
        }
        if !plain_wave_form(x) {
            return None;
        }
        self.uniform_joins
            .get_or_init(|| {
                self.whole_blocks(x.st)?;
                Some(UniformJoins::of(x, &self.scalar, &self.descriptors))
            })
            .as_ref()
    }
}

/// Conditions [`Lower::live_edges`] keeps on its way back from a join (the last ones).
const MAX_KNOWN: usize = 4;

/// The sets of conditions [`Lower::live_edges`] has walked back from each join with, each
/// sorted and without repeats (`None` past its end).
struct Walked<C> {
    sets: HashSet<
        (Value, [Option<C>; MAX_KNOWN]),
        std::hash::BuildHasherDefault<super::bitcode::FxHasher>,
    >,
}

impl<C> Default for Walked<C> {
    fn default() -> Self {
        Walked { sets: HashSet::default() }
    }
}

impl<C: Copy + Ord + std::hash::Hash> Walked<C> {
    /// Whether a walk back from join `v` knowing `known` (at most [`MAX_KNOWN`] conditions,
    /// as a set) is new, which it records: not when every condition of a set walked from `v`
    /// before is among them (these lanes are some of those).
    fn first(&mut self, v: Value, known: &[C]) -> bool {
        debug_assert!(known.len() <= MAX_KNOWN);
        let mut set = [None; MAX_KNOWN];
        let mut n = 0;
        for &c in known {
            if !set[..n].contains(&Some(c)) {
                set[n] = Some(c);
                n += 1;
            }
        }
        set[..n].sort_unstable();
        // (each subset of `set`, in its order: how a set walked before is kept; the whole
        // set first, as a walk that comes again is the likeliest)
        let seen = (0u32..1 << n).rev().any(|pick| {
            let mut sub = [None; MAX_KNOWN];
            let mut m = 0;
            for (j, &c) in set[..n].iter().enumerate() {
                if pick >> j & 1 != 0 {
                    sub[m] = c;
                    m += 1;
                }
            }
            self.sets.contains(&(v, sub))
        });
        if !seen {
            self.sets.insert((v, set));
        }
        !seen
    }
}

fn computed_with_readers(p: &Program, readers: &Readers, v: Value, depth: u32) -> bool {
    let Some(sites) = readers.insts.get(&v) else {
        return false;
    };
    let mut prev = None;
    for &(b, idx) in sites {
        if prev == Some((b, idx)) {
            continue;
        }
        prev = Some((b, idx));
        let i = &p.blocks[b].insts[idx];
        let name = i.name();
        let moves = matches!(
            name,
            "s_mov_b32"
                | "s_mov_b64"
                | "v_mov_b32"
                | "v_readfirstlane_b32"
                | "v_readlane_b32"
                | "v_writelane_b32"
                | "v_cndmask_b32"
        );
        let hit = match &i.fields {
            Fields::Sop { .. } | Fields::Valu(_) if moves => {
                depth > 0 && i.writes.iter().any(|w| computed_with_readers(p, readers, w.1, depth - 1))
            }
            Fields::Sop { .. } | Fields::Valu(_) => {
                !(name.starts_with("v_cmp") || name.starts_with("s_cmp"))
            }
            _ => false,
        };
        if hit {
            return true;
        }
    }
    false
}

/// Structural cache key for composite `SLOT_STRIDES` words (`Select`, `Lanes`,
/// `Phi`, `LanePhi`), paired with the DXIL block where the `select` or `phi`
/// resides (`self.cur` for selects, the join block for phis).
#[derive(Clone, PartialEq, Eq, Hash)]
enum SlotWordKey {
    Loaded(Site, u8),
    Select(Value, Vec<SlotWordKey>),
    Lanes(Value, Vec<SlotWordKey>),
    Phi(usize, Vec<SlotWordKey>),
    LanePhi(usize, Vec<Option<SlotWordKey>>),
    /// Back-reference to an already-visited join block on the active DFS stack.
    BackRef(usize),
}

enum PendingSlotWordArgs {
    Phi(Vec<Source>),
    LanePhi(Vec<Option<Source>>),
}

enum PendingSlotWordArgsRef<'b> {
    Phi(&'b [Source]),
    LanePhi(&'b [Option<Source>]),
}

impl PendingSlotWordArgs {
    fn as_ref(&self) -> PendingSlotWordArgsRef<'_> {
        match self {
            Self::Phi(args) => PendingSlotWordArgsRef::Phi(args),
            Self::LanePhi(args) => PendingSlotWordArgsRef::LanePhi(args),
        }
    }
}

pub(super) struct PendingSlotWord {
    pub(super) phi: V,
    pub(super) block: usize,
    pub(super) args: PendingSlotWordArgs,
}

/// How a mesh shader's dynamic vertex or primitive count is obtained at
/// `MeshAllocPlan::alloc_at`.
#[derive(Debug, Clone, Copy)]
enum MeshCountSrc {
    /// SSA value holding the count directly.
    Value(Value),
    /// Compile-time constant count.
    Const(u32),
    /// Packed `m0` SSA value: extract `(m0 >> shift) & 0x7ff`.
    Packed { m0: Value, shift: u32 },
}

/// A pure expression node in a hoisted M1 mesh-count cone (depth `<= 8`, `<= 16` ops).
#[derive(Debug, Clone, Copy)]
enum MeshExprNode {
    Const(u32),
    /// Leaf SSA `Value` already lowered in `self.vals` at `alloc_at`.
    Leaf(Value),
    /// `(inner >> shift) & 0x7FF` (packed `m0` fallback).
    Packed { inner: usize, shift: u32 },
    Bin(Bin, usize, usize),
    /// Shift with `& 31` masking on `rhs`.
    Shift(Bin, usize, usize),
    MinU32(usize, usize),
    MaxU32(usize, usize),
    /// `s_bfe_u32(src0, src1)`: offset in `src1[4:0]`, width in `src1[22:16]`.
    SBfeU32(usize, usize),
    /// `select(cond_bool, if_true, if_false)`.
    Select(usize, usize, usize),
    /// Unguarded `all[db]` `v_readfirstlane_b32(inner)`.
    ReadFirstLane(usize),
}

/// A pure boolean node in a hoisted M1 mesh-count cone.
#[derive(Debug, Clone, Copy)]
enum MeshBoolNode {
    Const(bool),
    /// Leaf `Atom` evaluated via `self.atom(atom, cur)` at `alloc_at`.
    AtomLeaf(Atom),
    /// Fallback leaf `Bool` evaluated via `self.boolean(b, cur)` when a BDD exceeds cone budget.
    BoolLeaf(Bool),
    /// Pure integer compare (`s_cmp_*`, `s_cmpk_*`, `v_cmp_*_u32`, `v_cmp_*_i32`).
    Cmp(u8, usize, usize),
    /// BDD ITE: `cond ? hi : lo`.
    Ite(usize, usize, usize),
}

/// Bounded pure DAG for hoisted `(verts, prims, oob)` mesh output counts.
#[derive(Debug, Clone)]
struct MeshCone {
    exprs: Vec<MeshExprNode>,
    bools: Vec<MeshBoolNode>,
    verts: usize,
    prims: usize,
    oob: Option<usize>,
    /// All leaf SSA `Value`s that anchor the earliest legal hoist site.
    leaves: Vec<Value>,
}

/// Verified deferred `SetMeshOutputCounts` plan for a mesh shader (M1).
#[derive(Debug, Clone)]
struct MeshAllocPlan {
    /// `(block, before_inst)`: `Some(i)` emits right before instruction `i`
    /// of `block`; `None` emits at the end of `block` before its terminator.
    alloc_at: (usize, Option<usize>),
    /// Pure cone evaluating `(verts, prims, oob)` at `alloc_at`.
    cone: MeshCone,
    /// When `Some(slot)`, `(verts, prims, oob)` were not statically proven
    /// group-uniform, and `alloc_site` branches to `alloc_blk` exclusively for
    /// thread 0 (`flat == 0`): thread 0 stores `(out_v, out_p)` into
    /// `lds[slot..slot + 2]` and a group barrier broadcasts them to all threads.
    lds_slot: Option<u32>,
    /// Phase B: true when every lane `flat < out_p` is statically proven to
    /// execute an unguarded `exp prim` after `alloc_site` (with
    /// `max_primitives <= threads` and `lds_slot.is_none()`), so Phase-A
    /// `emitIndices(flat, 0, 0, 0)` pre-initialization can be omitted.
    skip_prim_init: bool,
    /// True when the mesh shader has no external memory writes or non-alloc
    /// `s_sendmsg`, so `if (out_v == 0) return;` is 100% bit-exact immediately
    /// after `setMeshOutputCounts(out_v, out_p)`.
    early_return_empty: bool,
}

struct Lower<'a> {
    s: Shader,
    x: &'a Parts<'a>,
    fixed: &'a Fixed<'a>,
    bad: &'a HashMap<Value, Why>,
    lane_fail: FxHashMap<Value, Why>,
    vals: FxHashMap<Value, Val>,
    floats: FxHashMap<Value, V>,
    /// Phis of `half` beside phis of dwords, by dword phi, half (`true`: high), and
    /// whether guarded NaN payloads are kept (`keep_nan_payload`): see [`Module::packed_half`].
    half_phis: FxHashMap<(V, bool, bool), V>,
    /// DXIL block per IR block (unreachable: none).
    block: Vec<Option<usize>>,
    cur: usize,
    /// The code of lane booleans by DXIL block, by node of [`Self::reordered`] (`true`)
    /// or of the structurisation's table ([`Self::lowered`]).
    bools: HashMap<(usize, bool, Bool), V>,
    /// The lane booleans as they are lowered ([`Self::boolean`]).
    reordered: Reordered,
    lane_bits: FxHashMap<Value, V>,
    /// IR phi location by value.
    phi_at: &'a FxHashMap<Value, (usize, usize)>,
    /// Who reads each value, for [`Self::read_as_numbers`].
    readers: &'a Readers,
    /// Descriptor dwords with no host value (addresses, formats, all of a constant
    /// buffer's): no program reads them as numbers ([`Self::dead`]).
    stale: HashSet<Value>,
    mask_phis: FxHashMap<Value, V>,
    pending_masks: Vec<(V, usize, usize)>,
    data_phis: Vec<(V, usize, usize)>,
    read_phis: HashSet<Value>,
    params: &'a FxHashMap<Value, (usize, u32)>,
    user_data: Option<V>,
    user_reads: BTreeMap<u32, UserData>,
    /// Table places the code moves halves through
    /// ([`super::HostShader::half_views`]), as lowered so far, and the
    /// accesses lowered so.
    half_views: std::collections::BTreeSet<(u8, u32)>,
    half_accesses: u32,
    /// Tables' constant views read, by table place
    /// ([`super::HostShader::constant_reads`]): the end of the bytes read
    /// at fixed offsets, and the reads at computed ones.
    constant_reads: BTreeMap<(u8, u32), (u32, u32)>,
    /// Table entries (root parameter, entry) whose word the code takes as
    /// a view's slot alone, as lowered so far: a handle that does not take
    /// a list's word either way ([`Self::listed`]) was made of it; every
    /// entry of a table ([`super::EVERY_ENTRY`]) where one was made at a
    /// place the code does not fix. ([`super::HostShader::slot_views`].)
    slot_entries: std::collections::BTreeSet<(u8, u32)>,
    /// [`Self::places_read_as_halves`], found before the code is lowered.
    halves_only: std::collections::BTreeSet<(u8, u32)>,
    samplers: Vec<[u32; 4]>,
    descriptors: &'a HashMap<(Site, bool), &'a Source>,
    scalar: &'a HashMap<Site, Address>,
    exports: &'a HashMap<Site, &'a Export>,
    color_outputs: &'a [Option<usize>; 8],
    interps: &'a HashMap<Site, &'a Interp>,
    /// By block, descriptor load, first register, sampler, properties and whether the
    /// slot is checked for a buffer view (`heap_buffer_check`).
    handles: HashMap<(usize, Site, u8, bool, (u32, u32), bool), V>,
    /// Element strides read from the host's table by heap slot
    /// ([`super::shader::SLOT_STRIDES`]), by block and descriptor load.
    strides: HashMap<(usize, Site, u8), V>,
    /// Composite `SLOT_STRIDES` words (`Select`, `Lanes`, `Phi`, `LanePhi`),
    /// keyed by the DXIL block where the `select` or `phi` resides and its
    /// structural source key.
    composite_strides: HashMap<(usize, SlotWordKey), V>,
    /// Deferred `SLOT_STRIDES` phis waiting on not-yet-lowered predecessors
    /// (such as loop back-edges), filled in [`Self::fill_phis`].
    pending_slot_words: Vec<PendingSlotWord>,
    /// Deferred `descriptor_phi` phis waiting on not-yet-lowered predecessors
    /// (such as loop back-edges), filled in [`Self::fill_phis`].
    pending_descriptor_phis: Vec<(V, usize, Vec<Source>, bool, u32)>,
    #[cfg(test)]
    slot_word_composites_emitted: u32,
    #[cfg(test)]
    slot_word_loads_emitted: u32,
    #[cfg(test)]
    checked_heap_handles: u32,
    /// View shifts (value and proven upper bound in bytes), by
    /// `(block, descriptor load, first, allow_in_heap)`.
    shifts: HashMap<(usize, Site, u8, bool), (V, u32)>,
    /// Cached [`Self::listed_shift_bounded`] results by
    /// `(block, index, allow_in_heap)`.
    listed_shifts: HashMap<(usize, V, bool), (V, u32)>,
    /// The handle and first byte of a table's constant view
    /// ([`Self::table_constants`]), by block and descriptor load.
    constants: HashMap<(usize, Site, u8), (V, V)>,
    /// Blocks splitting the edge from one IR block to another.
    edges: HashMap<(usize, usize), usize>,
    /// Per IR block: a `done` export is behind every lane entering it.
    exported: Vec<bool>,
    /// Reverse-postorder index per IR block.
    rpo: Vec<usize>,
    /// DXIL block each IR block ends in (guarded stores split blocks).
    tail: Vec<Option<usize>>,
    /// The program writes UAVs: barriers fence them too.
    writes_uavs: bool,
    /// src0 of the current instruction as DPP fetched it.
    src0: Option<V>,
    /// Compute code that reads other lanes: thread ids follow the host
    /// lanes, so lane n is console lane n.
    console_lanes: bool,
    /// Mesh: the thread index in the group (made in the entry block).
    flat: Option<V>,
    /// Mesh: verified deferred `SetMeshOutputCounts` plan (None: static entry prologue).
    mesh_alloc: Option<MeshAllocPlan>,
    /// Mesh: dynamic `(out_v, out_p)` passed to `setMeshOutputCounts`, dominating all exports.
    mesh_counts: Option<(V, V)>,
    /// `v_mbcnt_lo_u32_b32(-1, 0)` result -> `every_lane`, so a chained
    /// `v_mbcnt_hi_u32_b32(-1, lo)` simplifies directly to `lane` when `lane < 64`.
    mbcnt_lo_all: HashMap<V, bool>,
    /// Mesh: IR blocks whose `s_barrier` is left out.
    no_barrier: HashSet<usize>,
    /// Mesh with [`crate::emit::mesh_counts`] where [`find_mesh_alloc`] found no plan: the IR
    /// block whose first `s_barrier` is followed by the output counts, and the shared-memory
    /// dword the request is kept in (the next one: whether the request's own path exported a
    /// primitive).
    count_request: Option<(usize, u32)>,
    /// With [`Lower::count_request`]: the IR blocks the allocation request dominates, which the
    /// requesting thread alone runs; their exports are left out.
    alloc_region: HashSet<usize>,
    /// IR blocks whose `s_barrier` keeps its fences and does not wait for the group
    /// ([`group_sync_reached_only`]).
    fence_only: HashSet<usize>,
    /// A group barrier before every LDS access (a console wave run as two host waves), but where
    /// `lds_left` leaves it out.
    split_lds: bool,
    /// With `split_lds`, LDS accesses in lane branches: per IR block whether every lane runs
    /// it, and where the host waves meet at its start and before its exit ([`lds_meetings`]).
    lds_meet: Option<(Vec<bool>, Vec<Meetings>)>,
    /// With `split_lds`: the meetings left out where no LDS write can lie since the halves last
    /// met ([`lds_left_out`]).
    lds_left: LdsLeft,
    /// `PALMLINE_LDS_WAVE_FENCE=coalesced`, a compute program whose LDS is not split: where its
    /// group memory fences go ([`waves::lds_fences`]); empty otherwise.
    lds_fences: LdsFences,
    /// With `split_lds`: the LDS meetings made and those left out, for the log.
    lds_counts: [u32; 2],
    /// Shared-memory fences emitted before LDS accesses of an unsplit compute wave
    /// ([`lds_wave_fence_on`]).
    lds_fence_count: u32,
    /// Total threads in the compute threadgroup (`x * y * z`), or 0 for non-compute stages.
    cs_group_size: u32,
    /// A console wave64 program run as two host waves of 32 that exchange through LDS: the first
    /// of two exchange dwords, whether the group has no upper half (32 threads or fewer), and per
    /// IR block whether every lane runs it (exchanges need both halves there).
    exchange: Option<(u32, bool, Vec<bool>)>,
    /// Second 2-dword-per-console-wave exchange slot for paired exchanges (`exchange_halves_pair`),
    /// reserved only when total compute LDS stays `<= 8192` dwords (32 KiB).
    exchange_extra: Option<u32>,
    /// With `exchange`: nothing is exchanged, each host wave acts as a wave
    /// of its own ([`with_local_waves`]).
    local: bool,
    /// The instruction being lowered may read a lane mask as a number under
    /// `local` (a bit count, a first set bit, `v_mbcnt`).
    local_ok: bool,
    /// With `local`: every mask read and lane read is taken per host wave
    /// ([`with_local_waves_any`]).
    local_any: bool,
    /// With `exchange`: VGPR values every lane holds alike ([`lane_uniform`]); a first-lane
    /// read of one needs nothing from the other host wave.
    uniform: HashSet<Value>,
    /// Memoized [`Self::joined_alike_at`] results by `(Source, block)` so shared DAG nodes are O(1).
    joined_alike_memo: std::cell::RefCell<HashMap<(*const Source, usize), bool>>,
    /// Set by [`Self::split_join`] when at least one widenable descriptor join was recorded via
    /// [`need`]; checked after lowering all blocks (before `self.s.finish()`) so every split-join
    /// site in the program is collected in a single pass without masking genuine `Stop::Fail` errors.
    split_join_needed: std::cell::Cell<bool>,
    /// With `exchange` and `by_hash::ALIKE`: what every lane of the console wave holds
    /// alike and where the wave stands together ([`super::alike`]), instead of `uniform`.
    alike: Option<super::alike::Alike>,
    /// With `exchange` and `by_hash::BATCHED_LANE_READS`: LDS dwords for the lane reads of one block
    /// (the first, and how many per console wave), and the reads already fetched with an
    /// earlier one of their block, by IR block and machine offset ([`Self::lane_reads`]).
    batch_slots: Option<(u32, u32)>,
    lane_batch: HashMap<(usize, usize), V>,
    /// With `exchange`: the wave ORs that only steer a loop over each lane's own bits, which
    /// a host wave takes over its own lanes wherever they stand ([`super::own_bits`]).
    own_bits: super::own_bits::OwnBits,
    /// The console lane (0..63) of this thread, made in the entry block.
    clane: Option<V>,
    /// The first exchange dword of this thread's console wave ([`Self::exchange_pair`]).
    pair: Option<V>,
    /// The first dword of the second exchange slot for this thread's console wave.
    pair_extra: Option<V>,
    /// Cached Wave64-emulated ballots `(lo_u32, hi_u32)` by `(ir_block, bool, negated)`,
    /// populated only on the unguarded top-level spine (`span.is_none() && guard_depth == 0`)
    /// or finished `tail[b]` / `entry`.
    wave64_ballots: HashMap<(Option<usize>, Bool, bool), (V, V)>,
    /// Nesting depth inside `begin_guarded` / `end_guarded` blocks.
    guard_depth: u32,
    /// A console wave64 program in host waves of 32: the LDS dword counting the console threads
    /// handed to host waves (`wave_base`), and the base made in the entry block.
    halves: Option<u32>,
    wave_base: Option<V>,
    reservation: Option<(V, V, V)>,
    /// Vertex and mesh outputs holding 16-bit values: row, whether two per
    /// dword, and the row packed after it.
    half_outputs: &'a HashMap<u8, (bool, Option<u8>)>,
    /// How lane masks become data.
    mask_data: MaskData,
    /// The instruction being lowered may read lane masks as data.
    mask_ok: bool,
    /// Ballots of masks read as data, by low dword: (low, high).
    ballots: FxHashMap<Value, (V, V)>,
    /// Masks whose ballot is being built: a mask whose lane bit needs its
    /// own value as a number (an opaque mask keyed by a dword it shares
    /// with another) would otherwise recurse until the stack overflows.
    balloting: HashSet<Value>,
    /// Block writing each value.
    def_block: &'a FxHashMap<Value, usize>,
    /// IR block being lowered.
    cur_ir: usize,
    /// The console instruction being lowered: its block and index there.
    cur_site: (usize, usize),
    /// [`with_console_branches`]: the VGPR values made of scalars ([`scalar_made`]), the number
    /// each was made as (the same in every lane of the console wave), and the joins of such
    /// numbers still to fill (the phi, the IR block and its phi).
    made_of: Made,
    made: FxHashMap<Value, V>,
    made_phis: Vec<(V, usize, usize)>,
    /// An instruction is being evaluated for every lane, whatever EXEC ([`Self::make`]).
    unguarded: bool,
    /// Index of the instruction being lowered in its IR block.
    cur_inst: usize,
    /// With `exchange` and [`with_made`]: the values made of scalars alone and the first-lane
    /// reads they serve ([`super::made`]).
    scalars: super::made::Made,
    /// For the values of `scalars`: what the scalars make, computed by every thread whether or
    /// not its lane is in EXEC (the instruction's result before its guard picks between it
    /// and the register's old value).
    free: FxHashMap<Value, V>,
    /// The instruction being lowered is one of `scalars`: its VGPR operands are read as what
    /// the scalars make ([`Self::get`]).
    free_on: bool,
    /// The joins of `free` values, filled like the other joins: (phi, IR block, phi index).
    free_phis: Vec<(V, usize, usize)>,
    /// Lane masks (low dwords) written by a compare of `scalars.compares` lowered that way:
    /// `lane_bits` holds the compare's answer for them in every thread.
    free_bits: HashSet<Value>,
    /// Whole-wave sections by block and start index.
    sections: HashMap<usize, HashMap<usize, super::wave::Section>>,
    /// Values written in a section that code outside it reads.
    section_out: HashSet<Value>,
    /// The program's constant table (the code from the first byte read
    /// through `s_getpc_b64` on): global, first byte, dwords.
    code_table: Option<(V, u32, u32)>,
    /// Loop headers' iteration counters (see [`LOOP_LIMIT`]): the phi by
    /// IR block, and its incoming (value, DXIL block) pairs.
    counters: HashMap<usize, (V, Vec<(V, usize)>)>,
    /// Loop headers (of [`Self::counters`]) whose loop holds a whole-wave section
    /// (`super::wave::sections`): a waterfall over the wave's values, which ends once each value
    /// is served, at most once a value. `Self::iteration_limit` gives these the compute limit
    /// in every stage.
    wave_loops: HashSet<usize>,
    /// `PALMLINE_LOOP_EXIT` ([`super::loop_exit`]): latches (IR blocks that only jump back to a
    /// counted header) whose one predecessor counted the iteration and folded the limit into
    /// its own exit branch ([`Self::folded_latch`]), with the count they carry back.
    latch_next: HashMap<usize, V>,
    /// `by_hash::GROUP_SCANS`: loops whose limit is taken at their one exit test
    /// ([`lane_analysis::guard_exits`]), by test block: (header, the block the test leaves to);
    /// and by header, the count such a test carries back along the latch.
    folds: HashMap<usize, (usize, usize)>,
    fold_next: HashMap<usize, V>,
    /// The invocation's loop budget ([`super::loop_budget`]): its counter, once a counted back
    /// edge spent from it, and the DXIL blocks that spend from it.
    budget: Option<V>,
    budget_latches: Vec<usize>,
    /// The block a loop stopped by [`LOOP_LIMIT`] leaves the program from.
    abort: Option<usize>,
    /// What is overridden for this one program ([`super::by_hash`]).
    rules: super::by_hash::Rules,
    /// IR blocks in which the lowering put a group barrier.
    meets: Vec<usize>,
    /// The branches a stripped form left out ([`crate::ir::left`]): where the console's
    /// wave leaves (or skips a region) when it has no lane left, and every lane goes on
    /// here. See [`Self::gone`].
    left: &'a [crate::ir::Left],
    /// Per IR block: the innermost of `left` whose region holds it.
    inner: Vec<Option<usize>>,
    /// Per IR block: the way a wave with no lane left takes at its branch
    /// ([`crate::ir::ways`]).
    ways: Vec<Option<crate::ir::Way>>,
    /// Per branch of `left` asked so far: [`Gone`].
    gone: HashMap<usize, Gone>,
    /// The branches of `left` (by block) where the whole thread group answers together.
    ask: &'a HashSet<usize>,
    /// The branches of `left` (by block) behind which a lane leaves loops only with its
    /// wave ([`Self::exit`]).
    together: &'a HashSet<usize>,
    /// The branches of `ask` where each console wave of the group answers for itself
    /// ([`Self::gone`]).
    wavewise: &'a HashSet<usize>,
    /// The first of the LDS dwords the host waves of a group answer through, one each.
    gone_slot: Option<u32>,
    /// This thread's dword of those (made in the entry block).
    gone_own: Option<V>,
    /// `by_hash::GROUP_SCANS`: the first LDS dword of the slots wave reductions go through
    /// ([`Self::lds_reduction`]), the console wave's width, and the blocks where they do
    /// ([`lane_analysis::scan_blocks`]).
    scan: Option<(u32, u32, Vec<bool>)>,
    /// `by_hash::GROUP_SCANS`: the LDS dwords the console allocates and the values made from the
    /// group id ([`lane_analysis::group_derived`]): an LDS address among them stays inside.
    bounds: Option<(u32, HashSet<Value>)>,
    /// Per IR block: every lane runs it ([`all_lane_blocks`]); with `left` only.
    every: &'a Option<Vec<bool>>,
    /// Each [`Atom::QuadLive`] as its kill's branch takes it ([`Self::quad_live`]), and
    /// those taken as true there.
    quad_live: HashMap<Value, V>,
    quad_live_on: HashSet<Value>,
    /// [`quad_blocks`], made at the first kill.
    quad_whole: Option<Option<Vec<bool>>>,
    /// A pixel lane's position in its quad, once asked ([`Self::quad_position`]).
    quad_pos: Option<V>,
    /// [`all_lane_blocks`], made at a compute program's first sample with derivatives
    /// ([`Self::quad_lanes`]).
    quad_every: Option<Option<Vec<bool>>>,
    /// Loads being lowered behind `gone`: see [`Span`].
    span: Option<Span>,
    /// A guard and "the wave is not gone" together, by DXIL block and guard.
    live_guards: HashMap<(usize, V), V>,
    /// The tracked MODE fields on entry to each IR block and at the current instruction.
    float_modes: &'a [FloatMode],
    float_mode: FloatMode,
    ieee: &'a IeeeUses,
    /// The queries of the sites with a candidate body, by site ordinal
    /// ([`rayquery::OpenQuery`]).
    ray_queries: HashMap<u32, rayquery::OpenQuery>,
    /// The [`super::shader::USER_ZERO`] dword once loaded, and whether it is
    /// being loaded (`user_at` in `inputs.rs`).
    user_zero: Option<V>,
    user_zero_loading: bool,
}

/// Whether MODE.IEEE is known at compilation, defined by the running program,
/// or may still have the unknown initial setting of the guest wave.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum IeeeMode {
    #[default]
    Unknown,
    Fixed(bool),
    Runtime,
}

impl IeeeMode {
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            (Self::Fixed(a), Self::Fixed(b)) if a == b => Self::Fixed(a),
            _ => Self::Runtime,
        }
    }
}

/// MODE fields tracked independently of one another.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct FloatMode {
    /// Bits 3:2, with 0 for round-nearest-even and 3 for round-toward-zero.
    round16: Option<u8>,
    /// Bit 9, currently used by V_MED3_F32's ordered reduction on NaNs.
    ieee: IeeeMode,
}

impl FloatMode {
    // The title's FLOAT_MODE starts with nearest-even rounding (0xC0 at +0x44).
    // The guest's initial IEEE bit is unknown.
    const INITIAL: Self = Self {
        round16: Some(0),
        ieee: IeeeMode::Unknown,
    };

    fn after(mut self, inst: &Inst) -> Self {
        match (inst.name(), &inst.fields) {
            ("s_round_mode", Fields::Sopp { imm }) => self.round16 = Some((imm >> 2 & 3) as u8),
            (
                "s_setreg_imm32_b32" | "s_setreg_b32",
                Fields::Sop { src, imm: Some(h), .. },
            ) => {
                let Some(bits) = mode_bits(*h) else { return self };
                let literal = match src.first() {
                    Some(&Operand::Literal(x)) => Some(x),
                    _ => None,
                };
                if bits.start < 4 && bits.end > 2 {
                    self.round16 = if bits.start <= 2 && bits.end >= 4 {
                        literal.map(|x| (x >> (2 - bits.start) & 3) as u8)
                    } else {
                        None
                    };
                }
                if bits.contains(&MODE_IEEE) {
                    self.ieee = literal
                        .map_or(IeeeMode::Runtime, |x| IeeeMode::Fixed(x >> (MODE_IEEE - bits.start) & 1 != 0));
                }
            }
            _ => {}
        }
        self
    }

    fn join(self, other: Self) -> Self {
        Self {
            round16: if self.round16 == other.round16 { self.round16 } else { None },
            ieee: self.ieee.join(other.ieee),
        }
    }
}

/// The MODE fields at each block's entry. Different known IEEE values are joined at
/// runtime. A path with unknown initial mode cannot supply that value.
fn float_modes(p: &Program) -> Vec<FloatMode> {
    // None: not reached yet.
    let mut entry = vec![None; p.blocks.len()];
    entry[0] = Some(FloatMode::INITIAL);
    let order = crate::ir::reverse_postorder(&p.blocks);
    loop {
        let mut changed = false;
        for &b in &order {
            let Some(mut m) = entry[b] else { continue };
            for inst in &p.blocks[b].insts {
                m = m.after(inst);
            }
            for s in p.blocks[b].exit.successors() {
                let new = Some(entry[s].map_or(m, |old| old.join(m)));
                if entry[s] != new {
                    entry[s] = new;
                    changed = true;
                }
            }
        }
        if !changed {
            return entry.into_iter().map(Option::unwrap_or_default).collect();
        }
    }
}

#[derive(Default)]
struct IeeeUses {
    /// Values that need a DXIL representation, including incoming phi values.
    runtime: HashSet<Value>,
    /// Runtime consumers and observed reads of a statically known bit.
    reads: HashSet<Site>,
    /// Whether graphics stages can retry without needing a MODE value for MED3.
    runtime_med3: bool,
}

impl IeeeUses {
    fn find(
        p: &Program,
        entry: &[FloatMode],
        phi_at: &FxHashMap<Value, (usize, usize)>,
        readers: &Readers,
        enable_runtime_med3: bool,
    ) -> Self {
        let mut result = Self::default();
        let mut pending = Vec::new();
        for (b, (block, mut mode)) in p.blocks.iter().zip(entry.iter().copied()).enumerate() {
            for (i, inst) in block.insts.iter().enumerate() {
                if let Some(value) = inst.read(Reg::ModeIeee)
                    && inst.writes.iter().any(|&(_, v)| readers.has_read(v))
                {
                    let readback = inst.name() == "s_getreg_b32";
                    match mode.ieee {
                        IeeeMode::Runtime if readback || enable_runtime_med3 => {
                            pending.push(value);
                            result.reads.insert((b, i));
                            result.runtime_med3 |= !readback;
                        }
                        IeeeMode::Fixed(_) if readback => {
                            result.reads.insert((b, i));
                        }
                        _ => {}
                    }
                }
                mode = mode.after(inst);
            }
        }
        while let Some(value) = pending.pop() {
            if result.runtime.insert(value)
                && let Some(&(b, i)) = phi_at.get(&value)
            {
                pending.extend(&p.blocks[b].phis[i].args);
            }
        }
        result
    }
}

/// Branches whose host lanes may part. MODE is the guest wave's own bit, so these branches
/// must keep the wave together even when they only select a source of a later MODE write.
pub(super) fn ieee_lane_branches(st: &Structured) -> impl Iterator<Item = usize> + '_ {
    st.exits.iter().enumerate().filter_map(|(b, exit)| {
        let LaneExit::Branch { when, .. } = *exit else { return None };
        is_lane_branch(st, b, when).then_some(b)
    })
}

pub(super) const IEEE_WAVE: Why = "MODE.IEEE without full guest-wave control flow";

#[cfg(test)]
pub(super) mod int_image_load_tests {
    use crate::native::{
        ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
    };
    use crate::{io, ir, resource, structure};

    const S_ENDPGM: u32 = 0xBF81_0000;

    const fn s_mov_b32(sdst: u8, src0: u8) -> u32 {
        0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0 as u32
    }

    const fn s_load_dwordx4(dst: u8, base: u8) -> [u32; 2] {
        [
            0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1),
            125 << 25,
        ]
    }

    const fn s_load_dwordx8(dst: u8, base: u8) -> [u32; 2] {
        [
            0x3D << 26 | 0x03 << 18 | (dst as u32) << 6 | (base as u32 >> 1),
            125 << 25,
        ]
    }

    const fn vop1(op: u16, vdst: u8, src0: u16) -> u32 {
        0x7E00_0000 | (vdst as u32) << 17 | (op as u32) << 9 | (src0 as u32 & 0x1FF)
    }

    const fn vop2(op: u8, vdst: u8, vsrc1: u8, src0: u16) -> u32 {
        (op as u32) << 25 | (vdst as u32) << 17 | (vsrc1 as u32) << 9 | (src0 as u32 & 0x1FF)
    }

    const fn vop3(op: u16, vdst: u8, src0: u16, src1: u16, src2: u16) -> [u32; 2] {
        [
            0x35 << 26 | (op as u32 & 0x3FF) << 16 | vdst as u32,
            (src2 as u32 & 0x1FF) << 18 | (src1 as u32 & 0x1FF) << 9 | (src0 as u32 & 0x1FF),
        ]
    }

    const fn s_cmp_eq_u32(src0: u8, src1: u8) -> u32 {
        0xBF00_0000 | 0x06 << 16 | (src1 as u32) << 8 | src0 as u32
    }

    const fn s_cbranch_scc0(rel_dwords: i16) -> u32 {
        0xBF80_0000 | 0x04 << 16 | (rel_dwords as u16) as u32
    }

    const fn image_load_2d(vdata: u8, vaddr: u8, srsrc: u8, dmask: u8) -> [u32; 2] {
        [
            0x3C << 26 | (dmask as u32 & 0xF) << 8 | 1 << 3,
            ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8 | vaddr as u32,
        ]
    }

    const fn image_load_mip_2d(vdata: u8, vaddr: u8, srsrc: u8, dmask: u8) -> [u32; 2] {
        [
            0x3C << 26 | 1 << 18 | (dmask as u32 & 0xF) << 8 | 1 << 3,
            ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8 | vaddr as u32,
        ]
    }

    const fn buffer_store_dword(vdata: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
        [
            0x38 << 26 | 0x1C << 18 | (byte_off as u32 & 0xFFF),
            0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8,
        ]
    }

    fn emit_image_load_cs_with(load: [u32; 2], body: &[u32]) -> Vec<u8> {
        lower_image_load_cs_with(load, body).dxil
    }

    fn lower_image_load_cs_with(load: [u32; 2], body: &[u32]) -> super::Lowered {
        lower_image_cs_with(&[], load, body)
    }

    fn lower_image_cs_with(prelude: &[u32], image: [u32; 2], body: &[u32]) -> super::Lowered {
        let native = image_program(&[prelude, &image, body].concat());
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        lower_image_program(&native, &p)
    }

    fn image_program(body: &[u32]) -> NativeProgram {
        // s0..s3: root constants -> v1..v4 (v1,v2 = 2D coords, v3 = mip/aux, v4 = aux2)
        // s4: UAV output table -> s[8:11]
        // s6: SRV image table  -> s[16:23]
        let mut words = vec![s_mov_b32(5, 0x80), s_mov_b32(7, 0x80)];
        words.extend_from_slice(&s_load_dwordx4(8, 4));
        words.extend_from_slice(&s_load_dwordx8(16, 6));
        for i in 0..4u8 {
            words.push(vop1(0x001, i + 1, i as u16));
        }
        words.extend_from_slice(body);
        words.extend_from_slice(&buffer_store_dword(0, 8, 0));
        words.push(S_ENDPGM);

        NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 8,
            layout: vec![
                RootParam {
                    root: RootType::Constants,
                    table_offset_dwords: 0,
                    sgprs: 4,
                    base_register: 0,
                    user_data: 0,
                    slot: 0,
                },
                RootParam {
                    root: RootType::Table,
                    table_offset_dwords: 0,
                    sgprs: 1,
                    base_register: 0,
                    user_data: 4,
                    slot: 1,
                },
                RootParam {
                    root: RootType::Table,
                    table_offset_dwords: 0,
                    sgprs: 1,
                    base_register: 0,
                    user_data: 6,
                    slot: 2,
                },
            ],
            used: vec![
                UsedResource {
                    kind: ResourceType::Uav,
                    root: RootType::Table,
                    table_offset_dwords: 0,
                    lower_bound: 0,
                    stride: 0,
                    dwords: 4,
                    user_data: 4,
                    slot: 1,
                },
                UsedResource {
                    kind: ResourceType::Srv,
                    root: RootType::Table,
                    table_offset_dwords: 0,
                    lower_bound: 0,
                    stride: 0,
                    dwords: 8,
                    user_data: 6,
                    slot: 2,
                },
            ],
            io: StageIo::Cs(ComputeIo {
                rsrc2: 7 << 1,
                threads: [1, 1, 1],
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        }
    }

    fn with_compute_lower(f: impl FnOnce(&mut super::Lower<'_>)) {
        let native = image_program(&[]);
        let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
        let st = structure::structure(&p).unwrap();
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
        let io = io::raise(&p, &native).unwrap();
        let parts = super::Parts {
            native: &native, p: &p, st: &st, io: &io, res: &res,
            inputs: vec![], outputs: vec![], prims: vec![], mesh_stride: 0,
        };
        let fixed = super::Fixed::new(&parts);
        let empty = Default::default();
        let bad = Default::default();
        let mut l = super::Lower::new(&parts, &fixed, &fixed.ieee, &bad, &empty, &empty, &empty);
        l.cur = l.s.entry;
        f(&mut l);
    }

    #[test]
    fn idle_multi_word_reads_branch_only_around_loads() {
        with_compute_lower(|l| {
            l.s.lds_dwords = 2;
            let lds = l.s.lds();
            let ptrs = [0, 1].map(|k| {
                let index = l.s.m.i32(k);
                l.s.m.element(l.cur, lds, index)
            });
            let g = l.s.m.bool(true);
            let start = l.cur;
            assert_eq!(l.guarded_lds_words(g, &ptrs).len(), 2);
            l.s.m.terminate(l.cur, super::Term::Ret);
            let Some(super::Term::CondBr(_, read, join)) = l.s.m.term(start) else { panic!("guard") };
            assert_eq!(join, l.cur);
            assert!(matches!(l.s.m.term(read), Some(super::Term::Br(b)) if b == join));
            let text = l.s.m.listing();
            assert_eq!(text.matches("Load(").count(), 2, "{text}");
            assert_eq!(text.matches("Phi(").count(), 2, "{text}");
        });
    }

    #[test]
    fn aligned_dynamic_cbv_row_uses_one_load_and_four_components() {
        with_compute_lower(|l| {
            let h = l.s.root_cbv_handle(1);
            let x = l.s.op(l.cur, "waveGetLaneIndex", super::Attr::ReadOnly, l.s.t.i32, 111, &[]);
            let shift = l.s.m.i32(4);
            let addr = l.s.m.bin(l.cur, super::Bin::Shl, x, shift);
            assert_eq!(l.s.m.known_align(addr, 12), 16);
            l.aligned_cbv_words(h, addr);
            l.s.m.terminate(l.cur, super::Term::Ret);
            let text = l.s.m.listing();
            assert_eq!(text.matches("[Int(59),").count(), 1, "{text}");
            assert_eq!(text.matches("Extract(").count(), 4, "{text}");
            assert!(!text.contains("Select("));
        });
    }

    #[test]
    fn wide_root_loads_require_srv_alignment_and_full_bounds() {
        with_compute_lower(|l| {
            let srv = l.s.root_srv_handle(1);
            let uav = l.s.root_uav_handle(2);
            let aligned = l.s.m.i32(16);
            let unaligned = l.s.m.i32(12);
            for n in 2..=4 {
                assert!(l.wide_root_load(srv, aligned, n, true).is_some());
                assert!(l.wide_root_load(uav, aligned, n, true).is_none());
                assert!(l.wide_root_load(srv, unaligned, n, true).is_none());
                assert!(l.wide_root_load(srv, aligned, n, false).is_none());
            }
            l.s.m.terminate(l.cur, super::Term::Ret);
            let text = l.s.m.listing();
            for mask in [3, 7, 15] {
                assert!(text.contains(&format!("Int({mask}), Int(4)]")), "{text}");
            }
        });
    }

    #[test]
    fn wave_base_guards_reservations_and_assigns_the_partial_tail() {
        for threads in [64, 80] {
            with_compute_lower(|l| {
                l.s.threads = Some([threads, 1, 1]);
                l.s.lds_dwords = 1;
                l.halves = Some(0);
                let base = l.wave_base().unwrap();
                assert_eq!(l.wave_base(), Some(base));
                let (ptr, old, reserve) = l.reservation.unwrap();
                l.s.m.terminate(l.cur, super::Term::Ret);
                l.s.m.guard_wave_counter(ptr, old, reserve).unwrap();
                let m = &l.s.m;
                use crate::emit::bitcode::Op;
                let has_op = |b: usize, code: i64| m.block_body(b).iter().any(|&i| m.dx_op_code(i) == Some(code));
                let has_atomic = |b: usize| m.block_body(b).iter().any(|&i| matches!(m.inst_op(i), Op::AtomicRmw(..)));
                assert_eq!(has_op(0, 116), threads == 80, "partial-wave ballot must stay in entry block");
                let Some(super::Term::CondBr(_, clear, sync)) = m.term(0) else { panic!("clear branch") };
                assert!(m.block_body(clear).iter().any(|&i| matches!(m.inst_op(i), Op::Store(p, _) if *p == ptr)));
                assert!(matches!(m.term(clear), Some(super::Term::Br(b)) if b == sync));
                assert!(has_op(sync, 80), "sync barrier missing");
                assert!(!has_op(sync, 116), "ballot moved past leader split");
                assert!(!has_atomic(0) && !has_atomic(clear) && !has_atomic(sync));
                let Some(super::Term::CondBr(r, take, join)) = m.term(sync) else { panic!("reserve branch") };
                assert_eq!(r, reserve);
                let &[atomic_id] = m.block_body(take) else { panic!("expected single atomic in take block") };
                let Op::AtomicRmw(crate::emit::bitcode::Rmw::Add, p, step) = m.inst_op(atomic_id) else { panic!("expected AtomicRmw Add") };
                assert_eq!(*p, ptr);
                assert_eq!(m.int_k(*step), Some((32, 32)));
                assert!(matches!(m.term(take), Some(super::Term::Br(b)) if b == join));
                assert!(!has_atomic(join));
                let &[old_id] = m.block_phis(join) else { panic!("expected single phi in join block") };
                assert_eq!(super::V::Inst(old_id), old);
                let Op::Phi(edges) = m.inst_op(old_id) else { panic!("expected Phi") };
                assert_eq!(edges.len(), 2);
                assert_eq!(edges[0].1, sync);
                assert_eq!(m.int_k(edges[0].0), Some((32, 0)));
                assert_eq!(edges[1], (super::V::Inst(atomic_id), take));
                let first_join = m.block_body(join)[0];
                assert_eq!(m.dx_op_code(first_join), Some(118), "waveReadLaneFirst must follow join");
                let Op::Call(_, args) = m.inst_op(first_join) else { panic!("expected call") };
                assert_eq!(args.get(1).copied(), Some(old));
                let text = m.listing();
                assert_eq!(text.contains("Int(64)"), threads == 80, "{text}");
                assert_eq!(text.matches("Select(").count(), if threads == 80 { 2 } else { 0 });
            });
        }
    }

    #[test]
    fn guard_wave_counter_returns_error_on_missing_markers() {
        with_compute_lower(|l| {
            let lds = l.s.lds();
            let k = l.s.m.i32(0);
            let ptr = l.s.m.element(l.cur, lds, k);
            let yes = l.s.m.bool(true);
            let non_inst = l.s.m.i32(0);
            assert!(l.s.m.guard_wave_counter(ptr, non_inst, yes).is_err());
            let old = l.s.m.atomic(l.cur, crate::emit::bitcode::Rmw::Add, ptr, k);
            assert!(l.s.m.guard_wave_counter(ptr, old, yes).is_err());
            l.s.m.store(l.cur, ptr, k);
            assert!(l.s.m.guard_wave_counter(ptr, old, yes).is_err());
            assert_eq!(l.s.m.block_count(), 1);
        });
    }

    #[test]
    fn directory_reuse_stops_at_page_edges_and_handles_dynamic_alignment() {
        with_compute_lower(|l| {
            let x = l.s.op(l.cur, "waveGetLaneIndex", super::Attr::ReadOnly, l.s.t.i32, 111, &[]);
            for words in [4, 8, 16] {
                let bytes = 4 * u32::from(words);
                let last = l.s.m.i32(65536 - bytes);
                let crossing = l.s.m.i32(65540 - bytes);
                assert!(l.s.m.single_page(last, words));
                assert!(!l.s.m.single_page(crossing, words));
                let shift = l.s.m.i32(bytes.trailing_zeros());
                let aligned = l.s.m.bin(l.cur, super::Bin::Shl, x, shift);
                assert!(l.s.m.single_page(aligned, words));
                assert!(!l.s.m.single_page(x, words));
            }
        });
    }

    #[test]
    fn uav_fences_propagate_through_joins_and_back_edges() {
        let native = image_program(&[]);
        let mut p = ir::build(&native.code, false, native.vgprs).unwrap();
        let access = p.blocks[0].clone();
        let mut clean = access.clone();
        clean.insts.clear();
        p.blocks = vec![clean.clone(), access, clean.clone(), clean];
        p.blocks[0].exit = ir::Exit::Branch { taken: 1, not_taken: 2 };
        p.blocks[1].exit = ir::Exit::Jump(3);
        p.blocks[2].exit = ir::Exit::Jump(3);
        p.blocks[3].exit = ir::Exit::End;
        p.blocks[0].preds = vec![];
        p.blocks[1].preds = vec![0];
        p.blocks[2].preds = vec![0];
        p.blocks[3].preds = vec![1, 2];
        let st = structure::structure(&p).unwrap();
        let first = super::uav_regions(&p, &st);
        assert!(first[1] > 0 && first[1] < p.blocks[1].insts.len());
        assert_eq!(first, [usize::MAX, first[1], usize::MAX, 0]);
        p.blocks[3].exit = ir::Exit::Jump(0);
        p.blocks[0].preds = vec![3];
        let st = structure::structure(&p).unwrap();
        assert_eq!(super::uav_regions(&p, &st), [0; 4]);
    }

    const S_BARRIER: u32 = 0xBF8A_0000;

    const fn s_branch(rel_dwords: i16) -> u32 {
        0xBF82_0000 | (rel_dwords as u16) as u32
    }

    const fn buffer_load_dword(vdst: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
        [
            0x38 << 26 | 0x0C << 18 | (byte_off as u32 & 0xFFF),
            0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdst as u32) << 8,
        ]
    }

    fn lower_uav_barrier_modes(body: &[u32]) -> Vec<u32> {
        let mut words = vec![vop1(0x001, 0, 0)];
        words.extend_from_slice(body);
        let mut native = image_program(&[]);
        native.io = StageIo::Cs(ComputeIo { rsrc2: 7 << 1, threads: [64, 1, 1] });
        native.code = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        lower_image_program(&native, &p).barrier_modes
    }

    #[test]
    fn s_barrier_modes_match_uav_reachability_and_branch_safety() {
        let ld_uav = s_load_dwordx4(8, 4);
        let st_buf = buffer_store_dword(0, 8, 0);
        let ld_buf = buffer_load_dword(0, 8, 0);

        let before = [S_BARRIER, s_mov_b32(5, 0x80), ld_uav[0], ld_uav[1], st_buf[0], st_buf[1], S_ENDPGM];
        assert_eq!(lower_uav_barrier_modes(&before), vec![1 | 8], "before any access");

        let after = [s_mov_b32(5, 0x80), ld_uav[0], ld_uav[1], st_buf[0], st_buf[1], S_BARRIER, S_ENDPGM];
        assert_eq!(lower_uav_barrier_modes(&after), vec![1 | 2 | 8], "after a UAV store");

        let both = [S_BARRIER, s_mov_b32(5, 0x80), ld_uav[0], ld_uav[1], st_buf[0], st_buf[1], S_BARRIER, S_ENDPGM];
        assert_eq!(lower_uav_barrier_modes(&both), vec![1 | 8, 1 | 2 | 8], "before and after store");

        let loop_top = [
            s_mov_b32(5, 0x80),
            S_BARRIER,
            ld_uav[0], ld_uav[1],
            st_buf[0], st_buf[1],
            s_cmp_eq_u32(0, 128),
            s_cbranch_scc0(-7),
            S_ENDPGM,
        ];
        assert_eq!(lower_uav_barrier_modes(&loop_top), vec![1 | 2 | 8], "loop top with store in body");

        let divergent = [
            s_mov_b32(5, 0x80),
            s_cmp_eq_u32(0, 128),
            s_cbranch_scc0(6),
            ld_uav[0], ld_uav[1],
            st_buf[0], st_buf[1],
            S_BARRIER,
            s_branch(5),
            S_BARRIER,
            ld_uav[0], ld_uav[1],
            ld_buf[0], ld_buf[1],
            S_ENDPGM,
        ];
        assert_eq!(lower_uav_barrier_modes(&divergent), vec![1 | 2 | 8, 1 | 2 | 8], "divergent branches must fence both barriers");
    }

    fn lower_image_program(native: &NativeProgram, p: &ir::Program) -> super::Lowered {
        let st = structure::structure(p).expect("structure");
        let res = resource::track(p, &native.layout, native.stage, Some(&st))
            .expect("resource::track");
        let stage_io = io::raise(p, native).expect("io::raise");
        super::lower(&super::Parts {
            native,
            p,
            st: &st,
            io: &stage_io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        })
        .expect("lower")
    }

    /// A wave64 clustered-light waterfall. Each lane offers its next item (v6) until it
    /// reaches its count (v1). Only live lanes contribute to the minimum. Matching lanes
    /// advance, and the loop ends when the minimum is the identity.
    fn waterfall_min() -> Vec<u32> {
        let mut words = vec![
            0xBEAC_047E,          // s_mov_b64 s[44:45], exec  (the live lanes)
            0xBEFE_0A7E,          // s_wqm_b64 exec, exec      (helpers join)
            vop1(0x001, 6, 128),  // v_mov_b32 v6, 0           (this lane's next item)
            vop1(0x001, 10, 129), // v_mov_b32 v10, 1
        ];
        let head = words.len();
        words.extend([
            0x7C00_0000 | 0xC4 << 17 | 6 << 9 | 257, // v_cmp_gt_u32 vcc, v1, v6: items left
            vop2(0x01, 7, 6, 0xC1),                  // v_cndmask_b32 v7, -1, v6, vcc
        ]);
        wave_min(&mut words);
        words.push(s_cmp_eq_u32(2, 0xC1)); // s_cmp_eq_u32 s2, -1
        let exit_branch = words.len();
        words.extend([
            0xBF85_0000,                           // s_cbranch_scc1 out (patched below)
            0x7C00_0000 | 0xC2 << 17 | 7 << 9 | 2, // v_cmp_eq_u32 vcc, s2, v7: this lane's item
            vop2(0x01, 9, 10, 128),                // v_cndmask_b32 v9, 0, v10, vcc
            vop2(0x25, 6, 9, 256 + 6),             // v_add_nc_u32 v6, v6, v9
        ]);
        let back = head as i32 - (words.len() as i32 + 1);
        words.push(0xBF82_0000 | (back as u16) as u32); // s_branch head
        words[exit_branch] |= (words.len() - exit_branch - 1) as u32;
        words.push(vop1(0x001, 0, 256 + 6)); // v_mov_b32 v0, v6 (stored)
        words
    }

    /// Reduce v7 to s2, with -1 for lanes outside the saved live mask.
    fn wave_min(words: &mut Vec<u32>) {
        words.extend([
            0xBE80_25C1, // s_or_saveexec_b64 s[0:1], -1
            0x8782_002C, // s_and_b64 s[2:3], s[44:45], s[0:1]
        ]);
        words.extend(vop3(0x101, 5, 0xC1, 256 + 7, 2)); // v_cndmask_b32 v5, -1, v7, s[2:3]
        // v_min_u32 v5, v5, v5 dpp8:[1,0,3,2,5,4,7,6] / [2,2,0,0,6,6,4,4] / [4,4,4,4,0,0,0,0]
        for sel in [
            [1, 0, 3, 2, 5, 4, 7, 6],
            [2, 2, 0, 0, 6, 6, 4, 4],
            [4, 4, 4, 4, 0, 0, 0, 0],
        ] {
            let sel = sel
                .iter()
                .enumerate()
                .fold(0u32, |a, (i, &l)| a | l << (3 * i));
            words.extend([vop2(0x13, 5, 5, 0xE9), sel << 8 | 5]);
        }
        // v_min_u32 v5, v5, v5 row_mirror bound_ctrl:1
        words.extend([
            vop2(0x13, 5, 5, 0xFA),
            0xF << 28 | 0xF << 24 | 1 << 19 | 0x140 << 8 | 5,
        ]);
        words.extend(vop3(0x378, 8, 256 + 5, 128, 128)); // v_permlanex16_b32 v8, v5, 0, 0
        words.push(vop2(0x13, 5, 5, 256 + 8)); // v_min_u32 v5, v8, v5
        words.extend(vop3(0x360, 2, 256 + 5, 128 + 32, 0)); // v_readlane_b32 s2, v5, 32
        words.push(vop2(0x13, 5, 5, 2)); // v_min_u32 v5, s2, v5
        words.extend(vop3(0x360, 2, 256 + 5, 128, 0)); // v_readlane_b32 s2, v5, 0
        words.push(0xBEFE_0400); // s_mov_b64 exec, s[0:1]
    }

    fn minimum_dxil(stage: HwStage, words: &[u32]) -> Vec<u8> {
        use crate::emit::validator::Validator;

        let mut native = image_program(words);
        native.vgprs = 16;
        native.wave64 = true;
        native.stage = stage;
        if stage == HwStage::Ps {
            native.io = StageIo::Ps {
                inputs: vec![],
                input_addr: 0,
                db_shader_control: 0,
                cb_shader_mask: 0,
                patches: vec![],
            };
        }
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let mut dxil = lower_image_program(&native, &p).dxil;
        if let Some(path) = Validator::default_path() {
            Validator::load(Some(&path))
                .expect("load DXIL validator")
                .validate(&mut dxil)
                .expect("wave minimum DXIL");
        }
        dxil
    }

    #[derive(Default)]
    struct MinimumFlow {
        // Absolute SSA ids of the operands in the emitted function.
        wave: u64,
        input: u64,
        helper: Option<u64>,
        selects: Vec<(u64, [u64; 3])>,
        equalities: Vec<[u64; 2]>,
        quad_input: Option<u64>,
    }

    fn minimum_flow(stage: HwStage, words: &[u32]) -> MinimumFlow {
        let dxil = minimum_dxil(stage, words);
        let mut flow = MinimumFlow::default();
        let mut names = std::collections::HashMap::new();
        let mut integers = std::collections::HashMap::new();
        // Module::write numbers globals, functions, constants, then non-void
        // instructions. Function operands are relative to the next value id.
        let mut id = 0;
        dxil_records(&dxil, |block, code, ops| {
            match (block, code) {
                (Some(8), 7 | 8) => id += 1,
                (Some(11), 1) => {} // SETTYPE
                (Some(11), 4) => {
                    integers.insert(id, ops[0]);
                    id += 1;
                }
                (Some(11), _) => id += 1,
                (Some(14), 1) => {
                    let name: String = ops[1..].iter().map(|&ch| ch as u8 as char).collect();
                    names.insert(ops[0], name);
                }
                (Some(12), 1 | 10 | 11) => {} // block count, return, branch
                (Some(12), _) => {
                    match code {
                        34 => match names[&(id - ops[3])].as_str() {
                            "dx.op.waveActiveOp.i32" => {
                                assert_eq!(flow.wave, 0, "expected one wave minimum");
                                // Positive integer constants are encoded as value << 1.
                                assert_eq!(integers[&(id - ops[6])], 2 << 1, "minimum");
                                assert_eq!(integers[&(id - ops[7])], 1 << 1, "unsigned");
                                flow.wave = id;
                                flow.input = id - ops[5];
                            }
                            "dx.op.isHelperLane.i1" => flow.helper = Some(id),
                            "dx.op.quadOp.i32" => flow.quad_input = Some(id - ops[5]),
                            "dx.op.rawBufferStore.i32" | "dx.op.discard" => return,
                            _ => {}
                        },
                        29 => flow.selects.push((id, [id - ops[0], id - ops[1], id - ops[2]])),
                        28 if ops[2] == 32 => flow.equalities.push([id - ops[0], id - ops[1]]),
                        _ => {}
                    }
                    id += 1;
                }
                _ => {}
            }
        });
        assert_ne!(flow.wave, 0, "missing wave minimum");
        flow
    }

    #[test]
    fn a_pixel_helper_lane_leaves_a_wave_minimum_waterfall() {
        let words = waterfall_min();
        let ps = minimum_flow(HwStage::Ps, &words);
        let helper = ps.helper.expect("pixel helper predicate");
        let &(selected, [own, live, _]) = ps.selects.iter()
            .find(|(_, [_, _, cond])| *cond == helper)
            .expect("helper predicate selects the waterfall minimum");
        // A lane offering 9 while the wave minimum is 2 must match 9 only
        // when it is a helper. Both the exit and item tests use this select.
        let values = std::collections::HashMap::from([(ps.input, 9), (ps.wave, 2)]);
        assert_eq!((values[&own], values[&live]), (9, 2));
        assert_eq!(ps.equalities.iter().filter(|args| args.contains(&selected)).count(), 2);

        let cs = minimum_flow(HwStage::Cs, &words);
        assert_eq!(cs.helper, None);
        assert_eq!(cs.equalities.iter().filter(|args| args.contains(&cs.wave)).count(), 2);
    }

    fn check_quad_minimum(mut words: Vec<u32>) {
        words.extend([
            vop1(0x001, 5, 2),    // v_mov_b32 v5, s2
            vop1(0x001, 0, 0xFA), // v_mov_b32 v0, v5 quad_perm:[1,0,3,2]
            0xF << 28 | 0xF << 24 | 0xB1 << 8 | 5,
        ]);
        let ps = minimum_flow(HwStage::Ps, &words);
        assert_eq!(ps.quad_input, Some(ps.wave), "quad read must use the wave result");
        assert_eq!(ps.helper, None);
    }

    #[test]
    fn a_quad_read_observes_the_unmodified_wave_minimum() {
        let mut words = vec![
            0xBEAC_047E,         // s_mov_b64 s[44:45], exec
            0xBEFE_0A7E,         // s_wqm_b64 exec, exec
            vop1(0x001, 7, 257), // v_mov_b32 v7, v1
        ];
        wave_min(&mut words);
        check_quad_minimum(words);
    }

    #[test]
    fn a_wave_minimum_used_as_data_after_the_waterfall_keeps_its_wave_result() {
        check_quad_minimum(waterfall_min());
    }

    /// An `image_sample_lz` (2D) through an immediate sampler is lowered with one division per
    /// spatial coordinate (the move toward the texel after an edge) only in a program
    /// `by_hash::ROUNDED_POINT_SAMPLES` names and only when the sampler rounds its point samples,
    /// so on any host, without a GPU.
    #[test]
    fn only_rounding_point_samplers_move_both_coordinates() {
        use super::super::by_hash::{Lowering, enter_lowering};

        let divisions = |listed: bool, word0, word2| {
            let lowering = Lowering { rounded_points: listed, ..Lowering::default() };
            let _lowering = enter_lowering(lowering);
            let mut sampler = Vec::new();
            for (reg, word) in [(24, word0), (25, 0), (26, word2), (27, 0)] {
                sampler.extend([s_mov_b32(reg, 0xFF), word]);
            }
            // image_sample_lz v5, v[1:2], s[16:23], s[24:27] dmask:0x1
            let sample = [0x3C << 26 | 0x27 << 18 | 1 << 8 | 1 << 3, 6 << 21 | 4 << 16 | 5 << 8 | 1];
            let lowered = lower_image_cs_with(&sampler, sample, &[vop1(0x001, 0, 256 + 5)]);
            let mut count = 0;
            dxil_records(&lowered.dxil, |block, code, operands| {
                // LLVM function block, BINOP record, fdiv of a spatial coordinate.
                if block == Some(12) && code == 2 && operands.get(2) == Some(&4) {
                    count += 1;
                }
            });
            count
        };
        let clamp = 2 | 2 << 3 | 2 << 6;
        assert_eq!(divisions(true, clamp, 0), 2);
        assert_eq!(divisions(false, clamp, 0), 0, "program not listed");
        assert_eq!(divisions(true, clamp | 1 << 27, 0), 0, "truncating sampler");
        assert_eq!(divisions(true, clamp, 1 << 20), 0, "linear magnification");
        assert_eq!(divisions(true, clamp, 1 << 22), 0, "linear minification");
        assert_eq!(divisions(true, clamp, 2 << 26), 0, "linear mip filter");
    }

    /// The program's user data and DXIL, lowered with user-data rows adding the host's zero
    /// (`wanted`) or not.
    fn lower_with_user_zero(wanted: bool) -> (Vec<super::UserData>, Vec<u8>) {
        super::TEST_USER_ZERO.set(Some(wanted));
        let lowered = lower_image_load_cs_with(image_load_2d(5, 1, 16, 1), &[vop1(0x006, 0, 256 + 5)]);
        super::TEST_USER_ZERO.set(None);
        (lowered.user_data, lowered.dxil)
    }

    #[test]
    fn user_data_rows_add_the_host_zero() {
        // When wanted, every user-data read adds the host's zero dword to its row (`USER_ZERO`):
        // the program reads several user-data dwords and asks for the zero once.
        let zero = RootType::Other(crate::emit::USER_ZERO);
        let (user_data, _) = lower_with_user_zero(true);
        assert_eq!(user_data.iter().filter(|u| u.root == zero).count(), 1, "{user_data:?}");
        assert!(user_data.iter().any(|u| u.root != zero), "{user_data:?}");
        // Otherwise the translation is the one without it: no zero dword, the same DXIL as
        // with the host's own choice for a compute program (never wanted).
        let (user_data, dxil) = lower_with_user_zero(false);
        assert!(user_data.iter().all(|u| u.root != zero), "{user_data:?}");
        assert_eq!(dxil, emit_image_load_cs_with(image_load_2d(5, 1, 16, 1), &[vop1(0x006, 0, 256 + 5)]));
    }

    /// A pixel program that reads its four root constants (user data 0 to 3, `s0..s3`) and
    /// writes them to its target, lowered on a host that is NVIDIA's (`nvidia`) or not: the
    /// stage and vendor go through `user_zero_wanted` as on a real host.
    fn lower_user_data_ps(nvidia: bool) -> super::Lowered {
        // v_mov_b32 v4..v7, s0..s3; exp mrt0 v4, v5, v6, v7 done vm
        let mut words: Vec<u32> = (0..4u8).map(|i| vop1(0x001, 4 + i, i as u16)).collect();
        words.extend_from_slice(&[0xF800_180F, 0x0706_0504, S_ENDPGM]);
        let native = NativeProgram {
            stage: HwStage::Ps,
            wave64: false,
            vgprs: 8,
            layout: vec![RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            }],
            used: Vec::new(),
            io: StageIo::Ps {
                inputs: Vec::new(),
                input_addr: 0,
                db_shader_control: 0,
                cb_shader_mask: 0xf,
                patches: Vec::new(),
            },
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))
            .expect("resource::track");
        let stage_io = io::raise(&p, &native).expect("io::raise");
        let target = super::SigElement {
            name: "SV_Target".into(),
            index: 0,
            kind: 16,
            comp: 9,
            interp: 0,
            row: Some(0),
            col: 0,
            cols: 4,
            usage: 15,
            half: false,
        };
        super::TEST_HOST_NVIDIA.set(Some(nvidia));
        let lowered = super::lower(&super::Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &stage_io,
            res: &res,
            inputs: Vec::new(),
            outputs: vec![target],
            prims: Vec::new(),
            mesh_stride: 0,
        });
        super::TEST_HOST_NVIDIA.set(None);
        lowered.expect("lower")
    }

    /// The user-data reads of `l` (its loads but the zero's own), as (row, whether the row is
    /// `row + USER_ZERO`), checking that every added value is the same one (the zero, loaded
    /// once, at a constant row).
    fn user_reads(l: &super::Lowered) -> Vec<(i64, bool)> {
        let added: std::collections::BTreeSet<_> = l.user_rows.iter().filter_map(|&(_, z)| z).collect();
        assert!(added.len() <= 1, "one zero, added to each row: {:?}", l.user_rows);
        let zero_loads = l.user_rows.iter().filter(|&&(_, z)| z.is_none()).count();
        let mut reads: Vec<_> = l.user_rows.iter().map(|&(row, z)| (row, z.is_some())).collect();
        if !added.is_empty() {
            // The zero's own load is the one at a constant row (and only that one).
            assert_eq!(zero_loads, 1, "a read left at its constant row: {:?}", l.user_rows);
            reads.retain(|&(_, adds)| adds);
        }
        reads
    }

    #[test]
    fn each_user_data_row_adds_the_host_zero() {
        // The rows themselves, not only the zero dword being asked for: with the zero wanted,
        // every user-data read of the lowered IR loads at `row + USER_ZERO`, and none does
        // without it. Without the `add` the reads would stay at the constant rows the driver
        // can see. (The IR is checked before its clean-up, which folds `0 + zero` and merges
        // equal loads, so the emitted DXIL no longer shows one `add` per read.)
        let load = |wanted| {
            super::TEST_USER_ZERO.set(Some(wanted));
            let lowered = lower_image_load_cs_with(image_load_2d(5, 1, 16, 1), &[vop1(0x006, 0, 256 + 5)]);
            super::TEST_USER_ZERO.set(None);
            lowered
        };
        let (on, off) = (load(true), load(false));
        let (on, off) = (user_reads(&on), user_reads(&off));
        let rows = |r: &[(i64, bool)]| r.iter().map(|&(row, _)| row).collect::<Vec<_>>();
        assert!(
            rows(&on).iter().collect::<std::collections::BTreeSet<_>>().len() >= 2,
            "reads on more than one row: {on:?}"
        );
        assert!(on.iter().all(|&(_, adds)| adds), "{on:?}");
        assert_eq!(rows(&on), rows(&off));
        assert!(off.iter().all(|&(_, adds)| !adds), "{off:?}");
    }

    #[test]
    fn an_nvidia_pixel_program_adds_the_host_zero_to_each_row() {
        // A graphics stage through the real predicate: on an NVIDIA host the pixel program
        // asks for the zero once and loads each of its four root constants at `row + zero`;
        // on another host it is translated as before, with no zero and no `add`.
        let zero = RootType::Other(crate::emit::USER_ZERO);
        let (nv, other) = (lower_user_data_ps(true), lower_user_data_ps(false));
        assert_eq!(nv.user_data.iter().filter(|u| u.root == zero).count(), 1, "{:?}", nv.user_data);
        assert_eq!(user_reads(&nv), [(0, true); 4], "{:?}", nv.user_rows);
        assert!(other.user_data.iter().all(|u| u.root != zero), "{:?}", other.user_data);
        assert_eq!(user_reads(&other), [(0, false); 4], "{:?}", other.user_rows);
        // The vendor alone does not turn it on for compute: the same NVIDIA predicate leaves
        // a compute program as it was.
        super::TEST_HOST_NVIDIA.set(Some(true));
        let cs = lower_image_load_cs_with(image_load_2d(5, 1, 16, 1), &[vop1(0x006, 0, 256 + 5)]);
        super::TEST_HOST_NVIDIA.set(None);
        assert!(cs.user_data.iter().all(|u| u.root != zero), "{:?}", cs.user_data);
        assert!(cs.user_rows.iter().all(|&(_, z)| z.is_none()), "{:?}", cs.user_rows);
    }

    #[test]
    fn user_zero_is_for_nvidia_graphics_stages_only() {
        for (nvidia, stage, wanted) in [
            (true, HwStage::Ps, true),
            (true, HwStage::Ms, true),
            (true, HwStage::Vs, true),
            (true, HwStage::Cs, false),
            (false, HwStage::Ps, false),
            (false, HwStage::Ms, false),
            (false, HwStage::Cs, false),
        ] {
            assert_eq!(super::user_zero_for(nvidia, stage), wanted, "nvidia {nvidia}, {stage:?}");
        }
    }

    #[test]
    fn ps_keep_waterfall_override_table() {
        for (default, override_val, expected) in [
            (false, None, false),
            (true, None, true),
            (false, Some(""), false),
            (true, Some(""), true),
            (false, Some("invalid"), false),
            (true, Some("invalid"), true),
            (false, Some("1"), true),
            (false, Some("true"), true),
            (false, Some("ON"), true),
            (true, Some("0"), false),
            (true, Some("false"), false),
            (true, Some("OFF"), false),
            (true, Some(" 0 "), false),
            (false, Some(" 1 "), true),
        ] {
            assert_eq!(
                super::ps_keep_waterfall_for(default, override_val),
                expected,
                "default={default} override={override_val:?}"
            );
        }
    }

    #[test]
    fn ps_keep_waterfall_keeps_offset_loop_in_pixel_only() {
        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                super::TEST_PS_KEEP_WATERFALL.set(None);
            }
        }
        let _guard = ResetGuard;

        const VCC_LO: u8 = 106;
        const EXEC_LO: u8 = 126;
        let s_load_dwordx8_soffset = |dst: u8, base: u8, soffset: u8| -> [u32; 2] {
            [
                0x3D << 26 | 0x03 << 18 | (dst as u32) << 6 | (base as u32 >> 1),
                (soffset as u32) << 25,
            ]
        };
        let v_cmp_eq_u32 = |src0: u16, vsrc1: u8| -> u32 {
            0x7C00_0000 | (0xC2 << 17) | ((vsrc1 as u32) << 9) | (src0 as u32 & 0x1FF)
        };
        let s_and_saveexec_b32 = |sdst: u8, src0: u8| -> u32 {
            0xBE80_0000 | ((sdst as u32) << 16) | (0x3C << 8) | (src0 as u32)
        };
        let s_xor_b32 = |sdst: u8, src0: u8, src1: u8| -> u32 {
            0x8000_0000 | (0x12 << 23) | ((sdst as u32) << 16) | ((src1 as u32) << 8) | (src0 as u32)
        };
        let s_cbranch_execnz = |rel_dwords: i16| -> u32 {
            0xBF80_0000 | (9 << 16) | (rel_dwords as u16) as u32
        };

        let run = |stage: HwStage, keep: bool| -> (resource::Resources, super::Lowered, Vec<(bool, bool)>) {
            let mut words = vec![s_mov_b32(1, 0x80)];
            if stage == HwStage::Cs {
                words.push(s_mov_b32(5, 0x80));
                words.extend_from_slice(&s_load_dwordx4(8, 4));
            }
            // Per-lane descriptor byte offset in v1 (lane_id * 32) and 2D coords in v2, v3.
            words.extend_from_slice(&vop3(0x365, 0, 193, 128, 0)); // v_mbcnt_lo_u32_b32 v0, -1, 0
            words.push(vop2(0x1A, 1, 0, 128 + 5)); // v_lshlrev_b32 v1, 5, v0
            words.push(vop1(0x001, 2, 128)); // v_mov_b32 v2, 0
            words.push(vop1(0x001, 3, 128)); // v_mov_b32 v3, 0
            words.push(s_mov_b32(20, EXEC_LO)); // save EXEC

            let loop_start = words.len();
            words.push(vop1(0x002, 22, 256 + 1)); // v_readfirstlane_b32 s22, v1
            words.push(v_cmp_eq_u32(22, 1)); // v_cmp_eq_u32 vcc_lo, s22, v1
            words.push(s_and_saveexec_b32(21, VCC_LO)); // s_and_saveexec_b32 s21, vcc_lo
            words.extend_from_slice(&s_load_dwordx8_soffset(12, 0, 22));
            words.extend_from_slice(&image_load_2d(4, 2, 12, 0xF));
            words.push(s_xor_b32(EXEC_LO, EXEC_LO, 21));
            let rel = -((words.len() + 1 - loop_start) as i16);
            words.push(s_cbranch_execnz(rel));

            words.push(s_mov_b32(EXEC_LO, 20)); // restore EXEC
            let (layout, used, io, outputs) = if stage == HwStage::Ps {
                words.extend_from_slice(&[0xF800_180F, 0x0706_0504, S_ENDPGM]);
                let target = super::SigElement {
                    name: "SV_Target".into(),
                    index: 0,
                    kind: 16,
                    comp: 9,
                    interp: 0,
                    row: Some(0),
                    col: 0,
                    cols: 4,
                    usage: 15,
                    half: false,
                };
                (
                    vec![RootParam {
                        root: RootType::Table,
                        table_offset_dwords: 0,
                        sgprs: 1,
                        base_register: 0,
                        user_data: 0,
                        slot: 0,
                    }],
                    vec![UsedResource {
                        kind: ResourceType::Srv,
                        root: RootType::Table,
                        table_offset_dwords: 0,
                        lower_bound: 0,
                        stride: 0,
                        dwords: 8,
                        user_data: 0,
                        slot: 0,
                    }],
                    StageIo::Ps {
                        inputs: Vec::new(),
                        input_addr: 0,
                        db_shader_control: 0,
                        cb_shader_mask: 0xf,
                        patches: Vec::new(),
                    },
                    vec![target],
                )
            } else {
                words.extend_from_slice(&buffer_store_dword(4, 8, 0));
                words.push(S_ENDPGM);
                (
                    vec![
                        RootParam {
                            root: RootType::Table,
                            table_offset_dwords: 0,
                            sgprs: 1,
                            base_register: 0,
                            user_data: 0,
                            slot: 0,
                        },
                        RootParam {
                            root: RootType::Table,
                            table_offset_dwords: 0,
                            sgprs: 1,
                            base_register: 0,
                            user_data: 4,
                            slot: 1,
                        },
                    ],
                    vec![
                        UsedResource {
                            kind: ResourceType::Srv,
                            root: RootType::Table,
                            table_offset_dwords: 0,
                            lower_bound: 0,
                            stride: 0,
                            dwords: 8,
                            user_data: 0,
                            slot: 0,
                        },
                        UsedResource {
                            kind: ResourceType::Uav,
                            root: RootType::Table,
                            table_offset_dwords: 0,
                            lower_bound: 0,
                            stride: 0,
                            dwords: 4,
                            user_data: 4,
                            slot: 1,
                        },
                    ],
                    StageIo::Cs(ComputeIo {
                        rsrc2: 7 << 1,
                        threads: [32, 1, 1],
                    }),
                    Vec::new(),
                )
            };

            let native = NativeProgram {
                stage,
                wave64: false,
                vgprs: 8,
                layout,
                used,
                io,
                code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
            };
            super::TEST_PS_KEEP_WATERFALL.set(Some(keep));
            let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
            let st = structure::structure(&p).expect("structure");
            let res = resource::track(&p, &native.layout, native.stage, Some(&st))
                .expect("resource::track");
            let stage_io = io::raise(&p, &native).expect("io::raise");
            super::super::shader::HEAP_HANDLES.with(|h| h.borrow_mut().clear());
            let lowered = super::lower(&super::Parts {
                native: &native,
                p: &p,
                st: &st,
                io: &stage_io,
                res: &res,
                inputs: Vec::new(),
                outputs,
                prims: Vec::new(),
                mesh_stride: 0,
            })
            .expect("lower");
            let handles = super::super::shader::HEAP_HANDLES.with(|h| h.borrow().clone());
            super::TEST_PS_KEEP_WATERFALL.set(None);
            (res, lowered, handles)
        };

        // Pixel shader, flag OFF: offset waterfall is collapsed and emits nonUniform=true.
        let (ps_off_res, ps_off_low, ps_off_handles) = run(HwStage::Ps, false);
        assert!(!ps_off_res.waterfall.loads.is_empty(), "expected collapsed PS waterfall loads with flag OFF");
        assert!(!ps_off_res.waterfall.compares.is_empty(), "expected collapsed PS waterfall compares with flag OFF");
        assert!(
            ps_off_handles.iter().any(|&(_, non_uniform)| non_uniform),
            "expected nonUniform=true heap handle with flag OFF, got {ps_off_handles:?}"
        );

        // Pixel shader, flag ON: offset waterfall loop is kept and heap handle stays uniform.
        let (ps_on_res, ps_on_low, ps_on_handles) = run(HwStage::Ps, true);
        assert!(ps_on_res.waterfall.loads.is_empty(), "expected PS offset waterfall loads kept with flag ON");
        assert!(ps_on_res.waterfall.compares.is_empty(), "expected PS offset waterfall compares kept with flag ON");
        assert!(
            !ps_on_handles.is_empty() && ps_on_handles.iter().all(|&(_, non_uniform)| !non_uniform),
            "expected all uniform heap handles with flag ON, got {ps_on_handles:?}"
        );
        assert_ne!(ps_off_low.dxil, ps_on_low.dxil, "flag OFF and ON should emit distinct DXIL");

        // Compute shader, flag ON: unaffected, still collapses the offset waterfall.
        let (cs_on_res, cs_on_low, cs_on_handles) = run(HwStage::Cs, true);
        assert!(!cs_on_res.waterfall.loads.is_empty(), "expected CS waterfall still collapsed with flag ON");
        assert!(
            cs_on_handles.iter().any(|&(_, non_uniform)| non_uniform),
            "expected CS heap handle to remain nonUniform=true with flag ON, got {cs_on_handles:?}"
        );

        if let Ok(mut v) = super::super::validator::Validator::load(
            super::super::validator::Validator::default_path().as_deref(),
        ) {
            let mut copy = ps_off_low.dxil.clone();
            v.validate(&mut copy).expect("PS flag OFF DXIL validation failed");
            let mut copy = ps_on_low.dxil.clone();
            v.validate(&mut copy).expect("PS flag ON DXIL validation failed");
            let mut copy = cs_on_low.dxil.clone();
            v.validate(&mut copy).expect("CS flag ON DXIL validation failed");
        }
    }

    fn emit_image_load_cs(body: &[u32]) -> Vec<u8> {
        emit_image_load_cs_with(image_load_2d(5, 1, 16, 1), body)
    }

    const fn hwreg(id: u32, offset: u32, width: u32) -> u32 {
        id | offset << 6 | (width - 1) << 11
    }

    const fn set_mode(offset: u32, width: u32, value: u32) -> [u32; 2] {
        [0xBA80_0000 | hwreg(1, offset, width), value]
    }

    fn med3_modes(words: &[u32]) -> Vec<super::FloatMode> {
        let code: Vec<_> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let program = ir::build(&code, false, 8).unwrap();
        let entry = super::float_modes(&program);
        let mut result = Vec::new();
        for (b, block) in program.blocks.iter().enumerate() {
            let mut mode = entry[b];
            for inst in &block.insts {
                if inst.name() == "v_med3_f32" {
                    result.push(mode);
                }
                mode = mode.after(inst);
            }
        }
        result
    }

    #[test]
    fn ieee_mode_and_half_rounding_follow_explicit_cfg_writes_independently() {
        use super::{FloatMode, IeeeMode};

        let med = vop3(0x157, 0, 257, 258, 259);
        let mut linear = med.to_vec();
        for writes in [
            set_mode(9, 1, 1),
            set_mode(2, 1, 1), // only half of the FP16 field
            [0xBFA4_000C, 0xBF80_0007], // s_round_mode 12; s_nop 7
            set_mode(4, 5, 0), // stops just before IEEE
            set_mode(8, 2, 0), // includes IEEE, leaves rounding alone
            set_mode(2, 8, 0x83), // both tracked fields
            [0xB980_0000 | hwreg(1, 9, 1), 0xBF80_0007], // MODE.IEEE from s0
        ] {
            linear.extend_from_slice(&writes);
            linear.extend_from_slice(&med);
        }
        linear.push(S_ENDPGM);
        let state = |round16, ieee| FloatMode { round16, ieee };
        let enabled = state(Some(0), IeeeMode::Fixed(true));
        let both = state(Some(3), IeeeMode::Fixed(true));
        assert_eq!(
            med3_modes(&linear),
            [FloatMode::INITIAL, enabled, state(None, IeeeMode::Fixed(true)), both, both,
                state(Some(3), IeeeMode::Fixed(false)), both, state(Some(3), IeeeMode::Runtime)]
        );

        let join = |right: [u32; 2]| {
            let left = set_mode(2, 8, 0x83);
            let words = [s_cmp_eq_u32(0, 0x80), s_cbranch_scc0(3), left[0], left[1],
                0xBF82_0002, right[0], right[1], med[0], med[1], S_ENDPGM];
            med3_modes(&words)
        };
        assert_eq!(join(set_mode(2, 8, 0x83)), [both]);
        assert_eq!(join(set_mode(2, 8, 0x03)), [state(Some(3), IeeeMode::Runtime)]);
        assert_eq!(join(set_mode(2, 8, 0x80)), [state(None, IeeeMode::Fixed(true))]);
        assert_eq!(join([0xB980_0000 | hwreg(1, 2, 8), 0xBF80_0007]), [state(None, IeeeMode::Runtime)]);
        assert_eq!(join([0xBF80_0007; 2]), [FloatMode::default()]);
    }

    #[test]
    fn ieee_mode_survives_a_live_exec_skip() {
        use crate::ir::Reg::ModeIeee;

        // execz selects the original value or the SGPR-derived value for
        // the whole wave. Both MED3 and s_getreg consume that same join.
        let mode = hwreg(1, 9, 1);
        let code = [
            0xBA80_0000 | mode, 0, // s_setreg_imm32_b32 MODE.IEEE, 0
            0x7D88_0000, // v_cmp_gt_u32 vcc, s0, v0
            0xBE8C_246A, // s_and_saveexec_b64 s[12:13], vcc
            0xBF88_0002, // s_cbranch_execz restore
            0xB983_0000 | mode, // s_setreg_b32 MODE.IEEE, s3
            0xBF80_0007, // s_nop 7
            0xBEFE_040C, // restore: s_mov_b64 exec, s[12:13]
            vop3(0x157, 0, 257, 258, 259)[0],
            vop3(0x157, 0, 257, 258, 259)[1],
            0xB906_0000 | mode, // s_getreg_b32 s6, MODE.IEEE
            S_ENDPGM,
        ];
        let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
        let program = ir::build(&bytes, true, 8).unwrap();
        let join = program.blocks.last().unwrap();
        let mode = join.phis.iter().find(|phi| phi.reg == ModeIeee).unwrap();
        assert_eq!(mode.args.len(), 2);
        for name in ["v_med3_f32", "s_getreg_b32"] {
            let read = join.insts.iter().find(|inst| inst.name() == name).unwrap();
            assert_eq!(read.read(ModeIeee), Some(mode.value));
        }
        assert!(ir::without_skips(&program, true).is_none());
    }

    #[test]
    fn explicit_ieee_med3_keeps_operand_order_with_constant_bounds() {
        let emit = |prefix: &[u32], operands: [u32; 2]| {
            let mut body = prefix.to_vec();
            body.extend_from_slice(&operands);
            emit_image_load_cs(&body)
        };
        let previous = super::set_test_host_float_bits(Some(4));
        for operands in [vop3(0x157, 0, 257, 258, 259), vop3(0x157, 0, 243, 242, 257)] {
            let untouched = emit(&[], operands);
            assert_eq!(untouched, emit(&set_mode(9, 1, 0), operands));
            let enabled = emit(&set_mode(9, 1, 1), operands);
            assert_ne!(untouched, enabled);
            assert_eq!(enabled, emit(&set_mode(8, 2, 2), operands));
        }
        let dynamic = vop3(0x157, 0, 257, 258, 259);
        let scaled = [dynamic[0], dynamic[1] | 1 << 27];
        let clamped = [dynamic[0] | 1 << 15, dynamic[1]];
        let clamped_scaled = [clamped[0], scaled[1]];
        let enabled = set_mode(9, 1, 1);
        assert_ne!(emit(&[], dynamic), emit(&[], scaled));
        assert_eq!(emit(&enabled, dynamic), emit(&enabled, scaled));
        assert_ne!(emit(&enabled, dynamic), emit(&enabled, clamped));
        assert_eq!(emit(&enabled, clamped), emit(&enabled, clamped_scaled));
        super::set_test_host_float_bits(previous);
    }

    /// Calls `record` with the enclosing block's id, the code and the operands of
    /// every record of a DXIL bitcode stream produced by `emit::bitcode::Module`
    /// (unabbreviated LLVM 3.7 records).
    fn dxil_records(
        dxil: &[u8],
        mut record: impl FnMut(Option<u64>, u64, &[u64]),
    ) {
        // Bitcode begins at the `BC\xc0\xde` magic inside the DXIL part.
        let start = dxil
            .windows(4)
            .position(|w| w == b"BC\xc0\xde")
            .expect("BC magic in DXIL");
        let bc = &dxil[start + 4..];
        struct Bits<'a> {
            data: &'a [u8],
            pos: usize,
        }
        impl Bits<'_> {
            fn read(&mut self, n: usize) -> u64 {
                let mut v = 0u64;
                for i in 0..n {
                    let byte = self.data[self.pos / 8];
                    let bit = (byte >> (self.pos % 8)) & 1;
                    v |= u64::from(bit) << i;
                    self.pos += 1;
                }
                v
            }
            fn vbr(&mut self, width: usize) -> u64 {
                let mask = (1u64 << (width - 1)) - 1;
                let mut v = 0u64;
                let mut shift = 0;
                loop {
                    let chunk = self.read(width);
                    v |= (chunk & mask) << shift;
                    if chunk >> (width - 1) == 0 {
                        return v;
                    }
                    shift += width - 1;
                }
            }
            fn align32(&mut self) {
                let rem = self.pos % 32;
                if rem != 0 {
                    self.pos += 32 - rem;
                }
            }
        }
        let mut b = Bits { data: bc, pos: 0 };
        let mut stack: Vec<(u64, usize)> = Vec::new();
        while b.pos + 2 <= bc.len() * 8 {
            let width = stack.last().map_or(2, |s| s.1);
            let abbrev = b.read(width);
            match abbrev {
                0 => {
                    b.align32();
                    if stack.pop().is_none() {
                        break;
                    }
                }
                1 => {
                    let id = b.vbr(8);
                    let new_width = b.vbr(4) as usize;
                    b.align32();
                    let _len_words = b.read(32);
                    stack.push((id, new_width));
                }
                3 => {
                    let code = b.vbr(6);
                    let n = b.vbr(6) as usize;
                    let mut ops = Vec::with_capacity(n);
                    for _ in 0..n {
                        ops.push(b.vbr(6));
                    }
                    record(stack.last().map(|s| s.0), code, &ops);
                }
                _ => break,
            }
        }
    }

    /// Binary operations in the emitted function (FUNCTION_BLOCK `INST_BINOP` records): the
    /// reciprocal correction ([`super::Lower::rcp_rounded`]) adds about twenty (its compares,
    /// casts and selects are other records).
    fn binops(dxil: &[u8]) -> usize {
        let mut n = 0;
        dxil_records(dxil, |blk, code, _| n += usize::from(blk == Some(12) && code == 2));
        n
    }

    /// larpcity/larp 9b3d8db (#3251).
    #[test]
    fn a_reciprocal_is_corrected_only_where_a_rounding_reads_it_soon() {
        const V: u16 = 256;
        let rcp = |op| vop1(op, 6, V + 1); // v6 = rcp(v1)
        let mul = vop2(0x08, 6, 2, V + 6); // v6 = v6 * v2
        let ceil = vop1(0x22, 0, V + 6); // v0 = ceil(v6)
        let mov = vop1(0x01, 0, V + 6); // v0 = v6
        let ceiled = binops(&emit_image_load_cs(&[rcp(0x2A), mul, ceil]));
        let plain = binops(&emit_image_load_cs(&[rcp(0x2A), mul, mov]));
        let far = binops(&emit_image_load_cs(&[rcp(0x2A), mul, mul, ceil]));
        let iflag = binops(&emit_image_load_cs(&[rcp(0x2B), mul, ceil]));
        // v6 = v6 * v2 + 0.5 (the literal follows the instruction)
        let mk = vop2(0x21, 6, 2, V + 6);
        let madak = binops(&emit_image_load_cs(&[rcp(0x2A), mk, 0x3F00_0000, ceil]));
        let madak_plain = binops(&emit_image_load_cs(&[rcp(0x2A), mk, 0x3F00_0000, mov]));
        // vcc = v1 > v2; v6 = vcc ? v7 : v6 around the multiply: the shape at the bug site
        let cmp = 0x7C00_0000 | 0x04 << 17 | 2 << 9 | (V + 1) as u32;
        let sel = vop2(0x01, 6, 7, V + 6);
        let selected = binops(&emit_image_load_cs(&[cmp, rcp(0x2A), sel, mul, sel, ceil]));
        let sel_plain = binops(&emit_image_load_cs(&[cmp, rcp(0x2A), sel, mul, sel, mov]));
        // The correction's own binary operations: the estimate and the check.
        const CORRECTION: usize = 21;
        assert_eq!(ceiled - plain, CORRECTION, "ceil(x * rcp(y)): {ceiled} vs {plain} binops");
        assert_eq!(selected - sel_plain, CORRECTION, "rcp, select, mul, select, ceil");
        assert!(far <= plain + 2, "two multiplies before the ceil: {far} vs {plain}");
        assert!(iflag <= plain + 2, "v_rcp_iflag_f32: {iflag} vs {plain}");
        let k = madak - madak_plain;
        assert_eq!(k, CORRECTION, "ceil(x * rcp(y) + k): {madak} vs {madak_plain}");
    }

    /// Extract symbol and named-struct strings from a DXIL bitcode stream
    /// ([`dxil_records`]).
    pub(in crate::emit) fn dxil_names(dxil: &[u8]) -> Vec<String> {
        let mut names = Vec::new();
        dxil_records(dxil, |blk, code, ops| {
            if blk == Some(14) && code == 1 && ops.len() > 1 {
                // VALUE_SYMTAB_BLOCK: [val_id, chars...]
                let s: String = ops[1..].iter().map(|&c| c as u8 as char).collect();
                names.push(s);
            } else if blk == Some(17) && code == 19 && !ops.is_empty() {
                // TYPE_BLOCK STRUCT_NAME: [chars...]
                let s: String = ops.iter().map(|&c| c as u8 as char).collect();
                names.push(s);
            }
        });
        names
    }

    /// The `and` instructions of the emitted function.
    fn dxil_ands(dxil: &[u8]) -> usize {
        let mut ands = 0;
        dxil_records(dxil, |blk, code, ops| {
            // FUNCTION_BLOCK INST_BINOP: [lhs, rhs, opcode(, flags)], opcode 10 = and
            if blk == Some(12) && code == 2 && ops.get(2) == Some(&10) {
                ands += 1;
            }
        });
        ands
    }

    /// A pixel program that writes its lane's own number to its target, as a
    /// console wave of 32 or of 64 lanes: the count of all lanes below this one
    /// in the wave's low half (`lo`), in its high half (`hi`), or in both, which
    /// is how the number of a lane of a 64-lane wave is taken.
    fn emit_lane_number_ps(wave64: bool, lo: bool, hi: bool) -> Vec<u8> {
        // (v_mbcnt_lo_u32_b32 v4, -1, 0;) (v_mbcnt_hi_u32_b32 v4, -1, 0 or v4;)
        // v_cvt_f32_u32 v4, v4; exp mrt0 v4, v4, v4, v4 done vm
        let mut words = Vec::new();
        if lo {
            words.extend_from_slice(&vop3(0x365, 4, 193, 128, 128));
        }
        if hi {
            words.extend_from_slice(&vop3(0x366, 4, 193, if lo { 256 + 4 } else { 128 }, 128));
        }
        words.extend_from_slice(&[vop1(0x006, 4, 256 + 4), 0xF800_180F, 0x0404_0404, S_ENDPGM]);
        pixel_test(&words, wave64, Vec::new(), |parts| super::lower(parts).expect("lower").dxil)
    }

    fn pixel_test<T>(
        words: &[u32],
        wave64: bool,
        layout: Vec<RootParam>,
        emit: impl FnOnce(&super::Parts) -> T,
    ) -> T {
        let native = NativeProgram {
            stage: HwStage::Ps,
            wave64,
            vgprs: 8,
            layout,
            used: Vec::new(),
            io: StageIo::Ps {
                inputs: Vec::new(),
                input_addr: 0,
                db_shader_control: 0,
                cb_shader_mask: 0xf,
                patches: Vec::new(),
            },
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))
            .expect("resource::track");
        let stage_io = io::raise(&p, &native).expect("io::raise");
        let target = super::SigElement {
            name: "SV_Target".into(),
            index: 0,
            kind: 16,
            comp: 9,
            interp: 0,
            row: Some(0),
            col: 0,
            cols: 4,
            usage: 15,
            half: false,
        };
        emit(&super::Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &stage_io,
            res: &res,
            inputs: Vec::new(),
            outputs: vec![target],
            prims: Vec::new(),
            mesh_stride: 0,
        })
    }

    #[test]
    fn ieee_mode_in_one_pixel_branch_requires_wave_control() {
        use super::{Fixed, IeeeMode};

        const WAIT: u32 = 0xBF80_0007; // s_nop 7
        let [set_ieee, _] = set_mode(9, 1, 0);
        let ieee_off = [set_ieee, 0, WAIT];
        for wave64 in [false, true] {
            let lower = |prefix: &[u32], arm: [u32; 3], read_mode: bool, expected: IeeeMode| {
                let mut words = prefix.to_vec();
                // s0..s2 supply the three float operands.
                for i in 0..3 {
                    words.push(vop1(0x001, i + 1, u16::from(i)));
                }
                // Keep only lanes whose low-half index exceeds 15. Skip the
                // write when none remain, then restore EXEC for both consumers.
                words.extend(vop3(0x365, 4, 193, 128, 128));
                let (save, restore) = if wave64 {
                    (0xBE8C_246A, 0xBEFE_040C) // s_and_saveexec_b64, s_mov_b64 exec
                } else {
                    (0xBE8C_3C6A, 0xBEFE_030C) // s_and_saveexec_b32, s_mov_b32 exec_lo
                };
                words.extend([0x7D82_088F, save, 0xBF88_0003]); // v_cmp_lt_u32, save, s_cbranch_execz
                words.extend(arm);
                words.push(restore);
                words.extend(vop3(0x157, 4, 257, 258, 259));
                if read_mode {
                    words.extend([0xB906_0241, vop1(0x001, 5, 6)]); // s_getreg_b32 s6, MODE.IEEE
                }
                let export = if read_mode { 0x0504_0504 } else { 0x0404_0404 };
                words.extend([0xF800_180F, export, S_ENDPGM]);
                let layout = vec![RootParam {
                    root: RootType::Constants,
                    table_offset_dwords: 0,
                    sgprs: 3,
                    base_register: 0,
                    user_data: 0,
                    slot: 0,
                }];
                pixel_test(&words, wave64, layout, |parts| {
                    let fixed = Fixed::new(parts);
                    let join = parts.p.blocks.iter().position(|block| {
                        block.insts.iter().any(|inst| inst.name() == "v_med3_f32")
                    }).expect("join containing MED3");
                    assert_eq!(fixed.float_modes[join].ieee, expected, "guest wave64={wave64}");
                    if expected == IeeeMode::Runtime {
                        // Even the arithmetic-only shader needs the first attempt to fail
                        // explicitly before the graphics compatibility path can lower it.
                        assert!(matches!(
                            super::lower_with_ieee(parts, &fixed, &fixed.ieee),
                            Err(crate::ShaderError::Unsupported { what: super::IEEE_WAVE, .. })
                        ));
                    }
                    super::lower(parts).map(|lowered| lowered.dxil)
                })
            };

            let write_on = [set_ieee, 1, WAIT];
            let fallback = lower(&ieee_off, write_on, false, IeeeMode::Runtime)
                .expect("the arithmetic-only pixel shader can fall back");
            let control = lower(&ieee_off, [WAIT; 3], false, IeeeMode::Fixed(false))
                .expect("the IEEE-clear control can be translated");
            assert!(fallback == control, "arithmetic fallback changed for guest wave64={wave64}");
            let exact = lower(&ieee_off, write_on, true, IeeeMode::Runtime);
            assert!(
                matches!(exact, Err(crate::ShaderError::Unsupported {
                    what: super::IEEE_WAVE, ..
                })),
                "guest wave64={wave64}: {exact:?}",
            );
            let unknown = lower(&[], write_on, true, IeeeMode::Unknown);
            assert!(matches!(unknown, Err(crate::ShaderError::Unsupported {
                what: "initial HW_REG_MODE.IEEE", ..
            })), "guest wave64={wave64}: {unknown:?}");
        }
    }

    #[test]
    fn ieee_mode_requires_an_explicit_write_before_exact_readback() {
        for wave64 in [false, true] {
            let lower = |prefix: &[u32]| {
                let mut words = prefix.to_vec();
                // s_getreg_b32 s6, hwreg(HW_REG_MODE, 9, 1); export s6 via v4.
                words.extend([0xB906_0241, vop1(0x001, 4, 6), 0xF800_180F, 0x0404_0404, S_ENDPGM]);
                pixel_test(&words, wave64, Vec::new(), |parts| {
                    super::lower(parts).map(|lowered| lowered.dxil)
                })
            };
            // A neighboring MODE write still leaves bit 9 unknown.
            for prefix in [&[][..], &[0xBA80_0201, 1, 0xBF80_0007][..]] {
                let actual = lower(prefix);
                assert!(
                    matches!(actual, Err(crate::ShaderError::Unsupported {
                        what: "initial HW_REG_MODE.IEEE", ..
                    })),
                    "guest wave64={wave64}: {actual:?}",
                );
            }
            lower(&[0xBA80_0241, 1, 0xBF80_0007]).expect("an exact read after the IEEE write");
        }
    }

    #[test]
    fn wave32_pixel_lane_number_stays_in_the_console_wave() {
        // A pixel program cannot declare its wave size, and the host may run a
        // wave32 one in waves of 64 lanes (RADV does). Its lane's own number,
        // `v_mbcnt_lo_u32_b32 vN, -1, x`, is 0 to 31 on the console, so the host
        // lane is masked to the console's wave: one `and` more than the same
        // program as wave64, whose lanes count to 63. Without it lanes 32 to 63
        // all get 32, and glass that dithers by lane number shows bands.
        let ands = |wave64, lo, hi| dxil_ands(&emit_lane_number_ps(wave64, lo, hi));
        let (wave32, wave64) = (ands(false, true, false), ands(true, true, false));
        assert_eq!(wave32, wave64 + 1, "`and`s, low half: wave32 {wave32}, wave64 {wave64}");
        // `v_mbcnt_hi_u32_b32 vN, -1, x` counts the lanes below from lane 32 on.
        // It takes the same lane, so in a wave32 program it is masked too (one
        // `and` more): no lane of the console's wave is past 31, and it adds
        // nothing, where the host's lanes 32 to 63 would have added 0 to 31.
        let (wave32, wave64) = (ands(false, false, true), ands(true, false, true));
        assert_eq!(wave32, wave64 + 1, "`and`s, high half: wave32 {wave32}, wave64 {wave64}");
        // The pair, low half then high half added to it, is how a 64-lane wave's
        // lane number is taken. Both instructions use the one masked lane: one
        // `and` more for the two of them.
        let (wave32, wave64) = (ands(false, true, true), ands(true, true, true));
        assert_eq!(wave32, wave64 + 1, "`and`s, the pair: wave32 {wave32}, wave64 {wave64}");
    }

    /// A pixel program that interpolates a 16-bit input (attribute 0's x, at the
    /// perspective center: i and j in v0 and v1) into a half of v3, whose old value is
    /// v1, and writes v3 to its target. `opsel`, `clamp` and `omod` are the
    /// `v_interp_p2_f16`'s VOP3 fields.
    fn emit_interp_f16_ps(opsel: u8, clamp: bool, omod: u8) -> Vec<u8> {
        // v_mov_b32 v3, v1
        // v_interp_p1ll_f16 v2, v0, attr0.x
        // v_interp_p2_f16 v3, v1, attr0.x, v2 (op_sel, clamp, omod)
        // exp mrt0 v3, v3, v3, v3 done vm
        let mut words = vec![vop1(0x001, 3, 256 + 1)];
        words.extend_from_slice(&vop3(0x342, 2, 0, 256, 0));
        let mut p2 = vop3(0x35a, 3, 0, 256 + 1, 256 + 2);
        p2[0] |= u32::from(clamp) << 15 | u32::from(opsel & 0xF) << 11;
        p2[1] |= u32::from(omod & 3) << 27;
        words.extend_from_slice(&p2);
        words.extend_from_slice(&[0xF800_180F, 0x0303_0303, S_ENDPGM]);
        let native = NativeProgram {
            stage: HwStage::Ps,
            wave64: false,
            vgprs: 8,
            layout: Vec::new(),
            used: Vec::new(),
            io: StageIo::Ps {
                inputs: vec![crate::native::PsInput {
                    usage: crate::native::Usage::Generic,
                    row: 0,
                    mask: 1,
                    attr: 0,
                    flat: false,
                    fp16: true,
                    pack2: false,
                    row2: 0,
                }],
                // PERSP_CENTER_ENA: i and j in v0 and v1.
                input_addr: 1 << 1,
                db_shader_control: 0,
                cb_shader_mask: 0xf,
                patches: Vec::new(),
            },
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))
            .expect("resource::track");
        let stage_io = io::raise(&p, &native).expect("io::raise");
        let element = |name: &str, kind, interp, usage| super::SigElement {
            name: name.into(),
            index: 0,
            kind,
            comp: 9,
            interp,
            row: Some(0),
            col: 0,
            cols: 4,
            usage,
            half: false,
        };
        let lowered = super::lower(&super::Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &stage_io,
            res: &res,
            inputs: vec![element("TEXCOORD", 0, 2, 1)],
            outputs: vec![element("SV_Target", 16, 0, 15)],
            prims: Vec::new(),
            mesh_stride: 0,
        })
        .expect("lower");
        lowered.dxil
    }

    /// The integer constants of the emitted module (CONSTANTS_BLOCK `CST_CODE_INTEGER`
    /// records, signed VBR), as their low 32 bits.
    fn dxil_int_constants(dxil: &[u8]) -> Vec<u32> {
        let mut ks = Vec::new();
        dxil_records(dxil, |blk, code, ops| {
            if blk == Some(11) && code == 4 && !ops.is_empty() {
                let v = ops[0] >> 1;
                ks.push(if ops[0] & 1 != 0 { v.wrapping_neg() } else { v } as u32);
            }
        });
        ks
    }

    /// The binary operations of the emitted function with LLVM opcode `op` (7 `shl`).
    fn dxil_binops(dxil: &[u8], op: u64) -> usize {
        let mut n = 0;
        dxil_records(dxil, |blk, code, ops| n += usize::from(blk == Some(12) && code == 2 && ops.get(2) == Some(&op)));
        n
    }

    /// The calls of the emitted function (FUNCTION_BLOCK `INST_CALL` records).
    fn dxil_calls(dxil: &[u8]) -> usize {
        let mut n = 0;
        dxil_records(dxil, |blk, code, _| n += usize::from(blk == Some(12) && code == 34));
        n
    }

    /// The `ret void` terminators of the emitted function (FUNCTION_BLOCK `INST_RET` records).
    pub(super) fn dxil_rets(dxil: &[u8]) -> usize {
        let mut n = 0;
        dxil_records(dxil, |blk, code, _| n += usize::from(blk == Some(12) && code == 10));
        n
    }

    /// The integer constants of the image-load program with `body` before its store of v0.
    fn stored_constants(body: &[u32]) -> Vec<u32> {
        dxil_int_constants(&emit_image_load_cs(body))
    }

    #[test]
    fn a_64_bit_operand_reads_an_inline_float_as_a_double() {
        // An inline float constant of a 64-bit operand is a double (LLVM's
        // `getInlineImmVal64`): `s_mov_b64 s[12:13], 1.0` sets s13 to 0x3FF00000 and s12
        // to 0. It used to be read as the f32's bits, zero- or sign-extended: s12 was
        // 0x3F800000 and s13 0.
        const fn s_mov_b64(sdst: u8, src0: u8) -> u32 {
            0xBE80_0000 | (sdst as u32) << 16 | 0x04 << 8 | src0 as u32
        }
        const ONE: u8 = 242;
        let high = stored_constants(&[s_mov_b64(12, ONE), vop1(0x001, 0, 13)]);
        assert!(high.contains(&0x3FF0_0000), "s13 of 1.0: {high:x?}");
        assert!(!high.contains(&0x3F80_0000), "s13 of 1.0: {high:x?}");
        let low = stored_constants(&[s_mov_b64(12, ONE), vop1(0x001, 0, 12)]);
        assert!(!low.contains(&0x3F80_0000), "s12 of 1.0: {low:x?}");
        // The same through a vector 64-bit operand: v_lshlrev_b64 v[6:7], 0, 1.0.
        let [lo, hi] = vop3(0x2FF, 6, 128, u16::from(ONE), 0);
        let vector = stored_constants(&[lo, hi, vop1(0x001, 0, 256 + 7)]);
        assert!(vector.contains(&0x3FF0_0000), "v7 of 1.0: {vector:x?}");
        // Integers still sign-extend: -1 is all ones in both dwords.
        let minus = stored_constants(&[s_mov_b64(12, 193), vop1(0x001, 0, 13)]);
        assert!(minus.contains(&u32::MAX), "s13 of -1: {minus:x?}");
    }

    #[test]
    fn inline_doubles_are_the_hardware_bits() {
        let doubles = [0.5f64, -0.5, 1.0, -1.0, 2.0, -2.0, 4.0, -4.0];
        for (c, d) in (240u8..).zip(doubles) {
            assert_eq!(super::inline64(c), Some(d.to_bits()), "inline {c}");
        }
        // 1/(2 pi) cut short, not rounded (LLVM's `0x3fc45f306dc9c882`).
        assert_eq!(super::inline64(248), Some(0x3FC4_5F30_6DC9_C882));
        let nearest = (1.0 / std::f64::consts::TAU).to_bits();
        assert_eq!(super::inline64(248).map(|b| b + 1), Some(nearest));
        assert_eq!(super::inline64(128), Some(0));
        assert_eq!(super::inline64(192), Some(64));
        assert_eq!(super::inline64(208), Some(u64::MAX - 15));
        assert_eq!(super::inline64(255), None);
    }

    #[test]
    fn interp_p2_f16_op_sel_writes_the_high_half_and_keeps_the_low() {
        // op_sel[3] of `v_interp_p2_f16` puts the f16 result in the destination's high
        // half and keeps its low half, as every other 16-bit VOP3 result does
        // (`write_half`). It used to be ignored: the result always went to the low half
        // and the high half was kept, so both forms translated alike.
        let (low, high) = (emit_interp_f16_ps(0, false, 0), emit_interp_f16_ps(8, false, 0));
        assert_ne!(low, high, "op_sel[3] changes nothing");
        let (kl, kh) = (dxil_int_constants(&low), dxil_int_constants(&high));
        // The low half written: the old value's high half kept (`& 0xFFFF0000`).
        assert!(kl.contains(&0xFFFF_0000), "low: {kl:x?}");
        // The high half written: the old value's low half kept (`& 0xFFFF`), the result
        // moved up 16 bits, and no mask that keeps the old high half.
        assert!(!kh.contains(&0xFFFF_0000), "high: {kh:x?}");
        assert!(kh.contains(&0xFFFF) && kh.contains(&16), "high: {kh:x?}");
        let shl = |d: &[u8]| dxil_binops(d, 7);
        assert_eq!(shl(&high), shl(&low) + 1, "`shl`s: high {}, low {}", shl(&high), shl(&low));
    }

    #[test]
    fn a_16_bit_integer_operand_reads_an_inline_float_as_its_f32_bits() {
        // An inline float constant of a 16-bit integer instruction is the f32's bits, as
        // for packed integer instructions (LLVM's `getInlineEncodingV216`); only f16
        // instructions see the f16 value. `v_add_nc_u16 v0, 1.0, 0` adds 0x0000, the low
        // half of 0x3F800000, and with op_sel[0] the high half, 0x3F80. It used to add
        // the f16 1.0 (0x3C00), and 0 with op_sel.
        const V_ADD_NC_U16: u16 = 0x303;
        const ONE: u16 = 242;
        let low = dxil_int_constants(&emit_image_load_cs(&vop3(V_ADD_NC_U16, 0, ONE, 128, 0)));
        assert!(!low.contains(&0x3C00), "low half of 1.0: {low:x?}");
        let [lo, hi] = vop3(V_ADD_NC_U16, 0, ONE, 128, 0);
        let high = dxil_int_constants(&emit_image_load_cs(&[lo | 1 << 11, hi]));
        assert!(high.contains(&0x3F80), "high half of 1.0: {high:x?}");
    }

    #[test]
    fn a_cvt_of_a_16_bit_integer_reads_an_inline_float_as_its_f32_bits() {
        // The `v_cvt_f16_u16` / `v_cvt_f16_i16` branch reads its source through
        // `half_int_src`, separately from the shared 16-bit arithmetic path
        // above: an inline 1.0 is the f32's bits (0x3F800000, whose low half
        // is 0), not the f16 1.0 (0x3C00) it used to convert.
        const V_CVT_F16_U16: u16 = 0x050;
        const V_CVT_F16_I16: u16 = 0x051;
        const ONE: u16 = 242;
        for op in [V_CVT_F16_U16, V_CVT_F16_I16] {
            let ks = dxil_int_constants(&emit_image_load_cs(&[vop1(op, 0, ONE)]));
            assert!(ks.contains(&0x3F80_0000), "op {op:#x}: {ks:x?}");
            assert!(!ks.contains(&0x3C00), "op {op:#x}: {ks:x?}");
        }
    }

    #[test]
    fn interp_p2_f16_clamp_and_omod_apply_before_the_rounding() {
        // clamp saturates the f32 sum before it is rounded to 16 bits (one
        // `dx.op.unary.f32` saturate call); omod scales it first (one `fmul` more).
        let plain = emit_interp_f16_ps(0, false, 0);
        let clamped = emit_interp_f16_ps(0, true, 0);
        assert!(!dxil_names(&plain).iter().any(|n| n == "dx.op.unary.f32"));
        assert!(dxil_names(&clamped).iter().any(|n| n == "dx.op.unary.f32"));
        assert_eq!(dxil_calls(&clamped), dxil_calls(&plain) + 1);
        // FMul is LLVM binop 2 on floats (the same code as `mul`).
        let doubled = emit_interp_f16_ps(0, false, 1);
        assert_eq!(dxil_binops(&doubled, 2), dxil_binops(&plain, 2) + 1);
        // Clamp and the high half together.
        let both = emit_interp_f16_ps(8, true, 0);
        assert_eq!(dxil_calls(&both), dxil_calls(&plain) + 1);
        assert!(!dxil_int_constants(&both).contains(&0xFFFF_0000));
    }

    #[test]
    fn int_image_load_emits_texture_load_i32() {
        // v_cvt_f32_u32 v0, v5
        let names = dxil_names(&emit_image_load_cs(&[vop1(0x006, 0, 256 + 5)]));
        assert!(names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
        assert!(names.iter().any(|n| n == "dx.types.ResRet.i32"), "{names:?}");
        assert!(!names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
    }

    #[test]
    fn int_image_load_signed_cvt_emits_texture_load_i32() {
        // v_cvt_f32_i32 v0, v5
        let names = dxil_names(&emit_image_load_cs(&[vop1(0x005, 0, 256 + 5)]));
        assert!(names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
        assert!(!names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
    }

    #[test]
    fn int_image_load_mip_emits_texture_load_i32() {
        // image_load_mip v5, v[1:3], s[16:23] dmask:0x1; v_cvt_f32_u32 v0, v5
        let names = dxil_names(&emit_image_load_cs_with(
            image_load_mip_2d(5, 1, 16, 1),
            &[vop1(0x006, 0, 256 + 5)],
        ));
        assert!(names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
        assert!(!names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
    }

    #[test]
    fn int_image_load_sparse_dmask_emits_texture_load_i32() {
        // image_load v[5:6], v[1:2], s[16:23] dmask:0xA (G, A); v_add_nc_u32 v0, v5, v6
        let names = dxil_names(&emit_image_load_cs_with(
            image_load_2d(5, 1, 16, 0xA),
            &[vop2(0x25, 0, 6, 256 + 5)],
        ));
        assert!(names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
        assert!(!names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
    }

    #[test]
    fn int_image_load_through_bitwise_mask_emits_texture_load_i32() {
        // v_and_b32 v6, 0xff, v5 (literal); v_cvt_f32_u32 v0, v6
        let names = dxil_names(&emit_image_load_cs(&[
            vop2(0x1b, 6, 5, 255),
            0xff,
            vop1(0x006, 0, 256 + 6),
        ]));
        assert!(names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
        assert!(!names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
    }

    #[test]
    fn int_image_load_through_permlanex16_wave_or_emits_texture_load_i32() {
        // Matches deferred PBR 3D light-grid bitmask reduction:
        // v_or_b32 v6, v5, v3; v_permlanex16_b32 v7, v6, 0, 0;
        // v_or_b32 v6, v7, v6; v_readlane_b32 s2, v6, 0;
        // s_cmp_eq_u32 s2, 0; v_cvt_f32_u32 v0, s2
        let mut body = vec![vop2(0x1c, 6, 3, 256 + 5)];
        body.extend_from_slice(&vop3(0x378, 7, 256 + 6, 128, 128));
        body.push(vop2(0x1c, 6, 6, 256 + 7));
        body.extend_from_slice(&vop3(0x360, 2, 256 + 6, 128, 0));
        body.push(s_cmp_eq_u32(2, 128));
        body.push(vop1(0x006, 0, 2));
        let names = dxil_names(&emit_image_load_cs(&body));
        assert!(names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
        assert!(!names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
    }

    #[test]
    fn int_image_load_through_branch_phi_emits_texture_load_i32() {
        // s_cmp_eq_u32 s0, 0; s_cbranch_scc0 +1; v_mov_b32 v5, v3;
        // (phi on v5) -> v_cvt_f32_u32 v0, v5
        let names = dxil_names(&emit_image_load_cs(&[
            s_cmp_eq_u32(0, 128),
            s_cbranch_scc0(1),
            vop1(0x001, 5, 256 + 3),
            vop1(0x006, 0, 256 + 5),
        ]));
        assert!(names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
        assert!(!names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
    }

    #[test]
    fn float_image_load_stays_texture_load_f32() {
        // v_add_f32 v0, v5, v3
        let names = dxil_names(&emit_image_load_cs(&[vop2(0x03, 0, 3, 256 + 5)]));
        assert!(names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
        assert!(!names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
    }

    #[test]
    fn float_abs_bit_hack_stays_texture_load_f32() {
        // v_and_b32 v6, 0x7fffffff, v5; v_add_f32 v0, v6, v3
        let names = dxil_names(&emit_image_load_cs(&[
            vop2(0x1b, 6, 5, 255),
            0x7fff_ffff,
            vop2(0x03, 0, 3, 256 + 6),
        ]));
        assert!(names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
        assert!(!names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
    }

    #[test]
    fn float_bfi_and_or_sign_ops_stay_texture_load_f32() {
        // copysign idiom: v_bfi_b32 v6, 0x7fffffff, v5, v3; v_add_f32 v0, v6, v4
        let mut bfi_body = Vec::new();
        bfi_body.extend_from_slice(&vop3(0x14a, 6, 255, 256 + 5, 256 + 3));
        bfi_body.push(0x7fff_ffff);
        bfi_body.push(vop2(0x03, 0, 4, 256 + 6));
        let names = dxil_names(&emit_image_load_cs(&bfi_body));
        assert!(names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
        assert!(!names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");

        // sign-bit injection: v_and_or_b32 v6, v5, 0x7fffffff, v3; v_add_f32 v0, v6, v4
        let mut and_or_body = Vec::new();
        and_or_body.extend_from_slice(&vop3(0x371, 6, 256 + 5, 255, 256 + 3));
        and_or_body.push(0x7fff_ffff);
        and_or_body.push(vop2(0x03, 0, 4, 256 + 6));
        let names = dxil_names(&emit_image_load_cs(&and_or_body));
        assert!(names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
        assert!(!names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
    }

    #[test]
    fn v_mov_b32_abs_neg_moves_the_sign_bit_without_a_float_abs() {
        // VOP3 `v_mov_b32_e64 v0, -|v5|` (op 0x181, abs and neg of source 0).
        let w0 = (0x35u32 << 26) | (0x181u32 << 16) | (1u32 << 8);
        let w1 = (1u32 << 29) | (256 + 5);
        let names = dxil_names(&emit_image_load_cs(&[w0, w1]));
        assert!(!names.iter().any(|n| n == "dx.op.unary.f32"), "{names:?}");
    }

    #[test]
    fn v_cvt_rpi_i32_f32_floors_and_compares_the_fraction() {
        // VOP1 `v_cvt_rpi_i32_f32 v0, v5` (opcode 0x0c).
        let names = dxil_names(&emit_image_load_cs(&[vop1(0x0c, 0, 256 + 5)]));
        assert!(names.iter().any(|n| n == "dx.op.unary.f32"), "{names:?}");
    }

    #[test]
    fn mixed_shift_and_float_stays_texture_load_f32() {
        // v_lshrrev_b32 v6, 16, v5; v_add_f32 v0, v5, v6
        let names = dxil_names(&emit_image_load_cs(&[
            vop2(0x16, 6, 5, 128 + 16),
            vop2(0x03, 0, 6, 256 + 5),
        ]));
        assert!(names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
        assert!(!names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
    }

    #[test]
    fn v_mov_b32_abs_neg_uses_bitwise_mask_without_float_unary_abs() {
        // VOP3 `v_mov_b32_e64 v0, -|v5|` (op 0x181, abs bit 0 = 1, neg bit 0 = 1).
        let w0 = (0x35u32 << 26) | (0x181u32 << 16) | (1u32 << 8) | 0u32;
        let w1 = (1u32 << 29) | (256 + 5);
        let names = dxil_names(&emit_image_load_cs(&[w0, w1]));
        assert!(
            !names.iter().any(|n| n == "dx.op.unary.f32"),
            "bitwise abs/neg on v_mov_b32 must not emit float Fabs: {names:?}"
        );
    }

    #[test]
    fn v_cvt_rpi_i32_f32_lowers_cleanly_with_floor_and_frac_compare() {
        // VOP1 `v_cvt_rpi_i32_f32 v0, v5` (VOP1 opcode 0x0c).
        let names = dxil_names(&emit_image_load_cs(&[vop1(0x0c, 0, 256 + 5)]));
        assert!(
            names.iter().any(|n| n == "dx.op.unary.f32"),
            "v_cvt_rpi_i32_f32 should emit floor (dx.op.unary.f32): {names:?}"
        );
    }

    #[test]
    fn lane_uniform_rejects_v_fmac_with_per_lane_accumulator() {
        // v_fmac_f32 v0, s0, v1 (VOP2 opcode 0x2b): v0 is an implicit VGPR read
        // (initial per-lane thread ID). Even if src0/src1 were uniform, v0 is
        // per-lane so the output of v_fmac_f32 must NOT be marked wave-uniform.
        // Here: v_mov_b32 v1, 1.0 (uniform); v_fmac_f32 v0, 1.0, v1; s_endpgm
        // VOP1 v_mov_b32 v1, 1.0 (inline const 0xf2 = 242):
        let mov_uniform = vop1(0x001, 1, 242);
        // VOP2 v_fmac_f32 v0, 1.0 (242), v1:
        let fmac = vop2(0x2b, 0, 1, 242);
        let bytes: Vec<u8> = [mov_uniform, fmac, S_ENDPGM]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let program = crate::ir::build(&bytes, true, 8).expect("ir");
        let st = crate::structure::structure(&program).expect("structure");
        let all = vec![true; program.blocks.len()];
        let uniform = super::lane_uniform(&program, &st, &all);
        let mov_val = program.blocks[0].insts[0].writes[0].1;
        let fmac_val = program.blocks[0].insts[1].writes[0].1;
        assert!(uniform.contains(&mov_val), "v_mov_b32 of constant should be uniform");
        assert!(
            !uniform.contains(&fmac_val),
            "v_fmac_f32 reading per-lane accumulator v0 must not be marked uniform"
        );
    }
}

#[cfg(test)]
#[allow(dead_code)]
pub(super) fn dxil_ret_count(dxil: &[u8]) -> usize {
    int_image_load_tests::dxil_rets(dxil)
}

#[cfg(test)]
mod lds_fence_tests {
    use super::{Parts, TEST_HOST_WAVE32, lower};

    use crate::native::{ComputeIo, HwStage, NativeProgram, RootParam, RootType, StageIo};

    use crate::{io, ir, resource, structure};

    const S_ENDPGM: u32 = 0xBF81_0000;

    /// A native 32-lane program in a 4x8 group (one console wave, as
    /// `CS_GenerateShadowMasks_Checkerboard_NoHair`) that writes LDS and reads it back with no
    /// `s_barrier`: with the LDS wave fence on, each access gets a shared-memory fence
    /// (`dx.op.barrier` mode 8), so Intel IGC keeps the read after other lanes' writes; off
    /// or suppressed by `Rule::NoLdsFence`, none.
    #[test]
    fn an_unsplit_wave_fences_its_lds_accesses() {
        let words = [
            0x7E02_0280,             // v_mov_b32 v1, 0
            0x36 << 26 | 0x0D << 18, // ds_write_b32 v1, v1
            1 << 8 | 1,
            0x36 << 26 | 0x36 << 18, // ds_read_b32 v2, v1
            2 << 24 | 1,
            S_ENDPGM,
        ];
        let code: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 16,
            layout: vec![RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 2,
                base_register: 0,
                user_data: 0,
                slot: 0,
            }],
            used: vec![],
            io: StageIo::Cs(ComputeIo {
                rsrc2: 1 << 15 | 2 << 1,
                threads: [4, 8, 1],
            }),
            code,
        };
        let p = ir::build(&native.code, false, 16).unwrap();
        let st = structure::structure(&p).unwrap();
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
        let io = io::raise(&p, &native).unwrap();
        let run = |on: bool, suppressed: bool| {
            let wave = TEST_HOST_WAVE32.replace(Some(true));
            // The fence by program (`crate::emit::lds_wave_fence_for`), as on an Intel adapter.
            let fence = crate::emit::LDS_FENCE_TEST.replace(Some(on));
            let no_fence = super::super::by_hash::TEST_NO_LDS_FENCE.replace(suppressed);
            let lowered = lower(&Parts {
                native: &native,
                p: &p,
                st: &st,
                io: &io,
                res: &res,
                inputs: vec![],
                outputs: vec![],
                prims: vec![],
                mesh_stride: 0,
            });
            super::super::by_hash::TEST_NO_LDS_FENCE.set(no_fence);
            crate::emit::LDS_FENCE_TEST.set(fence);
            TEST_HOST_WAVE32.set(wave);
            lowered.expect("a 32-lane LDS program lowers")
        };
        let fenced = run(true, false);
        assert_eq!(fenced.lds_fences, 2, "the write and the read each take a fence");
        assert_eq!(fenced.cs_group_size, 32, "4x8 threadgroup reports 32 threads");
        assert_eq!(run(false, false).lds_fences, 0, "no fence with the switch off");
        assert_eq!(run(true, true).lds_fences, 0, "no fence when Rule::NoLdsFence suppresses it");
    }

    const fn vop1(op: u16, vdst: u8, src0: u16) -> u32 {
        0x7E00_0000 | (vdst as u32) << 17 | (op as u32) << 9 | (src0 as u32 & 0x1FF)
    }

    /// Two `ds_write_b32` then two `ds_read_b32` (with an `s_barrier` between where asked), in a
    /// group of `threads`: the group memory fences and barriers it gets with
    /// `PALMLINE_LDS_WAVE_FENCE=coalesced` as given, and its wave size, on a 32-lane host.
    fn lowered(coalesced: bool, wave32: bool, s_barrier: bool, threads: [u32; 3]) -> (usize, Option<u32>) {
        let mut words = vec![vop1(0x001, 0, 128), vop1(0x001, 1, 129), 0xD834_0000, 0x0000_0100, 0xD834_0004, 0x0000_0100];
        if s_barrier {
            words.push(0xBF8A_0000);
        }
        words.extend_from_slice(&[0xD8D8_0000, 0x0200_0000, 0xD8D8_0004, 0x0300_0000, S_ENDPGM]);
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 4,
            layout: Vec::new(),
            used: Vec::new(),
            io: StageIo::Cs(ComputeIo { rsrc2: 1 << 15, threads }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let was = (
            crate::emit::LDS_COALESCED_TEST.replace(Some(coalesced)),
            crate::emit::INTEL_WAVE32_TEST.replace(Some(wave32)),
            super::TEST_HOST_WAVE32.replace(Some(true)),
        );
        let (wave, ops) = crate::emit::shader::recording(|| {
            let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
            let st = structure::structure(&p).expect("structure");
            let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
            let stage_io = io::raise(&p, &native).expect("io::raise");
            super::lower(&super::Parts {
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
            .expect("lower")
            .wave_size
        });
        crate::emit::LDS_COALESCED_TEST.set(was.0);
        crate::emit::INTEL_WAVE32_TEST.set(was.1);
        super::TEST_HOST_WAVE32.set(was.2);
        (ops.iter().filter(|o| o.as_str() == "barrier").count(), wave)
    }

    /// Coalesced, the writes and reads with no barrier between take one fence after the last
    /// write and one before the first read; with the program's own `s_barrier` none (that
    /// barrier alone); off, none. From YXC0915/larp-arc 1200e97.
    #[test]
    fn coalesced_fences_only_where_no_barrier_orders_the_lds() {
        assert_eq!(lowered(false, false, false, [4, 8, 1]), (0, Some(32)));
        assert_eq!(lowered(true, false, false, [4, 8, 1]), (2, Some(32)));
        assert_eq!(lowered(true, false, true, [4, 8, 1]), (1, Some(32)));
    }

    /// `PALMLINE_INTEL_WAVE32`: a group of two waves of 32 with LDS declares no wave size, but
    /// 32 with the switch on.
    #[test]
    fn intel_wave32_pins_a_group_of_whole_waves_with_lds() {
        assert_eq!(lowered(false, false, true, [64, 1, 1]).1, None);
        assert_eq!(lowered(false, true, true, [64, 1, 1]).1, Some(32));
    }
}

#[cfg(test)]
mod uav_fence_tests {
    use super::writes_uav;
    use crate::gfx10::{Cache, Fields};

    fn flat(lds: bool) -> Fields {
        Fields::Flat { dst: None, addr: None, data: None, saddr: None, offset: 0, lds, cache: Cache::default() }
    }

    /// larpcity/larp e60de8a.
    #[test]
    fn global_flat_stores_and_atomics_request_uav_fence() {
        let fields = flat(false);
        assert!(writes_uav(&fields, "global_store_dword"));
        assert!(writes_uav(&fields, "global_atomic_add"));
        assert!(!writes_uav(&fields, "global_load_dword"));
        assert!(!writes_uav(&fields, "flat_store_dword"));
        assert!(!writes_uav(&fields, "scratch_store_dword"));
        assert!(!writes_uav(&flat(true), "global_store_dword"));
    }
}

#[cfg(test)]
mod walked_tests {
    use super::{MAX_KNOWN, Walked};
    use crate::ir::Value;
    use std::collections::HashMap;

    /// A small xorshift generator: the same walks on every run.
    fn next(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    /// [`Walked`] answers as the lists it replaced: a walk is old when every condition of a
    /// list walked from its join before is among its own, repeats and order aside.
    #[test]
    fn walked_is_the_subset_test_of_every_list_kept() {
        let mut state = 0x2545_F491_4F6C_DD1D;
        let mut walked = Walked::default();
        let mut lists: HashMap<Value, Vec<Vec<(u32, bool)>>> = HashMap::new();
        let (mut new, mut old) = (0, 0);
        for _ in 0..20_000 {
            let v = Value(next(&mut state) as u32 % 64);
            // (now and then no condition at all, which every later walk from the join is under)
            let r = next(&mut state) as usize;
            let len = if r.is_multiple_of(64) { 0 } else { 1 + r % MAX_KNOWN };
            let known: Vec<(u32, bool)> = (0..len)
                .map(|_| {
                    let r = next(&mut state);
                    (r as u32 % 8, r >> 32 & 1 != 0)
                })
                .collect();
            let done = lists.entry(v).or_default();
            let expected = !done.iter().any(|d| d.iter().all(|c| known.contains(c)));
            if expected {
                done.push(known.clone());
                new += 1;
            } else {
                old += 1;
            }
            assert_eq!(walked.first(v, &known), expected, "{v:?} {known:?}");
        }
        // (both answers came up often)
        assert!(new > 100 && old > 100, "{new} new, {old} old");
    }

    #[test]
    fn walked_takes_a_set() {
        let mut walked = Walked::default();
        assert!(walked.first(Value(1), &[(3, true), (1, false)]));
        // the same conditions in another order, and with a repeat: walked
        assert!(!walked.first(Value(1), &[(1, false), (3, true), (1, false)]));
        // more conditions (fewer lanes): walked; another join: not
        assert!(!walked.first(Value(1), &[(1, false), (2, true), (3, true)]));
        assert!(walked.first(Value(2), &[(1, false), (3, true)]));
        // fewer conditions (more lanes): new, and then it covers what it is part of
        assert!(walked.first(Value(1), &[(3, true)]));
        assert!(!walked.first(Value(1), &[(3, true), (0, true)]));
        // no condition: new once, then every walk from that join is old
        assert!(walked.first(Value(1), &[]));
        assert!(!walked.first(Value(1), &[(0, false)]));
    }

    /// Unknown or non-allowlisted scalar ops (such as `s_wqm_b32`, `s_quadmask_b32`,
    /// `s_get_waveid_in_workgroup`, `s_memtime`, `s_getreg_b32`, `s_absdiff_i32`) fail closed as
    /// non-uniform in [`UniformJoins`], and a missing `res.scalar` address record for a
    /// `Source::Loaded` descriptor leaf fails closed in [`Lower::leaves_wave_uniform`].
    #[test]
    fn uniform_joins_scalar_op_allowlist_and_missing_address_record_fail_closed() {
        use super::*;
        use crate::native::{ComputeIo, RootParam};
        use crate::{io, ir, resource, structure};

        const S_ENDPGM: u32 = 0xBF81_0000;
        const VCC_LO: u32 = 106;
        const EXEC_LO: u32 = 126;
        let s_mov_b32 = |sdst: u32, ssrc: u32| 0xBE80_0000 | sdst << 16 | 0x03 << 8 | ssrc;
        let s_load_dwordx4 =
            |sdst: u32, sbase: u32| [0x3D << 26 | 0x02 << 18 | sdst << 6 | (sbase >> 1), 125 << 25];
        let v_cmp_eq_v0 = |k: u32| 0x7C00_0000 | 0xC2 << 17 | (128 + k);
        let s_and_saveexec_vcc = |sdst: u32| 0xBE80_0000 | sdst << 16 | 0x3C << 8 | VCC_LO;
        let s_or_exec = |s: u32| 0x8000_0000 | 0x10 << 23 | EXEC_LO << 16 | s << 8 | EXEC_LO;
        let s_cbranch_execz = |skip: u32| 0xBF80_0000 | 8 << 16 | skip;
        let buffer_store_dword = |vdata: u32, srsrc: u32, byte_off: u32| {
            [
                0x38 << 26 | 0x1C << 18 | (byte_off & 0xFFF),
                0x80 << 24 | ((srsrc >> 2) & 0x1F) << 16 | vdata << 8,
            ]
        };

        let make_native = |words: &[u32]| NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 8,
            layout: vec![
                RootParam {
                    root: RootType::Constants,
                    table_offset_dwords: 0,
                    sgprs: 4,
                    base_register: 0,
                    user_data: 0,
                    slot: 0,
                },
                RootParam {
                    root: RootType::Table,
                    table_offset_dwords: 0,
                    sgprs: 1,
                    base_register: 0,
                    user_data: 4,
                    slot: 1,
                },
            ],
            used: vec![UsedResource {
                kind: ResourceType::Uav,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 4,
                user_data: 4,
                slot: 1,
            }],
            io: StageIo::Cs(ComputeIo {
                rsrc2: 5 << 1,
                threads: [128, 1, 1],
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };

        // 1. Unknown / non-allowlisted scalar ops fail closed (`is_uniform_scalar_op == false`,
        //    output not in `wave_uniform`, and descriptor join inside per-lane skip rejected).
        let rejected_ops: [(&str, Vec<u32>); 4] = [
            // SOP1 0x009: s_wqm_b32 s16, s0
            ("s_wqm_b32", vec![0xBE80_0000 | 16 << 16 | 0x09 << 8]),
            // SOP1 0x02c: s_quadmask_b32 s16, s0
            ("s_quadmask_b32", vec![0xBE80_0000 | 16 << 16 | 0x2C << 8]),
            // SOP2 0x02c: s_absdiff_i32 s16, s0, s1
            ("s_absdiff_i32", vec![0x8000_0000 | 0x2C << 23 | 16 << 16 | 1 << 8]),
            // SMEM 0x02a: s_get_waveid_in_workgroup s16
            ("s_get_waveid_in_workgroup", vec![0x3D << 26 | 0x2A << 18 | 16 << 6, 0]),
        ];

        for (label, op_words) in rejected_ops {
            let mut words = vec![s_mov_b32(5, 0x80)];
            words.extend_from_slice(&s_load_dwordx4(12, 4));
            words.extend([
                v_cmp_eq_v0(0),
                s_and_saveexec_vcc(20),
                s_cbranch_execz(6 + op_words.len() as u32),
            ]);
            words.extend_from_slice(&op_words);
            words.extend([
                // s_cmp_eq_u32 s16, 0; s_cbranch_scc0 +2
                0xBF00_0000 | 0x06 << 16 | 128 << 8 | 16,
                0xBF80_0000 | 4 << 16 | 2,
            ]);
            words.extend_from_slice(&s_load_dwordx4(12, 4));
            words.extend_from_slice(&buffer_store_dword(0, 12, 4));
            words.push(s_or_exec(20));
            words.push(S_ENDPGM);

            let native = make_native(&words);
            let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
            let st = structure::structure(&p).expect("structure");
            let res = resource::track(&p, &native.layout, native.stage, Some(&st))
                .expect("resource::track");
            let stage_io = io::raise(&p, &native).expect("io::raise");
            let parts = Parts {
                native: &native,
                p: &p,
                st: &st,
                io: &stage_io,
                res: &res,
                inputs: Vec::new(),
                outputs: Vec::new(),
                prims: Vec::new(),
                mesh_stride: 0,
            };
            let fixed = Fixed::new(&parts);
            let uj = UniformJoins::of(&parts, &fixed.scalar, &fixed.descriptors);

            let op_inst = p
                .blocks
                .iter()
                .flat_map(|b| &b.insts)
                .find(|inst| inst.name() == label)
                .unwrap_or_else(|| panic!("expected {label} in IR"));
            assert!(!is_uniform_scalar_op(op_inst), "{label} must not be allowlisted");
            let s16_val = op_inst.write(Reg::S(16)).expect("writes s16");
            assert!(
                !uj.wave_uniform.contains(&s16_val),
                "{label} output must fail closed as non-uniform"
            );
            let join_desc = res
                .descriptors
                .iter()
                .find(|d| matches!(d.source, Source::Phi { .. }))
                .expect("descriptor phi");
            let Source::Phi { block, .. } = join_desc.source else {
                unreachable!()
            };
            assert!(
                !uj.is_uniform_join(&p, &st, block, join_desc.site.0),
                "{label}: join fed by non-allowlisted scalar op must not be uniform"
            );
        }

        // 2. Missing address record (`res.scalar` entry absent for a `Source::Loaded` leaf)
        //    must fail closed as non-uniform in `Lower::leaves_wave_uniform` / `joined_alike_at`.
        let mut words = vec![s_mov_b32(5, 0x80)];
        words.extend_from_slice(&s_load_dwordx4(12, 4));
        words.extend([
            v_cmp_eq_v0(0),
            s_and_saveexec_vcc(20),
            s_cbranch_execz(6),
            // s_cmp_eq_u32 s0, 0; s_cbranch_scc0 +2
            0xBF00_0000 | 0x06 << 16 | 128 << 8,
            0xBF80_0000 | 4 << 16 | 2,
        ]);
        words.extend_from_slice(&s_load_dwordx4(12, 4));
        words.extend_from_slice(&buffer_store_dword(0, 12, 4));
        words.push(s_or_exec(20));
        words.push(S_ENDPGM);

        let native = make_native(&words);
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))
            .expect("resource::track");
        let stage_io = io::raise(&p, &native).expect("io::raise");
        let join_desc = res
            .descriptors
            .iter()
            .find(|d| matches!(d.source, Source::Phi { .. }))
            .expect("descriptor phi");
        let first_load = join_desc
            .source
            .leaves()
            .into_iter()
            .find_map(|leaf| match leaf {
                Source::Loaded { load, .. } => Some(*load),
                _ => None,
            })
            .expect("loaded leaf");

        let check_joined_alike = |res_ref: &Resources| -> bool {
            let parts = Parts {
                native: &native,
                p: &p,
                st: &st,
                io: &stage_io,
                res: res_ref,
                inputs: Vec::new(),
                outputs: Vec::new(),
                prims: Vec::new(),
                mesh_stride: 0,
            };
            let fixed = Fixed::new(&parts);
            let empty_ieee = super::IeeeUses::default();
            let empty_bad = HashMap::new();
            let empty_set = HashSet::new();
            let mut lower = Lower::new(
                &parts,
                &fixed,
                &empty_ieee,
                &empty_bad,
                &empty_set,
                &empty_set,
                &empty_set,
            );
            let order = ir::reverse_postorder(&p.blocks);
            for (idx, &b) in order.iter().enumerate() {
                lower.rpo[b] = idx;
            }
            let desc = res_ref
                .descriptors
                .iter()
                .find(|d| matches!(d.source, Source::Phi { .. }))
                .expect("descriptor phi");
            lower.joined_alike_at(&desc.source, desc.site.0)
        };

        assert!(
            check_joined_alike(&res),
            "control: complete address records should prove the uniform join"
        );
        let mut res_missing = res;
        let before_len = res_missing.scalar.len();
        res_missing.scalar.retain(|&(site, _)| site != first_load);
        assert!(res_missing.scalar.len() < before_len, "removed one address record");
        assert!(
            !check_joined_alike(&res_missing),
            "missing address record for a Source::Loaded leaf must fail closed as non-uniform"
        );
    }

    /// Regression test (Medium #4): `Source::Select { scc, .. }` with a non-uniform `scc`
    /// reachable inside a `Source::Phi` must be rejected by `Lower::joined_alike_at`, while
    /// a uniform `scc` inside the same `Source::Phi` stays accepted.
    #[test]
    fn source_select_with_nonuniform_scc_inside_phi_is_rejected_by_joined_alike_at() {
        use super::{Fixed, Lower, Parts};
        use crate::resource::Source;
        use crate::{io, ir, native::*, resource, structure};
        use std::collections::HashSet;

        const S_ENDPGM: u32 = 0xBF81_0000;
        const fn s_mov_b32(sdst: u8, src0: u8) -> u32 {
            0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0 as u32
        }
        const fn s_cselect_b64(sdst: u8, src0: u8, src1: u8) -> u32 {
            0x8000_0000 | 0x0B << 23 | (sdst as u32) << 16 | (src1 as u32) << 8 | src0 as u32
        }
        const fn s_load_dwordx4(dst: u8, base: u8) -> [u32; 2] {
            [0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1), 125 << 25]
        }
        const fn s_load_dwordx4_at(dst: u8, base: u8, soffset: u8) -> [u32; 2] {
            [0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1), (soffset as u32) << 25]
        }
        const fn buffer_store_dword(vdata: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
            [
                0x38 << 26 | 0x1C << 18 | (byte_off as u32 & 0xFFF),
                0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8,
            ]
        }
        const fn v_cmp_eq_v0(k: u32) -> u32 {
            0x7C00_0000 | 0xC2 << 17 | (128 + k)
        }
        const fn s_and_saveexec_vcc(sdst: u8) -> u32 {
            0xBE80_0000 | (sdst as u32) << 16 | 0x3C << 8 | 106
        }
        const fn s_cbranch_execz(dwords: i16) -> u32 {
            0xBF80_0000 | 8 << 16 | (dwords as u16) as u32
        }
        const fn s_or_exec(src0: u8) -> u32 {
            0x8000_0000 | 0x10 << 23 | 126 << 16 | 126 << 8 | src0 as u32
        }

        let check = |nonuniform_scc: bool| -> bool {
            let mut words = vec![s_mov_b32(5, 0x80), s_mov_b32(23, 128 + 32)];
            words.extend_from_slice(&s_load_dwordx4(12, 4));
            words.extend_from_slice(&s_load_dwordx4_at(16, 4, 23));
            words.extend([
                s_mov_b32(22, 128),
                v_cmp_eq_v0(0),
                s_and_saveexec_vcc(20),
                s_cbranch_execz(1),
                s_mov_b32(22, 129),
                s_or_exec(20),
                v_cmp_eq_v0(1),
                s_and_saveexec_vcc(21),
                s_cbranch_execz(7),
                // Uniform branch creating a `Source::Phi` whose fallthrough arm builds a `Source::Select`:
                0xBF00_0000 | 0x06 << 16 | 128 << 8,
                0xBF80_0000 | 4 << 16 | 3,
                // Select condition: non-uniform `s22` vs uniform `s1`.
                0xBF00_0000 | 0x06 << 16 | 128 << 8 | if nonuniform_scc { 22 } else { 1 },
                s_cselect_b64(12, 16, 12),
                s_cselect_b64(14, 18, 14),
            ]);
            words.extend_from_slice(&buffer_store_dword(0, 12, 4));
            words.push(s_or_exec(21));
            words.push(S_ENDPGM);

            let native = NativeProgram {
                stage: HwStage::Cs,
                wave64: false,
                vgprs: 8,
                layout: vec![
                    RootParam { root: RootType::Constants, table_offset_dwords: 0, sgprs: 4, base_register: 0, user_data: 0, slot: 0 },
                    RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 4, slot: 1 },
                ],
                used: vec![
                    UsedResource { kind: ResourceType::Uav, root: RootType::Table, table_offset_dwords: 0, lower_bound: 0, stride: 0, dwords: 4, user_data: 4, slot: 1 },
                    UsedResource { kind: ResourceType::Uav, root: RootType::Table, table_offset_dwords: 8, lower_bound: 1, stride: 0, dwords: 4, user_data: 4, slot: 1 },
                ],
                io: StageIo::Cs(ComputeIo { rsrc2: 5 << 1, threads: [128, 1, 1] }),
                code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
            };
            let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
            let st = structure::structure(&p).expect("structure");
            let res = resource::track(&p, &native.layout, native.stage, Some(&st))
                .expect("resource::track");
            let stage_io = io::raise(&p, &native).expect("io::raise");
            let parts = Parts {
                native: &native,
                p: &p,
                st: &st,
                io: &stage_io,
                res: &res,
                inputs: Vec::new(),
                outputs: Vec::new(),
                prims: Vec::new(),
                mesh_stride: 0,
            };
            let fixed = Fixed::new(&parts);
            let empty_ieee = super::IeeeUses::default();
            let empty_bad = HashMap::new();
            let empty_set = HashSet::new();
            let mut lower = Lower::new(
                &parts,
                &fixed,
                &empty_ieee,
                &empty_bad,
                &empty_set,
                &empty_set,
                &empty_set,
            );
            let order = ir::reverse_postorder(&p.blocks);
            for (idx, &b) in order.iter().enumerate() {
                lower.rpo[b] = idx;
            }
            let desc = res
                .descriptors
                .iter()
                .find(|d| {
                    matches!(
                        &d.source,
                        Source::Phi { args, .. }
                            if args.iter().any(|a| matches!(a, Source::Select { .. }))
                    )
                })
                .expect("test setup: expected Source::Phi containing Source::Select");
            lower.joined_alike_at(&desc.source, desc.site.0)
        };

        assert!(
            check(false),
            "control: uniform Source::Select scc inside Source::Phi should stay uniform"
        );
        assert!(
            !check(true),
            "non-uniform Source::Select scc inside Source::Phi must be rejected by joined_alike_at"
        );
    }

    /// Regression test (Round 2 High #1): `v_readfirstlane_b32` and `v_readlane_b32` inside a
    /// per-lane loop in CS (`in_loop[b] == true`) must be excluded from `wave_uniform` when
    /// `src0` is not in `vgpr_uniform`, while a uniform `src0` VGPR remains allowed.
    #[test]
    fn loop_readfirstlane_and_readlane_require_uniform_src0_in_cs() {
        use super::{Fixed, Parts, UniformJoins};
        use crate::ir::Reg;
        use crate::{io, ir, native::*, resource, structure};

        const S_ENDPGM: u32 = 0xBF81_0000;
        const VCC_LO: u32 = 106;
        const EXEC_LO: u32 = 126;
        let s_mov_b32 = |sdst: u32, src0: u32| 0xBE80_0000 | sdst << 16 | 0x03 << 8 | src0;
        let v_mov_b32 = |vdst: u32, src0: u32| 0x7E00_0000 | vdst << 17 | 0x01 << 9 | src0;
        let v_readfirstlane = |sdst: u32, vsrc: u32| 0x7E00_0000 | sdst << 17 | 0x02 << 9 | (256 + vsrc);
        let v_readlane = |sdst: u32, vsrc: u32, lane: u32| {
            [0xD400_0000 | 0x360 << 16 | sdst, (256 + vsrc) | (lane << 9)]
        };
        let v_cmp_eq_v0 = |k: u32| 0x7C00_0000 | 0xC2 << 17 | (128 + k);
        let s_andn2_exec_vcc = 0x8000_0000 | 0x14 << 23 | EXEC_LO << 16 | VCC_LO << 8 | EXEC_LO;
        let s_or_exec = |s: u32| 0x8000_0000 | 0x10 << 23 | EXEC_LO << 16 | s << 8 | EXEC_LO;
        let s_cbranch_execnz = |off: i16| 0xBF80_0000 | 9 << 16 | (off as u16) as u32;

        // Prologue: save exec, copy uniform s0 -> v2.
        // Loop body (9 dwords): readfirstlane/readlane on divergent v0 (s16, s17) and uniform v2
        // (s18, s19), mask off matching lanes, and branch back while EXEC != 0.
        let mut words = vec![s_mov_b32(20, EXEC_LO), v_mov_b32(2, 0)];
        words.push(v_readfirstlane(16, 0));
        words.extend_from_slice(&v_readlane(17, 0, 128));
        words.push(v_readfirstlane(18, 2));
        words.extend_from_slice(&v_readlane(19, 2, 128));
        words.extend([
            v_cmp_eq_v0(0),
            s_andn2_exec_vcc,
            s_cbranch_execnz(-9),
            s_or_exec(20),
            S_ENDPGM,
        ]);

        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 8,
            layout: vec![RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            }],
            used: Vec::new(),
            io: StageIo::Cs(ComputeIo {
                rsrc2: 4 << 1,
                threads: [64, 1, 1],
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))
            .expect("resource::track");
        let stage_io = io::raise(&p, &native).expect("io::raise");
        let parts = Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &stage_io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        };
        let fixed = Fixed::new(&parts);
        let uj = UniformJoins::of(&parts, &fixed.scalar, &fixed.descriptors);

        let find_write = |sgpr: u8| {
            p.blocks
                .iter()
                .enumerate()
                .find_map(|(b, blk)| {
                    blk.insts
                        .iter()
                        .find_map(|inst| inst.write(Reg::S(sgpr)).map(|v| (b, v)))
                })
                .unwrap_or_else(|| panic!("expected write to s{sgpr}"))
        };

        let (b_rf_div, s16) = find_write(16);
        let (b_rl_div, s17) = find_write(17);
        let (b_rf_uni, s18) = find_write(18);
        let (b_rl_uni, s19) = find_write(19);
        assert!(
            UniformJoins::can_reach(b_rf_div, b_rf_div, &uj.succ),
            "test setup: v_readfirstlane_b32 block must be in a loop"
        );
        assert!(
            UniformJoins::can_reach(b_rl_div, b_rl_div, &uj.succ),
            "test setup: v_readlane_b32 block must be in a loop"
        );
        assert_eq!(b_rf_div, b_rf_uni);
        assert_eq!(b_rl_div, b_rl_uni);
        assert!(!res.waterfall.reads.contains(&s16), "test setup: not a waterfall read");
        assert!(!res.waterfall.reads.contains(&s17), "test setup: not a waterfall read");

        assert!(
            !uj.wave_uniform.contains(&s16),
            "loop v_readfirstlane_b32 on non-uniform v0 must be excluded from wave_uniform"
        );
        assert!(
            !uj.wave_uniform.contains(&s17),
            "loop v_readlane_b32 on non-uniform v0 must be excluded from wave_uniform"
        );
        assert!(
            uj.wave_uniform.contains(&s18),
            "control: loop v_readfirstlane_b32 on uniform v2 should stay in wave_uniform"
        );
        assert!(
            uj.wave_uniform.contains(&s19),
            "control: loop v_readlane_b32 on uniform v2 should stay in wave_uniform"
        );
    }

    /// Regression test (Round 2 High #2): a Wave32 Mesh Shader reading `Input::MergedWaveInfo`
    /// (`s3`) must exclude `s3` (and values derived from it) from `wave_uniform`.
    #[test]
    fn mesh_shader_merged_wave_info_s3_is_excluded_from_wave_uniform() {
        use super::{Fixed, Parts, UniformJoins};
        use crate::io::Input;
        use crate::ir::Reg;
        use crate::{io, ir, native::*, resource, structure};

        const S_ENDPGM: u32 = 0xBF81_0000;
        let s_mov_b32 = |sdst: u32, src0: u32| 0xBE80_0000 | sdst << 16 | 0x03 << 8 | src0;
        // s_lshr_b32 s16, s3, 24; s_mov_b32 s17, s8; s_endpgm
        let s_lshr_b32 = |sdst: u32, src0: u32, src1: u32| {
            0x8000_0000 | 0x20 << 23 | sdst << 16 | src1 << 8 | src0
        };
        let words = [s_lshr_b32(16, 3, 128 + 24), s_mov_b32(17, 8), S_ENDPGM];

        let native = NativeProgram {
            stage: HwStage::Ms,
            wave64: false,
            vgprs: 8,
            layout: vec![RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 0,
                slot: 0,
            }],
            used: Vec::new(),
            io: StageIo::Ms(MeshIo {
                outputs: Vec::new(),
                clip_cntl: 0,
                threads: 32,
                max_vertices: 3,
                max_primitives: 1,
                topology: 2,
                lds_bytes: 0,
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))
            .expect("resource::track");
        let stage_io = io::raise(&p, &native).expect("io::raise");
        let parts = Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &stage_io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        };
        let fixed = Fixed::new(&parts);
        let uj = UniformJoins::of(&parts, &fixed.scalar, &fixed.descriptors);

        let s3_in = p
            .inputs
            .iter()
            .find_map(|&(reg, v)| (reg == Reg::S(3)).then_some(v))
            .expect("test setup: s3 input");
        assert!(
            stage_io
                .inputs
                .iter()
                .any(|&(v, kind)| v == s3_in && matches!(kind, Input::MergedWaveInfo)),
            "test setup: s3 must be raised as Input::MergedWaveInfo"
        );
        let s16 = p
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .find_map(|inst| inst.write(Reg::S(16)))
            .expect("s16 write");
        let s17 = p
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .find_map(|inst| inst.write(Reg::S(17)))
            .expect("s17 write");

        assert!(
            !uj.wave_uniform.contains(&s3_in),
            "Input::MergedWaveInfo (s3) must be excluded from wave_uniform"
        );
        assert!(
            !uj.wave_uniform.contains(&s16),
            "value derived from Input::MergedWaveInfo (s3) must not be in wave_uniform"
        );
        assert!(
            uj.wave_uniform.contains(&s17),
            "control: normal Mesh Shader user-data SGPR (s8) should remain in wave_uniform"
        );
    }

    /// Regression test (Round 2 Medium #3): `v_mov_b32 v255, s0` and 64-bit `v[254:255]` VALU
    /// ops inside `UniformJoins::of` must execute without `u8` addition overflow panic in
    /// `is_dst_only`.
    #[test]
    fn uniform_joins_handles_v255_and_v254_255_without_u8_overflow() {
        use super::{Fixed, Parts, UniformJoins};
        use crate::ir::Reg;
        use crate::{io, ir, native::*, resource, structure};

        const S_ENDPGM: u32 = 0xBF81_0000;
        let v_mov_b32 = |vdst: u32, src0: u32| 0x7E00_0000 | vdst << 17 | 0x01 << 9 | src0;
        let v_cvt_f64_u32 = |vdst: u32, src0: u32| 0x7E00_0000 | vdst << 17 | 0x16 << 9 | src0;
        let v_lshlrev_b64 = |vdst: u32, shift: u32, vsrc1: u32| {
            [0xD400_0000 | 0x2FF << 16 | vdst, shift | ((256 + vsrc1) << 9)]
        };
        let v_readfirstlane = |sdst: u32, vsrc: u32| 0x7E00_0000 | sdst << 17 | 0x02 << 9 | (256 + vsrc);

        // Exercise `v.dst` and `v.src` at the top of the `u8` VGPR range (`v255` and `v[254:255]`)
        // in a PS where `v_readfirstlane_b32` requires `vgpr_uniform` propagation to succeed.
        let mut words = vec![
            v_mov_b32(255, 0),
            v_mov_b32(253, 256 + 255),
            v_cvt_f64_u32(254, 0),
        ];
        words.extend_from_slice(&v_lshlrev_b64(254, 129, 254));
        words.extend([
            v_readfirstlane(16, 255),
            v_readfirstlane(17, 254),
            S_ENDPGM,
        ]);

        let native = NativeProgram {
            stage: HwStage::Ps,
            wave64: false,
            vgprs: 256,
            layout: vec![RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            }],
            used: Vec::new(),
            io: StageIo::Ps {
                inputs: Vec::new(),
                input_addr: 0,
                db_shader_control: 0,
                cb_shader_mask: 0xf,
                patches: Vec::new(),
            },
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))
            .expect("resource::track");
        let stage_io = io::raise(&p, &native).expect("io::raise");
        let parts = Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &stage_io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        };
        let fixed = Fixed::new(&parts);
        let uj = UniformJoins::of(&parts, &fixed.scalar, &fixed.descriptors);

        let s16 = p
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .find_map(|inst| inst.write(Reg::S(16)))
            .expect("s16 write");
        let s17 = p
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .find_map(|inst| inst.write(Reg::S(17)))
            .expect("s17 write");
        assert!(
            uj.wave_uniform.contains(&s16),
            "v255 copied from uniform s0 should propagate through vgpr_uniform without overflow"
        );
        assert!(
            uj.wave_uniform.contains(&s17),
            "v[254:255] computed from uniform s0 should propagate through vgpr_uniform without overflow"
        );
    }
}
