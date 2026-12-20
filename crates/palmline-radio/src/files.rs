//! The radio's two small files in the radio folder:
//!
//! - `.state`: the station picked last (`station = <name>`, or
//!   `station = off`), read at the start and written at each change.
//! - `.gains.tsv`: each file's loudness gain and length, measured once in
//!   the background (or taken from its ReplayGain tag), so that every song
//!   plays about as loud as the others. One line a file: its path below the
//!   radio folder (with `/`), its size and modification time (a changed
//!   file is measured again), the gain in dB, the length in seconds, and
//!   where the gain came from (`measured` or `tag`).
//!
//! Both are written whole to a temporary file first and then renamed over
//! the old one, so a crash leaves the old or the new, never half of one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub const STATE: &str = ".state";
pub const GAINS: &str = ".gains.tsv";

/// The station named in a `.state` text: `Some(None)` for off, `None` when
/// the text names none.
pub fn parse_state(text: &str) -> Option<Option<String>> {
    text.lines().find_map(|l| {
        let (key, value) = l.split_once('=')?;
        if key.trim() != "station" {
            return None;
        }
        let value = value.trim();
        Some((!value.eq_ignore_ascii_case("off") && !value.is_empty()).then(|| value.to_owned()))
    })
}

pub fn format_state(station: Option<&str>) -> String {
    format!("# The car radio's last station (written by Palmline).\nstation = {}\n", station.unwrap_or("off"))
}

pub fn read_state(root: &Path) -> Option<Option<String>> {
    parse_state(&std::fs::read_to_string(root.join(STATE)).ok()?)
}

pub fn write_state(root: &Path, station: Option<&str>) -> std::io::Result<()> {
    write_whole(&root.join(STATE), format_state(station).as_bytes())
}

/// Where a gain came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Measured,
    Tag,
}

/// One file's entry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gain {
    pub size: u64,
    /// Modification time, seconds since 1970.
    pub modified: u64,
    pub db: f32,
    pub seconds: f64,
    pub source: Source,
}

/// What identifies a file's state: its size and modification time.
pub fn stamp(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    Some((meta.len(), modified))
}

/// The cache's key of a file: its path below `root`, with `/`.
pub fn key(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

/// The gains, by key.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Gains {
    pub by_key: HashMap<String, Gain>,
}

const HEADER: &str = "# Palmline car radio: path\tsize\tmodified\tgain_db\tseconds\tsource";

impl Gains {
    pub fn parse(text: &str) -> Gains {
        let mut by_key = HashMap::new();
        for line in text.lines() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() != 6 {
                continue;
            }
            let (Ok(size), Ok(modified), Ok(db), Ok(seconds)) =
                (f[1].parse(), f[2].parse(), f[3].parse::<f32>(), f[4].parse::<f64>())
            else {
                continue;
            };
            let source = match f[5] {
                "measured" => Source::Measured,
                "tag" => Source::Tag,
                _ => continue,
            };
            if db.is_finite() && seconds.is_finite() && seconds >= 0.0 {
                by_key.insert(f[0].to_owned(), Gain { size, modified, db, seconds, source });
            }
        }
        Gains { by_key }
    }

    /// The text of the file, by path.
    pub fn format(&self) -> String {
        let mut keys: Vec<&String> = self.by_key.keys().collect();
        keys.sort();
        let mut out = String::from(HEADER);
        out.push('\n');
        for k in keys {
            let g = &self.by_key[k];
            let source = match g.source {
                Source::Measured => "measured",
                Source::Tag => "tag",
            };
            out.push_str(&format!("{k}\t{}\t{}\t{:.2}\t{:.3}\t{source}\n", g.size, g.modified, g.db, g.seconds));
        }
        out
    }

    /// The entry of `path` (below `root`) if the file has not changed since.
    pub fn get(&self, root: &Path, path: &Path) -> Option<Gain> {
        let g = *self.by_key.get(&key(root, path))?;
        let (size, modified) = stamp(path)?;
        (g.size == size && g.modified == modified).then_some(g)
    }

    pub fn read(root: &Path) -> Gains {
        std::fs::read_to_string(root.join(GAINS)).map(|t| Gains::parse(&t)).unwrap_or_default()
    }

    pub fn write(&self, root: &Path) -> std::io::Result<()> {
        write_whole(&root.join(GAINS), self.format().as_bytes())
    }

    /// Leaves out the entries of files no longer there.
    pub fn keep_only(&mut self, root: &Path, paths: &[PathBuf]) {
        let live: std::collections::HashSet<String> = paths.iter().map(|p| key(root, p)).collect();
        self.by_key.retain(|k, _| live.contains(k));
    }
}

pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    #[test]
    fn the_state_names_a_station_or_off() {
        assert_eq!(parse_state(&format_state(Some("Rock & Roll"))), Some(Some("Rock & Roll".to_owned())));
        assert_eq!(parse_state(&format_state(None)), Some(None));
        assert_eq!(parse_state("station = OFF"), Some(None));
        assert_eq!(parse_state("# nothing\n"), None);
        assert_eq!(parse_state("volume = 3"), None);
    }

    #[test]
    fn the_state_file_round_trips() {
        let s = Scratch::new("state");
        assert_eq!(read_state(&s.0), None, "no file");
        write_state(&s.0, Some("chill")).unwrap();
        assert_eq!(read_state(&s.0), Some(Some("chill".to_owned())));
        write_state(&s.0, None).unwrap();
        assert_eq!(read_state(&s.0), Some(None));
        assert!(!s.0.join(".tmp").exists() && !s.0.join(".state.tmp").exists());
    }

    #[test]
    fn the_gains_round_trip() {
        let s = Scratch::new("gains");
        s.file("Rock/a.mp3");
        s.file("Rock/_dj/hi.wav");
        let a = s.0.join("Rock").join("a.mp3");
        let hi = s.0.join("Rock").join("_dj").join("hi.wav");
        let (size, modified) = stamp(&a).unwrap();
        let mut g = Gains::default();
        g.by_key.insert(key(&s.0, &a), Gain { size, modified, db: -6.25, seconds: 201.5, source: Source::Measured });
        let (size, modified) = stamp(&hi).unwrap();
        g.by_key.insert(key(&s.0, &hi), Gain { size, modified, db: 3.0, seconds: 4.0, source: Source::Tag });
        g.write(&s.0).unwrap();
        let back = Gains::read(&s.0);
        assert_eq!(back, g);
        assert_eq!(key(&s.0, &a), "Rock/a.mp3");
        assert_eq!(back.get(&s.0, &a).map(|x| x.db), Some(-6.25));
        // A changed file is not taken.
        std::fs::write(&a, b"longer now").unwrap();
        assert_eq!(back.get(&s.0, &a), None);
        // A file gone is left out.
        let mut kept = back.clone();
        kept.keep_only(&s.0, std::slice::from_ref(&a));
        assert_eq!(kept.by_key.len(), 1);
    }

    #[test]
    fn bad_lines_are_passed_over() {
        let g = Gains::parse("# header\nshort\tline\na\t1\t2\tx\t3\tmeasured\nb\t1\t2\t-1.5\t3\tguessed\nc\t1\t2\t-1.5\t3\ttag\n");
        assert_eq!(g.by_key.len(), 1);
        assert!(g.by_key.contains_key("c"));
    }
}
