//! The GPS route drawn on the road, as some racing games do: a band along
//! the game's route to the map waypoint, painted on the ground the frame
//! shows, under the title's interface.
//!
//! The route comes from the app ([`set_route`]: the points the game keeps
//! for its minimap, `palmline_game::gps_route`), in the world's metres. It
//! is painted as a decal is: for every pixel of the frame the place it
//! shows is worked out from the scene's depth and the camera, and a place
//! on level ground near the route is coloured. So the band lies on the
//! road as it is, and whatever stands in front of it (a car, a wall, the
//! player) covers it, with no geometry of ours.
//!
//! Two passes of ours:
//! - after the title's program that resolves the screen probes' light
//!   (`crate::ambient`'s [`crate::ambient::Role::Resolve`], which reads the
//!   scene's depth: the depth is in a layout a shader reads at that point),
//!   a compute pass reads that depth and writes, for each of its pixels, how
//!   much of the band covers it into a buffer of ours ([`after_resolve`]);
//! - before the title's interface composite (the triangle that blends the
//!   interface over the frame in the texture it presents,
//!   `crate::hudless::INTERFACE_COMPOSITE`), the buffer is blended into
//!   that texture ([`before_composite`]): the band is in the picture, the
//!   interface over it.
//!
//! The camera is the title's viewport record's, read on the recording
//! thread (`crate::dlssfg::set_camera_source`); the depth is taken as
//! reversed (1 at the near plane, 0 at the far one or none), as the title
//! draws it.
//!
//! `PALMLINE_GPS_LINE=0` turns it off; [`ask`] from the settings.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use crate::descriptor::View;
use crate::host::HostList;
use crate::object::This;
use crate::pipeline::host::HostPipeline;

macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::info!($($arg)*));
    }};
}

/// How far from the camera the band is painted, in metres, and where it
/// begins to fade.
const RANGE: f32 = 260.0;
/// The most route segments a frame paints (those nearest the camera).
const SEGMENTS: usize = 384;

/// The band's form, the settings' choice: 0 off, 1 along the whole route,
/// 2 only before and in turns, as arrows ([`ask`]).
static MODE: AtomicU32 = AtomicU32::new(1);
/// How strongly the band covers, as `f32` bits ([`ask_strength`]; 0.35).
static STRENGTH: AtomicU32 = AtomicU32::new(0x3EB3_3333);
/// The band's colour, an index into [`COLOURS`] ([`ask_colour`]).
static COLOUR: AtomicU32 = AtomicU32::new(0);

/// The colours the settings offer, in their order: turquoise (the minimap
/// route's), blue, green, yellow, orange, red, pink, purple, white.
pub const COLOURS: [[f32; 3]; 9] = [
    [0.20, 0.90, 0.84],
    [0.25, 0.55, 1.00],
    [0.30, 0.95, 0.35],
    [1.00, 0.88, 0.20],
    [1.00, 0.55, 0.15],
    [1.00, 0.22, 0.22],
    [1.00, 0.35, 0.75],
    [0.65, 0.40, 1.00],
    [0.95, 0.95, 0.95],
];

fn env_off() -> bool {
    static OFF: OnceLock<bool> = OnceLock::new();
    *OFF.get_or_init(|| {
        let off = std::env::var("PALMLINE_GPS_LINE").is_ok_and(|v| matches!(v.trim(), "0" | "off" | "false" | "no"));
        if off {
            tracing::info!("gps line: PALMLINE_GPS_LINE=0, the route is not drawn on the road");
        }
        off
    })
}

/// The painted buffers, in turn: a composite blends the last paint while the
/// next one may already write another.
const RING: usize = 3;

/// `PALMLINE_GPS_LINE=grid`: a check of the reconstruction, lines every
/// five metres on level ground besides the band, and the camera in the log.
fn grid() -> bool {
    static GRID: OnceLock<bool> = OnceLock::new();
    *GRID.get_or_init(|| std::env::var("PALMLINE_GPS_LINE").is_ok_and(|v| v.trim() == "grid"))
}

/// Asks for the band's form (the settings): 0 off, 1 along the whole
/// route, 2 only at turns.
pub fn ask(mode: u32) {
    MODE.store(mode.min(2), Relaxed);
}

/// Asks for how strongly the band covers, 0.05 to 1 (the settings).
pub fn ask_strength(strength: f32) {
    let s = if strength.is_finite() { strength.clamp(0.05, 1.0) } else { 0.35 };
    STRENGTH.store(s.to_bits(), Relaxed);
}

/// Asks for one of [`COLOURS`] (the settings).
pub fn ask_colour(index: u32) {
    COLOUR.store(index.min(COLOURS.len() as u32 - 1), Relaxed);
}

/// What the settings asked for: the form, the strength and the colour's
/// index (the mod menu's Mod settings page shows them, without the settings
/// menu's lock).
pub fn asked() -> (u32, f32, u32) {
    (MODE.load(Relaxed), f32::from_bits(STRENGTH.load(Relaxed)), COLOUR.load(Relaxed))
}

/// The band's form now: the settings' choice, 0 with `PALMLINE_GPS_LINE=0`.
fn mode() -> u32 {
    if env_off() { 0 } else { MODE.load(Relaxed) }
}

/// Whether the band is asked for and not switched off.
pub fn wanted() -> bool {
    mode() != 0
}

/// The route as the app last gave it; none without one.
static ROUTE: Mutex<Option<Arc<Route>>> = Mutex::new(None);

/// A route to paint.
struct Route {
    /// Its points, each with the way left along the route from it to the
    /// waypoint in its fourth value.
    points: Vec<[f32; 4]>,
    /// Per point, how much it belongs to a turn's stretch (0 to 1): the
    /// approach, the turn and a little after ([`turn_weights`]).
    turn: Vec<f32>,
}

/// A turn: the heading changes by more than this (radians) between the
/// stretch of [`TURN_LOOK`] metres before a point and the one after it.
const TURN_ANGLE: f32 = 0.52;
const TURN_LOOK: f32 = 12.0;
/// A turn's stretch: fully this many metres before it and after it, each
/// fading out over the second number.
const TURN_BEFORE: (f32, f32) = (55.0, 20.0);
const TURN_AFTER: (f32, f32) = (10.0, 10.0);

/// How much each point of `points` belongs to a turn's stretch, 0 to 1.
fn turn_weights(points: &[[f32; 4]]) -> Vec<f32> {
    let n = points.len();
    let flat = |a: [f32; 4], b: [f32; 4]| ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
    // The way from the route's start to each point, on the ground.
    let mut s = vec![0.0f32; n];
    for i in 1..n {
        s[i] = s[i - 1] + flat(points[i - 1], points[i]);
    }
    let mut turn = vec![false; n];
    let (mut j, mut k) = (0usize, 0usize);
    let limit = TURN_ANGLE.cos();
    for i in 1..n.saturating_sub(1) {
        // j: the last point TURN_LOOK or more behind (else the first);
        // k: the first point TURN_LOOK or more ahead (else the last).
        while j + 1 < i && s[i] - s[j + 1] >= TURN_LOOK {
            j += 1;
        }
        k = k.max(i + 1);
        while k + 1 < n && s[k] - s[i] < TURN_LOOK {
            k += 1;
        }
        let a = [points[i][0] - points[j][0], points[i][1] - points[j][1]];
        let b = [points[k][0] - points[i][0], points[k][1] - points[i][1]];
        let (la, lb) = ((a[0] * a[0] + a[1] * a[1]).sqrt(), (b[0] * b[0] + b[1] * b[1]).sqrt());
        if la > 1e-3 && lb > 1e-3 {
            turn[i] = (a[0] * b[0] + a[1] * b[1]) / (la * lb) < limit;
        }
    }
    let ramp = |d: f32, (full, fade): (f32, f32)| 1.0 - ((d - full) / fade).clamp(0.0, 1.0);
    let mut out = vec![0.0f32; n];
    // The way to the next turn ahead, then the way from the last one behind.
    let mut next = f32::INFINITY;
    for i in (0..n).rev() {
        if turn[i] {
            next = s[i];
        }
        out[i] = ramp(next - s[i], TURN_BEFORE);
    }
    let mut last = f32::NEG_INFINITY;
    for i in 0..n {
        if turn[i] {
            last = s[i];
        }
        out[i] = out[i].max(ramp(s[i] - last, TURN_AFTER));
    }
    out
}
/// Whether [`ROUTE`] holds points (read on every resolve without the lock).
static HAS_ROUTE: AtomicBool = AtomicBool::new(false);

/// The route to paint: x, y, z in the world's metres (the fourth value is
/// not used); empty for none. From the app, whenever it reads the route.
pub fn set_route(points: &[[f32; 4]]) {
    let points = &round_corners(points);
    // The way left to the waypoint, summed from the route's end: the start
    // moves with the vehicle at every read, the end stays, so the pulse
    // keeps its place on the road while driving.
    let mut left = 0.0f32;
    let mut out = vec![[0.0f32; 4]; points.len()];
    for i in (0..points.len()).rev() {
        let p = points[i];
        if let Some(q) = points.get(i + 1) {
            left += ((q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2) + (q[2] - p[2]).powi(2)).sqrt();
        }
        out[i] = [p[0], p[1], p[2], left];
    }
    let has = out.len() >= 2;
    let turn = turn_weights(&out);
    // The debug log's check of the route's shape: its points, once per waypoint
    // (and again after a minute of the same one), x, y, z and turn weight.
    if let Some(end) = out.last() {
        static LOGGED: Mutex<Option<([f32; 2], std::time::Instant)>> = Mutex::new(None);
        let mut logged = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
        let new = logged.is_none_or(|(e, at)| (e[0] - end[0]).abs() + (e[1] - end[1]).abs() > 5.0 || at.elapsed().as_secs() >= 60);
        if new && has && tracing::enabled!(tracing::Level::DEBUG) {
            *logged = Some(([end[0], end[1]], std::time::Instant::now()));
            let text: Vec<String> = out
                .iter()
                .zip(&turn)
                .take(400)
                .map(|(p, t)| format!("{:.1},{:.1},{:.1},{:.2}", p[0], p[1], p[2], t))
                .collect();
            tracing::debug!(points = out.len(), route = %text.join(" "), "gps line: the route's points");
        }
    }
    *ROUTE.lock().unwrap_or_else(|e| e.into_inner()) = has.then(|| Arc::new(Route { points: out, turn }));
    HAS_ROUTE.store(has, Relaxed);
}

/// A corner the game's route cuts: two bends the same way, each of at least
/// this (radians), together at least [`CORNER_TOTAL`], with a straight of at
/// most [`CORNER_CHORD`] metres between them across the corner.
const CORNER_BEND: f32 = 0.30;
const CORNER_TOTAL: f32 = 1.0;
const CORNER_CHORD: f32 = 25.0;
/// Points put in along a rounded corner.
const CORNER_POINTS: usize = 6;

/// The route with its cut corners rounded along the roads: at a junction the
/// game's route turns in two bends with a straight across the corner (over
/// the pavement and what grows there). That straight is replaced by a curve
/// that leaves along the road before and arrives along the road after (a
/// quadratic curve towards where the two roads' lines meet).
fn round_corners(points: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let n = points.len();
    let mut out = Vec::with_capacity(n + 16);
    let heading = |a: [f32; 4], b: [f32; 4]| (b[1] - a[1]).atan2(b[0] - a[0]);
    let bend = |h1: f32, h2: f32| (h2 - h1 + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
    let mut i = 0;
    while i < n {
        out.push(points[i]);
        if i >= 1 && i + 2 < n {
            let (p0, p1, p2, p3) = (points[i - 1], points[i], points[i + 1], points[i + 2]);
            let (h0, h1, h2) = (heading(p0, p1), heading(p1, p2), heading(p2, p3));
            let (b1, b2) = (bend(h0, h1), bend(h1, h2));
            let chord = ((p2[0] - p1[0]).powi(2) + (p2[1] - p1[1]).powi(2)).sqrt();
            let corner = b1.signum() == b2.signum()
                && b1.abs() >= CORNER_BEND
                && b2.abs() >= CORNER_BEND
                && (b1 + b2).abs() >= CORNER_TOTAL
                && chord <= CORNER_CHORD;
            // Where the road before (p0 to p1, on) meets the road after (p3 to p2, back).
            let d1 = [h0.cos(), h0.sin()];
            let d2 = [h2.cos(), h2.sin()];
            let cross = d1[0] * d2[1] - d1[1] * d2[0];
            if corner && cross.abs() > 0.2 {
                let w = [p2[0] - p1[0], p2[1] - p1[1]];
                let t = (w[0] * d2[1] - w[1] * d2[0]) / cross;
                // x = p1 + d1 t = p2 - d2 u.
                let u = (d1[0] * w[1] - d1[1] * w[0]) / cross;
                if t > 0.0 && u > 0.0 && t <= CORNER_CHORD && u <= CORNER_CHORD {
                    let x = [p1[0] + d1[0] * t, p1[1] + d1[1] * t];
                    for k in 1..CORNER_POINTS {
                        let s = k as f32 / CORNER_POINTS as f32;
                        let (a, b, c) = ((1.0 - s) * (1.0 - s), 2.0 * (1.0 - s) * s, s * s);
                        out.push([
                            a * p1[0] + b * x[0] + c * p2[0],
                            a * p1[1] + b * x[1] + c * p2[1],
                            p1[2] + (p2[2] - p1[2]) * s,
                            p1[3],
                        ]);
                    }
                }
            }
        }
        i += 1;
    }
    out
}

/// The segments of `route` (its two points and their turn weights) of
/// which a point lies within [`RANGE`] (and a margin) of `at` on the
/// ground, nearest first when there are more than [`SEGMENTS`]; with
/// `turns_only`, only those of a turn's stretch.
fn near_segments(route: &[[f32; 4]], turn: &[f32], at: [f32; 3], turns_only: bool) -> Vec<[[f32; 4]; 3]> {
    let reach = RANGE + 40.0;
    let mut near: Vec<(f32, [[f32; 4]; 3])> = route
        .windows(2)
        .zip(turn.windows(2))
        .filter(|(_, u)| !turns_only || u[0] > 0.0 || u[1] > 0.0)
        .filter_map(|(w, u)| {
            let d = distance_to_segment([at[0], at[1]], [w[0][0], w[0][1]], [w[1][0], w[1][1]]);
            (d <= reach).then_some((d, [w[0], w[1], [u[0], u[1], 0.0, 0.0]]))
        })
        .collect();
    if near.len() > SEGMENTS {
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        near.truncate(SEGMENTS);
    }
    near.into_iter().map(|(_, s)| s).collect()
}

fn distance_to_segment(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let len2 = (ab[0] * ab[0] + ab[1] * ab[1]).max(1e-6);
    let t = (((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1]) / len2).clamp(0.0, 1.0);
    ((p[0] - a[0] - ab[0] * t).powi(2) + (p[1] - a[1] - ab[1] * t).powi(2)).sqrt()
}

/// The two passes' source: the paint (compute, `paint`) and the blend
/// (`corner`, `blend`).
const SOURCE: &str = r#"
#ifdef PAINT
cbuffer Set : register(b0) {
    float4 right; float4 up; float4 back; float4 place;  // place.w: seconds
    float tan_y; float aspect; float depth_a; float depth_b;
    uint width; uint height; uint segments; float range;
    uint grid; uint mode; float2 jitter;
    uint base; uint mark;
};
Texture2D<float> depth : register(t0);
StructuredBuffer<float4> route : register(t1);
RWByteAddressBuffer painted : register(u0);

// Half the band's width and its soft edge, in metres; how far above or
// below the route a place may lie; where the band fades in near the camera.
static const float HALF = 0.9;
static const float EDGE = 0.5;
static const float HEIGHT = 0.75;
static const float NEAR_FADE = 3.0;

float3 seen(int2 p) {
    p = clamp(p, int2(0, 0), int2(width, height) - 1);
    float d = depth.Load(int3(p, 0));
    float away = depth_b / max(d + depth_a, 1e-7);
    // The depth was drawn with the title's sub-pixel jitter in its projection:
    // the place a pixel shows lies on the ray through the pixel moved back by it.
    float2 ndc = float2((p.x + 0.5) / width * 2.0 - 1.0, 1.0 - (p.y + 0.5) / height * 2.0) + jitter;
    float3 v = float3(ndc.x * away * tan_y * aspect, ndc.y * away * tan_y, -away);
    return place.xyz + right.xyz * v.x + up.xyz * v.y + back.xyz * v.z;
}

[numthreads(8, 8, 1)]
void paint(uint3 id : SV_DispatchThreadID) {
    // The mark after a paint: which area holds the newest band, set in the
    // card's order of work, so the blend takes the band of its own frame.
    if (mark != 0) {
        if (id.x == 0 && id.y == 0) {
            painted.Store(0, mark - 1);
        }
        return;
    }
    if (id.x >= width || id.y >= height) {
        return;
    }
    uint word = 0;
    float d = depth.Load(int3(id.xy, 0));
    if (d > 0.0) {
        float3 w = seen(int2(id.xy));
        float far = distance(w, place.xyz);
        if (far < range) {
            float3 n = cross(seen(int2(id.xy) + int2(1, 0)) - w, seen(int2(id.xy) + int2(0, 1)) - w);
            float level = abs(n.z) / max(length(n), 1e-6);
            if (level > 0.7) {
                float best = 1e9;
                float along = 0.0;
                float rise = 1e9;
                float turn = 0.0;
                for (uint i = 0; i < segments; i++) {
                    float4 a = route[3 * i];
                    float4 b = route[3 * i + 1];
                    float4 e = route[3 * i + 2];
                    float2 ab = b.xy - a.xy;
                    float t = saturate(dot(w.xy - a.xy, ab) / max(dot(ab, ab), 1e-4));
                    float off = distance(w.xy, a.xy + ab * t);
                    if (off < best) {
                        best = off;
                        along = lerp(a.w, b.w, t);
                        rise = abs(w.z - lerp(a.z, b.z, t));
                        turn = lerp(e.x, e.y, t);
                    }
                }
                float cover = 1.0 - smoothstep(HALF - EDGE, HALF, best);
                if (grid != 0) {
                    // Check: lines every five metres on level ground, the band at full strength.
                    float2 g = abs(frac(w.xy / 5.0) - 0.5);
                    cover = max(cover, step(0.46, max(g.x, g.y)));
                    best = 0.0;
                    rise = 0.0;
                }
                cover *= 1.0 - smoothstep(HEIGHT * 0.6, HEIGHT, rise);
                cover *= 1.0 - smoothstep(range * 0.55, range, far);
                cover *= smoothstep(NEAR_FADE, NEAR_FADE * 2.5, far);
                cover *= smoothstep(0.7, 0.85, level);
                // A gentle pulse running along the route towards the waypoint.
                float flow = 0.8 + 0.2 * sin((along + place.w * 9.0) * 0.45);
                if (mode == 2 && grid == 0) {
                    // Only at turns: arrows (chevrons, their tips towards the
                    // waypoint) on a faint band, fading in before the turn.
                    float chevron = frac((along - best * 1.1) / 4.5);
                    float arrow = smoothstep(0.0, 0.06, chevron) * (1.0 - smoothstep(0.30, 0.38, chevron));
                    cover *= turn * lerp(0.25, 1.0, arrow);
                    flow = 1.0;
                }
                uint a8 = uint(saturate(cover) * 255.0 + 0.5);
                uint f8 = uint(saturate(flow) * 255.0 + 0.5);
                word = a8 | (f8 << 8);
            }
        }
    }
    painted.Store(base + (id.y * width + id.x) * 4, word);
}
#endif

#ifdef BLEND
static const uint HEADER = 256;
static const uint RING = 3;
cbuffer Set : register(b0) {
    uint from_w; uint from_h; uint to_w; uint to_h;
    float3 colour; float strength;
    uint stride;
};
RWByteAddressBuffer painted : register(u0);

float4 corner(uint i : SV_VertexID) : SV_Position {
    return float4(float(i & 1) * 4.0 - 1.0, float(i >> 1) * 4.0 - 1.0, 0.0, 1.0);
}

static uint base_now;

float2 cover_at(int2 p) {
    p = clamp(p, int2(0, 0), int2(from_w, from_h) - 1);
    uint word = painted.Load(base_now + (p.y * from_w + p.x) * 4);
    return float2(word & 255, (word >> 8) & 255) / 255.0;
}

float4 blend(float4 at : SV_Position) : SV_Target {
    base_now = HEADER + min(painted.Load(0), RING - 1) * stride;
    float2 s = at.xy * float2(from_w, from_h) / float2(to_w, to_h) - 0.5;
    int2 i = int2(floor(s));
    float2 f = s - float2(i);
    float2 c = lerp(lerp(cover_at(i), cover_at(i + int2(1, 0)), f.x),
                    lerp(cover_at(i + int2(0, 1)), cover_at(i + int2(1, 1)), f.x), f.y);
    float a = c.x * strength;
    return float4(colour * c.y * a, a);
}
#endif
"#;

/// The paint's constants (`Set` under `PAINT`), in 32-bit values.
const PAINT_CONSTANTS: u32 = 30;
/// The blend's (`Set` under `BLEND`).
const BLEND_CONSTANTS: u32 = 9;
/// Views in our heap, used as a ring: a paint writes one (the depth), which
/// lasts until its list has run.
const VIEWS: u32 = 64;
/// Upload buffers for the segments, used as a ring.
const UPLOADS: usize = 16;
const UPLOAD_BYTES: u64 = (SEGMENTS * 3 * 16) as u64;

struct Pass {
    paint_root: ID3D12RootSignature,
    paint: ID3D12PipelineState,
    blend_root: ID3D12RootSignature,
    vs: Vec<u8>,
    ps: Vec<u8>,
    /// Blend pipelines by target format.
    blends: Mutex<Vec<(i32, Option<ID3D12PipelineState>)>>,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next_view: AtomicU32,
    uploads: Vec<(ID3D12Resource, usize)>,
    next_upload: AtomicU32,
}

// SAFETY: D3D12 objects are free-threaded; the upload buffers' mapped
// addresses are only written by the one use the ring hands each out to.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        make(device)
            .inspect_err(|e| tracing::warn!(error = %e, "gps line: its passes could not be made; the route is not drawn"))
            .ok()
    })
    .as_ref()
}

fn table(ranges: &[D3D12_DESCRIPTOR_RANGE]) -> D3D12_ROOT_PARAMETER {
    D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: ranges.len() as u32, pDescriptorRanges: ranges.as_ptr() },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    }
}

fn make(device: &ID3D12Device) -> windows::core::Result<Pass> {
    let host = crate::host::host().ok_or_else(windows::core::Error::empty)?;
    // The paint: constants (b0), a table of the depth's view (t0), the
    // segments (t1) and the painted buffer (u0) as root views.
    let depth_range = [D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: 1,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: 0,
    }];
    let paint_root = crate::host::root_signature_from_params(
        device,
        &[
            crate::host::root_param_constants(0, PAINT_CONSTANTS),
            table(&depth_range),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 1),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
        ],
    )?;
    let paint_source = format!("#define PAINT\n{SOURCE}");
    let code = crate::host::compile(&paint_source, s!("paint"), s!("cs_5_1"))?;
    // SAFETY: the description points at the live code and root signature through the call.
    let paint = unsafe {
        device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&paint_root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        })?
    };
    // The blend: constants (b0) and the painted buffer (u0).
    let blend_root = crate::host::root_signature_from_params(
        device,
        &[crate::host::root_param_constants(0, BLEND_CONSTANTS), crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)],
    )?;
    let blend_source = format!("#define BLEND\n{SOURCE}");
    let vs = crate::host::compile(&blend_source, s!("corner"), s!("vs_5_1"))?;
    let ps = crate::host::compile(&blend_source, s!("blend"), s!("ps_5_1"))?;
    let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    // SAFETY: plain heap creation and queries.
    let (views, cpu, gpu, step) = unsafe {
        let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: kind,
            NumDescriptors: VIEWS,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        })?;
        let cpu = views.GetCPUDescriptorHandleForHeapStart().ptr;
        let gpu = views.GetGPUDescriptorHandleForHeapStart().ptr;
        (views, cpu, gpu, device.GetDescriptorHandleIncrementSize(kind))
    };
    let mut uploads = Vec::with_capacity(UPLOADS);
    for _ in 0..UPLOADS {
        let (buffer, data) =
            host.upload_buffer(crate::hostmem::Pool::Upload, UPLOAD_BYTES).ok_or_else(windows::core::Error::empty)?;
        crate::host::name(&buffer, || "gps line: the route's segments".into());
        uploads.push((buffer, data as usize));
    }
    Ok(Pass {
        paint_root,
        paint,
        blend_root,
        vs,
        ps,
        blends: Mutex::default(),
        views,
        cpu,
        gpu,
        step,
        next_view: AtomicU32::new(0),
        uploads,
        next_upload: AtomicU32::new(0),
    })
}

/// The buffer the paint writes: a header whose first word names the area
/// with the newest band (written on the card after each paint), then
/// [`RING`] areas of `bytes` each, written in turn.
struct Painted {
    buffer: ID3D12Resource,
    bytes: u64,
}

/// The header before the areas (the shaders' `HEADER`).
const HEADER: u64 = 256;

static PAINTED: Mutex<Option<Painted>> = Mutex::new(None);
/// The last paint's width and height, packed; and how many paints there
/// were (0: none yet).
static LAST: AtomicU64 = AtomicU64::new(0);
static PAINTS: AtomicU64 = AtomicU64::new(0);
/// Paints whose camera record's axes were not the drawn ones (the log's check).
static AXES_DIFFER: AtomicU64 = AtomicU64::new(0);
/// The log's check of the timing: composites by how many paints came since
/// the composite before (0, 1, 2, more), and paints whose constants were the
/// paint's before (the same frame's).
static SINCE_LAST: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static SAME_CONSTANTS: AtomicU64 = AtomicU64::new(0);
static LAST_WORDS: Mutex<[f32; 16]> = Mutex::new([0.0; 16]);
/// The paints count at the last blend, and blends since a paint.
static BLENDED_AT: AtomicU64 = AtomicU64::new(0);
static STALE: AtomicU32 = AtomicU32::new(0);

/// The buffer a paint of `width` x `height` writes next (made or made
/// larger as needed; one it replaces is held by `list` until it has run),
/// and its index.
fn painted_buffer(list: &HostList, host: &crate::host::Host, width: u32, height: u32) -> Option<(ID3D12Resource, u64, u64)> {
    let bytes = (u64::from(width) * u64::from(height) * 4).next_multiple_of(256);
    let mut slot = PAINTED.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_none_or(|p| p.bytes < bytes) {
        let buffer = host.uav_buffer(crate::hostmem::Pool::FrameGen, HEADER + bytes * RING as u64)?;
        crate::host::name(&buffer, || "gps line: the painted band".into());
        if let Some(old) = slot.replace(Painted { buffer, bytes }) {
            list.keep(&old.buffer);
        }
    }
    let p = slot.as_ref()?;
    let which = PAINTS.load(Relaxed) % RING as u64;
    Some((p.buffer.clone(), which, p.bytes))
}

/// After the title's program that resolves the screen probes' light (it read
/// the scene's depth, in a layout a shader reads), with `view` the title's
/// view at (root parameter, dword of its table) of that dispatch's compute
/// roots: the band painted into a buffer of ours, from the depth and the
/// camera. True if anything was recorded (the title's state must be set
/// again).
/// Where the resolve's view constants are named: root parameter 1, dword
/// 216 of its table (a constant buffer view).
pub(crate) const VIEW_CONSTANTS: (u8, u32) = (1, 216);

/// The projection the title drew this frame's depth with, from the resolve's
/// view constants (`words`: 64 floats from their start): the view's axes
/// (as columns) in the first 12, then the projection, row-vector style, and
/// at 48 the camera's place negated. Taken only if the axes are the
/// camera's (`m`), the place lies near the camera record's and the
/// projection has the shape expected (reversed depth, `w = -z`): x and y
/// scales, the sub-pixel jitter in x and y (NDC), the depth terms `a` and
/// `b` (`d = b / away - a`) and the place the depth was drawn from.
pub(crate) fn drawn_projection(words: &[f32; 64], m: &[[f32; 4]; 4]) -> Option<Projection> {
    // The axes the depth was drawn with, as rows (right, up, back). While the
    // camera turns the record may already hold another frame's: the axes are
    // taken from the constants, only checked to be a rotation.
    let rows: [[f32; 3]; 3] = std::array::from_fn(|r| std::array::from_fn(|c| words[c * 4 + r]));
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let axes = (0..3).all(|i| {
        (0..3).all(|j| (dot(rows[i], rows[j]) - if i == j { 1.0 } else { 0.0 }).abs() < 2e-3)
    });
    let place = [-words[48], -words[49], -words[50]];
    let near = (words[51] - 1.0).abs() < 1e-4 && (0..3).all(|k| (place[k] - m[3][k]).abs() < 30.0);
    let p = &words[16..32];
    let shape = axes
        && near
        && p[0] > 0.0
        && p[5] > 0.0
        && (p[11] + 1.0).abs() < 1e-4
        && [p[1], p[2], p[3], p[4], p[6], p[7], p[12], p[13], p[15]].iter().all(|v| v.abs() < 1e-4)
        && p[8].abs() < 0.02
        && p[9].abs() < 0.02
        && p[14] > 0.0;
    shape.then(|| Projection { rows, scale: [p[0], p[5]], jitter: [p[8], p[9]], a: p[10], b: p[14], place })
}

/// A projection as [`drawn_projection`] gives it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Projection {
    /// The view's axes as rows: right, up, back.
    pub(crate) rows: [[f32; 3]; 3],
    pub(crate) scale: [f32; 2],
    pub(crate) jitter: [f32; 2],
    pub(crate) a: f32,
    pub(crate) b: f32,
    pub(crate) place: [f32; 3],
}

/// The resolve's view constants as [`drawn_projection`] reads them, from title memory.
pub(crate) fn view_constants(view: &impl Fn((u8, u32)) -> Option<View>) -> Option<[f32; 64]> {
    let Some(View::Constant(address, size)) = view(VIEW_CONSTANTS) else { return None };
    if address == 0 || size < 256 {
        return None;
    }
    let mut bytes = [0u8; 256];
    if !crate::host::read_title(address as *const u8, &mut bytes) {
        return None;
    }
    let mut words = [0f32; 64];
    for (w, b) in words.iter_mut().zip(bytes.chunks_exact(4)) {
        *w = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    }
    Some(words)
}

pub(crate) fn after_resolve(list: &HostList, view: impl Fn((u8, u32)) -> Option<View>) -> bool {
    if !wanted() || !HAS_ROUTE.load(Relaxed) {
        return false;
    }
    let Some(route) = ROUTE.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return false };
    let Some(camera) = crate::dlssfg::camera_now() else {
        once!("gps line: no camera from the title's viewport record; the route is not drawn");
        return false;
    };
    let Some(host) = crate::host::host() else { return false };
    let Some(pass) = pass(&host.device) else { return false };
    let Some(depth) = view(crate::ambient::DEPTH).as_ref().and_then(crate::ambient::texture) else {
        once!("gps line: the resolve's depth has no host texture; the route is not drawn");
        return false;
    };
    // SAFETY: a live texture.
    let desc = unsafe { depth.GetDesc() };
    let read = crate::ambient::depth_read(desc.Format);
    let readable = desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && desc.SampleDesc.Count == 1
        && desc.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 == 0;
    let Some(read) = read.filter(|_| readable) else {
        once!(format = desc.Format.0, "gps line: the resolve's depth is of another kind; the route is not drawn");
        return false;
    };
    let (width, height) = (desc.Width as u32, desc.Height);
    let m = camera.matrix;
    // The projection and place the depth was drawn with, read from the
    // resolve's view constants (with its jitter, and the field of view and
    // near plane the title changes while driving); else made from the
    // camera's record.
    let constants = view_constants(&view);
    if let Some(w) = &constants {
        // Axes and place of this paint against the one before.
        let key: [f32; 16] = std::array::from_fn(|i| if i < 12 { w[i] } else { w[48 + (i - 12)] });
        let mut last = LAST_WORDS.lock().unwrap_or_else(|e| e.into_inner());
        SAME_CONSTANTS.fetch_add(u64::from(*last == key), Relaxed);
        *last = key;
    }
    let drawn = constants.and_then(|w| drawn_projection(&w, &m));
    if drawn.is_none() {
        once!("gps line: the resolve's view constants are not as expected; the projection is made from the camera");
    }
    let at = drawn.map_or([m[3][0], m[3][1], m[3][2]], |p| p.place);
    let mode = mode();
    let segments = near_segments(&route.points, &route.turn, at, mode == 2 && !grid());
    if segments.is_empty() {
        return false;
    }
    let Some((painted, which, stride)) = painted_buffer(list, host, width, height) else {
        once!("gps line: no buffer for the band; the route is not drawn");
        return false;
    };
    // The segments into the next upload buffer of the ring.
    let (upload, data) = &pass.uploads[pass.next_upload.fetch_add(1, Relaxed) as usize % UPLOADS];
    let floats: Vec<f32> = segments.iter().flatten().flatten().copied().collect();
    // SAFETY: the mapped upload buffer holds UPLOAD_BYTES, and `floats` at
    // most SEGMENTS triples of four floats; the ring hands this one to no other
    // use until it has gone round.
    unsafe { std::ptr::copy_nonoverlapping(floats.as_ptr(), *data as *mut f32, floats.len()) };
    // The depth is reversed: `d = b / away - a`.
    let (near, far) = (camera.near.max(1e-3), camera.far);
    let made = |far: f32| if far.is_finite() && far > near { (near / (far - near), near * far / (far - near)) } else { (0.0, near) };
    let (a, b) = drawn.map_or_else(|| made(far), |p| (p.a, p.b));
    let tan_y = drawn.map_or_else(|| (camera.fov_degrees.to_radians() * 0.5).tan(), |p| 1.0 / p.scale[1]);
    let aspect = drawn.map_or(camera.aspect, |p| p.scale[1] / p.scale[0]);
    let jitter = drawn.map_or([0.0; 2], |p| p.jitter);
    let seconds = (started().elapsed().as_secs_f32()) % 3600.0;
    let rows = drawn.map_or_else(|| std::array::from_fn(|r| [m[r][0], m[r][1], m[r][2]]), |p| p.rows);
    if drawn.is_some() {
        // How often the record's axes were not the drawn ones (the camera turned in between).
        let differs = (0..3).any(|r| (0..3).any(|k| (rows[r][k] - m[r][k]).abs() >= 1e-3));
        let n = AXES_DIFFER.fetch_add(u64::from(differs), Relaxed) + u64::from(differs);
        if PAINTS.load(Relaxed) % 600 == 1 {
            let since: Vec<u64> = SINCE_LAST.iter().map(|c| c.load(Relaxed)).collect();
            tracing::debug!(
                paints = PAINTS.load(Relaxed),
                record_differed = n,
                same_constants = SAME_CONSTANTS.load(Relaxed),
                composites_by_paints_since = ?since,
                "gps line: the drawn axes taken"
            );
        }
    }
    let mut words = [0u32; PAINT_CONSTANTS as usize];
    for (row, r) in rows.iter().enumerate() {
        for k in 0..3 {
            words[row * 4 + k] = r[k].to_bits();
        }
    }
    for k in 0..3 {
        words[12 + k] = at[k].to_bits();
    }
    words[15] = seconds.to_bits();
    words[16] = tan_y.to_bits();
    words[17] = aspect.to_bits();
    words[18] = a.to_bits();
    words[19] = b.to_bits();
    words[20] = width;
    words[21] = height;
    words[22] = segments.len() as u32;
    words[23] = RANGE.to_bits();
    words[24] = u32::from(grid());
    words[25] = mode;
    words[26] = jitter[0].to_bits();
    words[27] = jitter[1].to_bits();
    words[28] = (HEADER + which * stride) as u32;
    let mut mark = words;
    mark[29] = which as u32 + 1;
    let slot = pass.next_view.fetch_add(1, Relaxed) % VIEWS;
    let cpu = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu + (slot * pass.step) as usize };
    let srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: read,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    };
    crate::cardzones::own(list, "layer: the gps route on the road (paint)");
    list.keep(&depth);
    list.keep(&painted);
    list.keep(upload);
    let l = &list.list;
    // SAFETY: an open list; a slot of our heap the ring hands out, written
    // with a view of the depth the title's program has just read (so it is
    // in a layout this view reads); our heap, root signature, pipeline and
    // buffers live as long as the process or are kept by the list;
    // constants of the root signature's count.
    unsafe {
        host.device.CreateShaderResourceView(&depth, Some(&srv), cpu);
        crate::shows::wrote(cpu, Some(&depth), "as the gps line's view of the depth");
        uav_barrier(l);
        l.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        l.SetComputeRootSignature(&pass.paint_root);
        l.SetComputeRoot32BitConstants(0, PAINT_CONSTANTS, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(slot * pass.step) });
        l.SetComputeRootShaderResourceView(2, upload.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(3, painted.GetGPUVirtualAddress());
        l.SetPipelineState(&pass.paint);
        l.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);
        uav_barrier(l);
        l.SetComputeRoot32BitConstants(0, PAINT_CONSTANTS, mark.as_ptr().cast(), 0);
        l.Dispatch(1, 1, 1);
        uav_barrier(l);
    }
    LAST.store((u64::from(width) << 8) | (u64::from(height) << 32), Relaxed);
    PAINTS.fetch_add(1, Relaxed);
    once!(width, height, segments = segments.len(), "gps line: the route painted (first time)");
    if grid() && PAINTS.load(Relaxed) % 120 == 1 {
        tracing::info!(
            camera = ?at,
            back = ?[m[2][0], m[2][1], m[2][2]],
            near = camera.near,
            far = camera.far,
            fov = camera.fov_degrees,
            aspect = camera.aspect,
            first = ?segments.first().map(|s| s[0]),
            "gps line: check"
        );
    }
    true
}

fn started() -> &'static std::time::Instant {
    static AT: OnceLock<std::time::Instant> = OnceLock::new();
    AT.get_or_init(std::time::Instant::now)
}

fn uav_barrier(list: &ID3D12GraphicsCommandList) {
    let barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
    // SAFETY: an open list; the barrier names no resource.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

/// Whether a draw is to be looked at for the composite: a paint is there to
/// blend (the draw path asks before every draw into one target).
pub(crate) fn pending() -> bool {
    PAINTS.load(Relaxed) != 0 && wanted() && HAS_ROUTE.load(Relaxed)
}

/// The target formats the blend takes, and the colour form each wants.
pub(crate) fn blend_format(format: DXGI_FORMAT) -> Option<(DXGI_FORMAT, bool)> {
    match format {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R10G10B10A2_UNORM => Some((format, false)),
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB | DXGI_FORMAT_R16G16B16A16_FLOAT => {
            Some((format, true))
        }
        _ => crate::host::swap_format(format).and_then(|f| (f != format).then(|| blend_format(f)).flatten()),
    }
}

fn blend_pipeline(host: &crate::host::Host, pass: &Pass, format: DXGI_FORMAT) -> Option<ID3D12PipelineState> {
    let mut made = pass.blends.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, p)) = made.iter().find(|m| m.0 == format.0) {
        return p.clone();
    }
    let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() };
    let mut blend = D3D12_BLEND_DESC::default();
    // Premultiplied: the colour carries its cover.
    blend.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
        BlendEnable: true.into(),
        SrcBlend: D3D12_BLEND_ONE,
        DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
        BlendOp: D3D12_BLEND_OP_ADD,
        SrcBlendAlpha: D3D12_BLEND_ZERO,
        DestBlendAlpha: D3D12_BLEND_ONE,
        BlendOpAlpha: D3D12_BLEND_OP_ADD,
        RenderTargetWriteMask: 0x7,
        ..Default::default()
    };
    let mut formats = [DXGI_FORMAT(0); 8];
    formats[0] = format;
    // SAFETY: the description points at live data through the call.
    let p = unsafe {
        let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&pass.blend_root),
            VS: code(&pass.vs[..]),
            PS: code(&pass.ps[..]),
            BlendState: blend,
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            RTVFormats: formats,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        host.device.CreateGraphicsPipelineState::<ID3D12PipelineState>(&desc)
    }
    .inspect_err(|e| tracing::warn!(error = %e, format = format.0, "gps line: no blend pipeline for this format"))
    .ok();
    made.push((format.0, p.clone()));
    p
}

/// Before a draw of `pipeline` into `target` alone (no depth): if it is the
/// title's interface composite into a texture it presents, the last paint
/// is blended into that texture first, bracketed by barriers from the
/// layout the texture is in at this point of the list to a target's and
/// back. True if anything was recorded (the title's state must be set
/// again).
pub(crate) fn before_composite(list: &HostList, target: This, pipeline: &HostPipeline, triangle: bool) -> bool {
    if !pending() || !triangle || !crate::hudless::is_composite(target, pipeline) {
        return false;
    }
    // A paint not renewed for some composites (the resolve stopped running,
    // or the route left the range) is not blended again.
    let paints = PAINTS.load(Relaxed);
    let before = BLENDED_AT.swap(paints, Relaxed);
    SINCE_LAST[(paints.wrapping_sub(before) as usize).min(3)].fetch_add(1, Relaxed);
    if before == paints {
        if STALE.fetch_add(1, Relaxed) >= 3 {
            return false;
        }
    } else {
        STALE.store(0, Relaxed);
    }
    let Some(texture) = crate::resource::host_resource(target) else { return false };
    let Some(host) = crate::host::host() else { return false };
    let Some(pass) = pass(&host.device) else { return false };
    // SAFETY: a live texture.
    let desc = unsafe { texture.GetDesc() };
    let Some((format, linear)) = blend_format(desc.Format) else {
        once!(format = desc.Format.0, "gps line: the presented texture's format is not blended into; the route is not drawn");
        return false;
    };
    let Some(pipeline) = blend_pipeline(host, pass, format) else { return false };
    let last = LAST.load(Relaxed);
    let (from_w, from_h) = (((last >> 8) & 0xFF_FFFF) as u32, (last >> 32) as u32);
    let Some((painted, stride)) = PAINTED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|p| (p.buffer.clone(), p.bytes)) else {
        return false;
    };
    let Some(host_texture) = crate::resource::host_copy(target) else { return false };
    let Some(layout) = list.layout_now(&host_texture) else {
        once!("gps line: the presented texture has more than one subresource; the route is not drawn");
        return false;
    };
    let (to_w, to_h) = (desc.Width as u32, desc.Height);
    let pq = format == DXGI_FORMAT_R10G10B10A2_UNORM && crate::hdr::hdr_active();
    let mut colour = COLOURS[(COLOUR.load(Relaxed) as usize).min(COLOURS.len() - 1)];
    if linear || pq {
        for c in &mut colour {
            *c = c.powf(2.2);
        }
    }
    if pq {
        // Linear light at the paper white's level, as PQ.
        let pq_of = |v: f32| {
            let (m1, m2, c1, c2, c3) = (0.159_301_76, 78.843_75, 0.835_937_5, 18.851_563, 18.687_5);
            let q = (v * crate::hdr::paper_white() / 10_000.0).clamp(0.0, 1.0).powf(m1);
            ((c1 + c2 * q) / (1.0 + c3 * q)).powf(m2)
        };
        for c in &mut colour {
            *c = pq_of(*c);
        }
    }
    let words = [
        from_w,
        from_h,
        to_w,
        to_h,
        colour[0].to_bits(),
        colour[1].to_bits(),
        colour[2].to_bits(),
        STRENGTH.load(Relaxed),
        stride as u32,
    ];
    let rtv_desc = D3D12_RENDER_TARGET_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_RENDER_TARGET_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_RTV { MipSlice: 0, PlaneSlice: 0 } },
    };
    let rtv = host.rtv(0, Some(texture), Some(&rtv_desc));
    crate::cardzones::own(list, "layer: the gps route on the road (blend)");
    let [to, back] = crate::barriers::around(texture, crate::barriers::WHOLE, layout, crate::barriers::ACCESS_RENDER_TARGET);
    let l = &list.list;
    // SAFETY: an open list; the target in a target's layout between the
    // barriers, viewed in a format of its family; our root signature,
    // pipeline and buffer live as long as the process or are kept by the
    // list; constants of the root signature's count.
    unsafe {
        uav_barrier(l);
        crate::barriers::record_textures(l, std::slice::from_ref(&to));
        l.SetGraphicsRootSignature(&pass.blend_root);
        l.SetPipelineState(&pipeline);
        l.SetGraphicsRoot32BitConstants(0, BLEND_CONSTANTS, words.as_ptr().cast(), 0);
        l.SetGraphicsRootUnorderedAccessView(1, painted.GetGPUVirtualAddress());
        l.OMSetRenderTargets(1, Some(&rtv), false, None);
        l.RSSetViewports(&[D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: to_w as f32,
            Height: to_h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]);
        l.RSSetScissorRects(&[RECT { left: 0, top: 0, right: to_w as i32, bottom: to_h as i32 }]);
        l.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY(4));
        l.DrawInstanced(3, 1, 0, 0);
        crate::barriers::record_textures(l, std::slice::from_ref(&back));
    }
    list.keep(&painted);
    list.hold(Box::new(host_texture));
    once!(from = ?[from_w, from_h], to = ?[to_w, to_h], format = format.0, layout, "gps line: the route blended under the interface (first time)");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_route_gets_its_lengths_and_none_is_none() {
        set_route(&[[0.0, 0.0, 0.0, 3.9], [3.0, 4.0, 0.0, 3.9], [3.0, 4.0, 12.0, 3.9]]);
        let r = ROUTE.lock().unwrap().clone().unwrap();
        assert_eq!(r.points.iter().map(|p| p[3]).collect::<Vec<_>>(), [17.0, 12.0, 0.0]);
        assert_eq!(r.turn.len(), 3);
        assert!(HAS_ROUTE.load(Relaxed));
        set_route(&[[1.0, 2.0, 3.0, 0.0]]);
        assert!(!HAS_ROUTE.load(Relaxed) && ROUTE.lock().unwrap().is_none());
    }

    #[test]
    fn the_drawn_projection_is_read_with_its_jitter() {
        // As the title's view constants were in a drive: the axes as columns,
        // then the projection with a jitter.
        let m = [[-0.914935, -0.403570, 0.005118, 0.0], [-0.009978, 0.035293, 0.999327, 0.0], [-0.403479, 0.914268, -0.036317, 0.0], [1.0, 2.0, 3.0, 1.0]];
        let mut w = [0f32; 64];
        for c in 0..3 {
            for r in 0..3 {
                w[c * 4 + r] = m[r][c];
            }
        }
        w[15] = 1.0;
        let p = [1.217362, 0.0, 0.0, 0.0, 0.0, 2.164199, 0.0, 0.0, -0.000383, -0.000194, 0.000015, -1.0, 0.0, 0.0, 0.05, 0.0];
        w[16..32].copy_from_slice(&p);
        w[48..52].copy_from_slice(&[-1.5, -2.0, -3.0, 1.0]);
        let got = drawn_projection(&w, &m).unwrap();
        let rows = std::array::from_fn(|r| [m[r][0], m[r][1], m[r][2]]);
        assert_eq!(
            got,
            Projection { rows, scale: [1.217362, 2.164199], jitter: [-0.000383, -0.000194], a: 0.000015, b: 0.05, place: [1.5, 2.0, 3.0] }
        );
        // The record turned on already (a frame later): the drawn axes are still taken.
        let mut turned = m;
        turned[0][0] = -0.9;
        turned[0][1] = -0.43;
        assert_eq!(drawn_projection(&w, &turned).unwrap().rows, rows);
        // A place far from the camera's: not taken.
        let mut far = w;
        far[48] = -500.0;
        assert!(drawn_projection(&far, &m).is_none());
        // Axes that are no rotation, or another shape: not taken.
        let mut skew = w;
        skew[0] = 0.5;
        assert!(drawn_projection(&skew, &m).is_none());
        w[27] = 1.0;
        assert!(drawn_projection(&w, &m).is_none());
    }

    #[test]
    fn a_cut_corner_is_rounded_along_the_roads() {
        // East along y = 0, a straight across the corner, then north along x = 15.
        let route = [[-20.0, 0.0, 1.0, 3.9], [0.0, 0.0, 1.0, 3.9], [15.0, 15.0, 2.0, 3.9], [15.0, 40.0, 2.0, 3.9]];
        let out = round_corners(&route);
        assert_eq!(out.len(), route.len() + CORNER_POINTS - 1);
        assert_eq!(out[0], route[0]);
        assert_eq!(out[1], route[1]);
        assert_eq!(*out.last().unwrap(), route[3]);
        // The curve's middle lies towards the corner (15, 0), off the straight's middle (7.5, 7.5).
        let mid = out[1 + CORNER_POINTS / 2];
        assert!(mid[0] > 10.0 && mid[1] < 5.0, "{mid:?}");
        assert!(mid[2] > 1.0 && mid[2] < 2.0);
        // A gentle road keeps its points.
        let gentle = [[0.0, 0.0, 0.0, 0.0], [10.0, 0.0, 0.0, 0.0], [20.0, 1.0, 0.0, 0.0], [30.0, 2.0, 0.0, 0.0]];
        assert_eq!(round_corners(&gentle), gentle);
        // Two bends opposite ways (a lane change): kept.
        let s_bend = [[0.0, 0.0, 0.0, 0.0], [10.0, 0.0, 0.0, 0.0], [20.0, 10.0, 0.0, 0.0], [30.0, 10.0, 0.0, 0.0]];
        assert_eq!(round_corners(&s_bend), s_bend);
    }

    #[test]
    fn only_segments_in_reach_are_painted_nearest_first() {
        let route: Vec<[f32; 4]> = (0..2000).map(|i| [i as f32 * 5.0, 0.0, 0.0, i as f32 * 5.0]).collect();
        let flat = vec![0.0f32; route.len()];
        let near = near_segments(&route, &flat, [0.0, 0.0, 0.0], false);
        assert!(!near.is_empty() && near.len() <= SEGMENTS);
        assert!(near.iter().all(|s| s[0][0] <= RANGE + 40.0));
        let far = near_segments(&route, &flat, [0.0, 5000.0, 0.0], false);
        assert!(far.is_empty());
        let dense: Vec<[f32; 4]> = (0..2000).map(|i| [(i % 2) as f32, i as f32 * 0.1, 0.0, 0.0]).collect();
        assert_eq!(near_segments(&dense, &vec![0.0; dense.len()], [0.0, 0.0, 0.0], false).len(), SEGMENTS);
        // Only at turns: nothing on a straight route.
        assert!(near_segments(&route, &flat, [0.0, 0.0, 0.0], true).is_empty());
    }

    #[test]
    fn a_turn_and_its_approach_are_found_and_a_straight_is_not() {
        // 100 m east, then 100 m north, a point every 5 m.
        let mut l: Vec<[f32; 4]> = (0..=20).map(|i| [i as f32 * 5.0, 0.0, 0.0, 0.0]).collect();
        l.extend((1..=20).map(|i| [100.0, i as f32 * 5.0, 0.0, 0.0]));
        let w = turn_weights(&l);
        let at = |x: f32, y: f32| w[l.iter().position(|p| p[0] == x && p[1] == y).unwrap()];
        assert_eq!(at(100.0, 0.0), 1.0, "the corner");
        assert_eq!(at(50.0, 0.0), 1.0, "50 m before it");
        assert_eq!(at(0.0, 0.0), 0.0, "100 m before it");
        assert_eq!(at(100.0, 10.0), 1.0, "10 m after it");
        assert_eq!(at(100.0, 50.0), 0.0, "50 m after it");
        let straight: Vec<[f32; 4]> = (0..40).map(|i| [i as f32 * 5.0, i as f32 * 0.5, 0.0, 0.0]).collect();
        assert!(turn_weights(&straight).iter().all(|&v| v == 0.0));
        assert!(turn_weights(&[]).is_empty() && turn_weights(&l[..1]) == [0.0]);
    }

    #[test]
    fn the_settings_are_kept_in_range() {
        assert_eq!(0.35f32.to_bits(), 0x3EB3_3333);
        ask_strength(7.0);
        assert_eq!(f32::from_bits(STRENGTH.load(Relaxed)), 1.0);
        ask_strength(0.35);
        ask_colour(99);
        assert_eq!(COLOUR.load(Relaxed) as usize, COLOURS.len() - 1);
        ask_colour(0);
        ask(5);
        assert_eq!(MODE.load(Relaxed), 2);
        ask(1);
    }

    #[test]
    fn the_formats_blended_into() {
        assert_eq!(blend_format(DXGI_FORMAT_R8G8B8A8_UNORM), Some((DXGI_FORMAT_R8G8B8A8_UNORM, false)));
        assert_eq!(blend_format(DXGI_FORMAT_R16G16B16A16_FLOAT), Some((DXGI_FORMAT_R16G16B16A16_FLOAT, true)));
        assert_eq!(blend_format(DXGI_FORMAT_R8G8B8A8_TYPELESS), Some((DXGI_FORMAT_R8G8B8A8_UNORM, false)));
        assert_eq!(blend_format(DXGI_FORMAT_D32_FLOAT), None);
    }

    #[test]
    #[cfg(windows)]
    fn the_passes_compile() {
        for (part, entry, target) in [("PAINT", s!("paint"), s!("cs_5_1")), ("BLEND", s!("corner"), s!("vs_5_1")), ("BLEND", s!("blend"), s!("ps_5_1"))] {
            let source = format!("#define {part}\n{SOURCE}");
            if let Err(e) = crate::host::compile(&source, entry, target) {
                panic!("{part}: {e}");
            }
        }
    }
}
