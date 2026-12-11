//! The rule by hash of the screen-space reflections' ray pre-passes, read from its data file
//! as `emit::by_hash` reads it (`include!`).
//!
//! Here, not in `src/emit/by_hash.rs`: that file is among the translator's sources
//! (`palmline_shader::sources`), and a test added to it would change the key of every kept
//! translation. The data files are not.

/// The names the entries of `WHOLE` give their rule by (`by_hash::Rule`, which is the
/// crate's own).
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    WaveWide,
    LanePairs,
    ConsoleBranches,
    WaveWideMade,
    LocalWaves,
}

const WHOLE: &[(u64, Rule)] = include!("../src/emit/by_hash/whole.rs");

/// CS_RayPrePass_Opaque_SSR and CS_RayPrePass_Alpha run wave-wide on a host of 32-lane
/// waves: their stripped forms leave 4x4 squares in reflections on paint and glass (larp
/// #2935). (`by_hash::rule_of` is `WHOLE`'s first entry for the hash.)
#[test]
fn ssr_ray_pre_passes_run_wave_wide() {
    for (hash, name) in [
        (0x7168_dd78_1ca7_efb9, "CS_RayPrePass_Opaque_SSR"),
        (0xd2b1_69b8_2f67_ec5b, "CS_RayPrePass_Alpha"),
    ] {
        let rule = WHOLE.iter().find(|e| e.0 == hash).map(|e| e.1);
        assert_eq!(rule, Some(Rule::WaveWide), "{name} ({hash:016x})");
    }
}
