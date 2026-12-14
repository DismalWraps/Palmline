//! The stations: the radio folder's subfolders, each with its songs and its
//! optional `_dj` and `_jingles` clips.
//!
//! - A station is a subfolder of the radio folder with at least one song,
//!   named by the folder. Songs are found in it and in its own subfolders
//!   (an album folder, say), in the order of their paths.
//! - `_dj` holds announcements, played over the first seconds of a song;
//!   `_jingles` holds jingles, played alone between two songs. Their files
//!   are taken from those folders only, not from deeper ones.
//! - Files and folders whose names start with `_` or `.` are no songs (and
//!   are not looked into), and files of other kinds are passed over.

use std::path::{Path, PathBuf};

/// The file kinds the decoder reads, by extension (lower case).
pub const KINDS: &[&str] = &["mp3", "ogg", "oga", "flac", "wav", "m4a", "mp4", "aac"];

/// The folder of a station's announcements.
pub const DJ: &str = "_dj";
/// The folder of a station's jingles.
pub const JINGLES: &str = "_jingles";

/// One station.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Station {
    /// The folder's name.
    pub name: String,
    pub songs: Vec<PathBuf>,
    pub dj: Vec<PathBuf>,
    pub jingles: Vec<PathBuf>,
}

/// Whether a file of this name may be played: a kind the decoder reads, and
/// not one of the names that are left out.
pub fn playable(name: &str) -> bool {
    if skipped(name) {
        return false;
    }
    let Some((_, ext)) = name.rsplit_once('.') else { return false };
    KINDS.iter().any(|k| ext.eq_ignore_ascii_case(k))
}

/// Names that start with `_` or `.`: not a song and not looked into.
fn skipped(name: &str) -> bool {
    name.starts_with('_') || name.starts_with('.')
}

/// The stations in `root`, by name (case left aside). A missing or empty
/// folder gives none.
pub fn stations(root: &Path) -> Vec<Station> {
    let mut out: Vec<Station> = folders(root)
        .into_iter()
        .filter_map(|(name, dir)| {
            let mut songs = Vec::new();
            songs_in(&dir, &mut songs, 0);
            songs.sort();
            if songs.is_empty() {
                return None;
            }
            Some(Station { name, songs, dj: clips(&dir.join(DJ)), jingles: clips(&dir.join(JINGLES)) })
        })
        .collect();
    out.sort_by_key(|s| s.name.to_lowercase());
    out
}

/// The subfolders of `dir` that are not left out, with their names.
fn folders(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    read.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_owned();
            (!skipped(&name)).then(|| (name, e.path()))
        })
        .collect()
}

/// How deep below a station's folder songs are looked for.
const DEPTH: u32 = 8;

fn songs_in(dir: &Path, out: &mut Vec<PathBuf>, depth: u32) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    for e in read.flatten() {
        let Some(name) = e.file_name().to_str().map(str::to_owned) else { continue };
        match e.file_type() {
            Ok(t) if t.is_dir() => {
                if !skipped(&name) && depth < DEPTH {
                    songs_in(&e.path(), out, depth + 1);
                }
            }
            Ok(_) if playable(&name) => out.push(e.path()),
            _ => {}
        }
    }
}

/// The playable files directly in `dir`, in the order of their paths.
fn clips(dir: &Path) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<PathBuf> = read
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| e.file_name().to_str().is_some_and(playable))
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

/// A song's name for the screen when its tags give no title: the file's
/// name without its extension.
pub fn file_title(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    #[test]
    fn kinds_are_known_by_extension_in_any_case() {
        for name in ["a.mp3", "b.MP3", "c.ogg", "d.flac", "e.wav", "f.m4a", "g.Oga", "h.aac"] {
            assert!(playable(name), "{name}");
        }
        for name in ["a.txt", "cover.jpg", "noext", "_intro.mp3", ".hidden.mp3", "a.mp3.part"] {
            assert!(!playable(name), "{name}");
        }
    }

    #[test]
    fn each_folder_with_a_song_is_a_station() {
        let s = Scratch::new("scan");
        s.file("Rock/b.mp3");
        s.file("Rock/a.flac");
        s.file("Rock/Album/c.ogg");
        s.file("Rock/_hidden/d.mp3");
        s.file("Rock/.cache/e.mp3");
        s.file("Rock/cover.jpg");
        s.file("Rock/_dj/hello.mp3");
        s.file("Rock/_dj/deeper/no.mp3");
        s.file("Rock/_jingles/j1.wav");
        s.file("Rock/_skip.mp3");
        s.file("chill/x.wav");
        s.file("Empty/readme.txt");
        s.file("_disabled/y.mp3");
        s.file(".trash/z.mp3");
        s.file("loose.mp3");
        let st = stations(&s.0);
        let names: Vec<&str> = st.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["chill", "Rock"], "case-blind order; empty, `_` and `.` folders left out");
        let rock = &st[1];
        let rel = |p: &PathBuf| p.strip_prefix(&s.0).unwrap().to_string_lossy().replace('\\', "/");
        assert_eq!(rock.songs.iter().map(rel).collect::<Vec<_>>(), ["Rock/Album/c.ogg", "Rock/a.flac", "Rock/b.mp3"]);
        assert_eq!(rock.dj.iter().map(rel).collect::<Vec<_>>(), ["Rock/_dj/hello.mp3"]);
        assert_eq!(rock.jingles.iter().map(rel).collect::<Vec<_>>(), ["Rock/_jingles/j1.wav"]);
        assert!(st[0].dj.is_empty() && st[0].jingles.is_empty());
    }

    #[test]
    fn no_folder_no_station() {
        assert!(stations(Path::new("this folder does not exist")).is_empty());
        let s = Scratch::new("empty");
        assert!(stations(&s.0).is_empty());
    }

    #[test]
    fn a_title_without_tags_is_the_file_name() {
        assert_eq!(file_title(Path::new("x/My Song.mp3")), "My Song");
    }
}
