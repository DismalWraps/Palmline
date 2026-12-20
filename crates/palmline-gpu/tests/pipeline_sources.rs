//! Keeps `pipeline-sources.txt` honest: the sources the pipeline warm manifest's identity
//! follows from (`src/pipeline/manifest.rs`, `build/identity.rs`). A file that decides a
//! pipeline's description or its blob's name and is not listed fails here, so that a change
//! of it cannot leave the manifest naming blobs of an older build (after larpcity/larp
//! 63302cab, #5928, ExzoTikStyle, GPL-3.0, `tests/pipeline_sources.rs`).
//!
//! What it checks: every file listed is there; every module the listed files of this crate
//! name (`crate::x`, `super::x`) is listed itself or named in [`NOT_DESCRIBING`] with the
//! reason it changes no description; every other crate they name is the translator (listed
//! whole) or named in [`OTHER_CRATES`]; a folder of a listed module is listed whole; a file
//! a folder's line leaves out as a test's is compiled only for tests; and every setting the
//! crate gives the translator is in the settings the shader cache and the manifest share.

#[path = "../build/identity.rs"]
mod identity;

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};

/// Modules of this crate the listed files name that decide nothing of a pipeline's
/// description, its translation or its blob's name, each with the reason.
const NOT_DESCRIBING: &[(&str, &str)] = &[
    ("ambient", "the ambient light pass's own runtime state, read by draws, not by a description"),
    ("arc", "tells the translator the Intel Arc card (`set_host_arc_b`), which the shared translation settings hash"),
    ("askwhy", "stall and hang reports"),
    ("barriers", "resource state transitions recorded on lists"),
    ("bufobj", "where buffers are placed in memory, not how a pipeline is described"),
    ("capture", "frame captures and their markers"),
    ("commit_pressure", "runtime Windows system-commit headroom sampler for mip and texture-heap trimming"),
    ("cardmem", "card memory budgets"),
    ("cardzones", "counters of card memory zones"),
    ("constcheck", "diagnostics: checks of constant buffers' contents"),
    ("copyback", "copies back to the processor"),
    ("copystat", "copy and allocation counters"),
    ("cullfirst", "which pipelines a draw waits for and never skips, by their programs' names"),
    ("custom_dof", "the depth of field of ours, passes of our own beside the title's"),
    ("dlss", "the upscaler's runtime state"),
    ("drivercache", "the driver's own shader cache: its views trimmed from the working set, mapped at the loading screen"),
    ("exposure_barrier", "a barrier between the exposure passes, recorded on lists"),
    ("fence", "fences between queues"),
    ("finals", "the final targets of a frame and their checks"),
    ("frame", "frame counters and pacing"),
    ("gather_order", "full barriers around the ray-traced gathers' indirect dispatches, recorded on lists"),
    ("gps_line", "the route painted on the road, passes of our own beside the title's"),
    ("heapfeed", "copies into the descriptor heaps at run time"),
    ("heappass", "makes the heap pass's buffer views ahead of it on helper threads, the views the pass makes anyway"),
    ("heaps", "descriptor heap pools; the limits a translation reads are in the shared translation settings"),
    ("host", "the device and its queues; what of it a description or a translation reads (the adapter, driver, capabilities, wave size, view limits) is in the manifest's identity by itself (`Parts`)"),
    ("hostmem", "upload memory"),
    ("hud_layout", "the interface's layout"),
    ("hudless", "the frame without the interface, for frame generation"),
    ("list", "command lists"),
    ("loopreport", "diagnostics: the translated loops' limit reports"),
    ("made", "a table of what was made"),
    ("memory", "the title's memory and its mappings"),
    ("mips", "which texture levels are resident"),
    ("mvfg", "motion vectors for frame generation, a pass of its own"),
    ("object", "the host objects' handles and lifetimes"),
    ("overlay", "the overlay and its figures"),
    ("pager", "texture page mappings"),
    ("passes", "diagnostics: counters of passes"),
    ("passrec", "diagnostics: a record of passes"),
    ("perf_flags", "performance trace switches"),
    ("pickwatch", "diagnostics: watches of picked views"),
    ("pieces", "where pieces of buffers lie"),
    ("pix", "PIX markers and whether PIX is there; its mode is in the blobs' folder, a part of the identity"),
    ("placedrt", "render targets placed in a heap of their own; the textures' descriptions are the same"),
    ("planes", "the planes laid over the scene at present"),
    ("poolheap", "pooled heaps"),
    ("query", "query heaps"),
    ("queue", "command queue submissions"),
    ("regions", "memory regions and their aliases"),
    ("residency", "what is resident on the card"),
    ("rr", "ray reconstruction: where the title's G-buffer pass is found and its targets made into the upscaler's guides, not the title's pipelines"),
    ("safecopy", "diagnostics: checked buffer copies"),
    ("shader_index", "the index of the cached translations, read to find them, not to make them"),
    ("shadow", "the shadow tables of title addresses"),
    ("sharpen", "the sharpening pass, a pipeline of its own outside the title's"),
    ("shows", "diagnostics: descriptions of views as text"),
    ("skinstat", "diagnostics: counters of skinned draws"),
    ("slotfree", "views' slots freed frames later"),
    ("sparse", "tiled resources' page updates"),
    ("stall", "waits and stalls counted"),
    ("tablefill", "descriptor tables filled at run time"),
    ("tableslots", "diagnostics: material slots"),
    ("texevents", "events of textures' lives, logged"),
    ("texheap", "the texture heap"),
    ("texlevels", "diagnostics: textures' levels"),
    ("texture", "textures made and their views"),
    ("vmcalls", "calls of the console's runtime"),
    ("watch", "diagnostics: watches of resources"),
    ("wcheap", "write-combined heap ownership and release notifications, not pipeline descriptions"),
];

/// Parts of a listed module left out of the list, each with the reason (a folder ends in
/// `/`): the module's folder is otherwise listed whole.
const NOT_DESCRIBING_PARTS: &[(&str, &str)] = &[
    (
        "pipeline/make.rs",
        "the makers: what a pipeline is made from and when; its description is made in \
         `pipeline/host.rs` from the shaders and state it hands over, and the title's key it \
         gives is only looked up in the manifest, a key it changes finds no entry",
    ),
    ("pipeline/make/", "the makers' parts: the queue, its workers, the hold, waits, residency"),
    (
        "pipeline/memory_gate.rs",
        "how many threads a warm makes pipelines on, by the free memory; not what a pipeline is \
         described as",
    ),
    (
        "pipeline/catalog.rs",
        "how the catalogs' bytes are read (a file mapping or a copy of the valid records); what \
         a listed pipeline is described as is read from those bytes in `pipeline/created.rs`",
    ),
];

/// Whether `rel` (under `src`) is one of [`NOT_DESCRIBING_PARTS`].
fn part_not_describing(rel: &str) -> bool {
    NOT_DESCRIBING_PARTS.iter().any(|&(part, _)| match part.strip_suffix('/') {
        Some(folder) => rel.starts_with(folder) && rel[folder.len()..].starts_with('/'),
        None => rel == part,
    })
}

/// Other crates the listed files name, with the reason none decides a description; the
/// translator (`palmline_shader`) is listed whole.
const OTHER_CRATES: &[(&str, &str)] = &[
    ("palmline_core", "switch words and output helpers; the switches' values are in the manifest's identity"),
    ("palmline_tracy", "profiler zones"),
    ("palmline_loader", "the watchdog's heartbeat and stack dumps"),
    ("palmline_hle", "the title's runtime state read for reports"),
    ("palmline_pipeline", "the content-addressed cache that stores entries, not what is in them"),
    ("palmline_formats", "texture formats' data, read when textures are made"),
];

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn list() -> String {
    std::fs::read_to_string(crate_dir().join("pipeline-sources.txt")).unwrap()
}

/// The listed files of a section, relative to the crate's folder.
fn listed(section: &str) -> Vec<String> {
    let list = list();
    identity::files(&crate_dir(), &identity::entries(&list, section)).unwrap()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// `text` with its comments, strings and character literals blanked, so that a path
/// named in a comment or a message is not taken for an import.
fn code_only(text: &str) -> String {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut i = 0;
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    while i < n {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            out.push(' ');
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut depth = 1usize;
            while i < n && depth > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            out.push(' ');
            continue;
        }
        let boundary = i == 0 || !ident(bytes[i - 1]);
        // Raw strings: `r"…"`, `r#"…"#`, `br#"…"#`, `cr#"…"#`.
        if boundary {
            let prefix = if (bytes[i] == b'b' || bytes[i] == b'c') && bytes.get(i + 1) == Some(&b'r') {
                Some(2)
            } else if bytes[i] == b'r' {
                Some(1)
            } else {
                None
            };
            if let Some(prefix) = prefix {
                let mut j = i + prefix;
                while j < n && bytes[j] == b'#' {
                    j += 1;
                }
                if j < n && bytes[j] == b'"' {
                    let hashes = j - (i + prefix);
                    j += 1;
                    while j < n {
                        if bytes[j] == b'"' && j + 1 + hashes <= n && bytes[j + 1..j + 1 + hashes].iter().all(|&b| b == b'#') {
                            j += 1 + hashes;
                            break;
                        }
                        j += 1;
                    }
                    out.push(' ');
                    i = j;
                    continue;
                }
            }
        }
        if bytes[i] == b'"' || (boundary && (bytes[i] == b'b' || bytes[i] == b'c') && bytes.get(i + 1) == Some(&b'"')) {
            if bytes[i] != b'"' {
                i += 1;
            }
            i += 1;
            while i < n {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            out.push(' ');
            continue;
        }
        // Character literals; a lifetime (`'a`) stays.
        if bytes[i] == b'\'' || (boundary && bytes[i] == b'b' && bytes.get(i + 1) == Some(&b'\'')) {
            let q = if bytes[i] == b'b' { i + 1 } else { i };
            if bytes.get(q + 1) == Some(&b'\\') {
                if let Some(end) = (q + 3..(q + 12).min(n)).find(|&k| bytes[k] == b'\'') {
                    i = end + 1;
                    out.push(' ');
                    continue;
                }
            } else if bytes.get(q + 2) == Some(&b'\'') {
                i = q + 3;
                out.push(' ');
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Tok<'a> {
    Ident(&'a str),
    Path,
    Open,
    Close,
    Comma,
    Other,
}

fn tokens(s: &str) -> Vec<Tok<'_>> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
        } else if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Ident(&s[start..i]));
        } else if b == b':' && bytes.get(i + 1) == Some(&b':') {
            out.push(Tok::Path);
            i += 2;
        } else {
            let ch = s[i..].chars().next().unwrap();
            i += ch.len_utf8();
            out.push(match ch {
                '{' => Tok::Open,
                '}' => Tok::Close,
                ',' => Tok::Comma,
                _ => Tok::Other,
            });
        }
    }
    out
}

/// The module path of a file under `src/` (`pipeline/make.rs` is `pipeline::make`).
fn module_of(rel: &str) -> Vec<&str> {
    if rel == "lib.rs" {
        return Vec::new();
    }
    let mut parts: Vec<&str> = rel.split('/').collect();
    if let Some(last) = parts.last_mut() {
        *last = last.strip_suffix(".rs").unwrap_or(last);
    }
    if parts.last() == Some(&"mod") {
        parts.pop();
    }
    parts
}

/// The first names after a path's root (`x` of `crate::x`, `a` and `b` of `crate::{a, b::C}`).
fn heads(toks: &[Tok<'_>], at: usize, out: &mut BTreeSet<String>) {
    match toks.get(at) {
        Some(Tok::Open) => {
            let mut i = at + 1;
            let mut depth = 0usize;
            let mut head = true;
            while let Some(&tok) = toks.get(i) {
                match tok {
                    Tok::Close if depth == 0 => break,
                    Tok::Open => depth += 1,
                    Tok::Close => depth -= 1,
                    Tok::Comma if depth == 0 => head = true,
                    Tok::Ident(name) if head && depth == 0 => {
                        if !matches!(name, "self" | "super" | "crate") {
                            out.insert(name.to_owned());
                        }
                        head = false;
                    }
                    _ if depth == 0 => head = false,
                    _ => {}
                }
                i += 1;
            }
        }
        Some(&Tok::Ident(name)) if !matches!(name, "self" | "super" | "crate") => {
            out.insert(name.to_owned());
        }
        _ => {}
    }
}

/// The top modules of this crate `text` (the file `rel` under `src/`) names, and the other
/// crates of the workspace it names (`palmline_…`).
fn named(text: &str, rel: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let code = code_only(text);
    let toks = tokens(&code);
    let mut path = module_of(rel);
    let mut blocks: Vec<bool> = Vec::new();
    let mut modules = BTreeSet::new();
    let mut crates = BTreeSet::new();
    let mut i = 0;
    while i < toks.len() {
        match toks[i] {
            Tok::Ident("mod") => {
                if let (Some(&Tok::Ident(name)), Some(Tok::Open)) = (toks.get(i + 1), toks.get(i + 2)) {
                    path.push(name);
                    blocks.push(true);
                    i += 3;
                    continue;
                }
            }
            Tok::Open => blocks.push(false),
            Tok::Close => {
                if blocks.pop() == Some(true) {
                    path.pop();
                }
            }
            Tok::Ident("crate") if toks.get(i + 1) == Some(&Tok::Path) => {
                heads(&toks, i + 2, &mut modules);
                i += 2;
                continue;
            }
            Tok::Ident("super") if toks.get(i + 1) == Some(&Tok::Path) => {
                let mut ups = 0;
                let mut j = i;
                while toks.get(j) == Some(&Tok::Ident("super")) && toks.get(j + 1) == Some(&Tok::Path) {
                    ups += 1;
                    j += 2;
                }
                assert!(ups <= path.len(), "{rel}: `super::` {ups} deep in {path:?}");
                match path[..path.len() - ups].first() {
                    Some(&root) => {
                        modules.insert(root.to_owned());
                    }
                    None => heads(&toks, j, &mut modules),
                }
                i = j;
                continue;
            }
            Tok::Ident(name) if name.starts_with("palmline_") && toks.get(i + 1) == Some(&Tok::Path) => {
                // Not a module of that name inside another path (`x::palmline_y::`); a
                // path from the root (`::palmline_y::`) is the crate.
                let inside = i >= 2 && toks[i - 1] == Tok::Path && matches!(toks[i - 2], Tok::Ident(w) if w != "use");
                if !inside {
                    crates.insert(name.to_owned());
                }
            }
            _ => {}
        }
        i += 1;
    }
    (modules, crates)
}

#[test]
fn the_reader_of_paths_takes_what_it_should() {
    let (m, _) = named("use crate::{draw, rt::X};", "pipeline/make.rs");
    assert_eq!(m, BTreeSet::from(["draw".to_owned(), "rt".to_owned()]));
    let (m, _) = named("use crate::{\n    a::{b, c},\n    d::Item,\n};", "pipeline/make.rs");
    assert_eq!(m, BTreeSet::from(["a".to_owned(), "d".to_owned()]));
    let (m, _) = named("let _ = crate :: foo :: bar();", "pipeline.rs");
    assert_eq!(m, BTreeSet::from(["foo".to_owned()]));
    let (m, c) = named(
        "// crate::comment\n/// crate::doc\n/* a /* crate::nested */ crate::block */\nlet s = \"crate::text\";\nlet r = r#\"crate::raw\"#;\nlet q = '\"'; // palmline_core::x\n",
        "pipeline.rs",
    );
    assert!(m.is_empty() && c.is_empty(), "{m:?} {c:?}");
    let (m, _) = named("use my_crate::x; use notcrate::y;", "pipeline.rs");
    assert!(m.is_empty(), "{m:?}");
    let (m, _) = named("use super::x; use super::{y, z::W};", "pipeline.rs");
    assert_eq!(m, BTreeSet::from(["x".to_owned(), "y".to_owned(), "z".to_owned()]));
    let (m, _) = named("use super::blobs;", "pipeline/make.rs");
    assert_eq!(m, BTreeSet::from(["pipeline".to_owned()]));
    let (m, _) = named("mod a { mod b { use super::super::super::ext; } }", "pipeline.rs");
    assert_eq!(m, BTreeSet::from(["ext".to_owned()]));
    let (m, _) = named("#[cfg(test)] mod tests { use super::x; }", "bvh.rs");
    assert_eq!(m, BTreeSet::from(["bvh".to_owned()]));
    let (_, c) = named("palmline_core::switch::on(\"X\"); use ::palmline_tracy::zone; x::palmline_hle::y;", "pipeline.rs");
    assert_eq!(c, BTreeSet::from(["palmline_core".to_owned(), "palmline_tracy".to_owned()]));
}

/// The top module of a listed file (`src/pipeline/make.rs` is `pipeline`).
fn root_of(rel_src: &str) -> &str {
    let first = rel_src.split('/').next().unwrap();
    first.strip_suffix(".rs").unwrap_or(first)
}

#[test]
fn every_module_the_listed_sources_name_is_listed_or_explained() {
    let dir = crate_dir();
    let src = dir.join("src");
    let files = listed(identity::PIPELINE);
    let mut reasons: HashMap<&str, &str> = HashMap::new();
    for &(module, why) in NOT_DESCRIBING {
        assert!(!why.trim().is_empty(), "`{module}` has no reason");
        assert!(reasons.insert(module, why).is_none(), "`{module}` twice in NOT_DESCRIBING");
        assert!(
            src.join(format!("{module}.rs")).is_file() || src.join(module).join("mod.rs").is_file(),
            "`{module}` in NOT_DESCRIBING is no module of the crate"
        );
    }
    let other: HashMap<&str, &str> = OTHER_CRATES.iter().copied().collect();
    let in_src: Vec<&str> = files.iter().filter_map(|f| f.strip_prefix("src/")).collect();
    assert_eq!(in_src.len(), files.len(), "the pipeline section lists only this crate's `src/`");
    for &(part, why) in NOT_DESCRIBING_PARTS {
        assert!(!why.trim().is_empty(), "`{part}` has no reason");
        assert!(src.join(part).exists(), "`{part}` in NOT_DESCRIBING_PARTS is not in `src/`");
        assert!(!in_src.iter().any(|rel| part_not_describing(rel)), "`{part}` is listed and in NOT_DESCRIBING_PARTS");
    }
    let roots: BTreeSet<&str> = in_src.iter().map(|rel| root_of(rel)).collect();
    for root in &roots {
        assert!(!reasons.contains_key(root), "`{root}` is listed and in NOT_DESCRIBING");
        // A listed module's folder is listed whole.
        let folder = src.join(root);
        if folder.is_dir() {
            let mut inside = Vec::new();
            rust_files(&folder, &mut inside);
            for path in inside {
                let rel = path.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
                let name = rel.rsplit('/').next().unwrap();
                if !identity::test_only_name(name) && !part_not_describing(&rel) {
                    assert!(in_src.contains(&rel.as_str()), "`src/{rel}` of the listed `{root}` is not in pipeline-sources.txt");
                }
            }
        }
    }
    // Every module and crate a listed file names, and what those name in turn.
    let mut seen = BTreeSet::new();
    let mut queue: VecDeque<&str> = in_src.iter().copied().collect();
    let mut unexplained = BTreeSet::new();
    while let Some(rel) = queue.pop_front() {
        if !seen.insert(rel) {
            continue;
        }
        let text = std::fs::read_to_string(src.join(rel)).unwrap();
        let (modules, crates) = named(&text, rel);
        for module in modules {
            if !roots.contains(module.as_str()) && !reasons.contains_key(module.as_str()) {
                unexplained.insert(format!("`src/{rel}` names `crate::{module}`"));
            }
        }
        for name in crates {
            if name != "palmline_shader" && !other.contains_key(name.as_str()) {
                unexplained.insert(format!("`src/{rel}` names the crate `{name}`"));
            }
        }
    }
    assert!(
        unexplained.is_empty(),
        "neither in pipeline-sources.txt nor explained in tests/pipeline_sources.rs:\n{}",
        unexplained.into_iter().collect::<Vec<_>>().join("\n")
    );
}

/// The module declaration of `rel` (under `src`, `/`-separated) in its parent: whether one
/// is found, and whether `#[cfg(test)]` stands before it.
fn declared_for_tests(src: &Path, rel: &str) -> Option<bool> {
    let path = Path::new(rel);
    let stem = path.file_stem()?.to_str()?;
    let dir = path.parent().unwrap_or(Path::new(""));
    let parents: Vec<PathBuf> = if dir.as_os_str().is_empty() {
        vec![PathBuf::from("lib.rs")]
    } else {
        vec![dir.with_extension("rs"), dir.join("mod.rs")]
    };
    for parent in parents {
        let Ok(text) = std::fs::read_to_string(src.join(&parent)) else { continue };
        let base = parent.parent().unwrap_or(Path::new("")).to_path_buf();
        // The folder of the parent's own modules: `x` for `x.rs` and `x/mod.rs`.
        let own = if parent.file_name().is_some_and(|n| n == "mod.rs" || n == "lib.rs") {
            base.clone()
        } else {
            parent.with_extension("")
        };
        let mut attributes: Vec<&str> = Vec::new();
        for line in text.lines().map(str::trim) {
            if line.starts_with("#[") {
                attributes.push(line);
                continue;
            }
            let declared = line.strip_prefix("pub(crate) ").unwrap_or(line).strip_prefix("mod ").and_then(|m| m.strip_suffix(';'));
            if let Some(name) = declared {
                let at = attributes
                    .iter()
                    .find_map(|a| a.strip_prefix("#[path = \"").and_then(|p| p.strip_suffix("\"]")))
                    .map(|p| base.join(p).to_string_lossy().replace('\\', "/"));
                let this = match at {
                    Some(at) => at == rel,
                    None => name == stem && dir == own,
                };
                if this {
                    // `#[cfg(test)]`, or tests on some systems only (`#[cfg(all(test, windows))]`).
                    return Some(attributes.iter().any(|a| *a == "#[cfg(test)]" || a.starts_with("#[cfg(all(test,")));
                }
            }
            attributes.clear();
        }
    }
    None
}

/// A folder's line leaves out the files named as tests' (`tests.rs`, `*_tests.rs`,
/// `*_test.rs`); each must be one only tests compile, or its changes would not reach the
/// identity.
#[test]
fn the_files_left_out_as_tests_are_compiled_only_for_tests() {
    let dir = crate_dir();
    let list = list();
    for section in [identity::TRANSLATOR, identity::PIPELINE] {
        for entry in identity::entries(&list, section) {
            let Some(folder) = entry.strip_suffix('/') else { continue };
            let folder = dir.join(folder);
            // The crate's `src` the folder is in, for the parents' paths.
            let src = folder.ancestors().find(|a| a.file_name().is_some_and(|n| n == "src")).unwrap().to_path_buf();
            let mut inside = Vec::new();
            rust_files(&folder, &mut inside);
            for path in inside {
                let name = path.file_name().unwrap().to_string_lossy();
                if !identity::test_only_name(&name) {
                    continue;
                }
                let rel = path.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
                assert_eq!(declared_for_tests(&src, &rel), Some(true), "{rel} is left out as a test's but is not declared for tests only");
            }
        }
    }
}

/// The digests compiled into the crate are the ones of the files as they are now.
#[test]
fn the_compiled_digests_are_of_the_files_on_disk() {
    let dir = crate_dir();
    for (section, compiled) in [
        (identity::TRANSLATOR, env!("MANIFEST_TRANSLATOR_SOURCES")),
        (identity::PIPELINE, env!("MANIFEST_PIPELINE_SOURCES")),
    ] {
        let names = listed(section);
        assert!(names.len() > 20, "{section}: {} files", names.len());
        let contents: Vec<Vec<u8>> = names.iter().map(|n| std::fs::read(dir.join(n)).unwrap()).collect();
        let digest = identity::digest(section, names.iter().map(String::as_str).zip(contents.iter().map(Vec::as_slice)));
        assert_eq!(identity::hex(&digest), compiled, "{section}");
    }
    let translator = listed(identity::TRANSLATOR);
    assert!(translator.iter().any(|f| f.ends_with("emit/by_hash/rules.rs")), "the rules by hash are the translator's");
    assert!(!translator.iter().any(|f| f.ends_with("emit/buffer_tests.rs")), "a test's file is left out");
}

#[test]
fn the_dependencies_are_this_crates_and_follow_their_versions() {
    let lock = std::fs::read_to_string(crate_dir().join("../../Cargo.lock")).unwrap();
    let ours = identity::dependencies(&lock, "palmline-gpu");
    for name in ["palmline-gpu", "palmline-shader", "windows", "blake3", "cc"] {
        assert!(ours.contains(&format!("\n[[package]]\nname = \"{name}\"\n")), "{name}");
    }
    // Another program's dependency is not this crate's.
    assert!(!ours.contains("name = \"palmline-radio\""));
    assert!(!ours.contains("name = \"symphonia\""));
    let small = "version = 4\n\n[[package]]\nname = \"a\"\nversion = \"1.0.0\"\ndependencies = [\n \"b 2.0.0\",\n]\n\n[[package]]\nname = \"b\"\nversion = \"1.0.0\"\n\n[[package]]\nname = \"b\"\nversion = \"2.0.0\"\n\n[[package]]\nname = \"c\"\nversion = \"1.0.0\"\n";
    let of_a = identity::dependencies(small, "a");
    assert!(of_a.contains("version = \"2.0.0\"") && !of_a.contains("name = \"c\""), "{of_a}");
    assert_eq!(of_a.matches("name = \"b\"").count(), 1, "only the version `a` names: {of_a}");
    // A new version of a dependency is a change; the same file with Windows line ends is not.
    assert_ne!(of_a, identity::dependencies(&small.replace("2.0.0", "2.0.1"), "a"));
    assert_eq!(of_a, identity::dependencies(&small.replace('\n', "\r\n"), "a"));
    // A package added for another crate is no change.
    let more = format!("{small}\n[[package]]\nname = \"d\"\nversion = \"1.0.0\"\n");
    assert_eq!(of_a, identity::dependencies(&more, "a"));
}

#[test]
fn the_build_config_names_each_input() {
    let own = env!("MANIFEST_BUILD_CONFIG");
    for key in ["features=", ";target=", ";profile=", ";opt-level=", ";target-features=", ";rustflags="] {
        assert!(own.contains(key), "{key} missing: {own}");
    }
    assert!(!own.contains(";target=;"), "no target: {own}");
    assert!(!env!("MANIFEST_RUSTC").is_empty() && env!("MANIFEST_RUSTC") != "unknown");
    let config = |flags: &str| {
        identity::build_config(&["b".to_owned(), "a".to_owned()], |v| if v == "CARGO_ENCODED_RUSTFLAGS" { flags.to_owned() } else { v.to_owned() })
    };
    assert!(config("").starts_with("features=a,b;"));
    assert_ne!(config(""), config("--remap-path-prefix=C:\\x=y"));
    assert!(!config("--remap-path-prefix=C:\\x=y").contains("remap"), "the flags go in as a digest");
}

#[test]
fn line_ends_do_not_change_a_digest() {
    let lf = identity::digest("d", [("a.rs", &b"fn f() {\n}\n"[..])]);
    let crlf = identity::digest("d", [("a.rs", &b"fn f() {\r\n}\r\n"[..])]);
    assert_eq!(lf, crlf);
    assert_ne!(lf, identity::digest("d", [("b.rs", &b"fn f() {\n}\n"[..])]));
    assert_ne!(lf, identity::digest("d", [("a.rs", &b"fn g() {\n}\n"[..])]));
}

/// Every setting this crate gives the translator (`palmline_shader::emit::set_…`) is read
/// back in the settings the shader cache's key and the manifest's identity share
/// (`shader_cache::hash_settings`), so a host that sets it otherwise has neither reuse the
/// other's translations or blobs' names.
#[test]
fn every_translator_setting_is_in_the_shared_settings() {
    let src = crate_dir().join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    let mut setters = BTreeSet::new();
    for path in files {
        let code = code_only(&std::fs::read_to_string(&path).unwrap());
        let toks = tokens(&code);
        for w in toks.windows(5) {
            if let [Tok::Ident("palmline_shader"), Tok::Path, Tok::Ident("emit"), Tok::Path, Tok::Ident(name)] = w
                && name.starts_with("set_")
            {
                setters.insert(name.to_string());
            }
        }
    }
    let getters: HashMap<&str, &[&str]> = HashMap::from([
        ("set_view_heap_limit", &["view_heap_limit"][..]),
        ("set_view_title_limit", &["view_title_limit"]),
        ("set_host_max_wave", &["host_uses_wave32"]),
        ("set_host_vendor", &["host_nvidia", "nan_scrub"]),
        ("set_host_amd", &["bvh_fences_enabled", "heap_nonuniform_programs"]),
        ("set_host_arc_b", &["size_uniform"]),
        ("set_host_rdna2", &["heap_nonuniform_programs"]),
        ("set_single_return", &["single_return"]),
        ("set_emulate_barycentrics", &["barycentrics_emulated"]),
        ("set_ps_keep_waterfall_default", &["ps_keep_waterfall_enabled"]),
        ("set_host_native16", &["native_f16"]),
        ("set_host_inline_rt", &["host_inline_rt"]),
    ]);
    let cache = code_only(&std::fs::read_to_string(src.join("shader_cache.rs")).unwrap());
    let body = |name: &str| {
        let (_, rest) = cache.split_once(&format!("fn {name}(")).unwrap_or_else(|| panic!("`{name}` in shader_cache.rs"));
        rest.split_once("\nfn ").map_or(rest, |(b, _)| b).to_owned()
    };
    let shared = body("hash_settings") + &body("translation_switches_on");
    assert!(body("settings_digest").contains("hash_settings("), "the manifest's digest is the shared settings");
    assert!(body("build").contains("hash_settings("), "the shader cache's key is the shared settings");
    for setter in &setters {
        let read = getters.get(setter.as_str()).unwrap_or_else(|| panic!("`palmline_shader::emit::{setter}` is not known here: add what reads it back"));
        for getter in *read {
            assert!(shared.contains(&format!("emit::{getter}()")), "`{setter}`: `{getter}` is not in `hash_settings`");
        }
    }
    let manifest = code_only(&std::fs::read_to_string(src.join("pipeline/manifest.rs")).unwrap());
    assert!(manifest.contains("crate::shader_cache::settings_digest()"), "the manifest takes the shared settings");
}
