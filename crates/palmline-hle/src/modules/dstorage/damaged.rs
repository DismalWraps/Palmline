//! A game file whose requests fail on its data, named once.
//!
//! A tester's PC failed hundreds of requests in one file (357 and 841 in two
//! runs, `hr=0x8007000d`: zlib "compressed source rejected as invalid",
//! BCPack "truncated stream"), all from 1.19 GB of the file to its end, and
//! no other PC failed any: a damaged or partly written file. Each request
//! said its own line, the file's name only among their fields. Now the
//! failures on a file's data ([`on_its_data`]) are counted by file, and at
//! the 1st, 10th, 100th and 1000th one a warning names the file (its name
//! only, never its folder), the range of offsets failed so far and what to
//! do. The requests' own lines are said for the first [`REQUEST_LINES`],
//! then one in [`REQUEST_EVERY`].

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{END_OF_FILE, HRESULT, INVALID_DATA};

/// The failed requests' own lines said in full, in all.
const REQUEST_LINES: u64 = 20;

/// After [`REQUEST_LINES`], one request's line in this many.
const REQUEST_EVERY: u64 = 100;

/// Whether a failure with `hr` is one of the file's data: its compressed
/// source rejected, or a range past its end.
pub(super) fn on_its_data(hr: HRESULT) -> bool {
    hr == INVALID_DATA || hr == END_OF_FILE
}

/// One file's failed requests: how many, and the range of offsets they read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Tally {
    pub failed: u64,
    pub first: u64,
    pub end: u64,
}

impl Tally {
    /// Counts a failed request reading `len` bytes at `offset`; whether the
    /// count is now one the file is named at.
    pub(super) fn add(&mut self, offset: u64, len: u64) -> bool {
        let end = offset.saturating_add(len);
        if self.failed == 0 {
            (self.first, self.end) = (offset, end);
        } else {
            self.first = self.first.min(offset);
            self.end = self.end.max(end);
        }
        self.failed += 1;
        matches!(self.failed, 1 | 10 | 100 | 1000)
    }
}

/// The warning for `name` (the file's name alone) at its tally.
pub(super) fn line(name: &str, tally: &Tally) -> String {
    format!(
        "dstorage: {name:?}: {} failed request{} on its data, offsets {} to {} ({:.2} to {:.2} GB); the game's files may \
         be damaged; let the launcher check them",
        tally.failed,
        if tally.failed == 1 { "" } else { "s" },
        tally.first,
        tally.end,
        tally.first as f64 / 1e9,
        tally.end as f64 / 1e9,
    )
}

/// Failed requests by file (the title's path).
static BY_FILE: Mutex<Option<HashMap<Box<str>, Tally>>> = Mutex::new(None);

/// Counts a request on the file at `path` (the title's), named `name`, that
/// failed on its data, at `offset` for `len` bytes; says the warning at the
/// counts it is said at.
pub(super) fn note(path: &str, name: &str, offset: u64, len: u64) {
    let tally = {
        let mut files = BY_FILE.lock().unwrap_or_else(|e| e.into_inner());
        let files = files.get_or_insert_with(HashMap::new);
        if !files.contains_key(path) {
            files.insert(path.into(), Tally::default());
        }
        let Some(tally) = files.get_mut(path) else { return };
        if !tally.add(offset, len) {
            return;
        }
        *tally
    };
    tracing::warn!("{}", line(name, &tally));
}

/// Whether the `n`th failed request (from 1) says its own line.
pub(super) fn request_said(n: u64) -> bool {
    n <= REQUEST_LINES || n.is_multiple_of(REQUEST_EVERY)
}

/// Counts a failed request; its number since the start (from 1).
pub(super) fn count_request() -> u64 {
    static FAILED: AtomicU64 = AtomicU64::new(0);
    FAILED.fetch_add(1, Ordering::Relaxed) + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_named_at_the_1st_10th_100th_and_1000th_failure() {
        let mut tally = Tally::default();
        let named: Vec<u64> = (1..=2000u64).filter(|i| tally.add(1_190_000_000 + i * 65_536, 65_536)).collect();
        assert_eq!(named, [1, 10, 100, 1000]);
        assert_eq!(tally.failed, 2000);
    }

    #[test]
    fn the_range_covers_every_failed_offset() {
        let mut tally = Tally::default();
        tally.add(2_000_000_000, 1000);
        tally.add(1_190_000_000, 500);
        tally.add(2_741_338_648, 1000);
        assert_eq!((tally.first, tally.end), (1_190_000_000, 2_741_339_648));
        tally.add(u64::MAX - 1, 10);
        assert_eq!(tally.end, u64::MAX);
    }

    #[test]
    fn the_line_names_the_file_its_range_and_what_to_do() {
        let tally = Tally { failed: 10, first: 1_190_000_000, end: 2_741_339_648 };
        let line = line("ttdb_terrain_4_7.ttpf", &tally);
        assert!(line.contains("\"ttdb_terrain_4_7.ttpf\": 10 failed requests"), "{line}");
        assert!(line.contains("offsets 1190000000 to 2741339648 (1.19 to 2.74 GB)"), "{line}");
        assert!(line.contains("the game's files may be damaged; let the launcher check them"), "{line}");
        assert!(super::line("a.rpf", &Tally { failed: 1, first: 0, end: 4 }).contains(": 1 failed request on its data"));
    }

    #[test]
    fn only_failures_of_the_data_are_counted() {
        assert!(on_its_data(INVALID_DATA));
        assert!(on_its_data(END_OF_FILE));
        assert!(!on_its_data(super::super::E_OUTOFMEMORY));
        assert!(!on_its_data(super::super::E_INVALIDARG));
    }

    #[test]
    fn request_lines_are_the_first_twenty_then_one_in_a_hundred() {
        let said: Vec<u64> = (1..=1000).filter(|&n| request_said(n)).collect();
        assert_eq!(said.len(), 30);
        assert_eq!(&said[..21], &(1..=20).chain([100]).collect::<Vec<_>>()[..]);
        assert!(said.ends_with(&[900, 1000]));
    }
}
