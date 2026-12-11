//! The GPS route as the game draws it on its map and minimap, read from its
//! memory: the points from the road near the player to the map waypoint.
//! Nothing of the game is called; the reads are the caller's
//! (`read(address, buf)`, reads that cannot fault).
//!
//! The game keeps its GPS routes in one block whose address lies in a
//! global (`title_code::GPS_ROUTE_GLOBAL`); the first route is the one to
//! the waypoint. It holds no points while the game shows no route (no
//! waypoint, or the player on foot or indoors), and it is worked out again
//! as the player moves, so a read is a picture of one moment. The game
//! writes it on its own threads: a read taken while it is rewritten may mix
//! two routes, which [`read`] cannot see; the next read is whole again.
//! Our own reading of the game (`title_code::GPS_ROUTE_SETUP`,
//! `GPS_ROUTE_BUILD`); use it only where those entries passed their check.

use crate::title_code as t;

/// A point of the route: x, y, z in the world's metres, and the fourth
/// value the game keeps with it (about 3.9 on a town's road).
pub type Point = [f32; 4];

/// How far apart two points of one route may lie at most, in metres; a
/// route with a step longer than this is no route (a read mixed with other
/// bytes).
pub const STEP_MOST: f32 = 500.0;

/// The points of route `which` (0: the route to the waypoint) of the image
/// at `base` into `out` (cleared first). `read(address, buf)` fills `buf`
/// from `address`, false where it cannot. False where the block or the
/// route cannot be read, its count is past what the game keeps, or a point
/// is no place; `out` is then empty. An empty route is no failure.
pub fn read(base: usize, which: usize, mut read: impl FnMut(usize, &mut [u8]) -> bool, out: &mut Vec<Point>) -> bool {
    out.clear();
    if which >= t::GPS_ROUTE_INSTANCES {
        return false;
    }
    let mut word = [0u8; 8];
    let Some(global) = base.checked_add(t::GPS_ROUTE_GLOBAL) else { return false };
    if !read(global, &mut word) {
        return false;
    }
    let block = u64::from_le_bytes(word) as usize;
    if block == 0 {
        return false;
    }
    let route = block + which * t::GPS_ROUTE_SIZE;
    let mut count = [0u8; 4];
    if !read(route + t::GPS_ROUTE_COUNT, &mut count) {
        return false;
    }
    let count = u32::from_le_bytes(count) as usize;
    if count == 0 {
        return true;
    }
    if count > t::GPS_ROUTE_MOST {
        return false;
    }
    let mut bytes = vec![0u8; count * t::GPS_ROUTE_POINT];
    if !read(route + t::GPS_ROUTE_POINTS, &mut bytes) {
        return false;
    }
    let f = |i: usize| f32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    for p in 0..count {
        let at = p * t::GPS_ROUTE_POINT;
        let point = [f(at), f(at + 4), f(at + 8), f(at + 12)];
        let place = point[..3].iter().all(|v| v.is_finite() && v.abs() < 100_000.0);
        let step = out.last().map_or(0.0, |q: &Point| ((point[0] - q[0]).powi(2) + (point[1] - q[1]).powi(2)).sqrt());
        if !place || step > STEP_MOST {
            out.clear();
            return false;
        }
        out.push(point);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const BASE: usize = 0x1_4000_0000;
    const BLOCK: usize = 0x2_0000_0000;

    /// Memory of bytes by address; reads past what is there fail.
    struct Memory(HashMap<usize, u8>);

    impl Memory {
        fn new() -> Memory {
            Memory(HashMap::new())
        }

        fn put(&mut self, at: usize, bytes: &[u8]) {
            for (i, b) in bytes.iter().enumerate() {
                self.0.insert(at + i, *b);
            }
        }

        fn reader(&self) -> impl FnMut(usize, &mut [u8]) -> bool + '_ {
            move |at, buf| {
                for (i, b) in buf.iter_mut().enumerate() {
                    match self.0.get(&(at + i)) {
                        Some(v) => *b = *v,
                        None => return false,
                    }
                }
                true
            }
        }
    }

    fn with_route(which: usize, points: &[Point]) -> Memory {
        let mut m = Memory::new();
        m.put(BASE + t::GPS_ROUTE_GLOBAL, &(BLOCK as u64).to_le_bytes());
        let route = BLOCK + which * t::GPS_ROUTE_SIZE;
        m.put(route + t::GPS_ROUTE_COUNT, &(points.len() as u32).to_le_bytes());
        let bytes: Vec<u8> = points.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        m.put(route + t::GPS_ROUTE_POINTS, &bytes);
        m
    }

    #[test]
    fn the_points_are_read_in_order() {
        let points = [[-2254.33, -5579.87, 3.15, 3.9], [-2261.32, -5575.31, 2.83, 3.9], [-2274.42, -5566.94, 2.29, 3.9]];
        let m = with_route(0, &points);
        let mut out = Vec::new();
        assert!(read(BASE, 0, m.reader(), &mut out));
        assert_eq!(out, points);
        let m = with_route(2, &points);
        assert!(read(BASE, 2, m.reader(), &mut out));
        assert_eq!(out, points);
    }

    #[test]
    fn no_route_is_read_as_none_and_no_failure() {
        let m = with_route(0, &[]);
        let mut out = vec![[1.0; 4]];
        assert!(read(BASE, 0, m.reader(), &mut out));
        assert!(out.is_empty());
    }

    #[test]
    fn what_is_no_route_is_refused() {
        let mut out = Vec::new();
        // No block yet, the global unreadable, a route past the four.
        let mut m = Memory::new();
        m.put(BASE + t::GPS_ROUTE_GLOBAL, &0u64.to_le_bytes());
        assert!(!read(BASE, 0, m.reader(), &mut out));
        assert!(!read(BASE, 0, Memory::new().reader(), &mut out));
        assert!(!read(BASE, t::GPS_ROUTE_INSTANCES, with_route(0, &[]).reader(), &mut out));
        // A count past the most, and the points not there.
        let mut m = with_route(0, &[]);
        m.put(BLOCK + t::GPS_ROUTE_COUNT, &((t::GPS_ROUTE_MOST + 1) as u32).to_le_bytes());
        assert!(!read(BASE, 0, m.reader(), &mut out));
        let mut m = with_route(0, &[]);
        m.put(BLOCK + t::GPS_ROUTE_COUNT, &3u32.to_le_bytes());
        assert!(!read(BASE, 0, m.reader(), &mut out));
        // A point that is no place, and a step too long.
        let m = with_route(0, &[[0.0, 0.0, 0.0, 3.9], [f32::NAN, 0.0, 0.0, 3.9]]);
        assert!(!read(BASE, 0, m.reader(), &mut out) && out.is_empty());
        let m = with_route(0, &[[0.0, 0.0, 0.0, 3.9], [STEP_MOST + 1.0, 0.0, 0.0, 3.9]]);
        assert!(!read(BASE, 0, m.reader(), &mut out) && out.is_empty());
    }
}
