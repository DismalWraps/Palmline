//! The data files of the Raxu F8 menu (Raxu's palmline, a fork of
//! "worldsmith by worldsmithh", both GPL-3.0-or-later), made from the game
//! on the player's PC: nobody ships them, as they are derived from the
//! game. The formats are read from the menus' own parsers (their
//! `core/src/props.rs` `data_text` and its callers; credit: "worldsmith by
//! worldsmithh" and the worldsmith contributors); docs/modding.md, "The
//! Raxu menu's data files", has the list.
//!
//! What is here has no game memory in it: the names found for model keys
//! ([`Namer`]: candidate names from the game's files hashed the way the
//! game hashes model names, [`crate::models::model_hash`], and kept where a
//! model of that key exists), the zlib streams of an archive walked
//! ([`walk_streams`]: the data area of an RPF9 is mostly zlib streams laid
//! end to end, so its names can be read without its table of contents),
//! the files written from both ([`make_files`]) and the stamp that says for
//! which build they were made ([`Stamp`]). The app reads the game's model
//! store and calls these (`apps/palmline/src/raxu_data.rs`).

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::models::murmur3_x64_128;

/// The generator's version: files of another version are made again.
pub const VERSION: u32 = 1;

/// The stamp written last into the folder: for which build and version the
/// files were made, and which files the generator wrote (only those it
/// overwrites later; a file someone else put there is left alone).
pub const STAMP_FILE: &str = "palmline-made.txt";

/// A model info's type (`[info + 0x99] & 7`) for a vehicle.
pub const TYPE_VEHICLE: u8 = 5;
/// A model info's type for a ped.
pub const TYPE_PED: u8 = 6;

/// Build 1.0.2.1: `[+0x76d5ca8]`, the number of models in the game's model
/// store (`u32`), counted up where the store hands out a slot (`lock inc`
/// at [`MODEL_STORE_COUNT_INC`]) and down where it takes one back; the
/// store itself is `title_code::MODEL_SLOT_*` (a slot's first word points
/// at the model's info). Own reading of the executable.
pub const MODEL_STORE_COUNT_GLOBAL: usize = 0x76D_5CA8;
/// `lock inc dword [rip + disp32]` in the store's hand-out, at this offset
/// of the image; its target must be [`MODEL_STORE_COUNT_GLOBAL`].
pub const MODEL_STORE_COUNT_INC: usize = 0x267_75B0;
/// The highest model index the game takes (`0x3fffff` is none).
pub const MODEL_INDEX_MOST: u32 = 0x3F_FFFE;
/// In a model info: its key (`u64`), type (`u8`, `& 7`), and its bounding
/// box's lowest and highest corner (three `f32` each); the box as both
/// menus read it (`esp.rs` `screen_box`: `+0x30`, `+0x40`).
pub const INFO_KEY: usize = 0x60;
pub const INFO_TYPE: usize = 0x99;
pub const INFO_BOX_MIN: usize = 0x30;
pub const INFO_BOX_MAX: usize = 0x40;
/// The bytes of a model info read at once (all of the above).
pub const INFO_READ: usize = 0xA0;

/// Whether `bytes` (the image's at [`MODEL_STORE_COUNT_INC`]) are the
/// store's `lock inc` of [`MODEL_STORE_COUNT_GLOBAL`].
pub fn count_inc_is_there(bytes: &[u8]) -> bool {
    bytes.len() >= 7
        && bytes[..3] == [0xF0, 0xFF, 0x05]
        && (MODEL_STORE_COUNT_INC as i64 + 7 + i64::from(i32::from_le_bytes([bytes[3], bytes[4], bytes[5], bytes[6]])))
            == MODEL_STORE_COUNT_GLOBAL as i64
}

/// A model read from its info's first [`INFO_READ`] bytes; `None` where it
/// has no key.
pub fn model_of(index: u32, info: &[u8]) -> Option<Model> {
    let key = u64::from_le_bytes(info.get(INFO_KEY..INFO_KEY + 8)?.try_into().ok()?);
    let kind = info.get(INFO_TYPE)? & 7;
    let f32_at = |o: usize| info.get(o..o + 4).map_or(0.0, |b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let size = [0, 1, 2].map(|i| f32_at(INFO_BOX_MAX + 4 * i) - f32_at(INFO_BOX_MIN + 4 * i));
    (key != 0).then_some(Model { index, key, kind, size })
}

/// Every file the generator may write, in the order it writes them.
pub const FILES: [&str; 7] =
    ["names.txt", "names2.txt", "vehicles.txt", "vehicle-names.txt", "ped-models.tsv", "weapon-models.txt", "animals.tsv"];

/// Objects bigger than this (metres, either side across) go to
/// `names2.txt`, the menu's Buildings page; the rest to `names.txt`, Props.
pub const BUILDING_ACROSS: f32 = 10.0;

/// One model of the game's model store.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Model {
    /// Its index in the store.
    pub index: u32,
    /// Its key: the low 64 bits of MurmurHash3 x64_128 of its lowercase name.
    pub key: u64,
    /// Its type (`& 7`): [`TYPE_VEHICLE`], [`TYPE_PED`], others for objects.
    pub kind: u8,
    /// Its bounding box's size: across, along, up (metres).
    pub size: [f32; 3],
}

/// The longest run of name characters taken as a token.
pub const MOST_TOKEN: usize = 96;
/// The most `_`-parts a candidate made from a token has.
const MOST_PARTS: usize = 10;
/// The most leading characters of a token's first part tried away (bytes
/// of the record before a name often read as letters: `5w_ar_...`).
const MOST_JUNK: usize = 12;

/// Prefixes tried before single words and pairs of words (`vicki` ->
/// `cs_vicki`, `alligator_american` -> `crr_alligator_american`): story
/// characters, unique peds, the player models and animals.
pub const PREFIXES: [&str; 22] = [
    "cs_", "csb_", "ig_", "hc_cs_", "player_", "u_m_y_", "u_m_m_", "u_m_o_", "u_f_y_", "u_f_m_", "u_f_o_", "crm_", "crr_",
    "crb_", "crf_", "cra_", "cri_", "crs_", "crw_", "crp_", "crd_", "crc_",
];

/// Names found for model keys: every candidate is hashed as the game hashes
/// model names and kept where a model of that key exists.
pub struct Namer {
    keys: HashSet<u64>,
    names: HashMap<u64, String>,
    seen_tokens: HashSet<u64>,
    seen_words: HashSet<u64>,
    /// Distinct tokens looked at.
    pub tokens: u64,
    /// Candidate names hashed.
    pub tried: u64,
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3))
}

fn name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

impl Namer {
    /// A namer for the models of `keys`.
    pub fn new(keys: impl IntoIterator<Item = u64>) -> Namer {
        Namer {
            keys: keys.into_iter().collect(),
            names: HashMap::new(),
            seen_tokens: HashSet::new(),
            seen_words: HashSet::new(),
            tokens: 0,
            tried: 0,
        }
    }

    /// The names found, by key.
    pub fn names(&self) -> &HashMap<u64, String> {
        &self.names
    }

    pub fn into_names(self) -> HashMap<u64, String> {
        self.names
    }

    /// Every token of `bytes` (runs of letters, digits and `_`) offered.
    pub fn text(&mut self, bytes: &[u8]) {
        let mut start = None;
        for (i, &b) in bytes.iter().enumerate() {
            match (name_byte(b), start) {
                (true, None) => start = Some(i),
                (false, Some(s)) => {
                    if i - s >= 2 && i - s <= MOST_TOKEN {
                        self.token(&bytes[s..i]);
                    }
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(s) = start.filter(|&s| bytes.len() - s >= 2 && bytes.len() - s <= MOST_TOKEN) {
            self.token(&bytes[s..]);
        }
    }

    /// One token offered: lower-cased, then every run of its `_`-parts (the
    /// first part also without up to [`MOST_JUNK`] leading characters), and
    /// runs of one or two parts that start with a letter with each of
    /// [`PREFIXES`] before them.
    pub fn token(&mut self, raw: &[u8]) {
        if raw.len() > MOST_TOKEN {
            return;
        }
        let mut buf = [0u8; MOST_TOKEN];
        let t = &mut buf[..raw.len()];
        t.copy_from_slice(raw);
        t.make_ascii_lowercase();
        let t: &[u8] = {
            let a = t.iter().position(|&b| b != b'_').unwrap_or(t.len());
            let z = t.iter().rposition(|&b| b != b'_').map_or(a, |p| p + 1);
            &t[a..z]
        };
        if t.len() < 2 || !self.seen_tokens.insert(fnv(t)) {
            return;
        }
        self.tokens += 1;
        // The parts' ends (exclusive) and starts.
        let mut ends = Vec::with_capacity(16);
        let mut starts = vec![0usize];
        for (i, &b) in t.iter().enumerate() {
            if b == b'_' {
                ends.push(i);
                starts.push(i + 1);
            }
        }
        ends.push(t.len());
        for i in 0..starts.len() {
            let first = if i == 0 { 0..ends[0].min(MOST_JUNK + 1) } else { starts[i]..starts[i] + 1 };
            for s in first {
                for j in i..ends.len().min(i + MOST_PARTS) {
                    let candidate = &t[s..ends[j]];
                    if candidate.len() < 2 {
                        continue;
                    }
                    self.try_name(candidate);
                    if s == starts[i] && j - i < 2 && candidate.len() >= 3 && candidate[0].is_ascii_alphabetic() {
                        self.with_prefixes(candidate);
                    }
                }
            }
        }
    }

    fn with_prefixes(&mut self, word: &[u8]) {
        if !self.seen_words.insert(fnv(word)) {
            return;
        }
        let mut buf = [0u8; MOST_TOKEN + 8];
        for p in PREFIXES {
            let n = p.len() + word.len();
            if n > buf.len() {
                continue;
            }
            buf[..p.len()].copy_from_slice(p.as_bytes());
            buf[p.len()..n].copy_from_slice(word);
            let candidate = &buf[..n];
            self.try_name_raw(candidate);
        }
    }

    fn try_name(&mut self, name: &[u8]) {
        self.try_name_raw(name);
    }

    fn try_name_raw(&mut self, name: &[u8]) {
        self.tried += 1;
        let key = murmur3_x64_128(name, 0).0;
        if self.keys.contains(&key)
            && !self.names.contains_key(&key)
            && let Ok(s) = std::str::from_utf8(name)
        {
            self.names.insert(key, s.to_owned());
        }
    }

    /// A name known without reading anything (`crate::models`), offered as it is.
    pub fn known(&mut self, name: &str) {
        self.try_name_raw(name.to_lowercase().as_bytes());
    }
}

/// The game's files whose names are read, from its folder, and the most
/// bytes of each stream inflated: `common.rpf` and `data.rpf` hold the
/// game's text (speakers' names, the vehicles' preset labels) and the
/// weapons' drawables; `packs.rpf` the peds' and animals' drawables, whose
/// names start with their models'. Measured on build 1.0.2.1 (one core,
/// files in the system's cache): 0.3 s, 5.4 s and about 40 s.
pub const SOURCES: [(&str, usize); 3] = [("common.rpf", 4 << 20), ("data.rpf", 4 << 20), ("packs.rpf", 1 << 20)];

/// What [`walk_streams`] read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Walk {
    /// zlib streams inflated (at most `most_out` bytes of each).
    pub streams: u64,
    /// Bytes of the file read.
    pub read: u64,
    /// Bytes inflated.
    pub inflated: u64,
}

/// The file is read this many bytes at a time.
const WINDOW: usize = 32 << 20;
/// A stream that starts in the last bytes of a window is left to the next.
const OVERLAP: usize = 8 << 20;

fn zlib_head(a: u8, b: u8) -> bool {
    a == 0x78 && matches!(b, 0x01 | 0x5E | 0x9C | 0xDA)
}

/// The data area's start of an RPF9 archive (`9FPR`, the data offset as the
/// `u32` at +4), else 0.
pub fn data_start(head: &[u8]) -> u64 {
    if head.len() >= 8 && (&head[..4] == b"9FPR" || &head[..4] == b"RPF9") {
        u64::from(u32::from_le_bytes([head[4], head[5], head[6], head[7]]))
    } else {
        0
    }
}

/// Every zlib stream of `bytes` from `from` on, inflated (at most
/// `out.len()` bytes of each) and handed to `f`; streams are looked for at
/// zlib headers and the walk goes on after the bytes each one took. Streams
/// that start at or after `stop` are left. Returns where the walk stopped.
pub fn streams_in(
    bytes: &[u8],
    from: usize,
    stop: usize,
    inflate: &mut zlib_rs::Inflate,
    out: &mut [u8],
    walk: &mut Walk,
    f: &mut impl FnMut(&[u8]),
) -> usize {
    let mut p = from;
    while p < stop.min(bytes.len().saturating_sub(1)) {
        let Some(q) = memchr::memchr(0x78, &bytes[p..stop.min(bytes.len() - 1)]).map(|k| p + k) else {
            return stop.min(bytes.len());
        };
        if !zlib_head(bytes[q], bytes[q + 1]) {
            p = q + 1;
            continue;
        }
        inflate.reset(true);
        let status = inflate.decompress(&bytes[q..], out, zlib_rs::InflateFlush::NoFlush);
        let (took, made) = (inflate.total_in() as usize, inflate.total_out() as usize);
        match status {
            Ok(zlib_rs::Status::StreamEnd) => {}
            Ok(zlib_rs::Status::Ok) if made >= 64 => {}
            _ => {
                p = q + 1;
                continue;
            }
        }
        walk.streams += 1;
        walk.inflated += made as u64;
        f(&out[..made]);
        p = q + took.max(2);
    }
    p
}

/// Every zlib stream of the file at `path` (from the data area on for an
/// RPF9 archive) inflated, at most `most_out` bytes of each, and handed to `f`.
pub fn walk_streams(path: &Path, most_out: usize, mut f: impl FnMut(&[u8])) -> std::io::Result<Walk> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let mut head = [0u8; 8];
    let n = file.read(&mut head)?;
    let mut base = data_start(&head[..n]).min(len);
    let mut buf = vec![0u8; WINDOW];
    let mut out = vec![0u8; most_out.max(64)];
    let mut inflate = zlib_rs::Inflate::new(true, 15);
    let mut walk = Walk::default();
    while base < len {
        file.seek(SeekFrom::Start(base))?;
        let mut got = 0;
        while got < buf.len() {
            let k = file.read(&mut buf[got..])?;
            if k == 0 {
                break;
            }
            got += k;
        }
        if got == 0 {
            break;
        }
        walk.read += got as u64;
        let last = base + got as u64 >= len;
        let stop = if last { got } else { got - OVERLAP };
        let at = streams_in(&buf[..got], 0, stop, &mut inflate, &mut out, &mut walk, &mut f);
        if last {
            break;
        }
        // Past the stop only by a stream that started before it.
        base += at.max(1) as u64;
    }
    Ok(walk)
}

/// One file to write: its name, its text and how many rows it has.
#[derive(Clone, Debug, PartialEq)]
pub struct Made {
    pub file: &'static str,
    pub text: String,
    pub rows: usize,
}

/// An animal's group on worldsmith's "Play as an animal" page (`animal.rs`
/// `GROUPS`: Cats, Dogs, Birds, Water birds, Fish, Sea life, Farm animals,
/// Wild animals, Reptiles and frogs, Other), by the words of its name.
pub fn animal_group(name: &str) -> usize {
    const GROUPS: [&[&str]; 9] = [
        &["cat", "kitten", "housecat"],
        &[
            "dog", "rottweiler", "retriever", "poodle", "husky", "shepherd", "pug", "chihuahua", "terrier", "beagle", "collie", "hound",
            "labrador", "pitbull", "boxer", "dachshund", "doberman", "mastiff", "puppy", "bulldog",
        ],
        &["bird", "crow", "pigeon", "hawk", "eagle", "parrot", "owl", "vulture", "sparrow", "grackle", "cardinal", "raven", "dove", "falcon"],
        &["gull", "seagull", "pelican", "heron", "egret", "flamingo", "duck", "cormorant", "ibis", "spoonbill", "stork", "crane", "swan", "goose"],
        &[
            "fish", "bass", "snapper", "tarpon", "marlin", "tuna", "mackerel", "catfish", "grouper", "carp", "trout", "salmon", "barracuda",
            "mullet", "snook", "bonefish", "permit",
        ],
        &["shark", "dolphin", "whale", "manatee", "stingray", "ray", "octopus", "jellyfish", "crab", "lobster", "seal", "orca", "seaturtle"],
        &["cow", "pig", "chicken", "hen", "rooster", "horse", "goat", "sheep", "donkey", "mule", "bull", "pony", "calf"],
        &[
            "deer", "boar", "coyote", "bear", "panther", "cougar", "puma", "bobcat", "raccoon", "rabbit", "rat", "possum", "opossum", "squirrel",
            "armadillo", "fox", "wolf", "monkey", "mouse", "hog", "otter", "bat",
        ],
        &["alligator", "crocodile", "croc", "snake", "python", "iguana", "lizard", "frog", "toad", "tortoise", "turtle", "gecko", "anole"],
    ];
    let words: Vec<&str> = name.split('_').skip(1).collect();
    // A fish's name says "fish" in it, so catfish is a fish, not a cat.
    if words.iter().any(|w| GROUPS[4].contains(w)) {
        return 4;
    }
    if let Some(g) = GROUPS.iter().position(|g| words.iter().any(|w| g.contains(w))) {
        return g;
    }
    // Else by the kind in the prefix the game's names have (`crb_` birds,
    // `crf_` fish, `cra_` amphibians, `crr_` reptiles).
    match name.get(..4) {
        Some("crb_") => 2,
        Some("crf_") => 4,
        Some("cra_" | "crr_") => 8,
        _ => 9,
    }
}

/// Whether a ped model's name is an animal's (`cr<kind>_...`, as both menus
/// tell animals by `cr`).
pub fn is_animal(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() > 4 && b.starts_with(b"cr") && b[3] == b'_'
}

/// A model's size as the menus read it: `W`x`D`x`H`, two decimals.
pub fn size_text(size: [f32; 3]) -> String {
    let s = size.map(|v| if v.is_finite() && (0.0..10_000.0).contains(&v) { v } else { 0.0 });
    format!("{:.2}x{:.2}x{:.2}", s[0], s[1], s[2])
}

/// The files for `models` and the names found for them (files with no rows
/// are left out). Formats: docs/modding.md, "The Raxu menu's data files".
pub fn make_files(models: &[Model], names: &HashMap<u64, String>) -> Vec<Made> {
    let mut by_key: Vec<&Model> = Vec::new();
    let mut seen = HashSet::new();
    for m in models {
        if seen.insert(m.key) {
            by_key.push(m);
        }
    }
    let row = |m: &Model, name: &str| format!("{:016x} {name} {}\n", m.key, size_text(m.size));
    let mut props = Vec::new();
    let mut buildings = Vec::new();
    let mut vehicles = Vec::new();
    let mut weapons = Vec::new();
    let mut peds = Vec::new();
    let mut animals = Vec::new();
    for &m in &by_key {
        let name = names.get(&m.key).map(String::as_str);
        match (m.kind, name) {
            (TYPE_PED, _) => {
                peds.push((name.unwrap_or("?"), m.key, m.index));
                if let Some(n) = name.filter(|n| is_animal(n)) {
                    animals.push((n, m.key));
                }
            }
            (TYPE_VEHICLE, Some(n)) => vehicles.push((n, *m)),
            (_, Some(n)) if n.starts_with("w_") => weapons.push((n, *m)),
            (_, Some(n)) if m.size[0].max(m.size[1]) > BUILDING_ACROSS => buildings.push((n, *m)),
            (_, Some(n)) => props.push((n, *m)),
            _ => {}
        }
    }
    let by_name = |v: &mut Vec<(&str, Model)>| v.sort_by(|a, b| a.0.cmp(b.0).then(a.1.key.cmp(&b.1.key)));
    for v in [&mut props, &mut buildings, &mut vehicles, &mut weapons] {
        by_name(v);
    }
    // Named peds by name, then the unnamed by key.
    peds.sort_by(|a, b| (a.0 == "?", a.0, a.1).cmp(&(b.0 == "?", b.0, b.1)));
    animals.sort();
    let list = |v: &[(&str, Model)]| v.iter().map(|(n, m)| row(m, n)).collect::<String>();
    let mut files = vec![
        Made { file: FILES[0], text: list(&props), rows: props.len() },
        Made { file: FILES[1], text: list(&buildings), rows: buildings.len() },
        Made { file: FILES[2], text: list(&vehicles), rows: vehicles.len() },
        Made { file: FILES[3], text: vehicles.iter().map(|(n, _)| format!("{n}\n")).collect(), rows: vehicles.len() },
        Made {
            file: FILES[4],
            text: std::iter::once("# made by palmline from this PC's game: key\tindex in the model store\tname (? where none was found)\n".to_owned())
                .chain(peds.iter().map(|(n, k, i)| format!("{k:016x}\t{i}\t{n}\n")))
                .collect(),
            rows: peds.len(),
        },
        Made { file: FILES[5], text: list(&weapons), rows: weapons.len() },
        Made {
            file: FILES[6],
            text: animals.iter().map(|(n, k)| format!("{k:016x}\t{}\t{n}\n", animal_group(n))).collect(),
            rows: animals.len(),
        },
    ];
    files.retain(|f| f.rows > 0);
    files
}

/// The ped models' names in a `ped-models.tsv` as [`make_files`] writes it
/// (`key \t index \t name`, `#` lines and `?` names skipped): every row is
/// a model of type [`TYPE_PED`].
pub fn ped_names(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split('\t').nth(2))
        .map(str::trim)
        .filter(|n| !n.is_empty() && *n != "?")
        .collect()
}

/// The stamp: for which build and generator version the files were made,
/// and which files the generator wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    pub version: u32,
    pub build: String,
    pub files: Vec<String>,
}

impl Stamp {
    /// The stamp's text.
    pub fn text(&self) -> String {
        let mut s = format!("palmline raxu data {}\nbuild {}\n", self.version, self.build);
        for f in &self.files {
            s.push_str(&format!("file {f}\n"));
        }
        s
    }

    /// A stamp read back; `None` where the text is none.
    pub fn parse(text: &str) -> Option<Stamp> {
        let mut lines = text.lines();
        let version = lines.next()?.strip_prefix("palmline raxu data ")?.trim().parse().ok()?;
        let mut stamp = Stamp { version, ..Stamp::default() };
        for l in lines {
            if let Some(b) = l.strip_prefix("build ") {
                stamp.build = b.trim().to_owned();
            } else if let Some(f) = l.strip_prefix("file ") {
                stamp.files.push(f.trim().to_owned());
            }
        }
        Some(stamp)
    }

    /// Whether these files are this build's and this version's, and all there.
    pub fn current(&self, build: &str, exists: impl Fn(&str) -> bool) -> bool {
        self.version == VERSION && self.build.eq_ignore_ascii_case(build) && !self.files.is_empty() && self.files.iter().all(|f| exists(f))
    }

    /// Whether the generator may write `file`: it is not there, or the
    /// generator wrote it before (a file someone else put there stays).
    pub fn may_write(previous: Option<&Stamp>, file: &str, exists: bool) -> bool {
        !exists || previous.is_some_and(|s| s.files.iter().any(|f| f == file))
    }
}

/// `text` written as `dir\name` whole or not at all: into a temporary file
/// beside it first, then renamed over it.
pub fn write_atomic(dir: &Path, name: &str, text: &str) -> std::io::Result<()> {
    let target = dir.join(name);
    let temp = dir.join(format!("{name}.palmline-tmp"));
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, &target).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::model_hash;

    fn model(key: u64, kind: u8, size: [f32; 3]) -> Model {
        Model { index: 7, key, kind, size }
    }

    #[test]
    fn names_come_from_tokens_their_parts_and_prefixes() {
        let names = [
            "cs_vicki",
            "comet7",
            "w_ar_kozlov_01",
            "crr_alligator_american",
            "cs_lucia",
            "sanchez",
            "a_f_y_aa_sugarbaby_swim_mixed_high_00",
        ];
        let mut n = Namer::new(names.iter().map(|s| model_hash(s)));
        // A speaker's name in text, a preset's label, a drawable's name with
        // two record bytes before it, a discovery's label, a part's name,
        // a word in a sentence, a whole name.
        n.text(b"VICKI: Hello.\0COMET7_BASE_SPEC_PRESET0\x005w_ar_kozlov_01_bolt_01_mid.#ft\0");
        n.text(b"DISCOVERABLE_NAME_ALLIGATOR_AMERICAN cs_lucia_head_fr1_lat_000_y_full the Sanchez is fast");
        n.text(b"/a_f_y_aa_sugarbaby_swim_mixed_high_00/");
        for s in names {
            assert_eq!(n.names().get(&model_hash(s)).map(String::as_str), Some(s), "{s}");
        }
        assert_eq!(n.names().len(), names.len());
    }

    #[test]
    fn a_token_is_expanded_once() {
        let mut n = Namer::new([model_hash("cs_vicki")]);
        n.text(b"Vicki Vicki VICKI");
        let (tokens, tried) = (n.tokens, n.tried);
        assert_eq!(tokens, 1);
        n.text(b"vicki");
        assert_eq!((n.tokens, n.tried), (tokens, tried));
    }

    #[test]
    fn known_names_are_taken_as_they_are() {
        let mut n = Namer::new([model_hash("player_story000_00"), model_hash("cs_mandy")]);
        n.known("player_story000_00");
        n.known("CS_MANDY");
        n.known("cs_nobody");
        assert_eq!(n.names().len(), 2);
        assert_eq!(n.names()[&model_hash("cs_mandy")], "cs_mandy");
    }

    #[test]
    fn rpf9_data_starts_at_the_header_s_offset() {
        assert_eq!(data_start(b"9FPR\x00\x10\x00\x00rest"), 0x1000);
        assert_eq!(data_start(b"PK\x03\x04abcd"), 0);
        assert_eq!(data_start(b"9FP"), 0);
    }

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; data.len() + 64];
        let (packed, status) = zlib_rs::compress_slice(&mut out, data, zlib_rs::DeflateConfig::default());
        assert_eq!(status, zlib_rs::ReturnCode::Ok);
        packed.to_vec()
    }

    #[test]
    fn streams_are_found_between_other_bytes_and_inflated() {
        let a = b"cs_vicki and cs_mandy, a long enough first stream of names for the walk".repeat(3);
        let b = b"comet7 sanchez jetmax: the second stream, after bytes that are no stream".repeat(3);
        let mut file = vec![0xAA; 100];
        file.extend(zlib(&a));
        file.extend([0x78, 0x00, 0x13, 0x37, 0x78, 0x9C, 0xFF, 0xFF]);
        file.extend(zlib(&b));
        file.extend([0u8; 50]);
        let mut got = Vec::new();
        let mut walk = Walk::default();
        let mut inflate = zlib_rs::Inflate::new(true, 15);
        let mut out = vec![0u8; 4096];
        let end = streams_in(&file, 0, file.len(), &mut inflate, &mut out, &mut walk, &mut |s| got.push(s.to_vec()));
        assert_eq!(got, vec![a.clone(), b.clone()]);
        assert_eq!(walk.streams, 2);
        assert_eq!(walk.inflated, (a.len() + b.len()) as u64);
        assert_eq!(end, file.len());
        // A stream bigger than the room gives its first bytes.
        let mut small = vec![0u8; 100];
        let mut first = Vec::new();
        streams_in(&file, 0, file.len(), &mut inflate, &mut small, &mut Walk::default(), &mut |s| first.push(s.to_vec()));
        assert_eq!(first[0], a[..100].to_vec());
    }

    #[test]
    fn a_stream_after_the_stop_is_left() {
        let a = b"names names names names names names names names names names names".to_vec();
        let mut file = vec![0u8; 10];
        file.extend(zlib(&a));
        let mut n = 0;
        let at = streams_in(&file, 0, 5, &mut zlib_rs::Inflate::new(true, 15), &mut [0u8; 256], &mut Walk::default(), &mut |_| n += 1);
        assert_eq!((n, at), (0, 5));
    }

    #[test]
    fn the_files_are_in_the_menus_formats() {
        let (vicki, nobody, comet, rifle, crate_, house, gator, unnamed_car) =
            (model_hash("cs_vicki"), 0x0123_4567_89AB_CDEFu64, model_hash("comet7"), model_hash("w_ar_kozlov_01"), model_hash("prop_crate_01"), model_hash("lo_house_01"), model_hash("crr_alligator_american"), 0x42u64);
        let models = [
            model(vicki, TYPE_PED, [0.6, 0.4, 1.8]),
            model(nobody, TYPE_PED, [0.6, 0.4, 1.8]),
            model(gator, TYPE_PED, [3.0, 0.8, 0.5]),
            model(comet, TYPE_VEHICLE, [1.9, 4.4, 1.3]),
            model(unnamed_car, TYPE_VEHICLE, [1.9, 4.4, 1.3]),
            model(rifle, 1, [0.1, 0.9, 0.2]),
            model(crate_, 1, [1.0, 1.0, 1.0]),
            model(house, 1, [24.0, 12.5, 8.0]),
            model(crate_, 1, [1.0, 1.0, 1.0]),
        ];
        let names: HashMap<u64, String> = [
            (vicki, "cs_vicki"),
            (comet, "comet7"),
            (rifle, "w_ar_kozlov_01"),
            (crate_, "prop_crate_01"),
            (house, "lo_house_01"),
            (gator, "crr_alligator_american"),
        ]
        .into_iter()
        .map(|(k, n)| (k, n.to_owned()))
        .collect();
        let files = make_files(&models, &names);
        let get = |f: &str| files.iter().find(|m| m.file == f).map(|m| m.text.clone()).unwrap_or_default();
        assert_eq!(get("names.txt"), format!("{crate_:016x} prop_crate_01 1.00x1.00x1.00\n"));
        assert_eq!(get("names2.txt"), format!("{house:016x} lo_house_01 24.00x12.50x8.00\n"));
        assert_eq!(get("vehicles.txt"), format!("{comet:016x} comet7 1.90x4.40x1.30\n"));
        assert_eq!(get("vehicle-names.txt"), "comet7\n");
        assert_eq!(get("weapon-models.txt"), format!("{rifle:016x} w_ar_kozlov_01 0.10x0.90x0.20\n"));
        assert_eq!(get("animals.tsv"), format!("{gator:016x}\t8\tcrr_alligator_american\n"));
        let peds = get("ped-models.tsv");
        let rows: Vec<&str> = peds.lines().collect();
        assert!(rows[0].starts_with('#'));
        assert_eq!(&rows[1..], [
            format!("{gator:016x}\t7\tcrr_alligator_american").as_str(),
            format!("{vicki:016x}\t7\tcs_vicki").as_str(),
            "0123456789abcdef\t7\t?"
        ]);
        assert_eq!(files.iter().find(|m| m.file == "names.txt").map(|m| m.rows), Some(1));
    }

    #[test]
    fn the_ped_names_read_back_from_the_file() {
        let (vicki, bert) = (model_hash("cs_vicki"), model_hash("cs_bert"));
        let models = [model(vicki, TYPE_PED, [0.6, 0.4, 1.8]), model(bert, TYPE_PED, [0.6, 0.4, 1.8]), model(9, TYPE_PED, [0.5; 3])];
        let names: HashMap<u64, String> = [(vicki, "cs_vicki".to_owned()), (bert, "cs_bert".to_owned())].into();
        let files = make_files(&models, &names);
        let text = &files.iter().find(|f| f.file == "ped-models.tsv").unwrap().text;
        assert_eq!(ped_names(text), ["cs_bert", "cs_vicki"]);
        assert_eq!(ped_names("# head\nzz\n0123\t1\t ? \n0124\t2\tcs_kat\r\n"), ["cs_kat"]);
    }

    /// The rows read back the way the menus' parsers read them
    /// (`menu.rs load`, `people.rs models`, `garage.rs model_hash64`).
    #[test]
    fn the_menus_parsers_read_the_rows() {
        let comet = model_hash("comet7");
        let files = make_files(&[model(comet, TYPE_VEHICLE, [1.9, 4.4, 1.3]), model(9, TYPE_PED, [0.5; 3])], &[(comet, "comet7".to_owned())].into());
        let text = |f: &str| files.iter().find(|m| m.file == f).unwrap().text.clone();
        let vehicles = text("vehicles.txt");
        let line = vehicles.lines().next().unwrap();
        let mut w = line.split(' ');
        let (h, n, s) = (w.next().unwrap(), w.next().unwrap(), w.next().unwrap());
        assert_eq!(u64::from_str_radix(h, 16), Ok(comet));
        assert_eq!(n, "comet7");
        let d: Vec<f32> = s.split('x').filter_map(|x| x.parse().ok()).collect();
        assert_eq!(d, [1.9, 4.4, 1.3]);
        assert!(line.starts_with(&format!("{comet:016x}")));
        let peds = text("ped-models.tsv");
        let parsed: Vec<(u64, String)> = peds
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| {
                let mut w = l.split('\t');
                let k = u64::from_str_radix(w.next()?, 16).ok()?;
                Some((k, w.nth(1)?.to_string()))
            })
            .collect();
        assert_eq!(parsed, [(9, "?".to_owned())]);
    }

    #[test]
    fn animals_are_grouped_by_their_words() {
        assert!(is_animal("crm_dog_rottweiler") && !is_animal("cs_cal") && !is_animal("crm"));
        assert_eq!(animal_group("crm_dog_rottweiler"), 1);
        assert_eq!(animal_group("crm_panther_black"), 7);
        assert_eq!(animal_group("crf_catfish_01"), 4);
        assert_eq!(animal_group("crb_pelican_brown"), 3);
        assert_eq!(animal_group("crm_cat_01"), 0);
        assert_eq!(animal_group("crb_chicken_leghorn_f_00"), 6);
        assert_eq!(animal_group("crb_anhinga_anhinga_m_00"), 2);
        assert_eq!(animal_group("cra_frog_bullamerican_m_00"), 8);
        assert_eq!(animal_group("crx_thing"), 9);
    }

    #[test]
    fn a_model_is_read_from_its_info() {
        let mut info = [0u8; INFO_READ];
        info[INFO_KEY..INFO_KEY + 8].copy_from_slice(&0x9546_0BFD_B390_7738u64.to_le_bytes());
        info[INFO_TYPE] = 0x0E;
        for (i, (lo, hi)) in [(-0.5f32, 0.5f32), (-0.25, 0.25), (-1.0, 0.8)].into_iter().enumerate() {
            info[INFO_BOX_MIN + 4 * i..INFO_BOX_MIN + 4 * i + 4].copy_from_slice(&lo.to_le_bytes());
            info[INFO_BOX_MAX + 4 * i..INFO_BOX_MAX + 4 * i + 4].copy_from_slice(&hi.to_le_bytes());
        }
        let m = model_of(3, &info).unwrap();
        assert_eq!((m.index, m.key, m.kind), (3, model_hash("cs_mandy"), TYPE_PED));
        assert!((m.size[0] - 1.0).abs() < 1e-6 && (m.size[1] - 0.5).abs() < 1e-6 && (m.size[2] - 1.8).abs() < 1e-6);
        info[INFO_KEY..INFO_KEY + 8].fill(0);
        assert!(model_of(3, &info).is_none());
        assert!(model_of(3, &info[..0x20]).is_none());
    }

    #[test]
    fn the_count_s_increment_is_recognised() {
        // The bytes of build 1.0.2.1 at MODEL_STORE_COUNT_INC.
        assert!(count_inc_is_there(&[0xF0, 0xFF, 0x05, 0xF1, 0xE6, 0x05, 0x05]));
        assert!(!count_inc_is_there(&[0xF0, 0xFF, 0x0D, 0xF1, 0xE6, 0x05, 0x05]));
        assert!(!count_inc_is_there(&[0xF0, 0xFF, 0x05, 0xF2, 0xE6, 0x05, 0x05]));
        assert!(!count_inc_is_there(&[0xF0, 0xFF]));
    }

    #[test]
    #[ignore = "reads the game's files"]
    fn walk_the_game() {
        let Some(dir) = std::env::var_os("PALMLINE_GAME_DIR") else { return };
        let known = ["cs_vicki", "cs_mandy", "cs_cal", "cs_kat_baby", "s_m_x_aa_armoredswat_00", "cra_toad_cane_m_00", "crb_anhinga_anhinga_m_00", "comet7", "w_ar_kozlov_01"];
        let mut n = Namer::new(known.iter().map(|s| model_hash(s)));
        for file in ["common.rpf", "data.rpf", "packs.rpf"] {
            let t = std::time::Instant::now();
            let most = SOURCES.iter().find(|s| s.0 == file).map_or(1 << 20, |s| s.1);
            let w = walk_streams(&Path::new(&dir).join(file), most, |b| n.text(b)).unwrap();
            println!("{file}: {w:?} in {:.1} s; {} tokens, {} names tried so far", t.elapsed().as_secs_f32(), n.tokens, n.tried);
        }
        let mut found: Vec<&String> = n.names().values().collect();
        found.sort();
        println!("found {} of {}: {found:?}", found.len(), known.len());
    }

    #[test]
    fn sizes_are_two_decimals_and_sane() {
        assert_eq!(size_text([1.0, 2.345, 0.1]), "1.00x2.35x0.10");
        assert_eq!(size_text([f32::NAN, -1.0, 1e9]), "0.00x0.00x0.00");
    }

    #[test]
    fn the_stamp_reads_back_and_says_when_files_are_current() {
        let s = Stamp { version: VERSION, build: "abc".into(), files: vec!["names.txt".into(), "ped-models.tsv".into()] };
        let back = Stamp::parse(&s.text()).unwrap();
        assert_eq!(back, s);
        assert!(back.current("ABC", |_| true));
        assert!(!back.current("other", |_| true));
        assert!(!back.current("abc", |f| f != "names.txt"));
        assert!(!Stamp { version: VERSION + 1, ..s.clone() }.current("abc", |_| true));
        assert!(Stamp::parse("something else").is_none());
        // Only files it wrote itself are overwritten.
        assert!(Stamp::may_write(None, "names.txt", false));
        assert!(!Stamp::may_write(None, "names.txt", true));
        assert!(Stamp::may_write(Some(&s), "names.txt", true));
        assert!(!Stamp::may_write(Some(&s), "vehicles.txt", true));
    }

    #[test]
    fn files_are_written_whole() {
        // Only where the build's target folder is known (never the system drive's temp).
        let Some(target) = option_env!("CARGO_TARGET_DIR") else { return };
        let dir = Path::new(target).join("raxu-data-test");
        std::fs::create_dir_all(&dir).unwrap();
        write_atomic(&dir, "a.txt", "one\n").unwrap();
        write_atomic(&dir, "a.txt", "two\n").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "two\n");
        assert!(!dir.join("a.txt.palmline-tmp").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
