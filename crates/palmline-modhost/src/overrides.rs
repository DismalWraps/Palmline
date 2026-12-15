// SPDX-License-Identifier: GPL-3.0-or-later
//! File overrides: game files replaced by loose files in a mods folder, the
//! game folder left untouched. This module finds them and answers, for a
//! path the title asks for, which file stands in for it; the hooks that ask
//! are `apps/palmline/src/file_overrides.rs`. Format in docs/modding.md,
//! section 8.
//!
//! The layout is VISE's (keiranross/VISE, MIT, Copyright (c) letilav0,
//! `docs/vfs-modding-guide.md`), so a pack made for it works here:
//!
//! - `mods\<mount>\<path>`: replaces the title's `<mount>:/<path>`, for
//!   example `mods\common\data\handling.meta` for `common:/data/handling.meta`
//!   ("loose" files).
//! - `mods\stream\...\<name>.<ext>`: replaces the streamed asset of that
//!   name and type (`.ztd` texture dictionaries, `.zdr` drawables, `.zft`
//!   fragments, ...), in any subfolder ("stream" files).
//!
//! Every mods folder Palmline loads mods from counts (`default_folders`); an
//! earlier folder wins over a later one, and within a folder the first in
//! name order. A folder holding `mod.toml` is an SDK mod, not a mount, nor
//! is `bbc` (the data of BBC mod ABI mods, `crate::BBC_DATA_DIR`), and
//! names starting with `.` (`.disabled`) are skipped.
//!
//! Matching is ASCII case-insensitive and blind to `/` against `\`, as the
//! title's own (`_strnicmp`). Nothing outside a mods folder is ever
//! reached: the files are found by listing the folders (so no `..`, no
//! absolute path), links and junctions are not followed, and what the title
//! gets is a path built from the listing, never from its own string.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The folder of stream files in a mods folder.
pub const STREAM_DIR: &str = "stream";
/// The most files of each kind (loose, stream) indexed.
pub const MAX_FILES: usize = 65_536;
/// The longest key (the title's path, normalised) looked up, in bytes.
pub const MAX_KEY: usize = 512;
/// The most UTF-16 units of a file's path under its mods folder. The title
/// takes the path as `X:\<path>` into a buffer of 256 (fiDeviceLocal's
/// FixName; the streamer copies 256 bytes): 250 leaves room for the drive
/// and the end.
pub const MAX_PATH_UNITS: usize = 250;
/// The longest mount name (`common`, `platform`, `update`, `g`, ...).
pub const MAX_MOUNT: usize = 32;
/// How deep folders are followed under a mount or `stream`.
const MAX_DEPTH: usize = 32;

/// A loose file: what stands in for one title path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loose {
    /// Its number among the loose files (0..), for tables beside the index.
    pub id: usize,
    /// The mods folder it lies in (index into [`Index::folders`]).
    pub folder: usize,
    /// Its path under that folder, `\`-separated, as found on disk.
    pub rel: String,
    /// The title path it replaces, normalised ([`key_of`]).
    pub key: String,
}

/// A stream file: a streamed asset by its file name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    /// The mods folder it lies in (index into [`Index::folders`]).
    pub folder: usize,
    /// Its path under that folder, `\`-separated, as found on disk.
    pub rel: String,
    /// Its file name, lower case.
    pub name: String,
}

/// Files the scan did not take, by why.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Skipped {
    /// Links and junctions (never followed).
    pub links: usize,
    /// Names that are not Unicode, or hold control characters.
    pub bad_names: usize,
    /// Paths too long for the title ([`MAX_PATH_UNITS`]).
    pub too_long: usize,
    /// `.rpf` files under a mount: whole archives are not replaced.
    pub archives: usize,
    /// The same title path (or stream name) already taken by an earlier file.
    pub duplicates: usize,
    /// Files in `stream` that are no streamed asset (`.txt`, `.md`, ...).
    pub not_assets: usize,
    /// Over [`MAX_FILES`].
    pub over_limit: usize,
}

impl Skipped {
    pub fn total(&self) -> usize {
        self.links + self.bad_names + self.too_long + self.archives + self.duplicates + self.not_assets + self.over_limit
    }
}

/// The override files of the mods folders.
#[derive(Debug, Default)]
pub struct Index {
    folders: Vec<PathBuf>,
    loose: Vec<Loose>,
    by_key: HashMap<Box<[u8]>, usize>,
    /// Mount names (lower case) that have loose files.
    mounts: Vec<String>,
    stream: Vec<Stream>,
    pub skipped: Skipped,
}

impl Index {
    /// Lists the override files of `folders` (earlier folders win). Folders
    /// that do not exist are passed over. Reads directories only.
    pub fn scan(folders: &[PathBuf]) -> Index {
        let mut index = Index { folders: folders.to_vec(), ..Index::default() };
        let mut stream_names: HashSet<String> = HashSet::new();
        for (fi, folder) in folders.iter().enumerate() {
            for (name, path) in sorted_entries(folder) {
                let Some(name) = name else {
                    index.skipped.bad_names += 1;
                    continue;
                };
                if name.starts_with('.') {
                    continue;
                }
                match kind(&path) {
                    Kind::Link => {
                        index.skipped.links += 1;
                        continue;
                    }
                    Kind::Dir => {}
                    Kind::File | Kind::Other => continue,
                }
                if path.join(crate::MANIFEST_FILE).is_file() || name.eq_ignore_ascii_case(crate::BBC_DATA_DIR) {
                    continue;
                }
                if name.eq_ignore_ascii_case(STREAM_DIR) {
                    index.walk(fi, &path, &mut vec![name], &mut |index, fi, parts| {
                        index.add_stream(fi, parts, &mut stream_names)
                    });
                } else if valid_mount(&name) {
                    let mount = name.to_ascii_lowercase();
                    index.walk(fi, &path, &mut vec![name], &mut |index, fi, parts| index.add_loose(fi, &mount, parts));
                }
            }
        }
        index.mounts.sort();
        index.mounts.dedup();
        index
    }

    /// The mods folders scanned, in order.
    pub fn folders(&self) -> &[PathBuf] {
        &self.folders
    }

    /// No file to override with.
    pub fn is_empty(&self) -> bool {
        self.loose.is_empty() && self.stream.is_empty()
    }

    pub fn loose(&self) -> &[Loose] {
        &self.loose
    }

    pub fn stream(&self) -> &[Stream] {
        &self.stream
    }

    /// The mounts with loose files (lower case, sorted).
    pub fn mounts(&self) -> &[String] {
        &self.mounts
    }

    /// The loose file that stands in for the title's `path` (its bytes, no
    /// NUL), if any. Cheap for paths of other mounts: no copy is made
    /// unless the mount has files.
    pub fn lookup(&self, path: &[u8]) -> Option<&Loose> {
        if self.loose.is_empty() || !self.has_mount(path) {
            return None;
        }
        let mut buf = [0u8; MAX_KEY];
        let len = key_of(path, &mut buf)?;
        self.by_key.get(&buf[..len]).map(|&i| &self.loose[i])
    }

    /// Whether `path` starts with `<mount>:` of a mount that has files.
    fn has_mount(&self, path: &[u8]) -> bool {
        let Some(colon) = path.iter().take(MAX_MOUNT + 1).position(|&b| b == b':') else {
            return false;
        };
        let mount = &path[..colon];
        self.mounts.iter().any(|m| m.as_bytes().eq_ignore_ascii_case(mount))
    }

    fn walk(
        &mut self,
        fi: usize,
        dir: &Path,
        parts: &mut Vec<String>,
        add: &mut dyn FnMut(&mut Index, usize, &[String]),
    ) {
        if parts.len() > MAX_DEPTH {
            return;
        }
        for (name, path) in sorted_entries(dir) {
            let Some(name) = name.filter(|n| valid_part(n)) else {
                self.skipped.bad_names += 1;
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            parts.push(name);
            match kind(&path) {
                Kind::Link => self.skipped.links += 1,
                Kind::Dir => self.walk(fi, &path, parts, add),
                Kind::File => add(self, fi, parts),
                Kind::Other => {}
            }
            parts.pop();
        }
    }

    fn add_loose(&mut self, fi: usize, mount: &str, parts: &[String]) {
        let rel = parts.join("\\");
        if rel.encode_utf16().count() > MAX_PATH_UNITS {
            self.skipped.too_long += 1;
            return;
        }
        let last = parts.last().map_or("", String::as_str);
        if extension(last).eq_ignore_ascii_case("rpf") {
            self.skipped.archives += 1;
            return;
        }
        if self.loose.len() >= MAX_FILES {
            self.skipped.over_limit += 1;
            return;
        }
        let mut key = format!("{mount}:");
        for part in &parts[1..] {
            key.push('/');
            key.push_str(&part.to_ascii_lowercase());
        }
        if key.len() > MAX_KEY || parts.len() < 2 {
            self.skipped.too_long += 1;
            return;
        }
        let bytes: Box<[u8]> = key.as_bytes().into();
        if self.by_key.contains_key(&bytes) {
            self.skipped.duplicates += 1;
            return;
        }
        let id = self.loose.len();
        self.by_key.insert(bytes, id);
        self.mounts.push(mount.to_owned());
        self.loose.push(Loose { id, folder: fi, rel, key });
    }

    fn add_stream(&mut self, fi: usize, parts: &[String], names: &mut HashSet<String>) {
        let last = parts.last().map_or("", String::as_str);
        if !is_stream_asset(last) {
            self.skipped.not_assets += 1;
            return;
        }
        let rel = parts.join("\\");
        // The streamer takes `X:\<rel>` as UTF-8 into 256 bytes.
        if rel.encode_utf16().count() > MAX_PATH_UNITS || rel.len() > MAX_PATH_UNITS {
            self.skipped.too_long += 1;
            return;
        }
        if self.stream.len() >= MAX_FILES {
            self.skipped.over_limit += 1;
            return;
        }
        let name = last.to_ascii_lowercase();
        if !names.insert(name.clone()) {
            self.skipped.duplicates += 1;
            return;
        }
        self.stream.push(Stream { folder: fi, rel, name });
    }
}

/// Normalises a title path into `out`: `<mount>:/<part>/<part>`, ASCII
/// lower case, `\` as `/`, empty and `.` parts dropped. None (no override
/// possible) for a path with no `<mount>:` of 1 to [`MAX_MOUNT`] letters,
/// digits, `_` or `-`, with nothing after it, with a `..` part, a control
/// character or another `:`, or longer than [`MAX_KEY`].
pub fn key_of(path: &[u8], out: &mut [u8; MAX_KEY]) -> Option<usize> {
    let colon = path.iter().take(MAX_MOUNT + 1).position(|&b| b == b':')?;
    let mount = &path[..colon];
    if mount.is_empty() || !mount.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return None;
    }
    let mut len = 0;
    let mut put = |bytes: &[u8], len: &mut usize| -> Option<()> {
        let end = len.checked_add(bytes.len()).filter(|&e| e <= MAX_KEY)?;
        for (o, &b) in out[*len..end].iter_mut().zip(bytes) {
            *o = b.to_ascii_lowercase();
        }
        *len = end;
        Some(())
    };
    put(mount, &mut len)?;
    put(b":", &mut len)?;
    let mut parts = 0;
    for part in path[colon + 1..].split(|&b| b == b'/' || b == b'\\') {
        match part {
            b"" | b"." => continue,
            b".." => return None,
            _ if part.iter().any(|&b| b < 0x20 || b == 0x7f || b == b':') => return None,
            _ => {}
        }
        put(b"/", &mut len)?;
        put(part, &mut len)?;
        parts += 1;
    }
    (parts > 0).then_some(len)
}

/// A mount folder's name: 1 to [`MAX_MOUNT`] ASCII letters, digits, `_` or `-`.
fn valid_mount(name: &str) -> bool {
    (1..=MAX_MOUNT).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A file or folder name the title can be given: no control characters, no
/// `:` and not `.` or `..` (a listing never holds those two; checked anyway).
fn valid_part(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.chars().any(|c| c.is_control() || c == ':' || c == '/' || c == '\\')
}

fn extension(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(_, e)| e)
}

/// The build's streamed assets end in `.z` and two to five letters or
/// digits (`.ztd`, `.zdr`, `.zft`, `.zcd`, `.zdd`, `.zbn`, `.zmap`,
/// `.ztyp`, `.zmt`, ...); anything else in `stream` (a readme) is not one.
pub fn is_stream_asset(name: &str) -> bool {
    let (stem, ext) = match name.rsplit_once('.') {
        Some(pair) => pair,
        None => return false,
    };
    !stem.is_empty()
        && (3..=6).contains(&ext.len())
        && ext.as_bytes()[0].eq_ignore_ascii_case(&b'z')
        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
}

enum Kind {
    File,
    Dir,
    Link,
    Other,
}

/// What is at `path`, without following a link or junction.
fn kind(path: &Path) -> Kind {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Kind::Other;
    };
    if meta.file_type().is_symlink() || is_reparse_point(&meta) {
        return Kind::Link;
    }
    if meta.is_dir() {
        Kind::Dir
    } else if meta.is_file() {
        Kind::File
    } else {
        Kind::Other
    }
}

#[cfg(windows)]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    /// `FILE_ATTRIBUTE_REPARSE_POINT`: links, junctions and mount points.
    const REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_meta: &fs::Metadata) -> bool {
    false
}

/// A folder's entries by name (bytewise, so the order is the same on every
/// machine); `None` for a name that is not Unicode. Empty when the folder
/// cannot be read.
fn sorted_entries(dir: &Path) -> Vec<(Option<String>, PathBuf)> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<_> = read
        .filter_map(Result::ok)
        .map(|e| (e.file_name().into_string().ok(), e.path()))
        .collect();
    entries.sort_by(|a, b| a.1.cmp(&b.1));
    entries
}

#[cfg(test)]
mod tests;
