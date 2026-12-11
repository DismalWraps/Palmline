//! The map waypoint as the game keeps it, read from its memory: whether one
//! is set and where. Nothing of the game is called; the reads are the
//! caller's (`read(address, n)`, reads that cannot fault).
//!
//! The game keeps one waypoint object; its address lies in a global
//! (`title_code::WAYPOINT_GLOBAL`). A waypoint is set while the object
//! holds a blip (or a byte the game keeps beside it says so), and its
//! place is x and y (no height: the map gives none). Ported from Nesyth's
//! ReVictory-RT (GPL-3.0, Nesyth/ReVictory-RT at 75cc47a,
//! `crates/victory-hle/src/title_cheats.rs`, `teleport_to_waypoint`), which
//! calls the game's getter and its "is set"; here both are read as their
//! bytes say (`title_code::WAYPOINT_GET`, `WAYPOINT_ACTIVE`), so nothing
//! runs on the game's side. Use it only where those entries passed their
//! check.

use crate::title_code as t;

/// The waypoint object as read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Waypoint {
    /// The object's address.
    pub object: usize,
    /// The blip it shows as (0: none).
    pub blip: usize,
    /// Whether a waypoint is set, as the game's own check says.
    pub set: bool,
    pub x: f32,
    pub y: f32,
}

impl Waypoint {
    /// Its place, where a waypoint is set and the place is a place.
    pub fn place(&self) -> Option<[f32; 2]> {
        (self.set && self.x.is_finite() && self.y.is_finite()).then_some([self.x, self.y])
    }
}

/// The waypoint of the image at `base`; `read(address, n)` gives `n` (at
/// most 8) bytes there as a little-endian number, `None` where they cannot
/// be read. `None` while the game has no waypoint object (before its
/// start) or it cannot be read.
pub fn read(base: usize, read: impl Fn(usize, usize) -> Option<u64>) -> Option<Waypoint> {
    let object = read(base.checked_add(t::WAYPOINT_GLOBAL)?, 8).filter(|&p| p != 0)? as usize;
    let blip = read(object + t::WAYPOINT_BLIP, 8)? as usize;
    let kept = read(object + t::WAYPOINT_KEPT, 1)? & 0xFF;
    let x = f32::from_bits(read(object + t::WAYPOINT_X, 4)? as u32);
    let y = f32::from_bits(read(object + t::WAYPOINT_Y, 4)? as u32);
    Some(Waypoint { object, blip, set: blip != 0 || kept != 0, x, y })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Memory of bytes by address.
    fn memory(writes: &[(usize, &[u8])]) -> HashMap<usize, u8> {
        let mut m = HashMap::new();
        for (at, bytes) in writes {
            for (i, b) in bytes.iter().enumerate() {
                m.insert(at + i, *b);
            }
        }
        m
    }

    fn reader(m: &HashMap<usize, u8>) -> impl Fn(usize, usize) -> Option<u64> + '_ {
        move |at, n| {
            let mut v = [0u8; 8];
            for (i, b) in v.iter_mut().enumerate().take(n) {
                *b = *m.get(&(at + i))?;
            }
            Some(u64::from_le_bytes(v))
        }
    }

    const BASE: usize = 0x1_4000_0000;
    const OBJECT: usize = 0x2_0000_0000;

    fn object(blip: u64, kept: u8, x: f32, y: f32) -> HashMap<usize, u8> {
        let mut obj = [0u8; 0x40];
        obj[t::WAYPOINT_BLIP..t::WAYPOINT_BLIP + 8].copy_from_slice(&blip.to_le_bytes());
        obj[t::WAYPOINT_X..t::WAYPOINT_X + 4].copy_from_slice(&x.to_le_bytes());
        obj[t::WAYPOINT_Y..t::WAYPOINT_Y + 4].copy_from_slice(&y.to_le_bytes());
        obj[t::WAYPOINT_KEPT] = kept;
        memory(&[(BASE + t::WAYPOINT_GLOBAL, &(OBJECT as u64).to_le_bytes()), (OBJECT, &obj)])
    }

    #[test]
    fn a_waypoint_is_set_by_its_blip_or_the_byte_beside_it() {
        let m = object(0xDEAD_0000, 0, 1234.5, -987.25);
        let w = read(BASE, reader(&m)).unwrap();
        assert_eq!(w, Waypoint { object: OBJECT, blip: 0xDEAD_0000, set: true, x: 1234.5, y: -987.25 });
        assert_eq!(w.place(), Some([1234.5, -987.25]));
        let m = object(0, 1, 10.0, 20.0);
        assert_eq!(read(BASE, reader(&m)).unwrap().place(), Some([10.0, 20.0]));
        // Neither: the old place stays in the object but is no waypoint.
        let m = object(0, 0, 10.0, 20.0);
        let w = read(BASE, reader(&m)).unwrap();
        assert!(!w.set && w.place().is_none());
        let m = object(1, 0, f32::NAN, 20.0);
        assert!(read(BASE, reader(&m)).unwrap().place().is_none());
    }

    #[test]
    fn nothing_is_read_without_the_object() {
        let m = memory(&[(BASE + t::WAYPOINT_GLOBAL, &0u64.to_le_bytes())]);
        assert!(read(BASE, reader(&m)).is_none(), "null before the game's start");
        assert!(read(BASE, reader(&HashMap::new())).is_none(), "the global unreadable");
        let m = memory(&[(BASE + t::WAYPOINT_GLOBAL, &(OBJECT as u64).to_le_bytes())]);
        assert!(read(BASE, reader(&m)).is_none(), "the object unreadable");
    }
}
