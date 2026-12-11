//! p17 `gps`: where the game keeps the GPS route, looked for by reading.
//!
//! The route the minimap draws to the map waypoint (the road's points from
//! the player to the waypoint) is somewhere in the game's memory; which
//! structure holds it is not known (no symbol names it, and no checked
//! function reads it). This step reads, and calls nothing but the
//! position's script command, so that one run in the game tells it apart:
//!
//! - It waits up to [`WAYPOINT_WAIT`] for a waypoint (the waypoint read of
//!   `palmline_game::waypoint`), then [`ROUTE_TIME`] for the route.
//! - Dump 1: the waypoint and the player's place; the waypoint object
//!   ([`OBJECT_DUMP`] bytes, as words and as floats); every word in it that
//!   points outside the image's code, followed one level (the same length,
//!   as floats; at most [`POINTERS_FOLLOWED`]); the block of the game's
//!   systems the waypoint lies in (`title_code::SYSTEMS_SIZE` bytes around
//!   it) and the image's `.data`, each searched for copies of the
//!   waypoint's place (where a route's end may be kept: the words around
//!   each, and memory the pointers near it point to, searched too) and
//!   for runs of points (below).
//! - Dump 2, [`SECOND_DUMP_AFTER`] later: the same, with what changed, and
//!   every run said before read again (a route moves when the player
//!   does).
//! - The heap walk: every region of plain writable memory outside the
//!   image ([`HEAP_SLICE`] a tick, [`HEAP_MOST`] at most), its runs with an
//!   end near the player or the waypoint said (at most [`HEAP_LINES`]);
//!   off with `PALMLINE_GPS_PROBE_HEAP=0`. [`HEAP_AGAIN_AFTER`] later those
//!   runs are read again.
//!
//! A run is at least [`RUN_LEAST`] points one after another, `x, y` as
//! `f32` (and, 12 bytes apart or more, a sane height after them), 8 to 32
//! bytes apart, inside the box the player and the waypoint span (plus
//! [`MARGIN`] around it), each [`STEP_LEAST`] to [`STEP_MOST`] metres from
//! the one before. Of runs that overlap the longest is said. A run that
//! begins near the player ([`NEAR_PLAYER`]) and ends near the waypoint
//! ([`NEAR_WAYPOINT`]), or the other way round, is said as "END TO END".
//!
//! The lines of one dump are at most [`DUMP_LINES`].

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use palmline_game::commands as c;
use palmline_game::models::{CHEAT_VEHICLES, model_hash};
use palmline_game::title_code as tc;
use palmline_modhost::command;

use super::{Flow, Memory, Say};
use crate::trainer::Game;

/// How long the step waits for a waypoint, and how often it looks.
const WAYPOINT_WAIT: Duration = Duration::from_secs(60);
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// The wait after the waypoint is set before dump 1 (the game works its
/// route out meanwhile, and the map is closed).
const ROUTE_TIME: Duration = Duration::from_secs(5);

/// [`ROUTE_TIME`], or `PALMLINE_GPS_PROBE_ROUTE_WAIT` seconds (time for the
/// player put elsewhere to stand outside, where the game draws a route).
fn route_time() -> Duration {
    std::env::var("PALMLINE_GPS_PROBE_ROUTE_WAIT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .map_or(ROUTE_TIME, Duration::from_secs)
}
/// How close the player must stand to `PALMLINE_GPS_PROBE_AT` for the put to hold, how often it is tried, and how often at most.
const PUT_NEAR: f32 = 15.0;
const PUT_EVERY: Duration = Duration::from_secs(3);
const PUTS_MOST: u32 = 10;
/// Runs from the player to the waypoint with at least this many points have their owners looked for.
const OWNER_RUN_LEAST: usize = 10;
/// A word pointing this many bytes before a run's start (or at it) counts as its owner's.
const OWNER_BEFORE: usize = 0x400;
/// Bytes before a run's start dumped.
const OWNER_HEAD: usize = 0x80;
const OWNER_LINES: usize = 150;
/// The image offset of the word seen pointing at the route object (2026-12-09), and bytes of the object dumped.
const ROUTE_GLOBAL: usize = 0x745_7D70;
const ROUTE_OBJECT_DUMP: usize = 0x140;
/// Dump 2 after dump 1.
const SECOND_DUMP_AFTER: Duration = Duration::from_secs(10);
/// The heap walk's runs read again after the walk.
const HEAP_AGAIN_AFTER: Duration = Duration::from_secs(5);
/// Bytes of the waypoint object dumped, and of each place a word in it points to.
const OBJECT_DUMP: usize = 0x200;
/// Most words of the object followed.
const POINTERS_FOLLOWED: usize = 8;
/// Metres around the box the player and the waypoint span.
const MARGIN: f32 = 200.0;
/// The least and most distance between two points of a run, in metres.
const STEP_LEAST: f32 = 0.5;
const STEP_MOST: f32 = 200.0;
/// The fewest points that make a run.
const RUN_LEAST: usize = 4;
/// How near an end of a run must be to the player or the waypoint, in metres.
const NEAR_PLAYER: f32 = 100.0;
const NEAR_WAYPOINT: f32 = 150.0;
/// Most lines of one dump.
const DUMP_LINES: usize = 600;
/// A copy of the waypoint's place: both within this many metres.
const COPY_WITHIN: f32 = 0.5;
/// Most copies looked at, words around each followed, and bytes read where each points.
const COPIES_MOST: usize = 16;
const COPY_POINTERS: usize = 16;
const COPY_FOLLOW: usize = 0x1_0000;
/// Of one area's runs with no end near: the longest this many are said.
const OTHERS_SAID: usize = 6;
/// Of one area's runs with an end near: at most this many are said.
const NEAR_SAID: usize = 24;
/// Bytes read at once.
const CHUNK: usize = 4 << 20;
/// Bytes read past a chunk's end, so that a run across it is seen whole.
const OVERLAP: usize = 0x400;
const PAGE: usize = 0x1000;
/// The heap walk: bytes a tick, its time a tick, bytes in all, lines said, runs kept.
const HEAP_SLICE: usize = 32 << 20;
const HEAP_TICK: Duration = Duration::from_millis(12);
const HEAP_MOST: u64 = 8 << 30;
const HEAP_LINES: usize = 20;
const HEAP_TOWARD_LINES: usize = 200;
const HEAP_KEPT: usize = 64;
/// Where user memory ends.
const USER_TOP: usize = 0x7FFF_FFFF_0000;

/// What the step keeps between its ticks.
#[derive(Debug, Default)]
pub(crate) struct State {
    stage: Stage,
    /// Looks for the waypoint so far.
    looks: u32,
    /// The object and what its words pointed to, at dump 1.
    first: Option<Dump>,
    /// The runs said, to be read again.
    said: Vec<Run>,
    /// Addresses of runs said (each once).
    seen: BTreeSet<usize>,
    /// Copies of the waypoint's place whose words were said.
    copies: BTreeSet<usize>,
    /// The box of the last dump.
    area: Option<Area>,
    heap: Heap,
    /// `PALMLINE_GPS_PROBE_AT`, and the tries to put the player there so far.
    at: Option<[f32; 3]>,
    puts: u32,
    /// With `PALMLINE_GPS_PROBE_RIDE=1`: the vehicle model asked for once
    /// the put holds (the game shows a route only to a player in a vehicle).
    ride: Option<u64>,
    owner: Owner,
}

/// The owner walk: the runs whose owners are looked for, where the walk is, what it found.
#[derive(Debug, Default)]
struct Owner {
    targets: Vec<Run>,
    cursor: usize,
    bytes: u64,
    image_done: bool,
    hits: BTreeSet<usize>,
    lines: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Start,
    Waiting,
    First,
    Second,
    Heap,
    HeapAgain,
    /// The waypoint is set; the player is put at `PALMLINE_GPS_PROBE_AT`
    /// again and again until it holds.
    Out,
    /// The vehicle asked for is spawned, the player put in it.
    Ride,
    /// Pointers to the runs from the player to the waypoint looked for:
    /// in the image's data, then on the heap.
    Owners,
}

/// The waypoint object's bytes, and per word followed: its offset, where
/// it pointed, the bytes there; all kept inverted ([`inverted`]), so that
/// the heap walk does not find them as runs.
#[derive(Debug, Default)]
struct Dump {
    object: Vec<u8>,
    followed: Vec<(usize, usize, Option<Vec<u8>>)>,
}

#[derive(Debug, Default)]
struct Heap {
    cursor: usize,
    bytes: u64,
    regions: u32,
    /// Runs with an end near found, and lines said.
    near: usize,
    lines: usize,
    /// Runs with an end near the waypoint (end to end among them), and lines said of them.
    toward: usize,
    toward_lines: usize,
    found: Vec<Run>,
    buf: Vec<u8>,
}

/// The box runs are looked for in, with the two places it is spanned by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Area {
    min: [f32; 2],
    max: [f32; 2],
    player: Option<[f32; 2]>,
    waypoint: [f32; 2],
}

impl Area {
    pub(crate) fn new(player: Option<[f32; 2]>, waypoint: [f32; 2]) -> Area {
        let p = player.unwrap_or(waypoint);
        Area {
            min: [p[0].min(waypoint[0]) - MARGIN, p[1].min(waypoint[1]) - MARGIN],
            max: [p[0].max(waypoint[0]) + MARGIN, p[1].max(waypoint[1]) + MARGIN],
            player,
            waypoint,
        }
    }

    /// Whether `x, y` lies in the box (and is not the map's origin's next neighbour, where small numbers of every kind lie).
    fn holds(&self, x: f32, y: f32) -> bool {
        x >= self.min[0] && x <= self.max[0] && y >= self.min[1] && y <= self.max[1] && (x.abs() >= 1.0 || y.abs() >= 1.0)
    }
}

/// A run of points: where it begins, the bytes from one to the next, how many, its first and last (`z` NaN where there is none).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Run {
    pub(crate) at: usize,
    pub(crate) stride: usize,
    pub(crate) count: usize,
    pub(crate) first: [f32; 3],
    pub(crate) last: [f32; 3],
}

impl Run {
    fn end(&self) -> usize {
        self.at + self.stride * self.count
    }
}

/// How a run lies to the player and the waypoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    EndToEnd,
    NearPlayer,
    NearWaypoint,
    Other,
}

impl Kind {
    fn said(self) -> &'static str {
        match self {
            Kind::EndToEnd => " END TO END",
            Kind::NearPlayer => " (an end near the player)",
            Kind::NearWaypoint => " (an end near the waypoint)",
            Kind::Other => "",
        }
    }
}

fn distance(a: [f32; 3], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// How `run` lies to the area's player and waypoint.
pub(crate) fn kind(run: &Run, area: &Area) -> Kind {
    let near_player = |p: [f32; 3]| area.player.is_some_and(|q| distance(p, q) <= NEAR_PLAYER);
    let near_waypoint = |p: [f32; 3]| distance(p, area.waypoint) <= NEAR_WAYPOINT;
    if (near_player(run.first) && near_waypoint(run.last)) || (near_player(run.last) && near_waypoint(run.first)) {
        Kind::EndToEnd
    } else if near_player(run.first) || near_player(run.last) {
        Kind::NearPlayer
    } else if near_waypoint(run.first) || near_waypoint(run.last) {
        Kind::NearWaypoint
    } else {
        Kind::Other
    }
}

/// The runs of points in `bytes` (which lie at `at`), the longest of those that overlap.
pub(crate) fn runs(bytes: &[u8], at: usize, area: &Area) -> Vec<Run> {
    let n = bytes.len() / 4;
    let f = |i: usize| f32::from_le_bytes([bytes[4 * i], bytes[4 * i + 1], bytes[4 * i + 2], bytes[4 * i + 3]]);
    let inside = |i: usize| i + 1 < n && area.holds(f(i), f(i + 1));
    let height = |i: usize| i + 2 < n && f(i + 2).is_finite() && f(i + 2).abs() < 10_000.0;
    let point = |i: usize, k: usize| [f(i), f(i + 1), if k >= 3 { f(i + 2) } else { f32::NAN }];
    let candidates: Vec<usize> = (0..n.saturating_sub(1)).filter(|&i| inside(i)).collect();
    let mut found = Vec::new();
    for k in [2usize, 3, 4, 5, 6, 8] {
        let fits = |i: usize| inside(i) && (k < 3 || height(i));
        let link = |a: usize, b: usize| fits(b) && (STEP_LEAST..=STEP_MOST).contains(&((f(b) - f(a)).powi(2) + (f(b + 1) - f(a + 1)).powi(2)).sqrt());
        for &i in &candidates {
            if !fits(i) || (i >= k && fits(i - k) && link(i - k, i)) {
                continue;
            }
            let (mut j, mut count) = (i, 1);
            while link(j, j + k) {
                j += k;
                count += 1;
            }
            if count >= RUN_LEAST {
                found.push(Run { at: at + 4 * i, stride: 4 * k, count, first: point(i, k), last: point(j, k) });
            }
        }
    }
    longest_of_overlapping(found)
}

/// Of runs whose bytes overlap, the one with the most points (the shorter stride where two have as many).
fn longest_of_overlapping(mut found: Vec<Run>) -> Vec<Run> {
    found.sort_by_key(|r| (r.at, r.stride));
    let mut out: Vec<Run> = Vec::new();
    let mut group_end = 0;
    for r in found {
        match out.last_mut() {
            Some(best) if r.at < group_end => {
                group_end = group_end.max(r.end());
                if r.count > best.count || (r.count == best.count && r.stride < best.stride) {
                    *best = r;
                }
            }
            _ => {
                group_end = r.end();
                out.push(r);
            }
        }
    }
    out
}

/// Where in `bytes` (at `at`) the waypoint's place lies as two `f32`.
pub(crate) fn copies(bytes: &[u8], at: usize, place: [f32; 2]) -> Vec<usize> {
    let n = bytes.len() / 4;
    let f = |i: usize| f32::from_le_bytes([bytes[4 * i], bytes[4 * i + 1], bytes[4 * i + 2], bytes[4 * i + 3]]);
    (0..n.saturating_sub(1)).filter(|&i| (f(i) - place[0]).abs() <= COPY_WITHIN && (f(i + 1) - place[1]).abs() <= COPY_WITHIN).map(|i| at + 4 * i).collect()
}

/// `bytes` with every bit turned (the same again turns them back).
fn inverted(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().map(|b| !b).collect()
}

fn word(bytes: &[u8], at: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(b)
}

/// Whether a word looks like an address of user memory.
fn pointer_like(v: u64) -> bool {
    v.is_multiple_of(8) && (0x1_0000..USER_TOP as u64).contains(&v)
}

/// A float as the dumps write it: two decimals, `~` for what is no sane number.
fn float_text(v: f32) -> String {
    if v.is_finite() && v.abs() < 1.0e7 && (v == 0.0 || v.abs() > 1.0e-6) { format!("{v:.2}") } else { "~".to_owned() }
}

fn point_text(p: [f32; 3]) -> String {
    if p[2].is_nan() {
        format!("({:.2}, {:.2})", p[0], p[1])
    } else {
        format!("({:.2}, {:.2}, {:.2})", p[0], p[1], p[2])
    }
}

/// `bytes` as words, four to a line.
pub(crate) fn word_lines(label: &str, bytes: &[u8]) -> Vec<String> {
    bytes
        .chunks(32)
        .enumerate()
        .map(|(i, c)| {
            let words: Vec<String> = c.chunks_exact(8).map(|w| format!("{:016x}", word(w, 0))).collect();
            format!("{label} +{:#05x}: {}", i * 32, words.join(" "))
        })
        .collect()
}

/// `bytes` as floats, eight to a line.
pub(crate) fn float_lines(label: &str, bytes: &[u8]) -> Vec<String> {
    bytes
        .chunks(32)
        .enumerate()
        .map(|(i, c)| {
            let floats: Vec<String> = c.chunks_exact(4).map(|w| float_text(f32::from_le_bytes([w[0], w[1], w[2], w[3]]))).collect();
            format!("{label} +{:#05x}: {}", i * 32, floats.join(" "))
        })
        .collect()
}

/// One run said.
fn run_text(label: &str, base: usize, r: &Run, area: &Area) -> String {
    let from_player = area.player.map_or(String::new(), |p| format!(" [{:.0} m from the player]", distance(r.first, p)));
    format!(
        "{label} run at {:#x} (+{:#x}) {} bytes apart, {} points: first {}{from_player}, last {} [{:.0} m from the waypoint]{}",
        r.at,
        r.at.wrapping_sub(base),
        r.stride,
        r.count,
        point_text(r.first),
        point_text(r.last),
        distance(r.last, area.waypoint),
        kind(r, area).said()
    )
}

/// `len` bytes at `at`, `None` where they cannot be read.
fn read(game: &mut dyn Game, at: usize, len: usize) -> Option<Vec<u8>> {
    let mut b = vec![0u8; len];
    game.peek(at, &mut b).then_some(b)
}

/// The readable stretches of `at..at + len`, chunk by chunk (page by page
/// where a chunk cannot be read whole), each with up to [`OVERLAP`] bytes
/// more: `each(address, bytes)`. The bytes read so far.
fn each_stretch(game: &mut dyn Game, at: usize, len: usize, buf: &mut Vec<u8>, each: &mut dyn FnMut(usize, &[u8])) -> usize {
    let mut read_bytes = 0;
    let mut off = 0;
    while off < len {
        let take = CHUNK.min(len - off);
        let with = (take + OVERLAP).min(len - off);
        buf.resize(with, 0);
        let got = if game.peek(at + off, &mut buf[..with]) {
            with
        } else if with > take && game.peek(at + off, &mut buf[..take]) {
            take
        } else {
            0
        };
        if got > 0 {
            each(at + off, &buf[..got]);
            read_bytes += take;
        } else {
            // Page by page, the readable ones joined (a last look past the end closes the last stretch).
            let mut start: Option<usize> = None;
            let mut page = 0;
            loop {
                let readable = page < take && {
                    let n = PAGE.min(take - page);
                    game.peek(at + off + page, &mut buf[page..page + n])
                };
                if readable {
                    start.get_or_insert(page);
                } else if let Some(s) = start.take() {
                    let end = page.min(take);
                    each(at + off + s, &buf[s..end]);
                    read_bytes += end - s;
                }
                if page >= take {
                    break;
                }
                page += PAGE;
            }
        }
        off += take;
    }
    buf.fill(0);
    read_bytes
}

/// The runs and the copies of the waypoint's place in `at..at + len`; the bytes that could be read.
fn search(game: &mut dyn Game, at: usize, len: usize, area: &Area, found: &mut Vec<Run>, copied: &mut Vec<usize>) -> usize {
    let mut buf = Vec::new();
    let mut seen_runs = BTreeSet::new();
    each_stretch(game, at, len, &mut buf, &mut |a, bytes| {
        for r in runs(bytes, a, area) {
            if seen_runs.insert(r.at) {
                found.push(r);
            }
        }
        for c in copies(bytes, a, area.waypoint) {
            if !copied.contains(&c) {
                copied.push(c);
            }
        }
    })
}

/// The runs of one area worth saying: every one with an end near (at most
/// [`NEAR_SAID`]), and the longest `others` others; each once in the step.
fn worth_saying(found: &[Run], area: &Area, others_said: usize, seen: &mut BTreeSet<usize>) -> Vec<Run> {
    let mut near: Vec<Run> = found.iter().filter(|r| kind(r, area) != Kind::Other).copied().collect();
    near.sort_by_key(|r| (kind(r, area), std::cmp::Reverse(r.count)));
    near.truncate(NEAR_SAID);
    let mut others: Vec<Run> = found.iter().filter(|r| kind(r, area) == Kind::Other).copied().collect();
    others.sort_by_key(|r| std::cmp::Reverse(r.count));
    others.truncate(others_said);
    near.into_iter().chain(others).filter(|r| seen.insert(r.at)).collect()
}

/// p17, one tick.
pub(super) fn step(ped: [u64; 2], m: &mut Memory, s: &mut Say) -> Flow {
    let g = m.gps.get_or_insert_with(Default::default);
    match g.stage {
        Stage::Start => {
            if let Some(name) = tc::WAYPOINT.iter().find(|&&n| !s.game.code_checked(n)) {
                s.line(format!("{name} did not pass its check: the waypoint cannot be read; the step ends"));
                return Flow::Done;
            }
            let at = std::env::var("PALMLINE_GPS_PROBE_AT").ok().and_then(|v| {
                let n: Vec<f32> = v.split(',').filter_map(|p| p.trim().parse().ok()).collect();
                (n.len() == 3 && n.iter().all(|f| f.is_finite())).then(|| [n[0], n[1], n[2]])
            });
            if let Some(at) = at {
                // Out of the start house once the waypoint is set: its interior minimap shows no route.
                s.line(format!("PALMLINE_GPS_PROBE_AT: the player is put at {:.1}, {:.1}, {:.1} once a waypoint is set", at[0], at[1], at[2]));
            }
            g.at = at;
            s.line(format!(
                "waiting up to {} s for a map waypoint (the map: View; a waypoint placed), then {} s for its route",
                WAYPOINT_WAIT.as_secs(),
                route_time().as_secs()
            ));
            g.stage = Stage::Waiting;
            look(g, s)
        }
        Stage::Waiting => look(g, s),
        Stage::Out => put_out(ped, g, s),
        Stage::Ride => {
            if let Some(model) = g.ride {
                s.vehicle_global("before");
                super::job(s, super::Job::Spawn { model, seat: true });
                s.line(format!("a vehicle {model:#018x} is asked of the game's factory, the player put in; dump 1 in {} s", route_time().as_secs()));
            }
            g.stage = Stage::First;
            Flow::Wait(route_time())
        }
        Stage::First => {
            dump(1, ped, g, s);
            g.stage = Stage::Second;
            Flow::Wait(SECOND_DUMP_AFTER)
        }
        Stage::Second => {
            dump(2, ped, g, s);
            if std::env::var("PALMLINE_GPS_PROBE_HEAP").is_ok_and(|v| v.trim() == "0") {
                s.line("the heap walk is off (PALMLINE_GPS_PROBE_HEAP=0)");
                return Flow::Done;
            }
            s.line(format!(
                "the heap walk begins: plain writable memory outside the image, {} MiB a tick, {} GiB at most; runs with an end near said",
                HEAP_SLICE >> 20,
                HEAP_MOST >> 30
            ));
            g.stage = Stage::Heap;
            Flow::Wait(Duration::ZERO)
        }
        Stage::Heap => {
            if heap_slice(g, s) {
                let h = &g.heap;
                s.line(format!(
                    "the heap walk is over: {} MiB in {} regions, {} runs with an end near, {} of them near the waypoint; read again in {} s",
                    h.bytes >> 20,
                    h.regions,
                    h.near,
                    h.toward,
                    HEAP_AGAIN_AFTER.as_secs()
                ));
                g.stage = Stage::HeapAgain;
                Flow::Wait(HEAP_AGAIN_AFTER)
            } else {
                Flow::Again
            }
        }
        Stage::HeapAgain => {
            let found = std::mem::take(&mut g.heap.found);
            for line in read_again("heap", &found, s.game) {
                s.line(line);
            }
            let Some(area) = g.area else { return Flow::Done };
            let mut targets: Vec<Run> = found.into_iter().filter(|r| kind(r, &area) == Kind::EndToEnd && r.count >= OWNER_RUN_LEAST).collect();
            targets.sort_by_key(|r| r.at);
            targets.dedup_by_key(|r| r.at);
            if targets.is_empty() {
                s.line("no run from the player to the waypoint was kept: no owners looked for");
                return Flow::Done;
            }
            for r in &targets {
                let head = r.at.saturating_sub(OWNER_HEAD);
                if let Some(b) = read(s.game, head, OWNER_HEAD + 4 * r.stride) {
                    let label = format!("run {:#x} from -{OWNER_HEAD:#x}", r.at);
                    for l in word_lines(&label, &b) { s.line(l); }
                    for l in float_lines(&label, &b) { s.line(l); }
                }
            }
            s.line(format!(
                "owners of {} run(s) from the player to the waypoint looked for: words pointing at most {OWNER_BEFORE:#x} bytes before a run's start, in the image's data, then on the heap",
                targets.len()
            ));
            g.owner = Owner { targets, ..Owner::default() };
            g.stage = Stage::Owners;
            Flow::Wait(Duration::ZERO)
        }
        Stage::Owners => {
            if owner_slice(g, s) {
                s.line(format!(
                    "the owner walk is over: {} MiB, {} word(s) pointing at a run's start or before it",
                    g.owner.bytes >> 20,
                    g.owner.hits.len()
                ));
                Flow::Done
            } else {
                Flow::Again
            }
        }
    }
}

/// A look for the waypoint: on to dump 1 once one is set; the step ends after [`WAYPOINT_WAIT`].
fn look(g: &mut State, s: &mut Say) -> Flow {
    let w = s.game.waypoint();
    if let Some(w) = w.filter(|w| w.place().is_some()) {
        s.line(format!(
            "a waypoint is set at ({:.2}, {:.2}) (object {:#x}, blip {:#x}); dump 1 in {} s",
            w.x,
            w.y,
            w.object,
            w.blip,
            route_time().as_secs()
        ));
        if g.at.is_some() {
            g.stage = Stage::Out;
            return Flow::Wait(Duration::ZERO);
        }
        g.stage = Stage::First;
        return Flow::Wait(route_time());
    }
    g.looks += 1;
    if LOOK_EVERY * g.looks >= WAYPOINT_WAIT {
        s.line(match w {
            Some(w) => format!("no waypoint was set in {} s (object {:#x}, blip {:#x}): the step ends", WAYPOINT_WAIT.as_secs(), w.object, w.blip),
            None => format!("no waypoint object could be read in {} s: the step ends", WAYPOINT_WAIT.as_secs()),
        });
        return Flow::Done;
    }
    Flow::Wait(LOOK_EVERY)
}

/// Puts the player at [`State::at`] until a look finds them within
/// [`PUT_NEAR`] of it (or after [`PUTS_MOST`] tries), then waits the route time.
fn put_out(ped: [u64; 2], g: &mut State, s: &mut Say) -> Flow {
    let Some(at) = g.at else {
        g.stage = Stage::First;
        return Flow::Wait(route_time());
    };
    let now = s.coords(ped);
    let held = now.is_some_and(|p| distance(p, [at[0], at[1]]) <= PUT_NEAR);
    if held || g.puts >= PUTS_MOST {
        s.line(match (held, now) {
            (true, Some(p)) => format!("the player stands at {} after {} put(s); dump 1 in {} s", point_text(p), g.puts, route_time().as_secs()),
            (_, Some(p)) => format!("the player is still at {} after {} puts; dump 1 in {} s anyway", point_text(p), g.puts, route_time().as_secs()),
            (_, None) => format!("the player's place is not known after {} puts; dump 1 in {} s anyway", g.puts, route_time().as_secs()),
        });
        if std::env::var("PALMLINE_GPS_PROBE_RIDE").is_ok_and(|v| v.trim() == "1") {
            let known = CHEAT_VEHICLES.iter().find(|v| s.call(c::IS_MODEL_A_VEHICLE, &[v.hash], 1).is_some_and(|r| r[0] & 0xFF == 1));
            let model = known.map_or_else(|| model_hash("comet"), |v| v.hash);
            s.line(format!("PALMLINE_GPS_PROBE_RIDE=1: the vehicle {model:#018x} asked for; spawned in 2 s"));
            s.call(c::REQUEST_MODEL, &[model], 0);
            g.ride = Some(model);
            g.stage = Stage::Ride;
            return Flow::Wait(Duration::from_secs(2));
        }
        g.stage = Stage::First;
        return Flow::Wait(route_time());
    }
    let [xy, z] = command::vec_slots(at);
    s.call(c::SET_ENTITY_COORDS, &[ped[0], ped[1], xy, z, 0, 0, 0, 0], 0);
    g.puts += 1;
    Flow::Wait(PUT_EVERY)
}

/// Whether `v` lies in the image's code or read-only data (below `.data`):
/// no word pointing there is followed.
fn in_code(image: Option<(usize, usize)>, v: usize) -> bool {
    image.is_some_and(|(base, _)| v >= base && v < base + tc::DATA_SECTION)
}

/// Dump `n` (1 or 2).
fn dump(n: u32, ped: [u64; 2], g: &mut State, s: &mut Say) {
    let Some(w) = s.game.waypoint() else {
        s.line(format!("dump {n}: the waypoint cannot be read now"));
        return;
    };
    let player = s.coords(ped).map(|p| [p[0], p[1]]);
    let area = Area::new(player, [w.x, w.y]);
    let image = s.game.image();
    g.area = Some(area);
    let mut out = vec![
        format!(
            "dump {n}: the waypoint at ({:.2}, {:.2}){} (object {:#x}, blip {:#x})",
            w.x,
            w.y,
            if w.set { "" } else { ", NOT set now" },
            w.object,
            w.blip
        ),
        format!(
            "dump {n}: the box x {:.0}..{:.0}, y {:.0}..{:.0}; {}",
            area.min[0],
            area.max[0],
            area.min[1],
            area.max[1],
            match player {
                Some(p) => format!("the player is {:.0} m from the waypoint", distance([p[0], p[1], 0.0], area.waypoint)),
                None => "the player's place is not known".to_owned(),
            }
        ),
    ];
    // The word in the image's data seen pointing at the route object
    // (its points 0xa0 bytes in), with its neighbours, and the object.
    if let Some((base, _)) = image {
        let global = base + ROUTE_GLOBAL;
        if let Some(b) = read(s.game, global - 0x20, 0x60) {
            out.extend(word_lines(&format!("dump {n} route global {global:#x} from -0x20"), &b));
        }
        let object = read(s.game, global, 8).map(|b| word(&b, 0) as usize).filter(|&v| v != 0);
        match object.and_then(|o| read(s.game, o, ROUTE_OBJECT_DUMP).map(|b| (o, b))) {
            Some((o, b)) => {
                out.extend(word_lines(&format!("dump {n} route object {o:#x}"), &b));
                out.extend(float_lines(&format!("dump {n} route object {o:#x}"), &b));
            }
            None => out.push(format!("dump {n}: the route global holds {object:?}: no object read")),
        }
    }
    let earlier = g.said.clone();
    let label = format!("dump {n} waypoint");
    let object = read(s.game, w.object, OBJECT_DUMP);
    let mut found = Vec::new();
    let mut copied = Vec::new();
    match (&object, g.first.as_ref()) {
        (None, _) => out.push(format!("{label}: its {OBJECT_DUMP:#x} bytes cannot be read")),
        (Some(bytes), None) => {
            out.extend(word_lines(&label, bytes));
            out.extend(float_lines(&label, bytes));
        }
        (Some(bytes), Some(first)) => out.extend(changed_words(&label, &inverted(&first.object), bytes)),
    }
    let mut followed = Vec::new();
    if let Some(bytes) = &object {
        for off in (0..bytes.len()).step_by(8) {
            let v = word(bytes, off);
            if !pointer_like(v) || in_code(image, v as usize) || followed.len() == POINTERS_FOLLOWED {
                continue;
            }
            let at = v as usize;
            let there = read(s.game, at, OBJECT_DUMP).or_else(|| read(s.game, at, OBJECT_DUMP / 2));
            let earlier = g.first.as_ref().and_then(|f| f.followed.iter().find(|(o, _, _)| *o == off));
            let label = format!("dump {n} waypoint +{off:#x} -> {at:#x}");
            match (&there, earlier) {
                (None, _) => out.push(format!("{label}: cannot be read")),
                (Some(b), Some((_, was, Some(old)))) if *was == at => out.extend(changed_floats(&label, &inverted(old), b)),
                (Some(b), _) => out.extend(float_lines(&label, b)),
            }
            if let Some(b) = &there {
                found.extend(runs(b, at, &area));
                copied.extend(copies(b, at, area.waypoint));
            }
            followed.push((off, at, there.as_deref().map(inverted)));
        }
    }
    say_runs(&format!("dump {n} the waypoint's words"), 0, &found, &area, OTHERS_SAID, g, &mut out);
    // The block of the game's systems around the waypoint, and `.data`.
    let mut areas = Vec::new();
    if s.game.code_checked(tc::SYSTEMS_WAYPOINT) && w.object > tc::WAYPOINT_IN_SYSTEMS {
        areas.push(("systems block", w.object - tc::WAYPOINT_IN_SYSTEMS, tc::SYSTEMS_SIZE));
    }
    if let Some((base, _)) = image.filter(|&(_, size)| size >= tc::DATA_SECTION + tc::DATA_SECTION_SIZE) {
        areas.push((".data", base + tc::DATA_SECTION, tc::DATA_SECTION_SIZE));
    }
    for (name, at, len) in areas {
        let mut found = Vec::new();
        let got = search(s.game, at, len, &area, &mut found, &mut copied);
        out.push(format!("dump {n} {name} at {at:#x}: {} of {} KiB read, {} runs", got >> 10, len >> 10, found.len()));
        say_runs(&format!("dump {n} {name}"), at, &found, &area, OTHERS_SAID, g, &mut out);
    }
    // The copies of the waypoint's place outside its object, and what the words near each point to.
    copied.retain(|&c| c < w.object || c >= w.object + 0x40);
    copied.sort_unstable();
    copied.dedup();
    out.push(format!("dump {n}: {} copies of the waypoint's place outside its object{}", copied.len(), if copied.len() > COPIES_MOST { format!(" (the first {COPIES_MOST} looked at)") } else { String::new() }));
    for &c in copied.iter().take(COPIES_MOST) {
        let new = g.copies.insert(c);
        let label = format!("dump {n} copy at {c:#x}");
        let Some(around) = read(s.game, c.saturating_sub(0x40) & !7, 0x80) else {
            out.push(format!("{label}: its words cannot be read"));
            continue;
        };
        if new {
            out.extend(word_lines(&format!("{label} -0x40"), &around));
        }
        let near = read(s.game, c.saturating_sub(0x100) & !7, 0x200).unwrap_or_default();
        let mut found = Vec::new();
        let pointers: Vec<usize> = (0..near.len()).step_by(8).map(|o| word(&near, o)).filter(|&v| pointer_like(v)).map(|v| v as usize).collect();
        for at in pointers.into_iter().filter(|&p| !in_code(image, p)).take(COPY_POINTERS) {
            let mut buf = Vec::new();
            each_stretch(s.game, at, COPY_FOLLOW, &mut buf, &mut |a, b| found.extend(runs(b, a, &area)));
        }
        say_runs(&label, c, &found, &area, 2, g, &mut out);
    }
    // The runs said before, read again.
    if n > 1 {
        out.extend(read_again(&format!("dump {n}"), &earlier, s.game));
    }
    if g.first.is_none()
        && let Some(object) = object
    {
        g.first = Some(Dump { object: inverted(&object), followed });
    }
    let total = out.len();
    for line in out.into_iter().take(DUMP_LINES) {
        s.line(line);
    }
    if total > DUMP_LINES {
        s.line(format!("dump {n}: {} lines more left out", total - DUMP_LINES));
    }
}

/// The runs worth saying of one area (`others` of those with no end near), said and kept to be read again.
fn say_runs(label: &str, base: usize, found: &[Run], area: &Area, others: usize, g: &mut State, out: &mut Vec<String>) {
    for r in worth_saying(found, area, others, &mut g.seen) {
        out.push(run_text(label, base, &r, area));
        g.said.push(r);
    }
}

/// The words of `now` that differ from `before`.
fn changed_words(label: &str, before: &[u8], now: &[u8]) -> Vec<String> {
    let changed: Vec<String> = (0..now.len().min(before.len()))
        .step_by(8)
        .filter(|&o| word(now, o) != word(before, o))
        .map(|o| format!("{label} +{o:#05x}: {:016x} -> {:016x}", word(before, o), word(now, o)))
        .collect();
    if changed.is_empty() { vec![format!("{label}: no word changed")] } else { changed }
}

/// The float lines of `now` that differ from `before`'s.
fn changed_floats(label: &str, before: &[u8], now: &[u8]) -> Vec<String> {
    let old = float_lines(label, before);
    let changed: Vec<String> = float_lines(label, now).into_iter().zip(old).filter(|(a, b)| a != b).map(|(a, _)| a).collect();
    if changed.is_empty() { vec![format!("{label}: no float changed")] } else { changed }
}

/// `runs` read again: the same, or their first and last points now.
fn read_again(label: &str, runs_said: &[Run], game: &mut dyn Game) -> Vec<String> {
    runs_said
        .iter()
        .map(|r| {
            let Some(b) = read(game, r.at, r.stride * r.count) else { return format!("{label} again {:#x}: cannot be read now", r.at) };
            let f = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
            let z = |i: usize| if r.stride >= 12 { f(i + 8) } else { f32::NAN };
            let last = r.stride * (r.count - 1);
            let first_now = [f(0), f(4), z(0)];
            let last_now = [f(last), f(last + 4), z(last)];
            let same = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits());
            if same(first_now, r.first) && same(last_now, r.last) {
                format!("{label} again {:#x}: its ends are as they were", r.at)
            } else {
                format!("{label} again {:#x}: CHANGED, first now {}, last now {}", r.at, point_text(first_now), point_text(last_now))
            }
        })
        .collect()
}

/// The words of `b` (at `a`) that point into a target's owner window, said once each.
fn owner_words(o: &mut Owner, image: Option<(usize, usize)>, a: usize, b: &[u8], out: &mut Vec<String>) {
    for i in 0..b.len() / 8 {
        let v = word(b, 8 * i) as usize;
        let Some(t) = o.targets.iter().find(|t| v <= t.at && v + OWNER_BEFORE >= t.at) else { continue };
        let at = a + 8 * i;
        if !o.hits.insert(at) {
            continue;
        }
        if o.lines < OWNER_LINES {
            o.lines += 1;
            let place = match image {
                Some((base, size)) if at >= base && at < base + size => format!("image +{:#x}", at - base),
                _ => "heap".to_owned(),
            };
            out.push(format!("owner word at {at:#x} ({place}) = {v:#x}: run {:#x} - {:#x}", t.at, t.at - v));
        }
    }
}

/// One tick of the owner walk; true once it is over.
fn owner_slice(g: &mut State, s: &mut Say) -> bool {
    let image = s.game.image();
    let mut out = Vec::new();
    let mut buf = std::mem::take(&mut g.heap.buf);
    if !g.owner.image_done {
        g.owner.image_done = true;
        if let Some((base, size)) = image {
            let o = &mut g.owner;
            let read_bytes = each_stretch(s.game, base + tc::DATA_SECTION, size.saturating_sub(tc::DATA_SECTION), &mut buf, &mut |a, b| owner_words(o, image, a, b, &mut out));
            g.owner.bytes += read_bytes as u64;
            out.push(format!("owners: the image's data read ({} MiB), {} word(s) so far", read_bytes >> 20, g.owner.hits.len()));
        }
        g.heap.buf = buf;
        for l in out { s.line(l); }
        return false;
    }
    let started = Instant::now();
    let mut budget = HEAP_SLICE;
    let over = loop {
        if g.owner.bytes >= HEAP_MOST {
            break true;
        }
        if budget == 0 || started.elapsed() >= HEAP_TICK {
            break false;
        }
        let Some((start, len)) = s.game.region_after(g.owner.cursor.max(0x1_0000), USER_TOP) else { break true };
        let own = buf.as_ptr() as usize;
        if start < own + buf.capacity() && start + len > own {
            g.owner.cursor = start + len;
            continue;
        }
        let take = len.min(CHUNK).min(budget);
        let o = &mut g.owner;
        each_stretch(s.game, start, take, &mut buf, &mut |a, b| owner_words(o, image, a, b, &mut out));
        g.owner.bytes += take as u64;
        budget -= take;
        g.owner.cursor = start + take;
    };
    buf.fill(0);
    g.heap.buf = buf;
    for l in out { s.line(l); }
    over
}

/// One tick of the heap walk; true once it is over.
fn heap_slice(g: &mut State, s: &mut Say) -> bool {
    let Some(area) = g.area else { return true };
    let (lo, hi) = s.game.image().map_or((0, 0), |(base, size)| (base, base + size));
    let started = Instant::now();
    let mut budget = HEAP_SLICE;
    let mut buf = std::mem::take(&mut g.heap.buf);
    buf.reserve_exact((CHUNK + OVERLAP).saturating_sub(buf.len()));
    let over = loop {
        if g.heap.bytes >= HEAP_MOST {
            break true;
        }
        if budget == 0 || started.elapsed() >= HEAP_TICK {
            break false;
        }
        let Some((start, len)) = s.game.region_after(g.heap.cursor.max(0x1_0000), USER_TOP) else { break true };
        // The image is the dumps'; the walk's own buffer holds old bytes.
        let own = buf.as_ptr() as usize;
        if (start >= lo && start < hi) || (start < own + buf.capacity() && start + len > own) {
            g.heap.cursor = if start >= lo && start < hi { hi } else { start + len };
            continue;
        }
        let len = if start < lo && start + len > lo { lo - start } else { len };
        let take = len.min(CHUNK).min(budget);
        walk(g, s, &area, start, take, &mut buf);
        budget -= take;
        g.heap.cursor = start + take;
        if take == len {
            g.heap.regions += 1;
        }
    };
    buf.fill(0);
    g.heap.buf = buf;
    over
}

/// `take` bytes of the heap at `start` searched; their runs with an end near said and kept.
fn walk(g: &mut State, s: &mut Say, area: &Area, start: usize, take: usize, buf: &mut Vec<u8>) {
    g.heap.bytes += take as u64;
    let mut found = Vec::new();
    each_stretch(s.game, start, take, buf, &mut |a, b| found.extend(runs(b, a, area).into_iter().filter(|r| kind(r, area) != Kind::Other)));
    for r in found {
        if !g.seen.insert(r.at) {
            continue;
        }
        g.heap.near += 1;
        // Runs that reach the waypoint are what is looked for: said and kept
        // first; of those near the player only the first few.
        let toward = kind(&r, area) != Kind::NearPlayer;
        if toward {
            g.heap.toward += 1;
        }
        let room = if toward { g.heap.toward_lines < HEAP_TOWARD_LINES } else { g.heap.lines < HEAP_LINES };
        if room {
            s.line(run_text("heap", start, &r, area));
            if toward {
                g.heap.toward_lines += 1;
            } else {
                g.heap.lines += 1;
                if g.heap.lines == HEAP_LINES {
                    s.line(format!("heap: {HEAP_LINES} runs near the player said; the rest of those only counted"));
                }
            }
        }
        // Runs from the player to the waypoint are always kept (their owners are looked for later).
        let end_to_end = kind(&r, area) == Kind::EndToEnd;
        if g.heap.found.len() < HEAP_KEPT {
            g.heap.found.push(r);
        } else if let Some(i) = g.heap.found.iter().position(|f| kind(f, area) == Kind::NearPlayer).filter(|_| toward) {
            g.heap.found[i] = r;
        } else if end_to_end
            && let Some(i) = g.heap.found.iter().position(|f| kind(f, area) != Kind::EndToEnd)
        {
            g.heap.found[i] = r;
        } else if end_to_end {
            g.heap.found.push(r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floats(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|f| f.to_le_bytes()).collect()
    }

    /// A road from (1000, 2000) to (1000, 2600), a point every 20 m, as `[x, y, z, 0]`.
    fn road() -> Vec<f32> {
        (0..=30).flat_map(|i| [1000.0, 2000.0 + 20.0 * i as f32, 15.0, 0.0]).collect()
    }

    fn area() -> Area {
        Area::new(Some([1005.0, 1990.0]), [1000.0, 2600.0])
    }

    #[test]
    fn a_road_is_found_as_one_run_from_the_player_to_the_waypoint() {
        let mut v = vec![7.0f32; 6];
        v.extend(road());
        v.extend([0.0f32; 8]);
        let found = runs(&floats(&v), 0x1000, &area());
        assert_eq!(found.len(), 1, "{found:?}");
        let r = found[0];
        assert_eq!((r.at, r.stride, r.count), (0x1000 + 24, 16, 31));
        assert_eq!(r.first, [1000.0, 2000.0, 15.0]);
        assert_eq!(r.last, [1000.0, 2600.0, 15.0]);
        assert_eq!(kind(&r, &area()), Kind::EndToEnd);
        assert!(run_text("x", 0x1000, &r, &area()).ends_with("END TO END"));
        // Backwards too.
        let back = Run { first: r.last, last: r.first, ..r };
        assert_eq!(kind(&back, &area()), Kind::EndToEnd);
    }

    #[test]
    fn points_as_pairs_and_triples_are_found_too() {
        let pairs: Vec<f32> = (0..10).flat_map(|i| [1000.0 + 20.0 * i as f32, 2100.0]).collect();
        let r = runs(&floats(&pairs), 0, &area());
        assert_eq!((r[0].stride, r[0].count), (8, 10));
        assert!(r[0].first[2].is_nan());
        let triples: Vec<f32> = (0..5).flat_map(|i| [1000.0, 2100.0 + 10.0 * i as f32, 3.0]).collect();
        let r = runs(&floats(&triples), 0, &area());
        assert_eq!((r[0].stride, r[0].count), (12, 5));
        assert_eq!(kind(&r[0], &area()), Kind::Other);
    }

    #[test]
    fn what_is_no_road_is_no_run() {
        // Too few points, outside the box, the same point again, too far apart.
        let few: Vec<f32> = (0..3).flat_map(|i| [1000.0, 2000.0 + 20.0 * i as f32, 0.0, 0.0]).collect();
        assert!(runs(&floats(&few), 0, &area()).is_empty());
        let outside: Vec<f32> = (0..8).flat_map(|i| [9000.0, 2000.0 + 20.0 * i as f32, 0.0, 0.0]).collect();
        assert!(runs(&floats(&outside), 0, &area()).is_empty());
        let still: Vec<f32> = (0..8).flat_map(|_| [1000.0f32, 2000.0, 0.0, 0.0]).collect();
        assert!(runs(&floats(&still), 0, &area()).is_empty());
        let jumps: Vec<f32> = (0..8).flat_map(|i| [1000.0, 2000.0 + 250.0 * (i % 2) as f32, 0.0, 0.0]).collect();
        assert!(runs(&floats(&jumps), 0, &area()).is_empty());
        // Small numbers near the origin are not points.
        let small = Area::new(Some([0.0, 0.0]), [100.0, 100.0]);
        let tiny: Vec<f32> = (0..8).flat_map(|i| [0.1 * i as f32, 0.5, 0.0, 0.0]).collect();
        assert!(runs(&floats(&tiny), 0, &small).is_empty());
    }

    #[test]
    fn copies_of_the_place_are_found_within_half_a_metre() {
        let v = floats(&[1.0, 1000.2, 2599.7, 5.0, 1000.0, 2601.0]);
        assert_eq!(copies(&v, 0x100, [1000.0, 2600.0]), [0x104]);
    }

    #[test]
    fn unreadable_pages_are_left_out_and_the_rest_read_in_stretches() {
        use crate::trainer::tests::Fake;
        // Two pages, a page that cannot be read, half a page.
        let mut game = Fake { memory: vec![(0x10_0000, vec![1; 0x2000]), (0x10_3000, vec![2; 0x800])], ..Fake::default() };
        let mut seen = Vec::new();
        let got = each_stretch(&mut game, 0x10_0000, 0x3800, &mut Vec::new(), &mut |a, b| seen.push((a, b.len(), b[0])));
        assert_eq!(seen, [(0x10_0000, 0x2000, 1), (0x10_3000, 0x800, 2)]);
        assert_eq!(got, 0x2800);
        // Read whole where it can be, with the overlap where there is one.
        let mut game = Fake { memory: vec![(0x10_0000, vec![3; 0x3000])], ..Fake::default() };
        let mut seen = Vec::new();
        each_stretch(&mut game, 0x10_0000, 0x3000, &mut Vec::new(), &mut |a, b| seen.push((a, b.len(), b[0])));
        assert_eq!(seen, [(0x10_0000, 0x3000, 3)]);
    }

    #[test]
    fn dumps_write_words_and_floats() {
        let b = floats(&[1.5, -2.0, f32::NAN, 1.0e9, 0.0, 3.25, 4.0, 5.0, 6.0]);
        assert_eq!(float_lines("w", &b), ["w +0x000: 1.50 -2.00 ~ ~ 0.00 3.25 4.00 5.00", "w +0x020: 6.00"]);
        let w = word_lines("w", &[1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(w, ["w +0x000: 0000000000000001 0000000000000002"]);
        assert_eq!(changed_words("w", &[0; 16], &[0, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0]), ["w +0x008: 0000000000000000 -> 0000000000000009"]);
        assert!(pointer_like(0x2_0000_1000) && !pointer_like(0x2_0000_1004) && !pointer_like(0x10) && !pointer_like(u64::MAX - 7));
    }
}
