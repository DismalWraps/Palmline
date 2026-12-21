//! The wide-group builds (`build_support/wide_groups.rs`, compiled by
//! `build.rs`): each program listed declares its wide shape behind the
//! define and reaches no other thread's lane; the build is the source with
//! the define in front, and nothing else changed.

#[path = "../build_support/wide_groups.rs"]
mod wide_groups;

use wide_groups::{PRELUDE, WIDE_GROUP_PROGRAMS, cross_lane, wide_variant, without_comments};

fn source(hash: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../shaders/replace")
        .join(format!("{hash}.compute.hlsl"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn every_listed_program_has_a_wide_build_and_its_own_shape_without_the_define() {
    for hash in WIDE_GROUP_PROGRAMS {
        let src = source(hash);
        let wide = wide_variant(&src).unwrap_or_else(|why| panic!("{hash}: {why}"));
        assert_eq!(wide.strip_prefix(PRELUDE), Some(src.as_str()), "{hash}: only the prelude added");
        let code = without_comments(&src).replace("\r\n", "\n");
        assert!(
            code.contains("#ifdef PALMLINE_WIDE_GROUPS\n[numthreads(8, 8, 1)]\n#else\n[numthreads(8, 4, 1)]\n#endif"),
            "{hash}: 8x8 with the define, the console's 8x4 without"
        );
    }
}

#[test]
fn a_program_that_reaches_another_lane_has_no_wide_build() {
    let shape = "#ifdef PALMLINE_WIDE_GROUPS\n[numthreads(8, 8, 1)]\n#else\n[numthreads(8, 4, 1)]\n#endif\n";
    for body in [
        "uint t = WaveReadLaneFirst(x);",
        "groupshared uint tile[32];",
        "float d = ddx(uv.x);",
        "float4 c = tex.Sample(s0, uv);",
        "void main(uint3 gid : SV_GroupID)",
        "GroupMemoryBarrierWithGroupSync();",
    ] {
        let src = format!("{shape}{body}\n");
        assert!(wide_variant(&src).is_err(), "{body}");
        assert!(cross_lane(&src).is_some(), "{body}");
    }
    // What a comment says, or a level given, does not count.
    let src = format!("{shape}// one Wave32 wave; WaveReadLaneFirst would not do here\nfloat4 c = tex.SampleLevel(s0, uv, 0);\n");
    assert_eq!(cross_lane(&src), None);
    assert!(wide_variant(&src).is_ok());
    // Nor is a source without the wide shape built wide.
    assert!(wide_variant("[numthreads(8, 4, 1)]\nvoid main() {}\n").is_err());
}

#[test]
fn comments_are_taken_out_and_the_code_kept() {
    assert_eq!(without_comments("a // b\nc /* d\ne */ f"), "a \nc  f");
    assert_eq!(without_comments("x"), "x");
    assert_eq!(without_comments("// only"), "");
}
