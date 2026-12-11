// The opaque-ray builds of the ray-tracing replacements, for
// `PALMLINE_OPAQUE_RAYS=1` (`palmline_gpu` `shader_replace.rs`). Shared by
// `build.rs`, which compiles them into `target/shader-replace/opaque-rays/`
// (and its `heap-2097152/`), and the test `tests/opaque_rays.rs`. The
// sources in `shaders/replace/` are not changed: their own builds, the ones
// a run takes without the switch, stay byte for byte what they were.
//
// Why: the walks these programs make over non-opaque candidates hang some
// drivers (DXGI_ERROR_DEVICE_HUNG; larp #3813, seen on an RTX 4080). Every
// ray query of such a program is traced with all geometry opaque: its
// `RayQuery<...>` flags through `OPAQUE_RAYS` and its `TraceRayInline`
// flags through `force_opaque`, which set `RAY_FLAG_FORCE_OPAQUE` (1) and
// clear `RAY_FLAG_FORCE_NON_OPAQUE` (2). A query that already culls by
// opacity (`CULL_OPAQUE` 0x40 or `CULL_NON_OPAQUE` 0x80, in its template or
// a call) is left as it is: DXR allows one opacity flag per query. Alpha-
// tested geometry (foliage, fences) then counts as solid in these traces.
//
// From ByBogdy's victory-bogdy (GPL-3.0-or-later), `apps/bogdy/opaque_rays.rs`,
// after larp #3813's idea and program list.

/// The programs built with opaque rays (larp #3813's eleven: the
/// screen-probe, VBuffer and irradiance-cache tracers and the distant-shadow
/// tracers), all compute programs.
#[allow(dead_code)]
pub const OPAQUE_RAY_PROGRAMS: [&str; 11] = [
    "17829ac71aab4e8d",
    "3592426e3e9142d8",
    "36f04a4ed0ad1d9b",
    "41d9434155880e8a",
    "6d7fe7745ab9c6d8",
    "9ac4b1d124bf5473",
    "a1b20bc47e3c9597",
    "afeea48bbb9913ad",
    "b58eb3ca6ee46427",
    "e8c962358d862e3f",
    "f22a76fcb967ee59",
];

/// What goes first in an opaque-ray build's source.
pub const PRELUDE: &str = "// Palmline: opaque-ray build, every ray of this program traced opaque.\n\
#define OPAQUE_RAYS(f) (((f) & ~2u) | 1u)\n\
uint force_opaque(uint f) { return OPAQUE_RAYS(f); }\n";

/// Whether a flags expression culls by opacity (named, or as a number).
fn culls_by_opacity(flags: &str) -> bool {
    if flags.contains("CULL_NON_OPAQUE") || flags.contains("CULL_OPAQUE") {
        return true;
    }
    flags
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| word.starts_with(|c: char| c.is_ascii_digit()))
        .filter_map(|word| {
            let w = word.trim_end_matches(['u', 'U']);
            match w.strip_prefix("0x").or_else(|| w.strip_prefix("0X")) {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => w.parse::<u32>().ok(),
            }
        })
        .any(|n| n & 0xC0 != 0)
}

/// A ray query object declared `RayQuery<flags> name;`: where its flags lie
/// in the source, and its name.
struct Query {
    flags: std::ops::Range<usize>,
    name: String,
}

fn queries(src: &str) -> Vec<Query> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = src[from..].find("RayQuery<") {
        let open = from + at + "RayQuery<".len();
        let Some(close) = src[open..].find('>').map(|c| open + c) else { break };
        let rest = &src[close + 1..];
        let name: String =
            rest.trim_start().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        from = close + 1;
        if !name.is_empty() {
            out.push(Query { flags: open..close, name });
        }
    }
    out
}

/// The `TraceRayInline` calls of query `name`: where each call's flags (its
/// second argument) lie in the source.
fn calls(src: &str, name: &str) -> Vec<std::ops::Range<usize>> {
    let needle = format!("{name}.TraceRayInline(");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = src[from..].find(&needle) {
        let start = from + at;
        // Only the whole name (not the end of a longer one).
        let whole = src[..start].chars().next_back().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
        let args = start + needle.len();
        from = args;
        if !whole {
            continue;
        }
        // The second argument: from the first comma at depth 0 to the next.
        let mut depth = 0i32;
        let mut commas = Vec::new();
        for (i, c) in src[args..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' if depth == 0 => break,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    commas.push(args + i);
                    if commas.len() == 2 {
                        break;
                    }
                }
                _ => {}
            }
        }
        if let [first, second] = commas[..] {
            out.push(first + 1..second);
        }
    }
    out
}

/// The opaque-ray build's source of `src`, or `None` when no query of it
/// can be traced opaque.
#[allow(dead_code)]
pub fn opaque_variant(src: &str) -> Option<String> {
    // (range, replacement), applied from the end.
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let queries = queries(src);
    for (i, q) in queries.iter().enumerate() {
        let flags = &src[q.flags.clone()];
        // Its calls: those of its name after it and before the next query of
        // the same name (names are reused in separate blocks).
        let until = queries[i + 1..].iter().find(|n| n.name == q.name).map_or(src.len(), |n| n.flags.start);
        let calls: Vec<_> =
            calls(src, &q.name).into_iter().filter(|c| c.start > q.flags.end && c.end <= until).collect();
        if culls_by_opacity(flags) || calls.iter().any(|c| culls_by_opacity(&src[c.clone()])) {
            continue;
        }
        edits.push((q.flags.clone(), format!("OPAQUE_RAYS({flags})")));
        for c in calls {
            let text = &src[c.clone()];
            let lead = &text[..text.len() - text.trim_start().len()];
            edits.push((c.clone(), format!("{lead}force_opaque({})", text.trim())));
        }
    }
    if edits.is_empty() {
        return None;
    }
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = src.to_owned();
    for (range, with) in edits {
        out.replace_range(range, &with);
    }
    Some(format!("{PRELUDE}{out}"))
}
