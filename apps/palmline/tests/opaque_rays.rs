//! The opaque-ray builds of the ray-tracing replacements
//! (`build_support/opaque_rays.rs`, compiled by `build.rs`): every query a
//! build changes, it changes in both places, none that culls by opacity,
//! and nothing else of the source.

#[path = "../build_support/opaque_rays.rs"]
mod opaque_rays;

use opaque_rays::{OPAQUE_RAY_PROGRAMS, PRELUDE, opaque_variant};

fn source(hash: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../shaders/replace")
        .join(format!("{hash}.compute.hlsl"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// `out` with every `OPAQUE_RAYS(` / `force_opaque(` wrapper taken off
/// again, the prelude left out.
fn unwrapped(out: &str) -> String {
    let mut back = out.strip_prefix(PRELUDE).expect("the prelude first").to_owned();
    for wrapped in ["OPAQUE_RAYS(", "force_opaque("] {
        while let Some(at) = back.find(wrapped) {
            let open = at + wrapped.len();
            let mut depth = 0;
            let close = back[open..]
                .char_indices()
                .find_map(|(i, c)| match c {
                    '(' => {
                        depth += 1;
                        None
                    }
                    ')' if depth == 0 => Some(open + i),
                    ')' => {
                        depth -= 1;
                        None
                    }
                    _ => None,
                })
                .expect("closed");
            back.replace_range(close..=close, "");
            back.replace_range(at..open, "");
        }
    }
    back
}

/// Every program of the list has a query to trace opaque; each query
/// changed is changed at its template and at each of its calls, and
/// nothing else of the source changes.
#[test]
fn every_listed_program_is_traced_opaque_and_nothing_else_changes() {
    for hash in OPAQUE_RAY_PROGRAMS {
        let src = source(hash);
        let out = opaque_variant(&src).unwrap_or_else(|| panic!("{hash}: no query traced opaque"));
        let templates = out.matches("RayQuery<OPAQUE_RAYS(").count();
        let forced = out.matches("force_opaque(").count() - 1; // its definition
        assert!(templates > 0, "{hash}");
        assert_eq!(forced, templates, "{hash}: one call per query");
        assert_eq!(unwrapped(&out), src, "{hash}");
    }
}

#[test]
fn a_query_culling_by_opacity_is_left_as_it_is() {
    let src = "RayQuery<RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH | RAY_FLAG_CULL_NON_OPAQUE> q;\n\
               q.TraceRayInline(s, RAY_FLAG_CULL_NON_OPAQUE, 0x10u, r);\n\
               RayQuery<RAY_FLAG_FORCE_NON_OPAQUE> p;\n\
               p.TraceRayInline(s, 2u, 88u, r);\n\
               RayQuery<RAY_FLAG_NONE> n;\n\
               n.TraceRayInline(s, 0x84, 255u, r);\n\
               RayQuery<RAY_FLAG_NONE> m;\n\
               m.TraceRayInline(s, flags_1089, 255u, r);\n";
    let out = opaque_variant(src).unwrap();
    assert!(out.contains("RayQuery<RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH | RAY_FLAG_CULL_NON_OPAQUE> q;"));
    assert!(out.contains("q.TraceRayInline(s, RAY_FLAG_CULL_NON_OPAQUE, 0x10u, r);"));
    assert!(out.contains("RayQuery<OPAQUE_RAYS(RAY_FLAG_FORCE_NON_OPAQUE)> p;"));
    assert!(out.contains("p.TraceRayInline(s, force_opaque(2u), 88u, r);"));
    assert!(out.contains("RayQuery<RAY_FLAG_NONE> n;"));
    assert!(out.contains("n.TraceRayInline(s, 0x84, 255u, r);"));
    assert!(out.contains("m.TraceRayInline(s, force_opaque(flags_1089), 255u, r);"));
}

#[test]
fn a_source_without_a_ray_query_has_no_opaque_build() {
    assert_eq!(opaque_variant("void main() {}"), None);
}
