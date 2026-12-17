//! Where ray tracing is off on a card that has it: what the programs that
//! trace are bound so that they run ([`Misses`]), and those that stay dropped.

use std::sync::OnceLock;

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::*;

use super::{COUNTS_DWORDS, made};
use super::setup::{BufferUse, Empty, buffer, make_empty};

/// Where ray tracing is off by `PALMLINE_BVH_BUILDER=0` on a card that has tier 1.1: what the
/// programs that trace are bound so that they run and every ray misses, as the title's rays
/// found nothing in VIctory-RT without its builder. Dropped, they leave their outputs as they
/// were: the title's later passes then read old or never written memory (a face under a black
/// mask). Below tier 1.1 they cannot run at all, and are dropped. The shadow traces stay
/// dropped here too ([`SHADOW_TRACES`]).
pub(super) struct Misses {
    /// The empty top level, bound to every structure view and shown in every heap slot that
    /// holds one, with the bottom level its one instance names.
    pub(super) empty: Empty,
    /// Stands for the positions' pool and every instance array (read only at a committed hit:
    /// never).
    pub(super) pool: ID3D12Resource,
    /// The sites' counters, as [`Ready::counts`] (written by shaders, not read).
    pub(super) counts: ID3D12Resource,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Misses {}

// SAFETY: as above.
unsafe impl Sync for Misses {}

pub(super) static MISSES: OnceLock<Misses> = OnceLock::new();

/// [`Misses`], if they were made ([`make_ready`], at the switch).
pub(super) fn misses() -> Option<&'static Misses> {
    MISSES.get()
}

/// The programs that trace shadow rays, which stay dropped without ray tracing, also where
/// [`Misses`] are made. With every ray missing they write "lit" over what the shadow maps
/// gave: the sun's traced tiles (the tiles on a shadow edge,
/// CS_RTConstantCostShadowsTileClassificationNormalCones puts on their lists) came out as
/// blocks of sunlight next to shadowed ones, and the local lights shone through walls
/// (run lt-b3). Dropped, the shadow-map result the trace would refine is left (run lt-b), as
/// below tier 1.1, where they cannot run at all.
const SHADOW_TRACES: &[u64] = &[
    // CS_RTShadowTrace32* (the sun's traced tiles; Temporal, OneOverNRPP, Tiled, FarOnly)
    0xe9c3_9e7e_fe3c_508d,
    0x8816_46f6_29ed_5b13,
    0xfb51_5ca9_5d69_4c18,
    0x534b_3645_dd34_4ab2,
    0x43ce_3255_529b_200a,
    0xb1e1_f8b5_8b12_a8bb,
    0xc2d3_fdef_fa83_9418,
    0xa96b_b7e1_9625_fc8d,
    0xffd9_788b_a9fe_c033,
    0xa41f_0b55_3a07_e79d,
    0x9ad3_5778_22ed_8af2,
    0x9701_445d_b7a7_e2f9,
    0x693d_1d78_7d4a_22eb,
    0x22f3_f0f7_4693_bff9,
    0xd50c_03da_6d93_5d87,
    0xf656_e96a_62bb_116b,
    0x7ec1_22fc_9eed_f367,
    0x2219_25bf_9ed4_e06e,
    0x1250_dc06_56b3_c091,
    0x8137_8347_8ebb_80e6,
    // CS_RTDistantShadowTrace* and RTDistantLODLightShadow
    0xa1b2_0bc4_7e3c_9597,
    0xe8c9_6235_8d86_2e3f,
    0xafee_a48b_bb99_13ad,
    0x1782_9ac7_1aab_4e8d,
    0xb0f7_1128_0e29_8008,
    // CS_RaytraceShadows_Mixed, RaytraceShadows_Shared
    0x0873_f80d_d84a_3c5c,
    0x51ad_a146_938b_49a2,
    // CS_TraceShadowRays_* (the local lights): Checkerboard, Eighth, Full, Half, Quarter,
    // FullAdaptive, Fullres
    0x559d_9f01_84e1_5fe3,
    0x96cc_b14e_f981_fd85,
    0x07c9_3bfb_77fe_cebb,
    0x002e_93a6_cc2a_a355,
    0x0e64_f14f_ae06_0d04,
    0xdbdb_f362_9872_7135,
    0x4e81_6e1e_f600_ddcf,
    // LaserLightShadowRaytracing
    0x32ed_072b_9f84_5048,
    // IrradianceCache_ShadowTrace, _WithFar
    0x5f13_c955_0dc4_ab39,
    0xf607_780a_a8e5_02d0,
];

/// On a card without inline ray queries (below ray-tracing tier 1.1,
/// `palmline_shader::emit::host_inline_rt`), whether the dispatch of program `hash` is
/// dropped: one of [`SHADOW_TRACES`], whose rays would all miss and write "lit" over what the
/// shadow maps gave, as with ray tracing switched off on a card that has the tier. Said once
/// per program. False on a card with inline ray queries.
pub(crate) fn shadow_trace_dropped(hash: &str) -> bool {
    if palmline_shader::emit::host_inline_rt() || !u64::from_str_radix(hash, 16).is_ok_and(|h| SHADOW_TRACES.contains(&h)) {
        return false;
    }
    static SAID: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if !said.iter().any(|h| h == hash) {
        said.push(hash.to_owned());
        tracing::info!(hash, "host ray tracing: below tier 1.1, a shadow trace is dropped (the shadow maps' result stays)");
    }
    true
}

/// [`Misses`] for the program `hash` (as the log prints it): none for [`SHADOW_TRACES`].
pub(super) fn misses_for(hash: &str) -> Option<&'static Misses> {
    let shadows = u64::from_str_radix(hash, 16).is_ok_and(|h| SHADOW_TRACES.contains(&h));
    misses().filter(|_| !shadows)
}

/// The top level a structure view is bound to where no host one is built there: [`Ready`]'s
/// empty one, else [`Misses`]'.
pub(super) fn empty_top() -> Option<&'static ID3D12Resource> {
    made().map(|r| &r.empty.top).or_else(|| misses().map(|m| &m.empty.top))
}

/// [`Misses`] on this card (called with ray tracing switched off, tier 1.1 or above).
pub(super) fn make_misses(host: &'static crate::host::Host) -> Option<Misses> {
    let device = host.device.cast::<ID3D12Device5>().ok()?;
    let empty = make_empty(host, &device)?;
    let pool = buffer(64 << 10, BufferUse::Other("ray tracing: misses' stand-in pool"))?;
    let (counts, data) = host.shared_buffer(crate::hostmem::Pool::RayTracing, u64::from(COUNTS_DWORDS) * 4)?;
    // SAFETY: the mapping of a buffer of that many bytes.
    unsafe { std::ptr::write_bytes(data, 0, COUNTS_DWORDS as usize * 4) };
    crate::host::name(&counts, || "host ray tracing counts (misses)".into());
    Some(Misses { empty, pool, counts })
}
