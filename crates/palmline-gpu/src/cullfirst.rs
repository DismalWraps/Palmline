//! The title's culling on the card never runs without its pipelines
//! (`PALMLINE_CULL_FIRST`, on by default; `0` as before).
//!
//! Each frame the title builds a depth pyramid (`CS_InitDepthPyramid3x3`,
//! `CS_DepthPyramid2`/`4`, `PS_DownsampleMinDepth`), resets its counts
//! (`CS_InitBatchCullDispatchArgs`, `CS_BatchCullInitArgs`,
//! `CS_InitTotalCulledMeshlets`, `CS_ClearCulledMeshletOffsets`,
//! `CS_AllocBatchCSCullOutput`) and culls (`CS_BatchCullMeshlets` and its
//! forms, `CS_Prop_`/`Tree_`/`Grass_`/`Slod_`/`Simple_BatchCull`,
//! `CS_Visibility`, `CS_CullMaskPass`) into the counts its indirect mesh
//! dispatches read. One of them dropped leaves those draws with another
//! frame's counts: trees and objects flicker in and out, and the indirect
//! draws read counts no dispatch of this frame wrote.
//!
//! So a pipeline with one of these programs is waited for however long it
//! takes to make (`crate::pipeline::make`'s `ready`; where the title's
//! watchdog is fed every pipeline is waited for so already, this covers the
//! budgeted waits of `PALMLINE_PIPELINE_WAIT_MS` and a run without the
//! watchdog's feed), and `PALMLINE_SKIP_PIPELINES` does not skip it. A quad
//! mask variant still falls back to its base pipeline as before.

use std::ffi::OsStr;
use std::sync::OnceLock;

/// The switch.
const NAME: &str = "PALMLINE_CULL_FIRST";

/// The program name a shader container carries (`group:Name_hash`, followed
/// by `_Wrapped` in the container).
fn program_name(container: &[u8]) -> Option<&str> {
    const END: &[u8] = b"_Wrapped";
    let at = container.windows(END.len()).position(|w| w == END)?;
    let start = container[..at]
        .iter()
        .rposition(|&b| !(b.is_ascii_alphanumeric() || b == b'_' || b == b':'))
        .map_or(0, |i| i + 1);
    (at - start >= 4).then(|| std::str::from_utf8(&container[start..at]).ok()).flatten()
}

/// A program name without its group (`group:`) and its hash suffix (`_445ed429`).
fn bare(name: &str) -> &str {
    let name = name.rsplit(':').next().unwrap_or(name);
    match name.rsplit_once('_') {
        Some((head, tail)) if tail.len() == 8 && tail.bytes().all(|b| b.is_ascii_hexdigit()) => head,
        _ => name,
    }
}

/// Whether the program named `name` builds the depth pyramid, resets the
/// culling's counts or culls.
fn in_chain(name: &str) -> bool {
    let n = bare(name);
    let has = |s: &str| n.contains(s);
    has("DepthPyramid")
        || has("DownsampleMinDepth")
        || has("HiZ")
        || has("Hiz")
        || has("BatchCull")
        || has("CullMeshlets")
        || has("CulledMeshlet")
        || has("BatchCSCull")
        || has("BatchNoCull")
        || has("CullMaskPass")
        || n == "CS_Visibility"
}

/// Whether a `stage` shader with `container` is part of the culling chain
/// (compute and pixel programs only).
pub(crate) fn of_container(stage: &str, container: &[u8]) -> bool {
    matches!(stage, "compute" | "pixel") && program_name(container).is_some_and(in_chain)
}

/// The switch from its value: on when unset, empty or an on word; off for an
/// off word (`palmline_core::switch::asked_in`).
fn on_of(value: Option<&OsStr>) -> bool {
    palmline_core::switch::asked_in(NAME, value).unwrap_or(true)
}

/// `PALMLINE_CULL_FIRST`, read once (said once, at the first pipeline of
/// the chain that is not made yet).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = on_of(std::env::var_os(NAME).as_deref());
        tracing::info!(
            on,
            "culling: the title's culling chain waits for its pipelines and is never skipped (PALMLINE_CULL_FIRST)"
        );
        on
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read_from_the_container() {
        assert_eq!(
            program_name(b"\0\x01billboard_nobump:CS_RaytracingResolve_a56bfb9c_Wrapped\0"),
            Some("billboard_nobump:CS_RaytracingResolve_a56bfb9c")
        );
        assert_eq!(program_name(b"..PS_DownsampleMinDepth_0123abcd_Wrapped.."), Some("PS_DownsampleMinDepth_0123abcd"));
        assert_eq!(program_name(b"nothing here"), None);
        assert_eq!(program_name(b"\0ab_Wrapped"), None);
        assert_eq!(bare("g:CS_Visibility_0123abcd"), "CS_Visibility");
        assert_eq!(bare("CS_DepthPyramid4"), "CS_DepthPyramid4");
        assert_eq!(bare("CS_Tree_BatchCull_xyz"), "CS_Tree_BatchCull_xyz");
    }

    #[test]
    fn the_chain_is_known_by_name() {
        for n in [
            "g:CS_InitDepthPyramid3x3_0123abcd",
            "CS_DepthPyramid4",
            "PS_DownsampleMinDepth",
            "CS_InitBatchCullDispatchArgs",
            "CS_BatchCullInitArgs",
            "CS_InitTotalCulledMeshlets",
            "CS_ClearCulledMeshletOffsets",
            "CS_AllocBatchCSCullOutput",
            "x:CS_BatchCullMeshlets_Prev_deadbeef",
            "CS_Tree_BatchCull",
            "CS_Visibility",
            "g:CS_Visibility_0123abcd",
            "CS_CullMaskPass",
        ] {
            assert!(in_chain(n), "{n}");
        }
        for n in ["CS_LodBlend", "CS_RaytracingResolve", "PS_Visibility2", "CS_Tonemap_0123abcd"] {
            assert!(!in_chain(n), "{n}");
        }
    }

    #[test]
    fn only_compute_and_pixel_programs_are_in_the_chain() {
        assert!(of_container("compute", b"a:CS_Tree_BatchCull_0123abcd_Wrapped"));
        assert!(of_container("pixel", b"a:PS_DownsampleMinDepth_0123abcd_Wrapped"));
        assert!(!of_container("vertex", b"a:CS_Tree_BatchCull_0123abcd_Wrapped"));
        assert!(!of_container("compute", b"a:CS_Tonemap_0123abcd_Wrapped"));
        assert!(!of_container("compute", b""));
    }

    #[test]
    fn the_switch_is_on_unless_turned_off() {
        let v = |s: &str| on_of(Some(OsStr::new(s)));
        assert!(on_of(None));
        assert!(v(""));
        assert!(v("1"));
        assert!(v("on"));
        assert!(!v("0"));
        assert!(!v("off"));
        assert!(!v(" \"0\" "));
    }
}
