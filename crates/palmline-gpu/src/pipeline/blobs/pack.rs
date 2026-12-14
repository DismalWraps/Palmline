//! The blobs packed into a few large files, appended to and never written
//! over, with an index beside each: one open file read at an offset for a
//! blob, in place of a file of its own opened, read and closed for each.
//! A start that made every listed pipeline from its blob spent 544 of its
//! 790 thread-seconds reading 89,000 entry files of some 70 KB each (6.4 GB
//! on an NVMe drive): the opens, not the bytes.
//!
//! - `packs/<n>.pack` holds records: the blob's name (16 bytes, its 32 hex
//!   digits), the entry's header (`super::header`: tag, length, hash), the
//!   blob. `packs/<n>.idx` holds a record of 40 bytes for each: the name,
//!   the record's offset, the blob's length and when it was written (ns
//!   since 1970). The later of two records of one name wins (a refused blob
//!   replaced).
//! - Each writer thread appends to a pack of its own, opened so that no
//!   other process or thread writes to it ([`Packs::append`]); a pack past
//!   [`ROTATE`] is left for the next. The record is written before its
//!   index line, so a line names only bytes written; a torn last line is
//!   left out, and a record a line names that is not whole fails its hash
//!   when read and is taken as damaged, made again and appended anew.
//! - The entry files of earlier builds are still read where a pack has no
//!   record of the name; one read so is appended to a pack (`super::read`),
//!   and left where it is for the builds that read only those.
//! - `PALMLINE_PIPELINE_BLOB_PACKS=0` reads and writes only the entry files.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Seek, Write};
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::HEADER;

/// The packs' folder beside the entries' folders of two hex digits.
const FOLDER: &str = "packs";

/// A name's bytes.
const NAME: usize = 16;

/// A record's bytes before its blob: the name and the entry's header.
const HEAD: usize = NAME + HEADER;

/// An index line: the name, the record's offset, the blob's length, when.
const LINE: usize = NAME + 8 + 8 + 8;

/// A pack this long is appended to no more.
pub(super) const ROTATE: u64 = 1 << 30;

/// The most packs looked at for one to append to.
const MOST: u32 = 4096;

/// `FILE_SHARE_READ`, `_WRITE`, `_DELETE`.
const SHARE_READ: u32 = 1;
const SHARE_ALL: u32 = 7;

/// Where a blob's record is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct At {
    pack: u32,
    offset: u64,
    len: u64,
    when: u64,
}

pub(super) struct Packs {
    dir: PathBuf,
    index: Mutex<HashMap<[u8; NAME], At>>,
    /// The packs opened for reading, by number.
    readers: Mutex<HashMap<u32, Arc<File>>>,
}

/// A writer thread's pack, appended to ([`Packs::append`]).
pub(super) struct Out {
    pack: u32,
    file: File,
    index: File,
    len: u64,
}

/// `name`'s bytes (32 hex digits), `None` for another name.
fn bytes_of(name: &str) -> Option<[u8; NAME]> {
    let name = name.as_bytes();
    if name.len() != 2 * NAME {
        return None;
    }
    let mut out = [0u8; NAME];
    for (i, pair) in name.chunks_exact(2).enumerate() {
        let digit = |c: u8| (c as char).to_digit(16);
        out[i] = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
    }
    Some(out)
}

fn now_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

/// The lines of an index (`bytes`) of pack `pack`, `pack_len` bytes long:
/// those whose record lies whole in the pack, a torn last line left out.
fn lines(pack: u32, bytes: &[u8], pack_len: u64) -> impl Iterator<Item = ([u8; NAME], At)> + '_ {
    bytes.chunks_exact(LINE).filter_map(move |line| {
        let word = |at: usize| u64::from_le_bytes(line[at..at + 8].try_into().unwrap_or_default());
        let name: [u8; NAME] = line[..NAME].try_into().ok()?;
        let at = At { pack, offset: word(NAME), len: word(NAME + 8), when: word(NAME + 16) };
        let end = at.offset.checked_add(HEAD as u64)?.checked_add(at.len)?;
        (end <= pack_len).then_some((name, at))
    })
}

/// Takes `at` for `name` unless a later record of it is known.
fn take(index: &mut HashMap<[u8; NAME], At>, name: [u8; NAME], at: At) {
    match index.get(&name) {
        Some(known) if known.when > at.when => {}
        _ => {
            index.insert(name, at);
        }
    }
}

impl Packs {
    /// The packs in `entries` (the folder may not be there yet), their
    /// indexes read.
    pub(super) fn open(entries: &Path) -> Packs {
        let dir = entries.join(FOLDER);
        let began = std::time::Instant::now();
        let mut index = HashMap::new();
        let mut packs = 0;
        if let Ok(read) = std::fs::read_dir(&dir) {
            let mut numbers: Vec<u32> = read
                .filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().to_str()?.strip_suffix(".idx")?.parse().ok())
                .collect();
            numbers.sort_unstable();
            for n in numbers {
                let Ok(pack_len) = std::fs::metadata(dir.join(format!("{n:05}.pack"))).map(|m| m.len()) else {
                    continue;
                };
                let Ok(bytes) = std::fs::read(dir.join(format!("{n:05}.idx"))) else { continue };
                packs += 1;
                for (name, at) in lines(n, &bytes, pack_len) {
                    take(&mut index, name, at);
                }
            }
        }
        tracing::info!(
            packs,
            blobs = index.len(),
            ms = began.elapsed().as_millis() as u64,
            "pipeline blobs: the packs' indexes read (PALMLINE_PIPELINE_BLOB_PACKS=0: entry files only)"
        );
        Packs { dir, index: Mutex::new(index), readers: Mutex::new(HashMap::new()) }
    }

    /// Whether a pack has a record of `name`.
    pub(super) fn contains(&self, name: &str) -> bool {
        bytes_of(name).is_some_and(|name| self.index.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&name))
    }

    fn reader(&self, pack: u32) -> std::io::Result<Arc<File>> {
        let mut readers = self.readers.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(file) = readers.get(&pack) {
            return Ok(file.clone());
        }
        let file = Arc::new(
            OpenOptions::new().read(true).share_mode(SHARE_ALL).open(self.dir.join(format!("{pack:05}.pack")))?,
        );
        readers.insert(pack, file.clone());
        Ok(file)
    }

    /// The entry of `name` (its header and the blob, as an entry file holds
    /// it), `None` if no pack has a record of it; an error if the record
    /// cannot be read or is of another name.
    pub(super) fn read(&self, name: &str) -> Option<std::io::Result<Vec<u8>>> {
        let key = bytes_of(name)?;
        let at = *self.index.lock().unwrap_or_else(|e| e.into_inner()).get(&key)?;
        Some((|| {
            let file = self.reader(at.pack)?;
            let len = usize::try_from(at.len).map_err(|_| std::io::ErrorKind::InvalidData)?;
            let mut bytes = vec![0u8; HEAD + len];
            let mut done = 0;
            while done < bytes.len() {
                match file.seek_read(&mut bytes[done..], at.offset + done as u64)? {
                    0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                    n => done += n,
                }
            }
            if bytes[..NAME] != key {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            bytes.drain(..NAME);
            Ok(bytes)
        })())
    }

    /// A pack to append to: the first not past [`ROTATE`] that no one else
    /// writes to, made if none is. Its index loses a torn last line first;
    /// a pack shorter than its index says (cut by a crash) is not appended
    /// to, so that no line of it ever names what is appended after.
    fn out(&self) -> std::io::Result<Out> {
        std::fs::create_dir_all(&self.dir)?;
        let open = |path: PathBuf| OpenOptions::new().append(true).create(true).share_mode(SHARE_READ).open(path);
        for pack in 0..MOST {
            let path = self.dir.join(format!("{pack:05}.pack"));
            if std::fs::metadata(&path).is_ok_and(|m| m.len() >= ROTATE) {
                continue;
            }
            let Ok(file) = open(path) else { continue };
            let index_path = self.dir.join(format!("{pack:05}.idx"));
            // (Written at its end, not opened to append: a torn line is cut.)
            let Ok(mut index) =
                OpenOptions::new().write(true).create(true).share_mode(SHARE_READ).open(&index_path)
            else {
                continue;
            };
            let len = file.metadata()?.len();
            if len >= ROTATE {
                continue;
            }
            let lines = std::fs::read(&index_path)?;
            let whole = lines.len() - lines.len() % LINE;
            let named_end = lines[..whole]
                .chunks_exact(LINE)
                .map(|line| {
                    let word = |at: usize| u64::from_le_bytes(line[at..at + 8].try_into().unwrap_or_default());
                    word(NAME).saturating_add(HEAD as u64).saturating_add(word(NAME + 8))
                })
                .max()
                .unwrap_or(0);
            if named_end > len {
                continue;
            }
            if whole < lines.len() {
                index.set_len(whole as u64)?;
            }
            index.seek(std::io::SeekFrom::Start(whole as u64))?;
            return Ok(Out { pack, file, index, len });
        }
        Err(std::io::Error::other("no pack to append to"))
    }

    /// Appends `name`'s `blob` to the writer's pack (`out`, opened if
    /// `None`): its record, then its index line.
    pub(super) fn append(&self, out: &mut Option<Out>, name: &str, blob: &[u8]) -> std::io::Result<()> {
        let key = bytes_of(name).ok_or(std::io::ErrorKind::InvalidInput)?;
        if out.is_none() {
            *out = Some(self.out()?);
        }
        let Some(o) = out.as_mut() else { unreachable!() };
        let mut record = Vec::with_capacity(HEAD + blob.len());
        record.extend_from_slice(&key);
        record.extend_from_slice(&super::header(blob));
        record.extend_from_slice(blob);
        let at = At { pack: o.pack, offset: o.len, len: blob.len() as u64, when: now_ns() };
        let written = o.file.write_all(&record).and_then(|()| {
            let mut line = [0u8; LINE];
            line[..NAME].copy_from_slice(&key);
            line[NAME..NAME + 8].copy_from_slice(&at.offset.to_le_bytes());
            line[NAME + 8..NAME + 16].copy_from_slice(&at.len.to_le_bytes());
            line[NAME + 16..].copy_from_slice(&at.when.to_le_bytes());
            o.index.write_all(&line)
        });
        if let Err(e) = written {
            // What was written of it is left out; the pack is not appended
            // to again from here.
            *out = None;
            return Err(e);
        }
        o.len += record.len() as u64;
        take(&mut self.index.lock().unwrap_or_else(|e| e.into_inner()), key, at);
        if o.len >= ROTATE {
            *out = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(tag: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("palmline-packs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Scratch(dir)
    }

    const A: &str = "00112233445566778899aabbccddeeff";
    const B: &str = "ffeeddccbbaa99887766554433221100";

    #[test]
    fn a_blob_appended_is_read_back_by_this_process_and_the_next() {
        let dir = scratch("back");
        let packs = Packs::open(&dir.0);
        assert!(packs.read(A).is_none());
        let mut out = None;
        packs.append(&mut out, A, b"first blob").unwrap();
        packs.append(&mut out, B, b"second").unwrap();
        let entry = packs.read(A).unwrap().unwrap();
        assert_eq!(&entry[..HEADER], &super::super::header(b"first blob"));
        assert_eq!(&entry[HEADER..], b"first blob");
        drop(out);
        let again = Packs::open(&dir.0);
        assert!(again.contains(A) && again.contains(B));
        assert_eq!(&again.read(B).unwrap().unwrap()[HEADER..], b"second");
    }

    #[test]
    fn the_later_record_of_a_name_wins_and_a_second_writer_has_its_own_pack() {
        let dir = scratch("later");
        let packs = Packs::open(&dir.0);
        let (mut one, mut two) = (None, None);
        packs.append(&mut one, A, b"old").unwrap();
        packs.append(&mut two, A, b"new").unwrap();
        assert_ne!(one.as_ref().unwrap().pack, two.as_ref().unwrap().pack);
        assert_eq!(&packs.read(A).unwrap().unwrap()[HEADER..], b"new");
        drop((one, two));
        assert_eq!(&Packs::open(&dir.0).read(A).unwrap().unwrap()[HEADER..], b"new");
    }

    #[test]
    fn a_torn_index_line_and_a_record_past_the_pack_are_left_out() {
        let dir = scratch("torn");
        let packs = Packs::open(&dir.0);
        let mut out = None;
        packs.append(&mut out, A, b"whole").unwrap();
        packs.append(&mut out, B, b"cut short").unwrap();
        drop(out);
        let pack = dir.0.join(FOLDER).join("00000.pack");
        let index = dir.0.join(FOLDER).join("00000.idx");
        // The second record cut, and half a line more in the index.
        let len = std::fs::metadata(&pack).unwrap().len();
        OpenOptions::new().write(true).open(&pack).unwrap().set_len(len - 3).unwrap();
        OpenOptions::new().append(true).open(&index).unwrap().write_all(&[7u8; LINE / 2]).unwrap();
        let again = Packs::open(&dir.0);
        assert!(again.contains(A));
        assert!(!again.contains(B));
        // Made again, it goes to another pack (this one's index names bytes
        // past its end) and is read back.
        let mut out = None;
        again.append(&mut out, B, b"made again").unwrap();
        assert_eq!(out.as_ref().unwrap().pack, 1);
        drop(out);
        let last = Packs::open(&dir.0);
        assert_eq!(&last.read(A).unwrap().unwrap()[HEADER..], b"whole");
        assert_eq!(&last.read(B).unwrap().unwrap()[HEADER..], b"made again");
    }

    #[test]
    fn a_torn_index_line_is_cut_before_the_pack_is_appended_to() {
        let dir = scratch("cut");
        let packs = Packs::open(&dir.0);
        let mut out = None;
        packs.append(&mut out, A, b"whole").unwrap();
        drop(out);
        let index = dir.0.join(FOLDER).join("00000.idx");
        OpenOptions::new().append(true).open(&index).unwrap().write_all(&[7u8; LINE / 2]).unwrap();
        let mut out = None;
        packs.append(&mut out, B, b"next").unwrap();
        assert_eq!(out.as_ref().unwrap().pack, 0);
        drop(out);
        assert_eq!(std::fs::metadata(&index).unwrap().len(), 2 * LINE as u64);
        let again = Packs::open(&dir.0);
        assert_eq!(&again.read(B).unwrap().unwrap()[HEADER..], b"next");
    }

    #[test]
    fn names_are_32_hex_digits() {
        assert_eq!(bytes_of(A).unwrap()[..3], [0x00, 0x11, 0x22]);
        assert!(bytes_of("00112233").is_none());
        assert!(bytes_of("zz112233445566778899aabbccddeeff").is_none());
    }
}
