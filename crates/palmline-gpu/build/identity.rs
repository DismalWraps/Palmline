//! What the warm manifest's identity (`src/pipeline/manifest.rs`) takes from the build:
//! the sources a pipeline's description and its blob's name follow from, listed in
//! `pipeline-sources.txt`, the dependencies of this crate as `Cargo.lock` pins them, and
//! how the crate is built. Shared by `build.rs`, which hashes them into the program, and
//! `tests/pipeline_sources.rs`, which keeps the list honest; pure, so both read it alike.
//!
//! Why the build and not the executable: a manifest keyed by the whole program's hash was
//! thrown away by every new `palmline.exe`, a change of the launcher's text or the audio
//! included, and the next start described and translated every listed pipeline again
//! (after larpcity/larp 63302cab, #5928, ExzoTikStyle, GPL-3.0).

#![allow(dead_code)]

use std::path::Path;

/// The list's sections: the translator's sources, then this crate's.
pub const TRANSLATOR: &str = "[translator]";
pub const PIPELINE: &str = "[pipeline]";

/// The entries of `pipeline-sources.txt` under `section`, paths relative to the crate's
/// folder: a file, or a folder (ending in `/`) for every file in it and below. Blank lines
/// and lines starting with `#` are left out.
pub fn entries<'a>(list: &'a str, section: &str) -> Vec<&'a str> {
    let mut inside = false;
    let mut out = Vec::new();
    for line in list.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            inside = line == section;
            continue;
        }
        if inside {
            out.push(line);
        }
    }
    out
}

/// Whether a file of this name is one only tests compile (`tests.rs`, `*_tests.rs`,
/// `*_test.rs`): a folder's entry leaves it out, so that editing a test keeps the manifest.
/// `tests/pipeline_sources.rs` checks that every file so named is declared for tests only.
pub fn test_only_name(name: &str) -> bool {
    name == "tests.rs" || name.ends_with("_tests.rs") || name.ends_with("_test.rs")
}

/// The files `entries` name, relative to `crate_dir` with `/` between their parts, sorted
/// and each once; a folder's files that [`test_only_name`] names are left out. An entry
/// that does not exist is an error.
pub fn files(crate_dir: &Path, entries: &[&str]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for &entry in entries {
        let path = crate_dir.join(entry);
        if let Some(folder) = entry.strip_suffix('/') {
            if !path.is_dir() {
                return Err(format!("{entry}: not a folder"));
            }
            walk(&path, folder, &mut out)?;
        } else if path.is_file() {
            out.push(entry.to_owned());
        } else {
            return Err(format!("{entry}: not a file"));
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) -> Result<(), String> {
    let read = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for item in read {
        let item = item.map_err(|e| e.to_string())?;
        let name = item.file_name().to_string_lossy().into_owned();
        let path = item.path();
        let rel = format!("{prefix}/{name}");
        if path.is_dir() {
            walk(&path, &rel, out)?;
        } else if !test_only_name(&name) {
            out.push(rel);
        }
    }
    Ok(())
}

/// `bytes` with every CRLF made LF: a checkout with Windows line ends and one without give
/// one digest.
pub fn lf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// The digest of `files` (name, contents): each name and its contents with LF line ends,
/// both length-prefixed, in the order given.
pub fn digest<'a>(domain: &str, files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    let mut part = |bytes: &[u8]| {
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    part(domain.as_bytes());
    for (name, contents) in files {
        part(name.as_bytes());
        part(&lf(contents));
    }
    *hash.finalize().as_bytes()
}

/// The records of `Cargo.lock` (`lock`) that `root` depends on, itself and every package
/// below it, sorted and with LF line ends, after the file's own head (its format version).
/// A dependency added to another program of the workspace leaves them as they are; a
/// version of `windows` or of a crate this one compiles changed is a change.
pub fn dependencies(lock: &str, root: &str) -> String {
    let lock = lock.replace("\r\n", "\n");
    let mut parts = lock.split("\n[[package]]\n");
    let head = parts.next().unwrap_or_default().to_owned();
    struct Record<'a> {
        name: &'a str,
        version: &'a str,
        deps: Vec<(&'a str, Option<&'a str>)>,
        text: &'a str,
    }
    let records: Vec<Record<'_>> = parts
        .filter_map(|text| {
            let name = text.lines().find_map(|l| l.strip_prefix("name = \""))?.strip_suffix('"')?;
            let version = text.lines().find_map(|l| l.strip_prefix("version = \""))?.strip_suffix('"')?;
            let mut deps = Vec::new();
            if let Some((_, list)) = text.split_once("dependencies = [\n") {
                for line in list.lines() {
                    let line = line.trim();
                    if line.starts_with(']') {
                        break;
                    }
                    let Some(dep) = line.trim_end_matches(',').strip_prefix('"').and_then(|d| d.strip_suffix('"')) else {
                        continue;
                    };
                    let mut words = dep.split(' ');
                    let dep_name = words.next().unwrap_or_default();
                    deps.push((dep_name, words.next()));
                }
            }
            Some(Record { name, version, deps, text: text.trim_end_matches('\n') })
        })
        .collect();
    let mut taken = vec![false; records.len()];
    let mut queue: Vec<(&str, Option<&str>)> = vec![(root, None)];
    while let Some((name, version)) = queue.pop() {
        for (i, record) in records.iter().enumerate() {
            if taken[i] || record.name != name || version.is_some_and(|v| v != record.version) {
                continue;
            }
            taken[i] = true;
            queue.extend(record.deps.iter().copied());
        }
    }
    let mut chosen: Vec<&str> = records.iter().zip(&taken).filter(|(_, t)| **t).map(|(r, _)| r.text).collect();
    chosen.sort_unstable();
    let mut out = head;
    for text in chosen {
        out.push_str("\n[[package]]\n");
        out.push_str(text);
    }
    out
}

/// How the crate is built beyond its sources and the compiler, from the build script's
/// variables (`var`): the active features (`features`, sorted), the target and its
/// features, the profile, the opt-level, and a digest of the flags given to `rustc` (a
/// digest, so that a local path in a flag such as `--remap-path-prefix` is not written
/// into the program). One line, the same for the same configuration.
pub fn build_config(features: &[String], var: impl Fn(&str) -> String) -> String {
    let mut features = features.to_vec();
    features.sort();
    let mut target_features: Vec<String> =
        var("CARGO_CFG_TARGET_FEATURE").split(',').filter(|f| !f.is_empty()).map(str::to_owned).collect();
    target_features.sort();
    let flags = blake3::hash(var("CARGO_ENCODED_RUSTFLAGS").as_bytes());
    format!(
        "features={};target={};profile={};opt-level={};target-features={};rustflags={}",
        features.join(","),
        var("TARGET"),
        var("PROFILE"),
        var("OPT_LEVEL"),
        target_features.join(","),
        &flags.to_hex()[..32],
    )
}

/// The variables [`build_config`] reads.
pub const CONFIG_VARS: [&str; 5] = ["TARGET", "PROFILE", "OPT_LEVEL", "CARGO_CFG_TARGET_FEATURE", "CARGO_ENCODED_RUSTFLAGS"];

/// 32 bytes as 64 lower-case hex digits, and back.
pub fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(text: &str) -> Option<[u8; 32]> {
    let text = text.as_bytes();
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (byte, pair) in out.iter_mut().zip(text.chunks_exact(2)) {
        let pair = std::str::from_utf8(pair).ok()?;
        *byte = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}
