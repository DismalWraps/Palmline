//! Xbox Series shaders to host shaders.
//!
//! An Xbox Series shader is a standard DXBC container ([`dxbc`]). Its `DXIL`
//! part ([`dxil`]) may carry Xbox additions around the LLVM bitcode: an
//! `XDAT` table before it indexing blobs after it, among them `xbop`
//! (compiler options) and the zlib-compressed GFX10 code. The bitcode may use
//! console-only intrinsics, so the GFX10 code is translated in general.

/// `eprintln!` for this crate without the standard one's panic when the
/// write fails (a closed pipe, a full disk): this crate runs in the
/// title's process, where that panic ends the game. It does what
/// `palmline_core::out` does, which this crate does not depend on, and is
/// defined before the modules. (Tests keep the standard one, whose lines
/// the test harness captures.)
#[cfg(not(test))]
#[allow(unused_macros)]
macro_rules! eprintln {
    ($($line:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::writeln!(::std::io::stderr().lock(), $($line)*);
    }};
}

pub mod bvh;
pub mod dxbc;
pub mod dxil;
pub mod emit;
pub mod gfx10;
pub mod io;
pub mod ir;
pub mod native;
pub mod resource;
pub(crate) mod scope;
pub mod spill;
pub mod structure;

pub use dxbc::{Container, FourCC, Part};
pub use dxil::{DxilProgram, ShaderKind, XboxExtras};
pub use native::{
    HwStage, NativeProgram, ResourceType, RootParam, RootType, UsedResource, native_programs,
};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ShaderError {
    #[error("not a DXBC container")]
    NotDxbc,
    #[error("malformed shader: {0}")]
    Malformed(&'static str),
    #[error("GFX10 code at {offset:#x}: {reason}")]
    Isa { offset: usize, reason: &'static str },
    /// Valid code the translator cannot handle yet: an opcode name or a construct.
    #[error("GFX10 code at {offset:#x}: {what} is not supported")]
    Unsupported { offset: usize, what: &'static str },
}

/// The translator's own sources, by which translations kept on disk tell
/// whether this translator made them (`palmline-gpu` `shader_cache`): a
/// rebuild that changed no file here keeps them (the fork palmline-amd,
/// 4436f8f1). Every source file of the crate but the data files of the
/// rules by hash (`emit/by_hash/*.rs` and `emit/sites/table.rs`, the
/// tables read by the code of `emit::by_hash` and `emit::sites`): each
/// translation is kept by what of them applies to its program instead
/// ([`emit::rules_for`]). Nor are the modules only tests compile among
/// them (`#[cfg(test)] mod buffer_tests;` and the like in `emit/mod.rs`):
/// they never reach a translation, so editing a test keeps every entry.
pub fn sources() -> &'static [&'static str] {
    &[
        include_str!("bvh.rs"),
        include_str!("dxbc.rs"),
        include_str!("dxil.rs"),
        include_str!("emit/alike.rs"),
        include_str!("emit/bary_gs.rs"),
        include_str!("emit/bitcode.rs"),
        include_str!("emit/bitcode/loop_budget.rs"),
        include_str!("emit/bitcode/mesh_compute.rs"),
        include_str!("emit/bitcode/opt.rs"),
        include_str!("emit/bitcode/pairs.rs"),
        include_str!("emit/bitcode/opt/guarded_facts.rs"),
        include_str!("emit/by_hash.rs"),
        include_str!("emit/container.rs"),
        include_str!("emit/counted.rs"),
        include_str!("emit/fp16_probe.rs"),
        include_str!("emit/host.rs"),
        include_str!("emit/loop_budget.rs"),
        include_str!("emit/lower.rs"),
        include_str!("emit/lower/buffer.rs"),
        include_str!("emit/lower/constants.rs"),
        include_str!("emit/lower/control.rs"),
        include_str!("emit/lower/descriptors.rs"),
        include_str!("emit/lower/fp16.rs"),
        include_str!("emit/lower/dot.rs"),
        include_str!("emit/lower/double.rs"),
        include_str!("emit/lower/export.rs"),
        include_str!("emit/lower/flow.rs"),
        include_str!("emit/lower/halves.rs"),
        include_str!("emit/lower/image.rs"),
        include_str!("emit/lower/inputs.rs"),
        include_str!("emit/lower/inst.rs"),
        include_str!("emit/lower/integer.rs"),
        include_str!("emit/lower/interp.rs"),
        include_str!("emit/lower/intersect.rs"),
        include_str!("emit/lower/io_layout.rs"),
        include_str!("emit/lower/lane_analysis.rs"),
        include_str!("emit/lower/lds.rs"),
        include_str!("emit/lower/memory.rs"),
        include_str!("emit/lower/operands.rs"),
        include_str!("emit/lower/packed.rs"),
        include_str!("emit/lower/perm.rs"),
        include_str!("emit/lower/rayquery.rs"),
        include_str!("emit/lower/rcp.rs"),
        include_str!("emit/lower/scalar.rs"),
        include_str!("emit/lower/setup.rs"),
        include_str!("emit/lower/switches.rs"),
        include_str!("emit/lower/threads.rs"),
        include_str!("emit/lower/vector.rs"),
        include_str!("emit/lower/waves.rs"),
        include_str!("emit/lower/writes.rs"),
        include_str!("emit/made.rs"),
        include_str!("emit/mesh_link.rs"),
        include_str!("emit/mod.rs"),
        include_str!("emit/own_bits.rs"),
        include_str!("emit/rect.rs"),
        include_str!("emit/sampler.rs"),
        include_str!("emit/shader.rs"),
        include_str!("emit/sites.rs"),
        include_str!("emit/sites/checks.rs"),
        include_str!("emit/sites/lanes.rs"),
        include_str!("emit/sites/listed.rs"),
        include_str!("emit/sites/memory.rs"),
        include_str!("emit/sites/plan.rs"),
        include_str!("emit/sites/substitute.rs"),
        include_str!("emit/sites/synthetic.rs"),
        include_str!("emit/threading.rs"),
        include_str!("emit/validator.rs"),
        include_str!("emit/wave.rs"),
        include_str!("gfx10/fields.rs"),
        include_str!("gfx10/mod.rs"),
        include_str!("gfx10/opcodes.rs"),
        include_str!("gfx10/sp3.rs"),
        include_str!("io.rs"),
        include_str!("ir.rs"),
        include_str!("lib.rs"),
        include_str!("native.rs"),
        include_str!("resource.rs"),
        include_str!("scope.rs"),
        include_str!("spill.rs"),
        include_str!("structure.rs"),
    ]
}

/// The synthetic rectangle-list geometry shader's source (`emit/rect.rs`, one of [`sources`]):
/// pipeline creation adds it to a pipeline drawing rectangles (`palmline-gpu`
/// `pipeline::manifest`).
pub fn rect_source() -> &'static str {
    include_str!("emit/rect.rs")
}

/// The switches the translation of a shader reads (`PALMLINE_...`): part of
/// what a kept translation was made with. Not `PALMLINE_NAN_SCRUB`,
/// `PALMLINE_HDR_CLAMP`, `PALMLINE_MESH_COUNTS`, `PALMLINE_INTEL_LEGACY_MUL`,
/// `PALMLINE_INTEL_PAIRS`, `PALMLINE_HBO_PAIRED`, `PALMLINE_CLUSTER_LIGHTS`,
/// `PALMLINE_LDS_WAVE_FENCE`, `PALMLINE_SIZE_UNIFORM` and
/// `PALMLINE_INTEL_BARRIER_GROUP`, which default by the host's card maker or
/// card: the shader cache keys on their state instead, each only while it is
/// on ([`emit::nan_scrub`], [`emit::hdr_clamp`], [`emit::mesh_counts`],
/// [`emit::intel_legacy_mul`], [`emit::intel_pairs`], [`emit::hbo_paired`],
/// [`emit::cluster_lights_paired`], [`emit::lds_wave_fence_key`],
/// [`emit::size_uniform`], [`emit::intel_barrier_group`]).
pub const SWITCHES: &[&str] = &[
    "PALMLINE_BVH_FENCES",
    "PALMLINE_COHERENT_VIEWS",
    "PALMLINE_DEFER_DISCARDS",
    "PALMLINE_GROUP_SYNC",
    "PALMLINE_HEAP_FIRST_LANE",
    "PALMLINE_HEAP_NONUNIFORM",
    "PALMLINE_HOST_NATIVE16",
    "PALMLINE_HOST_WAVE",
    "PALMLINE_JOIN_EDGES",
    "PALMLINE_LANE_ORDER",
    "PALMLINE_LOOP_EXIT",
    "PALMLINE_LOOP_REPORT",
    "PALMLINE_MESH_EDGE_FLAGS",
    "PALMLINE_MOVREL_WATERFALL",
    "PALMLINE_PS_KEEP_WATERFALL",
    "PALMLINE_SECOND_LOD_BIAS",
    "PALMLINE_SHADER_LOOP_BUDGET",
    "PALMLINE_SHADER_LOOP_LIMIT",
    "PALMLINE_SHADER_OPT",
    "PALMLINE_UNUSED_BARYCENTRICS",
];
