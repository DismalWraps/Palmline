// The wide-group builds of replacements, for `PALMLINE_WIDE_GROUPS=1`
// (`palmline_gpu` `shader_replace.rs`). Shared by `build.rs`, which compiles
// them into `target/shader-replace/wide-groups/` (and its `heap-2097152/`),
// and the test `tests/wide_groups.rs`. The sources in `shaders/replace/` are
// not changed: their own builds, the ones a run takes without the switch,
// stay what they were.
//
// Why: the console's groups of these programs are one wave of 32 threads,
// and the host dispatches one group for each. NVIDIA Ada and Blackwell keep
// at most 24 groups resident on an SM, so one-wave groups fill at most 24
// of its 48 warp slots, whatever the registers allow. A wide-group build
// declares a group twice as tall (8x8 for the console's 8x4): each host
// group does the work of two console groups, and the groups past the
// screen leave at the program's first bounds test.
//
// Only for a program that no lane of another thread reaches: no wave
// operation, no group-shared memory, no implicit derivative and no group
// id or thread-in-group id, so that each thread computes its own pixel
// (`SV_DispatchThreadID`) as before ([`wide_variant`] refuses the others).
// The source declares both shapes behind `PALMLINE_WIDE_GROUPS`.

/// The programs with a wide-group build, all compute programs.
#[allow(dead_code)]
pub const WIDE_GROUP_PROGRAMS: [&str; 1] = ["34fb51b8a0312e82"];

/// What goes first in a wide-group build's source.
pub const PRELUDE: &str = "// Palmline: wide-group build, two console groups to a host group.\n\
#define PALMLINE_WIDE_GROUPS 1\n";

/// What in a source (its comments left out) makes one thread's result
/// depend on another's or on its place in the group.
pub const CROSS_LANE: [&str; 22] = [
    "WaveActive",
    "WavePrefix",
    "WaveRead",
    "WaveGet",
    "WaveIs",
    "WaveMatch",
    "WaveMulti",
    "QuadRead",
    "QuadAny",
    "QuadAll",
    "groupshared",
    "GroupMemoryBarrier",
    "AllMemoryBarrierWithGroupSync",
    "DeviceMemoryBarrierWithGroupSync",
    "ddx",
    "ddy",
    "fwidth",
    "CalculateLevelOfDetail",
    "SV_GroupID",
    "SV_GroupThreadID",
    "SV_GroupIndex",
    ".Sample(",
];

/// `src` without its `//` and `/* */` comments (string literals are not
/// looked at: a replacement has none).
pub fn without_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("//") {
            rest = after.find('\n').map_or("", |at| &after[at..]);
        } else if let Some(after) = rest.strip_prefix("/*") {
            rest = after.find("*/").map_or("", |at| &after[at + 2..]);
        } else {
            let c = rest.chars().next().expect("not empty");
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// The first of [`CROSS_LANE`] in `src`'s code, if any.
pub fn cross_lane(src: &str) -> Option<&'static str> {
    let code = without_comments(src);
    CROSS_LANE.iter().copied().find(|word| code.contains(word))
}

/// The wide-group build's source of `src`: [`PRELUDE`] and `src`, if `src`
/// declares its wide shape behind `PALMLINE_WIDE_GROUPS` and nothing of
/// [`CROSS_LANE`]. Otherwise why not.
pub fn wide_variant(src: &str) -> Result<String, String> {
    let code = without_comments(src);
    if !code.contains("#ifdef PALMLINE_WIDE_GROUPS") {
        return Err("no `#ifdef PALMLINE_WIDE_GROUPS` shape".to_owned());
    }
    if let Some(word) = cross_lane(src) {
        return Err(format!("`{word}`: a thread's result would depend on the group's shape"));
    }
    Ok(format!("{PRELUDE}{src}"))
}
