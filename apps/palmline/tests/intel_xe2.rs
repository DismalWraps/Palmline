//! The Intel builds of the replacements (`build_support/intel_xe2.rs`, compiled
//! by `build.rs`): every hit-only getter read of a rewritten source is behind a
//! guard of its own query, and a rewrite of a rewritten source changes nothing.

#[path = "../build_support/intel_xe2.rs"]
mod intel_xe2;

use intel_xe2::{GUARDS_HEADER_NAME, guard_committed};

fn sources() -> Vec<(String, String)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("a listing").path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
        if name.ends_with(".hlsl") || name.ends_with(".hlsli") {
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            out.push((name, text));
        }
    }
    out.sort();
    out
}

#[test]
fn a_rewritten_source_reads_no_getter_unguarded() {
    let mut rewritten = 0;
    for (name, text) in sources() {
        let Some(out) = guard_committed(&text) else {
            continue;
        };
        rewritten += 1;
        assert!(out.starts_with(&format!("#include \"{GUARDS_HEADER_NAME}\"")), "{name}");
        // (the include again, and nothing else: every read is guarded, every guard a branch)
        assert_eq!(guard_committed(&out), None, "{name}: a second rewrite changes it");
        assert_eq!(out.contains("\r\n"), text.contains("\r\n"), "{name}: its line ends");
    }
    assert!(rewritten > 0, "no replacement reads a committed hit");
}

#[test]
fn unguarded_reads_are_guarded_and_guards_take_branch() {
    let src = "void f()\n{\n    RayQuery<0> q;\n    uint s = q.CommittedStatus();\n    float t = q.CommittedRayT();\n    \
               uint a = q.CommittedInstanceIndex(); // a\n    uint b = q.CommittedGeometryIndex();\n    \
               bool c = q.CommittedTriangleFrontFace() && x;\n    if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT)\n    {\n        \
               d = q.CommittedPrimitiveIndex();\n    }\n    e = r.CommittedPrimitiveIndex();\n}\n";
    let out = guard_committed(src).expect("rewritten");
    let want = "#include \"intel_rayquery_guards.hlsli\"\nvoid f()\n{\n    RayQuery<0> q;\n    uint s = q.CommittedStatus();\n    \
                float t = q.CommittedRayT();\n    uint a = 0u;\n    uint b = 0u;\n    \
                [branch] if (q.CommittedStatus() != COMMITTED_NOTHING)\n    {\n        a = q.CommittedInstanceIndex();// a\n        \
                b = q.CommittedGeometryIndex();\n    }\n    bool c = palmline_rq_CommittedTriangleFrontFace(q) && x;\n    \
                [branch] if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT)\n    {\n        d = q.CommittedPrimitiveIndex();\n    }\n    \
                e = palmline_rq_CommittedPrimitiveIndex(r);\n}\n";
    assert_eq!(out, want);
    assert_eq!(guard_committed("void g() { RayQuery<0> q; float t = q.CommittedRayT(); }\n"), None);
}

#[test]
fn group_memory_of_a_barrierless_wave_is_fenced() {
    let src = "groupshared uint lds[64];\n[WaveSize(32)]\n[numthreads(32, 1, 1)]\nvoid main(uint i : SV_GroupIndex)\n{\n    \
               if (i == 0u)\n        lds[0] = 7u;\n    uint v = lds[0];\n    if (v > 1u)\n    {\n        lds[i] = v;\n    }\n    \
               else if (lds[1] > 0u)\n    {\n    }\n}\n";
    let out = intel_xe2::fence_group_memory(src).expect("fenced");
    let want = "groupshared uint lds[64];\n[WaveSize(32)]\n[numthreads(32, 1, 1)]\nvoid main(uint i : SV_GroupIndex)\n{\n    \
                if (i == 0u)\n        lds[0] = 7u;\n        GroupMemoryBarrier();\n    uint v = lds[0];\n    if (v > 1u)\n    {\n        GroupMemoryBarrier();\n        \
                lds[i] = v;\n        GroupMemoryBarrier();\n    }\n    else if (lds[1] > 0u)\n    {\n    }\n}\n";
    assert_eq!(out, want);
    // (a program with a barrier of its own, or no wave size of 32, is left as it is)
    assert_eq!(intel_xe2::fence_group_memory(&out), None);
    assert_eq!(intel_xe2::fence_group_memory(&src.replace("[WaveSize(32)]", "")), None);
    // (an array no statement reads is not fenced)
    assert_eq!(intel_xe2::fence_group_memory(&src.replace("uint v = lds[0];", "uint v = 2u;").replace("else if (lds[1] > 0u)", "else")), None);
}

#[test]
fn every_intel_variant_is_stable() {
    let mut fenced = 0;
    for (name, text) in sources() {
        if !name.ends_with(".hlsl") {
            continue;
        }
        if let Some(out) = intel_xe2::fence_group_memory(&text) {
            fenced += 1;
            assert!(intel_xe2::intel_variant(&text).is_some_and(|v| v.contains("GroupMemoryBarrier();")), "{name}");
            assert_eq!(intel_xe2::fence_group_memory(&out), None, "{name}");
        }
    }
    assert!(fenced > 0, "no barrierless wave of 32 reads its group memory");
}
