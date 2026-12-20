//! A depth of field of our own, for players who want one they can tune:
//! the focus distance (or Auto, what sits in the middle of the screen),
//! the strength (the largest blur, in per mille of the picture's height)
//! and the roughness (how abruptly things leave focus). Off by default
//! ([`ask_on`]); while it is on, the title's own depth of field is off
//! (`palmline_hle::dof`), so the two never stack.
//!
//! # Where it runs
//!
//! Two points of the frame, the ones the route on the road takes too
//! (`crate::gps_line`):
//! - after the title's program that resolves the screen probes' light
//!   (`crate::ambient`'s [`crate::ambient::Role::Resolve`]), which reads the
//!   scene's depth at the render size: that depth, in metres, is kept in a
//!   buffer of ours ([`after_resolve`]), and the Auto focus is taken from the
//!   middle of it ([`focus_target`]) and followed ([`follow`]);
//! - before the title's interface composite (the triangle that blends the
//!   interface over the frame in the texture it presents,
//!   `crate::hudless::INTERFACE_COMPOSITE`), the blur is put over that
//!   texture ([`before_composite`]). The picture there is the finished scene
//!   at the output size, after the title's temporal resolve and whichever
//!   upscaler answers (its own, DLSS, FSR, XeSS), and without the HUD, the
//!   menus, the map and the phone, which the composite draws over it. Frame
//!   generation's copy of the picture without the interface is taken after
//!   it (`crate::hudless`).
//!
//! # The passes
//!
//! - paint (compute, render size): the depth in metres, two pixels to a
//!   32-bit word, into one of two areas of the depth buffer, then the Auto
//!   focus from a 16 by 16 grid in the middle (the nearer [`FOCUS_QUANTILE`]
//!   of the distances, weighted to the centre), which also names the newest
//!   area in the buffer's header, in the card's order of work;
//! - prefilter (compute, half the output size): each 2x2 of the picture,
//!   decoded to linear light, weighted towards its nearest depth, with the
//!   circle of confusion of that depth;
//! - gather (compute, half size): a disc of samples as wide as the pixel's
//!   own circle or the nearest blur's, whichever is larger; a sample counts
//!   where its own circle reaches the pixel, and one behind the pixel no
//!   further than the pixel's own circle, so a sharp edge does not bleed
//!   into the blur behind it nor a blurred background over a sharp
//!   foreground; how much of the near field covers the pixel is kept too;
//! - composite (a triangle, output size): the blur taken up from the half
//!   size by the four nearest, weighted by how close their depth is to the
//!   pixel's (the full-size depth), blended over the picture by the pixel's
//!   own circle or the near field's cover, whichever is more. Where neither
//!   is, the pixel is left as it was.
//!
//! The depth is reversed (1 at the near plane, 0 at the far one or none):
//! `d = b / away - a`, with `a` and `b` the projection's from the resolve's
//! view constants (`crate::gps_line` `drawn_projection`), else from the
//! title's camera record, else a near plane of 5 cm and no far plane.
//!
//! The blur backs off as the view zooms in (aiming, binoculars, a scope,
//! the phone's camera): the strength asked for is multiplied by
//! [`zoom_factor`] of the vertical field of view the depth was drawn with,
//! eased over [`ZOOM_EASE_S`] ([`after_resolve`]).
//!
//! Plain HLSL compute and pixel shaders compiled by the system's compiler
//! (`crate::host::compile`, as the other passes of ours; Wine's
//! vkd3d-shader on Linux), no extension of any card maker's; the half-size
//! picture is packed by hand (no half-float intrinsics), and every buffer is
//! a raw one in unordered access, so the passes need no layout of their own.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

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

/// Near blur is this part of far blur at the same strength: a real lens
/// blurs what is nearer than the focus too, but a third-person camera has
/// the player's own character or car near it, and at the default strength
/// that stays under a pixel of a 4K picture.
pub const NEAR_RATIO: f32 = 0.2;

/// The Auto focus follows what is in the middle with this time constant, in
/// seconds, for a small change, so that it does not pump; a jump of `n`
/// doublings of the distance is followed `1 + n` times as fast, at most as
/// fast as [`FASTEST_S`] ([`follow`]).
pub const SETTLE_S: f32 = 0.3;
/// The shortest time constant of the Auto focus, in seconds.
pub const FASTEST_S: f32 = 0.1;

/// The Auto focus takes this quantile of the distances in the middle,
/// weighted to the centre ([`focus_target`]): nearer than their middle,
/// because a blur before the focus is [`NEAR_RATIO`] of one behind it, so
/// focusing a little near is the milder mistake; the sky only wins where
/// it fills more than this much of the middle less, and a thin thing only
/// where it fills this much.
pub const FOCUS_QUANTILE: f32 = 0.3;

/// The zoom: at and above this vertical field of view (degrees) the blur is
/// the strength asked for. The title's own views in play read 43 (first
/// person in a vehicle) to 54 (first person on foot), third person on foot
/// 49.6 (`palmline_hle::fov`); a wider one chosen in the settings stays at 1.
pub const ZOOM_FULL_DEG: f32 = 42.0;
/// At and below this vertical field of view (degrees) there is no blur:
/// binoculars, scopes and the phone's zoom read 20 and less, aiming over the
/// shoulder about 35 (between: a smooth step, [`zoom_factor`]).
pub const ZOOM_NONE_DEG: f32 = 30.0;
/// The zoom's factor follows the field of view with this time constant, in
/// seconds, so that a frame read without a projection cannot flicker it.
pub const ZOOM_EASE_S: f32 = 0.15;

/// The focus distances the settings offer, in metres (`palmline_game`'s
/// `dof_distance` choices): 1 to 500, about log-spaced.
pub const DISTANCE_RANGE: (f32, f32) = (1.0, 500.0);

/// The defaults, meant to be barely seen: off, Auto, 0.5 per mille (at most
/// about 1 pixel of a 4K picture, on what lies far behind the focus), 20 %
/// (a sharp zone of about -15 % to +20 % of the focus distance, then a soft
/// fall-off).
pub const DEFAULT_STRENGTH: f32 = 0.5;
pub const DEFAULT_ROUGHNESS: f32 = 0.2;
/// The most strength the settings take, per mille of the picture's height.
pub const MOST_STRENGTH: f32 = 15.0;

static ON: AtomicBool = AtomicBool::new(false);
/// The focus distance in metres (0: Auto), the strength in per mille and the
/// roughness from 0 to 1, as `f32` bits.
static DISTANCE: AtomicU32 = AtomicU32::new(0);
static STRENGTH: AtomicU32 = AtomicU32::new(0x3F00_0000);
static ROUGHNESS: AtomicU32 = AtomicU32::new(0x3E4C_CCCD);
/// The zoom's factor on the strength now, eased (`f32` bits; 1 at the start).
static ZOOM: AtomicU32 = AtomicU32::new(0x3F80_0000);

/// Switches the filter on or off (the settings); in effect at the next frame.
pub fn ask_on(on: bool) {
    if ON.swap(on, Relaxed) != on {
        tracing::info!("depth of field (ours): {}", if on { "on" } else { "off" });
        if on {
            warm_up();
        }
    }
}

/// Asks for a focus distance in metres; 0 (or anything below 1 m) is Auto.
pub fn ask_distance(metres: f32) {
    let m = if metres.is_finite() && metres >= DISTANCE_RANGE.0 { metres.min(DISTANCE_RANGE.1) } else { 0.0 };
    DISTANCE.store(m.to_bits(), Relaxed);
}

/// Asks for a strength, the largest blur's radius in per mille of the
/// picture's height, 0 to [`MOST_STRENGTH`].
pub fn ask_strength(per_mille: f32) {
    let s = if per_mille.is_finite() { per_mille.clamp(0.0, MOST_STRENGTH) } else { DEFAULT_STRENGTH };
    STRENGTH.store(s.to_bits(), Relaxed);
}

/// Asks for a roughness from 0 (a wide sharp zone, a soft roll-off) to 1 (a
/// narrow sharp zone that falls off hard).
pub fn ask_roughness(roughness: f32) {
    let r = if roughness.is_finite() { roughness.clamp(0.0, 1.0) } else { DEFAULT_ROUGHNESS };
    ROUGHNESS.store(r.to_bits(), Relaxed);
}

/// What the settings asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Asked {
    pub on: bool,
    /// Metres; 0 is Auto.
    pub distance: f32,
    /// Per mille of the picture's height.
    pub strength: f32,
    /// 0 to 1.
    pub roughness: f32,
}

pub fn asked() -> Asked {
    Asked {
        on: ON.load(Relaxed),
        distance: f32::from_bits(DISTANCE.load(Relaxed)),
        strength: f32::from_bits(STRENGTH.load(Relaxed)),
        roughness: f32::from_bits(ROUGHNESS.load(Relaxed)),
    }
}

/// Whether the filter runs: on, with a strength, and not given up.
pub fn wanted() -> bool {
    let a = asked();
    a.on && a.strength > 0.0 && GIVEN_UP.get().is_none()
}

/// What a strength and a roughness make of the circle of confusion, for a
/// picture `height` pixels high ([`coc`]; the shaders' `k_far`, `zone`,
/// `slope`, `shape`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lens {
    /// The far blur's largest radius, in output pixels.
    pub k_far: f32,
    /// The sharp zone: the defocus (`|1 - focus / distance|`) below which
    /// nothing blurs.
    pub zone: f32,
    /// How fast the blur rises past the sharp zone, per unit of defocus.
    pub slope: f32,
    /// The roll-off's shape: above 1 it eases in, 1 starts at once.
    pub shape: f32,
}

/// The lens of a strength in per mille of the picture's height and a
/// roughness from 0 to 1. A rough lens has a narrow sharp zone (1 % of the
/// focus distance either way) and reaches its full blur within about 14 %
/// of it, rising at once; a smooth one keeps a wide sharp zone (26 %) and
/// eases into a blur that reaches about 80 % of the full one only far
/// away.
pub fn lens(strength: f32, roughness: f32, height: u32) -> Lens {
    let r = roughness.clamp(0.0, 1.0);
    Lens {
        k_far: strength.clamp(0.0, MOST_STRENGTH) / 1000.0 * height as f32,
        zone: 0.01 + 0.25 * (1.0 - r) * (1.0 - r),
        slope: 1.2 + 6.8 * r,
        shape: 1.6 - 0.6 * r,
    }
}

/// The signed circle of confusion, in output pixels, of what lies `z`
/// metres away with the focus at `focus` metres: positive behind the focus
/// (at most `k_far`), negative before it (at most [`NEAR_RATIO`] of that).
/// The defocus `|1 - focus / z|` is the thin lens's: from 0 at the focus to
/// 1 at infinity behind it, and growing without bound before it. As the
/// shaders' `coc`.
pub fn coc(z: f32, focus: f32, lens: &Lens) -> f32 {
    let d = (1.0 - focus / z.max(0.01)).abs();
    let t = ((d - lens.zone) * lens.slope).clamp(0.0, 1.0);
    let g = if t > 0.0 { t.powf(lens.shape) } else { 0.0 };
    if z >= focus { lens.k_far * g } else { -lens.k_far * NEAR_RATIO * g }
}

/// The part of the way to what is in the middle the Auto focus goes in a
/// frame of `dt` seconds when that is `jump` doublings of the distance away
/// (either way): [`SETTLE_S`] as the time constant of a small change, `1 +
/// jump` times faster for a big one, never faster than [`FASTEST_S`];
/// whatever the frame rate. As the paint's `focus`.
pub fn follow(dt: f32, jump: f32) -> f32 {
    if !(dt.is_finite() && dt > 0.0) {
        return 1.0;
    }
    let rate = ((1.0 + jump.abs().min(100.0)) / SETTLE_S).min(1.0 / FASTEST_S);
    1.0 - (-dt * rate).exp()
}

/// What the Auto focus goes to, in metres, of the distances in the middle
/// with their weights (`(metres, weight)`): the [`FOCUS_QUANTILE`] of them
/// by weight, each taken between 0.5 m and 1 km (the sky is 1 km). As the
/// paint's `focus`.
pub fn focus_target(samples: &[(f32, f32)]) -> f32 {
    let mut s: Vec<(f32, f32)> = samples.iter().map(|&(z, w)| (z.clamp(0.5, 1000.0), w.max(0.0))).collect();
    s.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total: f32 = s.iter().map(|x| x.1).sum();
    let q = FOCUS_QUANTILE * total;
    let mut below = 0.0;
    for &(z, w) in &s {
        if below <= q && q < below + w {
            return z;
        }
        below += w;
    }
    s.last().map_or(10.0, |x| x.0)
}

/// The vertical field of view in degrees of a projection whose second
/// scale (`1 / tan(half the angle)`) is `scale_y`.
pub fn fov_of(scale_y: f32) -> f32 {
    (2.0 * (1.0 / scale_y).atan()).to_degrees()
}

/// The factor on the strength at a vertical field of view of `fov` degrees:
/// 1 at [`ZOOM_FULL_DEG`] and wider, 0 at [`ZOOM_NONE_DEG`] and narrower, a
/// smooth step between (no corner where a zoom starts or ends).
pub fn zoom_factor(fov: f32) -> f32 {
    if !fov.is_finite() {
        return 1.0;
    }
    let t = ((fov - ZOOM_NONE_DEG) / (ZOOM_FULL_DEG - ZOOM_NONE_DEG)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The zoom's factor now ([`after_resolve`] eases it).
pub fn zoom_now() -> f32 {
    f32::from_bits(ZOOM.load(Relaxed))
}

/// How many depths were kept with the vertical field of view in each 10
/// degrees (0-10, 10-20, ...; the last one also everything wider).
static FOV_SEEN: [AtomicU64; 14] = [const { AtomicU64::new(0) }; 14];

/// One step of the Auto focus from `was` towards `target` (metres), by
/// `follow` ([`follow`]), between their logarithms, as the paint's `focus`
/// takes it.
pub fn focus_step(was: f32, target: f32, follow: f32) -> f32 {
    let (a, b) = (was.max(1e-3).log2(), target.max(1e-3).log2());
    (a + (b - a) * follow.clamp(0.0, 1.0)).exp2()
}

/// The depth in metres of a reversed depth `d` with the projection's terms
/// `a` and `b` (`d = b / away - a`), at most 10 km (the sky); as the
/// shaders' `metres`.
pub fn metres(d: f32, a: f32, b: f32) -> f32 {
    (b / (d + a).max(1e-7)).min(10_000.0)
}

/// The terms `a` and `b` of a reversed depth drawn with the planes `near`
/// and `far` (metres; an infinite or missing far plane: `a` = 0).
pub fn depth_terms(near: f32, far: f32) -> (f32, f32) {
    let near = near.max(1e-3);
    if far.is_finite() && far > near { (near / (far - near), near * far / (far - near)) } else { (0.0, near) }
}

/// The projection's terms when neither the view constants nor the camera
/// record say them: a near plane of 5 cm (the title's, as its constants
/// were read in a drive) and no far plane.
const FALLBACK_TERMS: (f32, f32) = (0.0, 0.05);

/// The part of the picture's height, either way from the middle, the Auto
/// focus looks at.
const CENTRE: f32 = 0.03;

/// Why the filter was given up for the run.
static GIVEN_UP: OnceLock<String> = OnceLock::new();

fn give_up(why: String) {
    if GIVEN_UP.set(why.clone()).is_ok() {
        tracing::warn!("depth of field (ours): given up for the run, the picture is left as the title draws it: {why}");
    }
}

const SOURCE: &str = r#"
cbuffer Set : register(b0) {
    uint out_w; uint out_h; uint half_w; uint half_h;
    uint depth_w; uint depth_h; uint area; uint mode;
    float depth_a; float depth_b; float focus_set; float k_far;
    float near_ratio; float zone; float slope; float shape;
    float dt; float centre; float settle; float fastest;
};
// The header (the newest depth's area and size, the Auto focus), then two
// areas of depth in metres, two pixels to a word (u0); the picture at half
// size with its circle (u1); its blur with the near field's cover (u2).
RWByteAddressBuffer depths : register(u0);
RWStructuredBuffer<uint2> halves : register(u1);
RWStructuredBuffer<uint2> blurred : register(u2);

static const uint H_AREA = 0;
static const uint H_W = 4;
static const uint H_H = 8;
static const uint H_FOCUS = 12;
static const uint H_HAS_FOCUS = 16;
static const uint H_TARGET = 20;

// Metres in 16 bits, between their logarithms: 1 cm to 10 km.
uint pack_depth(float z) { return uint(saturate(log2(max(z, 0.01) / 0.01) / 20.0) * 65535.0 + 0.5); }
float unpack_depth(uint q) { return exp2(float(q) / 65535.0 * 20.0) * 0.01; }

#ifdef PAINT
Texture2D<float> depth : register(t0);
float metres(float d) { return min(depth_b / max(d + depth_a, 1e-7), 10000.0); }

[numthreads(8, 8, 1)]
void paint(uint3 id : SV_DispatchThreadID) {
    uint pw = (depth_w + 1) / 2;
    if (id.x >= pw || id.y >= depth_h) {
        return;
    }
    int2 p = int2(id.x * 2, id.y);
    float z0 = metres(depth.Load(int3(p, 0)));
    float z1 = metres(depth.Load(int3(min(p.x + 1, int(depth_w) - 1), p.y, 0)));
    depths.Store(area + (id.y * pw + id.x) * 4, pack_depth(z0) | (pack_depth(z1) << 16));
}

groupshared float2 samples[256];
groupshared float chosen;

static const float QUANTILE = 0.3;

// The Auto focus: what lies in the middle, the nearer QUANTILE of the
// distances by their weights (to the centre), so neither the sky nor a thin
// thing takes it unless it fills the middle (`focus_target` in the Rust
// source); followed from the focus before, faster the further it jumps
// (`follow`); and the newest area named, after the paint, in the card's
// order of work.
[numthreads(16, 16, 1)]
void focus(uint3 t : SV_GroupThreadID, uint i : SV_GroupIndex) {
    float2 o = (float2(t.xy) + 0.5) / 16.0 * 2.0 - 1.0;
    float2 size = float2(depth_w, depth_h);
    int2 p = clamp(int2(size * 0.5 + o * centre * size.y), int2(0, 0), int2(size) - 1);
    float own = log2(clamp(metres(depth.Load(int3(p, 0))), 0.5, 1000.0));
    float w = exp(-2.0 * dot(o, o));
    samples[i] = float2(own, w);
    if (i == 0) {
        chosen = -100.0;
    }
    GroupMemoryBarrierWithGroupSync();
    // The weight of the samples before this one in the order of distance
    // (the same distance: by place), and of all of them.
    float below = 0.0;
    float total = 0.0;
    for (uint j = 0; j < 256; j++) {
        float2 s = samples[j];
        total += s.y;
        if (s.x < own || (s.x == own && j < i)) {
            below += s.y;
        }
    }
    float q = QUANTILE * total;
    if (below <= q && q < below + w) {
        chosen = own;
    }
    GroupMemoryBarrierWithGroupSync();
    if (i == 0) {
        // None (a rounding between the threads' sums): the middle sample.
        float target = chosen > -50.0 ? chosen : samples[136].x;
        float was = asfloat(depths.Load(H_FOCUS));
        bool has = depths.Load(H_HAS_FOCUS) != 0 && was > 0.0;
        float jump = has ? abs(target - log2(was)) : 0.0;
        float rate = min((1.0 + min(jump, 100.0)) / settle, 1.0 / fastest);
        float follow = dt > 0.0 ? 1.0 - exp(-dt * rate) : 0.0;
        float now = has ? lerp(log2(was), target, follow) : target;
        depths.Store(H_FOCUS, asuint(exp2(now)));
        depths.Store(H_HAS_FOCUS, 1u);
        depths.Store(H_TARGET, asuint(exp2(target)));
        depths.Store(H_AREA, area);
        depths.Store(H_W, depth_w);
        depths.Store(H_H, depth_h);
    }
}
#else

static uint dw;
static uint dh;
static uint dbase;

void load_header() {
    dw = depths.Load(H_W);
    dh = depths.Load(H_H);
    dbase = depths.Load(H_AREA);
}

// The depth in metres at a place of the output (pixel centres at .5).
float depth_at(float2 at) {
    int2 p = clamp(int2(at * float2(dw, dh) / float2(out_w, out_h)), int2(0, 0), int2(dw, dh) - 1);
    uint pw = (dw + 1) / 2;
    uint word = depths.Load(dbase + (uint(p.y) * pw + uint(p.x) / 2) * 4);
    return unpack_depth((p.x & 1) != 0 ? word >> 16 : word & 0xffff);
}

float focus_now() {
    if (focus_set > 0.0) {
        return focus_set;
    }
    float f = asfloat(depths.Load(H_FOCUS));
    return depths.Load(H_HAS_FOCUS) != 0 && f > 0.0 ? f : 10.0;
}

// The signed circle of confusion in output pixels: behind the focus up to
// k_far, before it up to near_ratio of that (`coc` in the Rust source).
float coc(float z, float f) {
    float d = abs(1.0 - f / max(z, 0.01));
    float t = saturate((d - zone) * slope);
    float g = t > 0.0 ? pow(t, shape) : 0.0;
    return z >= f ? k_far * g : -k_far * near_ratio * g;
}

// The picture's encoding: 0 linear (float, or an sRGB view), 1 gamma 2.2,
// 2 PQ (linear 1.0 is 100 nits).
float3 decode(float3 c) {
    if (mode == 1) {
        return pow(max(c, 0.0), 2.2);
    }
    if (mode == 2) {
        float3 e = pow(saturate(c), 1.0 / 78.84375);
        return pow(max(e - 0.8359375, 0.0) / (18.8515625 - 18.6875 * e), 1.0 / 0.1593017578) * 100.0;
    }
    return c;
}

float3 encode(float3 c) {
    if (mode == 1) {
        return pow(max(c, 0.0), 1.0 / 2.2);
    }
    if (mode == 2) {
        float3 y = pow(saturate(c / 100.0), 0.1593017578);
        return pow((0.8359375 + 18.8515625 * y) / (1.0 + 18.6875 * y), 78.84375);
    }
    return c;
}

// Colour in 16 bits a channel, between logarithms (2^-16 to 2^10); the
// circle in 1/256 pixels around 32768.
uint pack_colour(float v) { return v > 0.0 ? uint(saturate((log2(v) + 16.0) / 26.0) * 65535.0 + 0.5) : 0u; }
float unpack_colour(uint q) { return q == 0 ? 0.0 : exp2(float(q) / 65535.0 * 26.0 - 16.0); }
uint2 pack(float3 c, uint last) {
    return uint2(pack_colour(c.r) | (pack_colour(c.g) << 16), pack_colour(c.b) | (min(last, 65535u) << 16));
}
float3 colour_of(uint2 v) { return float3(unpack_colour(v.x & 0xffff), unpack_colour(v.x >> 16), unpack_colour(v.y & 0xffff)); }
uint pack_coc(float c) { return uint(clamp(c * 256.0 + 32768.0, 0.0, 65535.0) + 0.5); }
float coc_of(uint2 v) { return (float(v.y >> 16) - 32768.0) / 256.0; }
float last_of(uint2 v) { return float(v.y >> 16) / 65535.0; }

#ifdef PREFILTER
Texture2D<float4> picture : register(t0);

[numthreads(8, 8, 1)]
void prefilter(uint3 id : SV_DispatchThreadID) {
    if (id.x >= half_w || id.y >= half_h) {
        return;
    }
    load_header();
    uint at = id.y * half_w + id.x;
    int2 last = int2(out_w, out_h) - 1;
    if (dw == 0 || dh == 0) {
        halves[at] = pack(decode(picture.Load(int3(min(int2(id.xy * 2), last), 0)).rgb), pack_coc(0.0));
        return;
    }
    float f = focus_now();
    float3 c[4];
    float z[4];
    float near = 1e9;
    [unroll]
    for (uint k = 0; k < 4; k++) {
        int2 p = min(int2(id.xy * 2 + uint2(k & 1, k >> 1)), last);
        c[k] = decode(picture.Load(int3(p, 0)).rgb);
        z[k] = depth_at(float2(p) + 0.5);
        near = min(near, z[k]);
    }
    float3 sum = 0.0;
    float ws = 0.0;
    [unroll]
    for (uint j = 0; j < 4; j++) {
        float w = 1.0 / (1.0 + 8.0 * abs(z[j] - near) / near);
        sum += c[j] * w;
        ws += w;
    }
    halves[at] = pack(sum / ws, pack_coc(coc(near, f) * 0.5));
}
#endif

#ifdef GATHER
[numthreads(8, 8, 1)]
void gather(uint3 id : SV_DispatchThreadID) {
    if (id.x >= half_w || id.y >= half_h) {
        return;
    }
    uint at = id.y * half_w + id.x;
    uint2 v0 = halves[at];
    float3 c0 = colour_of(v0);
    float k0 = coc_of(v0);
    float reach = max(abs(k0), k_far * near_ratio * 0.5);
    if (reach < 0.5) {
        blurred[at] = pack(c0, 0u);
        return;
    }
    uint n = uint(clamp(ceil(reach * reach * 0.8) + 6.0, 8.0, 128.0));
    float3 sum = c0;
    float ws = 1.0;
    float near = 0.0;
    int2 most = int2(half_w, half_h) - 1;
    for (uint i = 0; i < n; i++) {
        float r = reach * sqrt((float(i) + 0.5) / float(n));
        float a = float(i) * 2.39996323;
        int2 q = clamp(int2(id.xy) + int2(round(float2(cos(a), sin(a)) * r)), int2(0, 0), most);
        uint2 v = halves[q.y * half_w + q.x];
        float k = coc_of(v);
        float rs = abs(k);
        // Behind the pixel: no further than the pixel's own circle.
        if (k > k0) {
            rs = min(rs, abs(k0));
        }
        float w = saturate(rs - r + 1.0);
        sum += colour_of(v) * w;
        ws += w;
        if (k < -0.5) {
            near += w;
        }
    }
    float cover = saturate(near / float(n) * 1.5);
    blurred[at] = pack(sum / ws, uint(cover * 65535.0 + 0.5));
}
#endif

#ifdef COMPOSITE
float4 corner(uint i : SV_VertexID) : SV_Position {
    return float4(float(i & 1) * 4.0 - 1.0, float(i >> 1) * 4.0 - 1.0, 0.0, 1.0);
}

float4 composite(float4 at : SV_Position) : SV_Target {
    load_header();
    if (dw == 0 || dh == 0) {
        discard;
    }
    float f = focus_now();
    float z = depth_at(at.xy);
    float own = saturate((abs(coc(z, f)) - 0.5) / 1.5);
    float2 s = at.xy * 0.5 - 0.5;
    int2 i0 = int2(floor(s));
    float2 fr = s - float2(i0);
    int2 most = int2(half_w, half_h) - 1;
    float3 sum = 0.0;
    float cover = 0.0;
    float ws = 0.0;
    [unroll]
    for (uint k = 0; k < 4; k++) {
        int2 o = int2(k & 1, k >> 1);
        int2 q = clamp(i0 + o, int2(0, 0), most);
        float2 b = float2(o.x != 0 ? fr.x : 1.0 - fr.x, o.y != 0 ? fr.y : 1.0 - fr.y);
        float zq = depth_at(float2(q) * 2.0 + 1.0);
        float w = (b.x * b.y + 1e-3) / (0.02 + abs(zq - z) / z);
        uint2 v = blurred[q.y * half_w + q.x];
        sum += colour_of(v) * w;
        cover += last_of(v) * w;
        ws += w;
    }
    float blend = max(own, cover / ws);
    if (blend < 0.004) {
        discard;
    }
    return float4(encode(sum / ws) * blend, blend);
}
#endif
#endif
"#;

/// The constants' 32-bit values (`Set`).
const CONSTANTS: u32 = 20;

/// The header before the depth's areas (the shaders' `H_*`).
const HEADER: u64 = 256;

/// Views in our heap, used as a ring: a paint and a prefilter write one each
/// (the title's depth, the picture), which lasts until its list has run.
const VIEWS: u32 = 64;

struct Pass {
    root: ID3D12RootSignature,
    paint: ID3D12PipelineState,
    focus: ID3D12PipelineState,
    prefilter: ID3D12PipelineState,
    gather: ID3D12PipelineState,
    vs: Vec<u8>,
    ps: Vec<u8>,
    /// Composite pipelines by target format.
    composites: Mutex<Vec<(i32, Option<ID3D12PipelineState>)>>,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next_view: AtomicU32,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| make(device).map_err(|e| give_up(format!("its passes could not be made ({e})"))).ok()).as_ref()
}

/// The passes made ahead of the first frame that needs them, on a thread of
/// their own (the compiler takes a moment), where the device is there.
fn warm_up() {
    if crate::host::host().is_none() {
        return;
    }
    let _ = std::thread::Builder::new().name("dof-warm-up".into()).spawn(|| {
        if let Some(host) = crate::host::host() {
            let _ = pass(&host.device);
        }
    });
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

/// The parts of [`SOURCE`]: its define, the entry and the target.
const PARTS: [(&str, &str, &str); 6] = [
    ("PAINT", "paint", "cs_5_1"),
    ("PAINT", "focus", "cs_5_1"),
    ("PREFILTER", "prefilter", "cs_5_1"),
    ("GATHER", "gather", "cs_5_1"),
    ("COMPOSITE", "corner", "vs_5_1"),
    ("COMPOSITE", "composite", "ps_5_1"),
];

fn compiled((part, entry, target): (&str, &str, &str)) -> windows::core::Result<Vec<u8>> {
    let source = format!("#define {part}\n{SOURCE}");
    let entry = std::ffi::CString::new(entry).map_err(|_| windows::core::Error::empty())?;
    let target = std::ffi::CString::new(target).map_err(|_| windows::core::Error::empty())?;
    crate::host::compile(&source, windows::core::PCSTR(entry.as_ptr().cast()), windows::core::PCSTR(target.as_ptr().cast()))
}

fn make(device: &ID3D12Device) -> windows::core::Result<Pass> {
    // Constants (b0), a table of one view (t0: the title's depth or the
    // picture), the three buffers (u0 to u2) as root views; one root
    // signature for the compute passes and the composite.
    let one = [D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: 1,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: 0,
    }];
    let root = crate::host::root_signature_from_params(
        device,
        &[
            crate::host::root_param_constants(0, CONSTANTS),
            table(&one),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 1),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 2),
        ],
    )?;
    let compute = |code: Vec<u8>| -> windows::core::Result<ID3D12PipelineState> {
        // SAFETY: the description points at the live code and root signature through the call.
        unsafe {
            device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })
        }
    };
    let paint = compute(compiled(PARTS[0])?)?;
    let focus = compute(compiled(PARTS[1])?)?;
    let prefilter = compute(compiled(PARTS[2])?)?;
    let gather = compute(compiled(PARTS[3])?)?;
    let vs = compiled(PARTS[4])?;
    let ps = compiled(PARTS[5])?;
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
    tracing::info!("depth of field (ours): passes made");
    Ok(Pass {
        root,
        paint,
        focus,
        prefilter,
        gather,
        vs,
        ps,
        composites: Mutex::default(),
        views,
        cpu,
        gpu,
        step,
        next_view: AtomicU32::new(0),
    })
}

fn composite_pipeline(device: &ID3D12Device, pass: &Pass, format: DXGI_FORMAT) -> Option<ID3D12PipelineState> {
    let mut made = pass.composites.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, p)) = made.iter().find(|m| m.0 == format.0) {
        return p.clone();
    }
    let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() };
    let mut blend = D3D12_BLEND_DESC::default();
    // Premultiplied: the blur carries its share; the target's alpha is kept.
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
            pRootSignature: std::mem::transmute_copy(&pass.root),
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
        device.CreateGraphicsPipelineState::<ID3D12PipelineState>(&desc)
    }
    .inspect_err(|e| tracing::warn!(error = %e, format = format.0, "depth of field (ours): no composite for this format"))
    .ok();
    made.push((format.0, p.clone()));
    p
}

/// The depth buffer: the header, then two areas of `area` bytes each, the
/// paints' in turn.
struct Depths {
    buffer: ID3D12Resource,
    area: u64,
}

static DEPTHS: Mutex<Option<Depths>> = Mutex::new(None);

/// The half-size picture and its blur, for an output of `size`.
struct Halves {
    size: [u32; 2],
    halves: ID3D12Resource,
    blurred: ID3D12Resource,
}

static HALVES: Mutex<Option<Halves>> = Mutex::new(None);

/// Paints since the start; the paints count at the last composite, and
/// composites since a paint.
static PAINTS: AtomicU64 = AtomicU64::new(0);
static APPLIED_AT: AtomicU64 = AtomicU64::new(0);
static STALE: AtomicU32 = AtomicU32::new(0);
/// Composites by how many paints came since the one before (0, 1, 2,
/// more), for the log's check that the depth is the frame's.
static SINCE_LAST: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static COMPOSITES: AtomicU64 = AtomicU64::new(0);
/// The time of the last paint, in milliseconds of `crate::host::now_ms`.
static LAST_PAINT_MS: AtomicU64 = AtomicU64::new(0);

fn uav_barrier(list: &ID3D12GraphicsCommandList) {
    let barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
    // SAFETY: an open list; the barrier names no resource.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

/// The depth buffer for a paint of `width` x `height` (made, or made anew
/// for another size; one it replaces is held by `list` until it has run).
fn depth_buffer(list: &HostList, host: &crate::host::Host, width: u32, height: u32) -> Option<(ID3D12Resource, u64)> {
    let area = (u64::from(width.div_ceil(2)) * u64::from(height) * 4).next_multiple_of(256);
    let mut slot = DEPTHS.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_none_or(|d| d.area != area) {
        let buffer = host.uav_buffer(crate::hostmem::Pool::FrameGen, HEADER + 2 * area)?;
        crate::host::name(&buffer, || "depth of field (ours): the depth in metres".into());
        if let Some(old) = slot.replace(Depths { buffer, area }) {
            list.keep(&old.buffer);
        }
    }
    let d = slot.as_ref()?;
    Some((d.buffer.clone(), d.area))
}

/// The half-size buffers for an output of `width` x `height`.
fn half_buffers(list: &HostList, host: &crate::host::Host, width: u32, height: u32) -> Option<(ID3D12Resource, ID3D12Resource)> {
    let size = [width.div_ceil(2), height.div_ceil(2)];
    let mut slot = HALVES.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_none_or(|h| h.size != size) {
        let bytes = u64::from(size[0]) * u64::from(size[1]) * 8;
        let halves = host.uav_buffer(crate::hostmem::Pool::FrameGen, bytes)?;
        let blurred = host.uav_buffer(crate::hostmem::Pool::FrameGen, bytes)?;
        crate::host::name(&halves, || "depth of field (ours): the picture at half size".into());
        crate::host::name(&blurred, || "depth of field (ours): its blur".into());
        if let Some(old) = slot.replace(Halves { size, halves, blurred }) {
            list.keep(&old.halves);
            list.keep(&old.blurred);
        }
        once!(size = ?[width, height], "depth of field (ours): buffers made for the output's size (first time)");
    }
    let h = slot.as_ref()?;
    Some((h.halves.clone(), h.blurred.clone()))
}

/// The constants as the shaders' `Set` takes them.
#[derive(Clone, Copy, Default)]
struct Set {
    out: [u32; 2],
    half: [u32; 2],
    depth: [u32; 2],
    area: u32,
    mode: u32,
    depth_terms: (f32, f32),
    focus: f32,
    lens: Option<Lens>,
    /// Seconds since the depth before (the Auto focus's step).
    dt: f32,
}

impl Set {
    fn words(&self) -> [u32; CONSTANTS as usize] {
        let lens = self.lens.unwrap_or(Lens { k_far: 0.0, zone: 0.0, slope: 0.0, shape: 1.0 });
        [
            self.out[0],
            self.out[1],
            self.half[0],
            self.half[1],
            self.depth[0],
            self.depth[1],
            self.area,
            self.mode,
            self.depth_terms.0.to_bits(),
            self.depth_terms.1.to_bits(),
            self.focus.to_bits(),
            lens.k_far.to_bits(),
            NEAR_RATIO.to_bits(),
            lens.zone.to_bits(),
            lens.slope.to_bits(),
            lens.shape.to_bits(),
            self.dt.to_bits(),
            CENTRE.to_bits(),
            SETTLE_S.to_bits(),
            FASTEST_S.to_bits(),
        ]
    }
}

/// After the title's program that resolves the screen probes' light (it
/// read the scene's depth, in a layout a shader reads), with `view` the
/// title's view at (root parameter, dword of its table) of that dispatch's
/// compute roots: the depth in metres kept, and the Auto focus taken. True
/// if anything was recorded (the title's state must be set again).
pub(crate) fn after_resolve(list: &HostList, view: impl Fn((u8, u32)) -> Option<View>) -> bool {
    if !wanted() {
        return false;
    }
    let Some(host) = crate::host::host() else { return false };
    let Some(pass) = pass(&host.device) else { return false };
    let Some(depth) = view(crate::ambient::DEPTH).as_ref().and_then(crate::ambient::texture) else {
        once!("depth of field (ours): the resolve's depth has no host texture; nothing is blurred");
        return false;
    };
    // SAFETY: a live texture.
    let desc = unsafe { depth.GetDesc() };
    let readable = desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && desc.SampleDesc.Count == 1
        && desc.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 == 0;
    let Some(read) = crate::ambient::depth_read(desc.Format).filter(|_| readable) else {
        once!(format = desc.Format.0, "depth of field (ours): the resolve's depth is of another kind; nothing is blurred");
        return false;
    };
    let (width, height) = (desc.Width as u32, desc.Height);
    // The projection the depth was drawn with: from the resolve's view
    // constants, else the camera record's planes, else a guess.
    let camera = crate::dlssfg::camera_now();
    let drawn = camera
        .as_ref()
        .and_then(|c| crate::gps_line::view_constants(&view).and_then(|w| crate::gps_line::drawn_projection(&w, &c.matrix)));
    let terms = match (&drawn, &camera) {
        (Some(p), _) => (p.a, p.b),
        (None, Some(c)) => {
            once!("depth of field (ours): the projection is made from the camera record's planes");
            depth_terms(c.near, c.far)
        }
        (None, None) => {
            once!("depth of field (ours): no camera; a near plane of 5 cm is taken for the distances");
            FALLBACK_TERMS
        }
    };
    let Some((buffer, area)) = depth_buffer(list, host, width, height) else {
        give_up("no buffer for the depth".to_owned());
        return false;
    };
    let which = PAINTS.load(Relaxed) % 2;
    let now = crate::host::now_ms();
    let last = LAST_PAINT_MS.swap(now, Relaxed);
    let dt = match now.saturating_sub(last) {
        // The first, or after a pause: at once.
        dt if last == 0 || dt > 1000 => 10.0,
        dt => dt as f32 / 1000.0,
    };
    // The zoom: the vertical field of view the depth was drawn with, else
    // the camera record's; without either the factor stays as it was.
    let fov = drawn
        .as_ref()
        .map(|p| fov_of(p.scale[1]))
        .or_else(|| camera.as_ref().map(|c| c.fov_degrees))
        .filter(|f| f.is_finite() && *f > 1.0 && *f < 170.0);
    if let Some(fov) = fov {
        let was = zoom_now();
        let ease = 1.0 - (-dt / ZOOM_EASE_S).exp();
        let zoom = was + (zoom_factor(fov) - was) * ease;
        ZOOM.store(zoom.to_bits(), Relaxed);
        FOV_SEEN[((fov / 10.0) as usize).min(FOV_SEEN.len() - 1)].fetch_add(1, Relaxed);
        if (was >= 0.5) != (zoom >= 0.5) {
            tracing::info!(fov, zoom, "depth of field (ours): {}", if zoom < 0.5 { "the view zooms in, the blur backs off" } else { "the view is wide again, the blur is back" });
        }
    }
    let set = Set {
        depth: [width, height],
        area: (HEADER + which * area) as u32,
        depth_terms: terms,
        dt,
        ..Default::default()
    };
    let words = set.words();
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
    crate::cardzones::own(list, "layer: depth of field (ours), the depth");
    #[cfg(feature = "diagnostics")]
    list.note_op(|| "depth of field (ours): the depth in metres and the Auto focus".to_owned());
    list.keep(&depth);
    list.keep(&buffer);
    let l = &list.list;
    // SAFETY: an open list; a slot of our heap the ring hands out, written
    // with a view of the depth the title's program has just read (so it is
    // in a layout this view reads); our heap, root signature, pipelines and
    // buffer live as long as the process or are kept by the list; constants
    // of the root signature's count.
    unsafe {
        host.device.CreateShaderResourceView(&depth, Some(&srv), cpu);
        crate::shows::wrote(cpu, Some(&depth), "as the depth of field's view of the depth");
        let address = buffer.GetGPUVirtualAddress();
        uav_barrier(l);
        l.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, CONSTANTS, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(slot * pass.step) });
        l.SetComputeRootUnorderedAccessView(2, address);
        l.SetComputeRootUnorderedAccessView(3, address);
        l.SetComputeRootUnorderedAccessView(4, address);
        l.SetPipelineState(&pass.paint);
        l.Dispatch(width.div_ceil(2).div_ceil(8), height.div_ceil(8), 1);
        uav_barrier(l);
        l.SetPipelineState(&pass.focus);
        l.Dispatch(1, 1, 1);
        uav_barrier(l);
    }
    PAINTS.fetch_add(1, Relaxed);
    once!(width, height, a = terms.0, b = terms.1, drawn = drawn.is_some(), "depth of field (ours): the depth kept (first time)");
    true
}

/// Whether a draw is to be looked at for the composite: the filter runs and
/// a depth was kept (the draw path asks before every draw into one target).
pub(crate) fn pending() -> bool {
    PAINTS.load(Relaxed) != 0 && wanted()
}

/// The picture's encoding the shaders' `mode` names, for a target viewed in
/// a linear form (float, or an sRGB view) or not, and on an HDR10 output.
fn encoding(linear: bool, pq: bool) -> u32 {
    if linear {
        0
    } else if pq {
        2
    } else {
        1
    }
}

/// Before a draw of `pipeline` into `target` alone (no depth): if it is the
/// title's interface composite into a texture it presents, the blur is put
/// over that texture first (module comment), bracketed by barriers from the
/// layout the texture is in at this point of the list to a shader's read and
/// a target's, and back. True if anything was recorded (the title's state
/// must be set again).
pub(crate) fn before_composite(list: &HostList, target: This, pipeline: &HostPipeline, triangle: bool) -> bool {
    if !pending() || !triangle || !crate::hudless::is_composite(target, pipeline) {
        return false;
    }
    // A depth not renewed for some composites (the world is not drawn: a
    // loading screen) is not blurred with.
    let paints = PAINTS.load(Relaxed);
    let before = APPLIED_AT.swap(paints, Relaxed);
    SINCE_LAST[(paints.wrapping_sub(before) as usize).min(3)].fetch_add(1, Relaxed);
    if before == paints {
        if STALE.fetch_add(1, Relaxed) >= 2 {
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
    let Some((format, linear)) = crate::gps_line::blend_format(desc.Format) else {
        once!(format = desc.Format.0, "depth of field (ours): the presented texture's format is not taken; nothing is blurred");
        return false;
    };
    if desc.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 != 0 || desc.SampleDesc.Count != 1 {
        give_up(format!("the presented texture cannot be read by shaders (flags {:#x})", desc.Flags.0));
        return false;
    }
    let Some(composite) = composite_pipeline(&host.device, pass, format) else { return false };
    let Some(host_texture) = crate::resource::host_copy(target) else { return false };
    let Some(layout) = list.layout_now(&host_texture) else {
        once!("depth of field (ours): the presented texture has more than one subresource; nothing is blurred");
        return false;
    };
    let Some(depths) = DEPTHS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|d| d.buffer.clone()) else {
        return false;
    };
    let (width, height) = (desc.Width as u32, desc.Height);
    let Some((halves, blurred)) = half_buffers(list, host, width, height) else {
        give_up("no buffers for the half-size picture".to_owned());
        return false;
    };
    let a = asked();
    let zoom = zoom_now();
    let used = lens(a.strength * zoom, a.roughness, height);
    if used.k_far < 0.5 {
        // Zoomed in: no blur, nothing drawn.
        return false;
    }
    let pq = format == DXGI_FORMAT_R10G10B10A2_UNORM && crate::hdr::hdr_active();
    let set = Set {
        out: [width, height],
        half: [width.div_ceil(2), height.div_ceil(2)],
        mode: encoding(linear, pq),
        focus: a.distance,
        lens: Some(used),
        ..Default::default()
    };
    let words = set.words();
    let slot = pass.next_view.fetch_add(1, Relaxed) % VIEWS;
    let cpu = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu + (slot * pass.step) as usize };
    let table = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(slot * pass.step) };
    let srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    };
    let rtv_desc = D3D12_RENDER_TARGET_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_RENDER_TARGET_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_RTV { MipSlice: 0, PlaneSlice: 0 } },
    };
    let rtv = host.rtv(0, Some(texture), Some(&rtv_desc));
    crate::cardzones::own(list, "layer: depth of field (ours), the blur");
    #[cfg(feature = "diagnostics")]
    list.note_op(|| "depth of field (ours): the blur under the interface".to_owned());
    let [to_read, read_back] = crate::barriers::around(texture, crate::barriers::WHOLE, layout, crate::barriers::ACCESS_SHADER_RESOURCE);
    let [to_target, target_back] = crate::barriers::around(texture, crate::barriers::WHOLE, layout, crate::barriers::ACCESS_RENDER_TARGET);
    let half = set.half;
    let l = &list.list;
    // SAFETY: an open list; the texture in a shader's read layout and then
    // a target's between the barriers, viewed in a format of its family; a
    // slot of our heap the ring hands out; our root signature, pipelines and
    // buffers live as long as the process or are kept by the list; constants
    // of the root signature's count.
    unsafe {
        host.device.CreateShaderResourceView(texture, Some(&srv), cpu);
        crate::shows::wrote(cpu, Some(texture), "as the depth of field's view of the picture");
        let (d, h, b) = (depths.GetGPUVirtualAddress(), halves.GetGPUVirtualAddress(), blurred.GetGPUVirtualAddress());
        uav_barrier(l);
        crate::barriers::record_textures(l, std::slice::from_ref(&to_read));
        l.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, CONSTANTS, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, table);
        l.SetComputeRootUnorderedAccessView(2, d);
        l.SetComputeRootUnorderedAccessView(3, h);
        l.SetComputeRootUnorderedAccessView(4, b);
        l.SetPipelineState(&pass.prefilter);
        l.Dispatch(half[0].div_ceil(8), half[1].div_ceil(8), 1);
        crate::barriers::record_textures(l, std::slice::from_ref(&read_back));
        uav_barrier(l);
        l.SetPipelineState(&pass.gather);
        l.Dispatch(half[0].div_ceil(8), half[1].div_ceil(8), 1);
        uav_barrier(l);
        crate::barriers::record_textures(l, std::slice::from_ref(&to_target));
        l.SetGraphicsRootSignature(&pass.root);
        l.SetPipelineState(&composite);
        l.SetGraphicsRoot32BitConstants(0, CONSTANTS, words.as_ptr().cast(), 0);
        l.SetGraphicsRootDescriptorTable(1, table);
        l.SetGraphicsRootUnorderedAccessView(2, d);
        l.SetGraphicsRootUnorderedAccessView(3, h);
        l.SetGraphicsRootUnorderedAccessView(4, b);
        l.OMSetRenderTargets(1, Some(&rtv), false, None);
        l.RSSetViewports(&[D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: width as f32,
            Height: height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]);
        l.RSSetScissorRects(&[RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 }]);
        l.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY(4));
        l.DrawInstanced(3, 1, 0, 0);
        crate::barriers::record_textures(l, std::slice::from_ref(&target_back));
    }
    list.keep(&depths);
    list.keep(&halves);
    list.keep(&blurred);
    list.hold(Box::new(host_texture));
    once!(
        size = ?[width, height],
        format = format.0,
        mode = set.mode,
        layout,
        "depth of field (ours): the blur put under the interface (first time)"
    );
    let n = COMPOSITES.fetch_add(1, Relaxed) + 1;
    if n % 1800 == 0 {
        let since: Vec<u64> = SINCE_LAST.iter().map(|c| c.load(Relaxed)).collect();
        tracing::info!(
            composites = n,
            paints = PAINTS.load(Relaxed),
            by_paints_since = ?since,
            focus_m = a.distance,
            strength = a.strength,
            roughness = a.roughness,
            zoom,
            fov_by_10_degrees = ?FOV_SEEN.iter().map(|c| c.load(Relaxed)).collect::<Vec<u64>>(),
            "depth of field (ours): composites by how many depths were kept since the one before (0, 1, 2, more)"
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const L: Lens = Lens { k_far: 10.0, zone: 0.1, slope: 4.0, shape: 1.0 };

    #[test]
    fn the_depth_is_linearised_from_the_reversed_projection() {
        // The terms read from the title's constants in a drive: near 5 cm.
        let (a, b) = (0.000015, 0.05);
        for z in [0.5f32, 2.0, 10.0, 100.0, 1000.0] {
            let d = b / z - a;
            assert!((metres(d, a, b) - z).abs() / z < 1e-4, "{z}");
        }
        // The sky (0) is the far plane, at most 10 km.
        assert!((metres(0.0, a, b) - 3333.33).abs() < 1.0);
        assert_eq!(metres(0.0, 0.0, b), 10_000.0);
        // Planes: `d` is 1 at the near plane and 0 at the far one.
        let (a, b) = depth_terms(0.1, 1000.0);
        assert!((metres(1.0, a, b) - 0.1).abs() < 1e-5);
        assert!((metres(0.0, a, b) - 1000.0).abs() < 0.1);
        // No far plane: d = near / z.
        assert_eq!(depth_terms(0.1, f32::INFINITY), (0.0, 0.1));
        assert!((metres(0.01, 0.0, 0.1) - 10.0).abs() < 1e-4);
    }

    #[test]
    fn the_strength_is_a_part_of_the_pictures_height() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        assert!(near(lens(4.0, 0.4, 2160).k_far, 8.64));
        assert!(near(lens(15.0, 0.4, 1440).k_far, 21.6));
        // Above the most: the most.
        assert!(near(lens(40.0, 0.4, 1000).k_far, 15.0));
        assert_eq!(lens(0.0, 0.4, 1000).k_far, 0.0);
        // The same lens blurs as many per mille at any size.
        for h in [720u32, 1440, 2160] {
            let l = lens(6.0, 0.5, h);
            assert!((coc(1000.0, 10.0, &l) / h as f32 - coc(1000.0, 10.0, &lens(6.0, 0.5, 1000)) / 1000.0).abs() < 1e-6);
        }
    }

    #[test]
    fn nothing_blurs_at_the_focus_and_far_blur_grows_to_the_strength() {
        assert_eq!(coc(10.0, 10.0, &L), 0.0);
        let mut was = 0.0;
        for z in [10.5f32, 11.0, 12.0, 14.0, 20.0, 50.0, 500.0, 10_000.0] {
            let c = coc(z, 10.0, &L);
            assert!(c >= was && c <= L.k_far, "{z}: {c}");
            was = c;
        }
        // Past the sharp zone and the slope, the full blur.
        assert_eq!(coc(1000.0, 10.0, &L), L.k_far);
    }

    #[test]
    fn near_blur_is_the_fixed_part_of_far_blur() {
        let l = lens(8.0, 0.5, 2160);
        let far = coc(10_000.0, 10.0, &l);
        let near = coc(0.5, 10.0, &l);
        assert!(near < 0.0 && far > 0.0);
        assert!((near.abs() / far - NEAR_RATIO).abs() < 1e-5, "{near} {far}");
        // Nearer is never more blurred than the ratio allows, and grows towards the camera.
        let mut was = 0.0;
        for z in [9.5f32, 8.0, 6.0, 4.0, 2.0, 1.0, 0.3] {
            let c = coc(z, 10.0, &l);
            assert!(c <= was && c >= -l.k_far * NEAR_RATIO, "{z}: {c}");
            was = c;
        }
        // The default: the player's car 5 m away with the focus at 30 m is
        // under a pixel of a 4K picture.
        let d = lens(DEFAULT_STRENGTH, DEFAULT_ROUGHNESS, 2160);
        assert!(coc(5.0, 30.0, &d).abs() < 1.0, "{}", coc(5.0, 30.0, &d));
    }

    #[test]
    fn the_defaults_are_barely_seen() {
        assert_eq!((DEFAULT_STRENGTH, DEFAULT_ROUGHNESS, NEAR_RATIO), (0.5, 0.2, 0.2));
        let d = lens(DEFAULT_STRENGTH, DEFAULT_ROUGHNESS, 2160);
        // The most blur, far behind the focus: under 1.2 pixels of a 4K picture.
        assert!(coc(10_000.0, 20.0, &d) <= 1.2, "{}", coc(10_000.0, 20.0, &d));
        // A generous sharp zone: from about 15 % nearer to 20 % further than the focus.
        assert_eq!(coc(17.4, 20.0, &d), 0.0);
        assert_eq!(coc(24.0, 20.0, &d), 0.0);
        // A soft fall-off: twice the focus distance is not yet the full blur.
        assert!(coc(40.0, 20.0, &d) < 0.8 * d.k_far, "{}", coc(40.0, 20.0, &d));
        // What sits at the focus in normal play, the target 15 m away with
        // the focus settled 10 % off, is sharp.
        assert_eq!(coc(15.0, 16.5, &d), 0.0);
        assert_eq!(coc(15.0, 13.5, &d), 0.0);
    }

    #[test]
    fn the_zoom_takes_the_blur_back() {
        // The title's own views in play: the full strength.
        for fov in [43.0f32, 49.6, 54.0, 70.0, 100.0] {
            assert_eq!(zoom_factor(fov), 1.0, "{fov}");
        }
        // Binoculars, scopes, the phone's zoom: none.
        for fov in [5.0f32, 10.0, 20.0, 30.0] {
            assert_eq!(zoom_factor(fov), 0.0, "{fov}");
        }
        // Aiming over the shoulder: partly.
        let aim = zoom_factor(35.0);
        assert!(aim > 0.2 && aim < 0.5, "{aim}");
        // A smooth step: rising, no jump between nearby angles, flat at both ends.
        let mut was = 0.0;
        for k in 0..=400 {
            let fov = 25.0 + k as f32 * 0.05;
            let z = zoom_factor(fov);
            assert!(z >= was && z - was < 0.01, "{fov}: {was} {z}");
            was = z;
        }
        assert!(zoom_factor(ZOOM_FULL_DEG - 0.1) > 0.999 && zoom_factor(ZOOM_NONE_DEG + 0.1) < 0.001);
        assert_eq!(zoom_factor(f32::NAN), 1.0);
        // The projection's scale to degrees.
        assert!((fov_of(1.0 / 25f32.to_radians().tan()) - 50.0).abs() < 1e-3);
        // The factor multiplies the strength asked for, whatever it is.
        for s in [1.0f32, 2.0, 8.0, 15.0] {
            let half = lens(s * zoom_factor(36.0), 0.2, 2160).k_far;
            assert!((half - lens(s, 0.2, 2160).k_far * 0.5).abs() < 1e-3, "{s}");
        }
    }

    #[test]
    fn the_auto_focus_takes_what_is_looked_at_not_the_sky_nor_a_thin_thing() {
        let at = |z: f32, n: usize| vec![(z, 1.0f32); n];
        // All at 10 m: 10 m.
        assert_eq!(focus_target(&at(10.0, 256)), 10.0);
        // A target at 12 m against the sky, in half the middle: the target.
        let mut s = at(12.0, 128);
        s.extend(at(10_000.0, 128));
        assert_eq!(focus_target(&s), 12.0);
        // ...and in a third of it still.
        let mut s = at(12.0, 90);
        s.extend(at(10_000.0, 166));
        assert_eq!(focus_target(&s), 12.0);
        // The sky in all but a sliver: the far focus (1 km).
        let mut s = at(12.0, 20);
        s.extend(at(10_000.0, 236));
        assert_eq!(focus_target(&s), 1000.0);
        // A thin pole at 3 m in front of a wall at 25 m, a tenth of the middle: the wall.
        let mut s = at(3.0, 26);
        s.extend(at(25.0, 230));
        assert_eq!(focus_target(&s), 25.0);
        // The weights count: a thing in the very middle weighs more than the rim.
        let s = [(4.0, 0.5), (30.0, 0.2), (30.0, 0.2), (30.0, 0.1)];
        assert_eq!(focus_target(&s), 4.0);
        // The shader takes the same quantile.
        assert!(SOURCE.contains(&format!("static const float QUANTILE = {FOCUS_QUANTILE:?};")));
    }

    #[test]
    fn roughness_narrows_the_sharp_zone_and_hardens_the_fall() {
        let smooth = lens(8.0, 0.0, 1000);
        let rough = lens(8.0, 1.0, 1000);
        // Where the blur begins behind a focus of 20 m.
        let begins = |l: &Lens| (0..10_000).map(|i| 20.0 + i as f32 * 0.01).find(|&z| coc(z, 20.0, l) > 0.0).unwrap();
        assert!(begins(&rough) < 20.3, "{}", begins(&rough));
        assert!(begins(&smooth) > 26.0, "{}", begins(&smooth));
        // A rough lens is at its full blur 5 m behind; a smooth one is not, even far away.
        assert_eq!(coc(25.0, 20.0, &rough), rough.k_far);
        assert!(coc(25.0, 20.0, &smooth) == 0.0);
        assert!(coc(10_000.0, 20.0, &smooth) < 0.9 * smooth.k_far);
        // Every step of roughness keeps the sharp zone at most as wide.
        let mut zone = f32::MAX;
        for r in 0..=10 {
            let l = lens(8.0, r as f32 / 10.0, 1000);
            assert!(l.zone <= zone && l.slope > 0.0);
            zone = l.zone;
        }
    }

    #[test]
    fn the_auto_focus_settles_in_about_a_third_of_a_second_at_any_frame_rate() {
        assert_eq!(follow(0.0, 0.0), 1.0);
        assert_eq!(follow(f32::NAN, 0.0), 1.0);
        // The focus run frame by frame as the paint's `focus` does, from `from` to `to` metres:
        // the part of the way (in logarithms) after `s` seconds.
        let run = |from: f32, to: f32, fps: f32, s: f32| {
            let mut f = from;
            for _ in 0..(s * fps).round() as usize {
                f = focus_step(f, to, follow(1.0 / fps, (to.log2() - f.log2()).abs()));
            }
            (f.log2() - from.log2()) / (to.log2() - from.log2())
        };
        for fps in [30.0f32, 60.0, 144.0] {
            // A small change (10 %): the time constant SETTLE_S, about 63 % of the way after 0.3 s.
            let part = run(20.0, 22.0, fps, SETTLE_S);
            assert!((part - 0.65).abs() < 0.05, "{fps}: {part}");
            // A turn from a wall at 5 m to a street at 50 m: most of the way within 0.15 s, past 80 % by 0.3 s.
            let part = run(5.0, 50.0, fps, 0.15);
            assert!(part > 0.6, "{fps}: {part}");
            let part = run(5.0, 50.0, fps, 0.3);
            assert!(part > 0.8 && part <= 1.0, "{fps}: {part}");
            let part = run(5.0, 50.0, fps, 1.0);
            assert!(part > 0.98 && part <= 1.0, "{fps}: {part}");
            // The same back.
            let part = run(50.0, 5.0, fps, 0.3);
            assert!(part > 0.8 && part <= 1.0, "{fps}: {part}");
        }
        // Never faster than FASTEST_S, however far the jump.
        assert!((follow(0.01, 50.0) - (1.0 - (-0.01f32 / FASTEST_S).exp())).abs() < 1e-6);
        // Faster the further the jump.
        assert!(follow(0.016, 0.1) < follow(0.016, 1.0) && follow(0.016, 1.0) < follow(0.016, 3.0));
        // A frame does not overshoot nor go back.
        let f = focus_step(10.0, 20.0, follow(0.05, 1.0));
        assert!(f > 10.0 && f < 20.0);
    }

    #[test]
    fn the_settings_are_kept_in_range() {
        ask_distance(0.5);
        assert_eq!(asked().distance, 0.0);
        ask_distance(900.0);
        assert_eq!(asked().distance, 500.0);
        ask_distance(12.0);
        assert_eq!(asked().distance, 12.0);
        ask_distance(0.0);
        ask_strength(99.0);
        assert_eq!(asked().strength, MOST_STRENGTH);
        ask_strength(f32::NAN);
        assert_eq!(asked().strength, DEFAULT_STRENGTH);
        ask_roughness(2.0);
        assert_eq!(asked().roughness, 1.0);
        ask_roughness(DEFAULT_ROUGHNESS);
        // The bits of the defaults.
        assert_eq!(f32::from_bits(0x3F00_0000), DEFAULT_STRENGTH);
        assert_eq!(f32::from_bits(0x3E4C_CCCD), DEFAULT_ROUGHNESS);
        assert_eq!(zoom_now(), 1.0);
        assert!(!asked().on, "off by default");
    }

    #[test]
    fn the_encodings() {
        assert_eq!(encoding(true, false), 0);
        assert_eq!(encoding(true, true), 0);
        assert_eq!(encoding(false, false), 1);
        assert_eq!(encoding(false, true), 2);
    }

    #[test]
    #[cfg(windows)]
    fn the_passes_compile() {
        for part in PARTS {
            if let Err(e) = compiled(part) {
                panic!("{part:?}: {e}");
            }
        }
    }
}
