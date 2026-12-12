//! Every script command build 1.0.2.1 registers, named or not: where its
//! handler lies, the argument slots it reads, and whether it is a stub.
//!
//! The table (`native_catalog.tsv`) is sixm's survey of the executable
//! (traidy2222/sixm, `crates/larp-mod-api/natives/catalog.tsv`,
//! GPL-3.0-or-later; credited in NOTICE.md). Its names live in the SDK
//! (`palmline_sdk::natives`); here are only places.
//!
//! A place from this table is never used as it stands: [`checked_handler`]
//! gives it only after the mapped image proved it, the way
//! [`crate::commands`] proves a handler: the handler stores its own hash
//! with a `movabs rcx, <hash>` a few bytes after its start. A stub that does
//! not carry its hash, or another build, gets no place.
//!
//! Argument letters: `i` 32-bit, `f` float, `b` byte, `q` 64-bit, `v` 16
//! bytes (a vector or an entity id), `?` not read.

use std::sync::OnceLock;

use crate::commands::Mismatch;

const TABLE: &str = include_str!("native_catalog.tsv");

/// How far after the handler's start its `movabs rcx, <hash>` may lie
/// (`crate::commands` allows the same).
const ID_REACH: usize = 0x100;

/// One registered command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Native {
    pub hash: u64,
    /// The handler's offset in the image, as the survey read it.
    pub rva: usize,
    /// The argument slots the handler reads.
    pub args: &'static str,
    /// The result slots it writes.
    pub result: &'static str,
    /// The handler does nothing but answer (a constant or nothing).
    pub stub: bool,
}

fn parse(text: &'static str) -> Vec<Native> {
    let mut out: Vec<Native> = text
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let mut f = l.split('\t');
            let hash = u64::from_str_radix(f.next()?, 16).ok()?;
            let rva = usize::from_str_radix(f.next()?.trim_start_matches("0x"), 16).ok()?;
            let args = f.next()?;
            let result = f.next()?;
            let stub = f.next()? == "stub";
            Some(Native { hash, rva, args, result, stub })
        })
        .collect();
    out.sort_by_key(|n| n.hash);
    out.dedup_by_key(|n| n.hash);
    out
}

/// The whole table, by hash.
pub fn catalog() -> &'static [Native] {
    static CATALOG: OnceLock<Vec<Native>> = OnceLock::new();
    CATALOG.get_or_init(|| parse(TABLE))
}

/// The table's entry for `hash`, unchecked: for listings, never for calls.
pub fn find(hash: u64) -> Option<&'static Native> {
    let all = catalog();
    all.binary_search_by_key(&hash, |n| n.hash).ok().map(|i| &all[i])
}

/// The handler of `hash`, only once the image proved it: the handler at the
/// table's place carries `movabs rcx, <hash>` within its first bytes.
/// `read(rva, len)` gives the image's bytes, or `None` outside it.
pub fn checked_handler<'a>(hash: u64, read: &impl Fn(usize, usize) -> Option<&'a [u8]>) -> Result<usize, Mismatch> {
    let n = find(hash).ok_or(Mismatch::BadEntry { name: "native catalog" })?;
    check(n, read)
}

fn check<'a>(n: &Native, read: &impl Fn(usize, usize) -> Option<&'a [u8]>) -> Result<usize, Mismatch> {
    let name = "native catalog";
    let mut want = [0u8; 10];
    want[0] = 0x48;
    want[1] = 0xB9;
    want[2..].copy_from_slice(&n.hash.to_le_bytes());
    let code = read(n.rva, ID_REACH + want.len()).ok_or(Mismatch::OutOfImage { name, rva: n.rva })?;
    if code.windows(want.len()).any(|w| w == want) {
        Ok(n.rva)
    } else {
        Err(Mismatch::Hash { name, rva: n.rva, found: code[..16].to_vec() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_parses_whole_and_sorted() {
        let all = catalog();
        let rows = TABLE.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')).count();
        assert_eq!(all.len(), rows, "a row did not parse, or a hash is twice");
        assert!(all.windows(2).all(|w| w[0].hash < w[1].hash));
        assert!(all.iter().all(|n| n.rva > 0x1000));
        assert!(all.iter().any(|n| n.stub));
    }

    #[test]
    fn the_survey_agrees_with_every_proven_command() {
        // The hand-proven commands of the same build: the survey must put each
        // handler where `crate::commands` proved it.
        let table = crate::commands::commands(crate::KNOWN_BUILDS[0].blake3).unwrap();
        let mut met = 0;
        for c in table.list {
            if let Some(n) = find(c.hash) {
                assert_eq!(n.rva, c.handler, "{}", c.name);
                met += 1;
            }
        }
        assert!(met * 2 > table.list.len(), "the survey knows {met} of {} proven commands", table.list.len());
    }

    #[test]
    fn a_place_is_given_only_when_the_image_carries_the_hash() {
        let n = Native { hash: 0x1122_3344_5566_7788, rva: 0x40, args: "i", result: "", stub: false };
        let mut image = vec![0xCCu8; 0x400];
        {
            let r = |rva: usize, len: usize| image.get(rva..rva + len);
            assert!(matches!(check(&n, &r), Err(Mismatch::Hash { .. })), "no movabs");
        }
        image[0x48..0x4A].copy_from_slice(&[0x48, 0xB9]);
        image[0x4A..0x52].copy_from_slice(&n.hash.to_le_bytes());
        let r = |rva: usize, len: usize| image.get(rva..rva + len);
        assert_eq!(check(&n, &r), Ok(0x40), "the movabs a few bytes in");
        let other = Native { hash: 0x99, ..n };
        assert!(matches!(check(&other, &r), Err(Mismatch::Hash { .. })), "another hash");
        let far = Native { rva: 0x3F8, ..n };
        assert!(matches!(check(&far, &r), Err(Mismatch::OutOfImage { .. })), "outside the image");
        assert!(matches!(checked_handler(0x1, &r), Err(Mismatch::BadEntry { .. })), "not in the table");
    }

    /// With `PALMLINE_TEST_GAME_EXE` naming build 1.0.2.1's executable (read
    /// only, never written), mapped through its section headers: nearly every
    /// place of the survey is proven, every hand-proven command among them.
    /// Without it, nothing to check.
    #[test]
    fn the_executable_proves_the_catalog_when_one_is_given() {
        let Some(path) = std::env::var_os("PALMLINE_TEST_GAME_EXE") else { return };
        let file = std::fs::read(path).expect("the executable reads");
        let u16_at = |at: usize| u16::from_le_bytes([file[at], file[at + 1]]) as usize;
        let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let pe = u32_at(0x3C);
        let sections = pe + 24 + u16_at(pe + 20);
        let headers: Vec<(usize, usize, usize)> = (0..u16_at(pe + 6))
            .map(|i| sections + i * 40)
            .map(|s| (u32_at(s + 12), u32_at(s + 16), u32_at(s + 20)))
            .collect();
        let read = |rva: usize, len: usize| -> Option<&[u8]> {
            let &(va, _, raw) = headers.iter().find(|&&(va, size, _)| rva >= va && rva + len <= va + size)?;
            file.get(raw + rva - va..raw + rva - va + len)
        };
        let all = catalog();
        let proven = all.iter().filter(|n| checked_handler(n.hash, &read).is_ok()).count();
        eprintln!("native catalog: {proven} of {} proven by the executable", all.len());
        assert!(proven * 10 >= all.len() * 9, "only {proven} of {} proven", all.len());
        let table = crate::commands::commands(crate::KNOWN_BUILDS[0].blake3).unwrap();
        for c in table.list {
            if find(c.hash).is_some() {
                assert_eq!(checked_handler(c.hash, &read), Ok(c.handler), "{}", c.name);
            }
        }
    }
}
