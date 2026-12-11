//! A stand-in for the indirect light the title traces rays for, where the host has no ray
//! tracing (`crate::rt`: `PALMLINE_BVH_BUILDER=0`, or a card below ray-tracing tier 1.1).
//!
//! Without host ray tracing every program translated with ray queries, and every replacement
//! that declares structure views, is dropped (`crate::rt` `structure`, `heap_structures`):
//! among them the title's screen-probe traces (`ScreenProbes_TraceRays_*`), so the program
//! that resolves the diffuse light of its screen probes (`CS_ScreenProbes_TemporalResolve_*`)
//! resolves whatever the traces' outputs held: zeros (black rooms, black walls where no lamp or
//! sun reaches) or other memory (blocks of the picture's tiles, magenta plants). Right after
//! that program the light is raised to an estimate and what the program left is bounded by a
//! multiple of it.
//!
//! The estimate is worked out from the frame, so it follows the hour, the room and its lamps
//! by itself: the light the visible surfaces send out (the title keeps it for its own screen
//! traces: `CS_CacheScreenSpaceRadiance`, the frame before) is averaged in 64x36 cells, and
//! every point gets the mean of the cells weighted by the share of its surroundings they cover,
//! as a directional value (first-order harmonics at 160x90 points, taken between them by
//! depth), shaded in creases from the scene's depth. What it assumes: what is not on screen
//! sends out what is (with a mean of the last quarter second, so that turning into a dark
//! corner is not black at once; a change by more than three times is taken at once, as a new
//! room is). No occlusion but the creases'.
//!
//! The air of a room is lit by the same probes: without rays they hold the sky's light indoors
//! too, a brown veil at sunset. After the last program that writes the light the air scatters
//! (`CS_AccumulateLocalLightInscatteringVolume`) that light is bounded by a multiple of the
//! light around.
//!
//! - `PALMLINE_AMBIENT=<0 to 1>`: the share of the estimate (default 0.8; 0: the title's own
//!   output, as before).
//! - `PALMLINE_AMBIENT_AIR=<multiple>`: the most the air scatters, as a multiple of the light
//!   around (default 1.5; 0: no bound).
//!
//! Light that is not a number or infinite is told by its bits, never by `isnan` or `isinf`:
//! the system's compiler (FXC) takes those for never true and leaves them out, and an infinite
//! sample (the sun on an Intel Arc) made the mean of the light around no number, written as
//! the brightest light there is: the whole picture white with the sun in view.
//!
//! Ported from VIctory-RT (GPL-3.0-or-later): `crates/victory-gpu/src/ambient.rs` (82ca1347,
//! 7da523a9, 9576c45f; the bits test bfaa63ad; the scrub of what the program left and of what
//! was found 98c1cac2, tshadofr/Leila patch 0024, GPL-3.0). That a stand-in can be put there,
//! in which of the program's images, the creases' shade and the filter of magenta probes are
//! beloooo's (VIctory-Belobug-AMD 06031237, 4f45ab88, cd9f78ce, e9428969, GPL-3.0-or-later).
//! Here the passes have a root signature and a shader-visible heap of their own (views of the
//! title's textures' host copies, made at each use), and the title's next draw or dispatch
//! sets its own again (`crate::draw::State::after_foreign`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use crate::descriptor::View;
use crate::host::HostList;

macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

/// Programs of the title the stand-in follows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Role {
    /// Resolves the diffuse light.
    Resolve,
    /// Keeps the light visible surfaces send out.
    Radiance,
    /// Adds the lamps' light to what the air scatters (the last program that writes that
    /// volume before it is summed up along the view).
    Air,
}

/// The program's part in this, by its name in the console container.
pub(crate) fn role(container: &[u8]) -> Option<Role> {
    let has = |name: &[u8]| container.windows(name.len()).any(|w| w == name);
    if has(b"CS_ScreenProbes_TemporalResolve") {
        Some(Role::Resolve)
    } else if has(b"CS_CacheScreenSpaceRadiance") {
        Some(Role::Radiance)
    } else if has(b"CS_AccumulateLocalLightInscatteringVolume") {
        Some(Role::Air)
    } else {
        None
    }
}

/// [`role`] of a compute program, looked up once a program and recording thread (the shader
/// table keeps every program for the run, so its address names it).
pub(crate) fn role_of(shader: &crate::pipeline::Shader) -> Option<Role> {
    thread_local! {
        static ROLES: std::cell::RefCell<HashMap<usize, Option<Role>>> = std::cell::RefCell::new(HashMap::new());
    }
    let key = std::ptr::from_ref(shader) as usize;
    ROLES.with_borrow_mut(|roles| {
        *roles.entry(key).or_insert_with(|| (shader.stage == "compute").then(|| role(shader.container())).flatten())
    })
}

/// Where the resolve writes the diffuse light (R9G9B9E5 in a R32_UINT texture) and reads the
/// scene's depth, where the other writes the light of visible surfaces (R11G11B10_FLOAT), and
/// where the light the air scatters is (a volume, R11G11B10_FLOAT): the title's root
/// parameter and the place in its table, in dwords (VIctory-RT's reading of the programs).
pub(crate) const LIGHT: (u8, u32) = (1, 176);
pub(crate) const DEPTH: (u8, u32) = (0, 464);
pub(crate) const RADIANCE: (u8, u32) = (1, 16);
pub(crate) const AIR: (u8, u32) = (1, 32);

/// The share of the estimate, from `PALMLINE_AMBIENT` (unset: 0.8; `0`/`off`: none; above 1:
/// 1). A value that is no number is the default, said.
fn parse_level(set: Option<&str>) -> f32 {
    const DEFAULT: f32 = 0.8;
    let Some(set) = set.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT;
    };
    if set.eq_ignore_ascii_case("off") {
        return 0.0;
    }
    match set.parse::<f32>() {
        Ok(v) if v.is_finite() => v.clamp(0.0, 1.0),
        _ => {
            tracing::warn!(set, "PALMLINE_AMBIENT: not a number from 0 to 1, {DEFAULT} is taken");
            DEFAULT
        }
    }
}

/// The most the air scatters as a multiple of the light around, from `PALMLINE_AMBIENT_AIR`
/// (unset: 1.5; 0: no bound). A value that is no number is the default, said.
fn parse_air(set: Option<&str>) -> f32 {
    const DEFAULT: f32 = 1.5;
    let Some(set) = set.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT;
    };
    match set.parse::<f32>() {
        Ok(v) if v.is_finite() && v >= 0.0 => v,
        _ => {
            tracing::warn!(set, "PALMLINE_AMBIENT_AIR: not a number of 0 or more, {DEFAULT} is taken");
            DEFAULT
        }
    }
}

fn level() -> f32 {
    static SET: OnceLock<f32> = OnceLock::new();
    *SET.get_or_init(|| parse_level(std::env::var("PALMLINE_AMBIENT").ok().as_deref()))
}

fn air() -> f32 {
    static SET: OnceLock<f32> = OnceLock::new();
    *SET.get_or_init(|| parse_air(std::env::var("PALMLINE_AMBIENT_AIR").ok().as_deref()))
}

/// Whether the stand-in runs: a share is set and the host has no ray tracing.
pub(crate) fn on() -> bool {
    !crate::rt::rays() && level() > 0.0
}

/// The settings, for the start's line about ray tracing (`crate::rt`).
pub(crate) fn describe() -> String {
    match (level(), air()) {
        (l, _) if l <= 0.0 => "no stand-in for the indirect light (PALMLINE_AMBIENT=0)".to_owned(),
        (l, a) if a <= 0.0 => {
            format!("a stand-in for the indirect light at {l} (PALMLINE_AMBIENT), the air not bounded (PALMLINE_AMBIENT_AIR=0)")
        }
        (l, a) => format!(
            "a stand-in for the indirect light at {l} (PALMLINE_AMBIENT), the air at most {a} times the light around \
             (PALMLINE_AMBIENT_AIR)"
        ),
    }
}

/// How fast the mean of the light around follows: the share of the way a second (a time
/// constant of 250 ms, whatever the frame rate), and the change taken at once (3 times either
/// way). VIctory-RT's `VICTORY_AMBIENT_SETTLE` default (9576c45f).
const SETTLE_MS: f32 = 250.0;
const JUMP: f32 = 3.0;
/// The creases' shade: strength and radius in metres (VIctory-RT's default).
const SHADE: [f32; 2] = [1.0, 0.6];
/// What the title's resolve left counts for no more than this many times the estimate.
const MOST: f32 = 4.0;
/// The projection the estimate takes (VIctory-RT's): the near plane in metres, the tangent of
/// half the vertical field of view.
const NEAR: f32 = 0.1;
const TAN_Y: f32 = 0.45;

/// Milliseconds since the last keeping ([`Role::Radiance`], once a frame); the first, and
/// after a pause of over a second, as a frame of 30.
fn frame_ms() -> f32 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.swap(now, Relaxed);
    match now.saturating_sub(last) {
        0 => 1.0,
        dt if last == 0 || dt > 1000 => 33.0,
        dt => dt as f32,
    }
}

const SOURCE: &str = r#"
#define CX 64
#define CY 36
#define CELLS (CX * CY)
#define PX 160
#define PY 90
cbuffer Set : register(b0) {
    float level; float strength; float radius; float near;
    float tan_y; uint width; uint height; float follow;
    float most; float air; float jump; float dt;
};
Texture2D<float> depth : register(t0);
// Cells: the light they send out (then, at CELLS, the slow mean), from CELLS + 1 on where
// they are.
RWStructuredBuffer<float4> cells : register(u1);
// Three a point: red, green and blue, each a mean and a direction.
RWStructuredBuffer<float4> points : register(u2);
static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);
// Not a number or infinite, per channel, told by its bits: the compiler takes `isnan` and
// `isinf` for never true and leaves them out (bfaa63ad).
bool3 unfit(float3 v) { return (asuint(v) & 0x7f800000u) == 0x7f800000u; }
float3 fit(float3 v) {
    bool3 u = unfit(v);
    return float3(u.x ? 0.0 : v.x, u.y ? 0.0 : v.y, u.z ? 0.0 : v.z);
}

// The point seen at a texel, in metres from the eye (x right, y up, z away).
float3 seen(int2 p, float2 size) {
    float d = depth.Load(int3(clamp(p, int2(0, 0), int2(size) - 1), 0));
    float z = min(near / max(d, 1e-7), 1000.0);
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);
}

#ifdef KEEP
RWTexture2D<float3> radiance : register(u0);
[numthreads(8, 4, 1)]
void keep(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    radiance.GetDimensions(w, h);
    float3 sum = 0;
    for (uint y = 0; y < 5; y++) for (uint x = 0; x < 5; x++) {
        uint2 p = uint2((float2(at.xy) + (float2(x, y) + 0.5) / 5.0) * float2(w, h) / float2(CX, CY));
        float3 c = radiance[p];
        if (any(unfit(c))) c = float3(0.0, 0.0, 0.0);
        c = max(c, 0.0);
        // Lamps and glints count, but not for everything.
        sum += c / max(1.0, dot(c, LUMA) / 20.0);
    }
    cells[at.y * CX + at.x] = float4(sum / 25.0, 1.0);
}
[numthreads(1, 1, 1)]
void mean() {
    float3 sum = 0;
    for (uint i = 0; i < CELLS; i++) sum += cells[i].rgb;
    float4 was = cells[CELLS];
    float3 now = sum / CELLS;
    // A change of more than `jump` either way is followed at once, as a new room is.
    float a = max(dot(now, LUMA), 1e-5), b = max(dot(was.rgb, LUMA), 1e-5);
    bool jumped = jump > 0.0 && max(a / b, b / a) > jump;
    // Its fourth part: seconds since the light around last jumped (from 0.001; 0: nothing
    // kept yet).
    float age = was.a > 0.0 && !jumped ? was.a + dt : 0.001;
    cells[CELLS] = float4(was.a > 0.0 ? lerp(was.rgb, now, jumped ? 1.0 : follow) : now, age);
}
#endif

#ifdef PLACE
[numthreads(8, 4, 1)]
void place(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    float3 p = seen(int2((float2(at.xy) + 0.5) * size / float2(CX, CY)), size);
    cells[CELLS + 1 + at.y * CX + at.x] = float4(p, p.z * p.z);
}
#endif

#ifdef GATHER
[numthreads(8, 2, 1)]
void gather(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    float3 p = seen(int2((float2(at.xy) + 0.5) * size / float2(PX, PY)), size);
    float r2 = 0.25 + 0.0025 * p.z * p.z;
    float whole = 0;
    float3 toward = 0, light = 0, red = 0, green = 0, blue = 0;
    for (uint i = 0; i < CELLS; i++) {
        float4 c = cells[CELLS + 1 + i];
        float3 L = cells[i].rgb;
        float3 d = c.xyz - p;
        float dd = dot(d, d);
        float w = c.w / (dd + r2);
        float3 dir = d / sqrt(dd + 0.25 * r2);
        whole += w;
        toward += w * dir;
        light += w * L;
        red += w * L.r * dir;
        green += w * L.g * dir;
        blue += w * L.b * dir;
    }
    whole = max(whole, 1e-6);
    light /= whole;
    toward /= whole;
    uint at0 = (at.y * PX + at.x) * 3;
    points[at0] = float4(red / whole - light.r * toward, light.r);
    points[at0 + 1] = float4(green / whole - light.g * toward, light.g);
    points[at0 + 2] = float4(blue / whole - light.b * toward, light.b);
}
#endif

#ifdef AIR
RWTexture3D<float3> scattered : register(u0);
// No more than a multiple of the light around: of the room as the last moments showed it, and
// of the surface seen in this direction (towards a window the air outside may be as bright as
// the sky is).
[numthreads(8, 8, 2)]
void clear_air(uint3 at : SV_DispatchThreadID) {
    uint w, h, d;
    scattered.GetDimensions(w, h, d);
    if (at.x >= w || at.y >= h || at.z >= d) return;
    uint2 q = min(uint2((float2(at.xy) + 0.5) / float2(w, h) * float2(PX, PY)), uint2(PX - 1, PY - 1));
    uint at0 = (q.y * PX + q.x) * 3;
    float3 seen_there = float3(points[at0].w, points[at0 + 1].w, points[at0 + 2].w);
    float far = float(at.z) / float(d);
    float cap = air * lerp(dot(cells[CELLS].rgb, LUMA), dot(seen_there, LUMA), far);
    float3 c = scattered[at];
    float has = dot(c, LUMA);
    if (has > cap) scattered[at] = c * (cap / has);
}
#endif

#ifdef RAISE
RWTexture2D<uint> light : register(u0);
float3 unpack(uint v) {
    return float3(v & 511, (v >> 9) & 511, (v >> 18) & 511) * exp2(float(v >> 27) - 24.0);
}
uint pack(float3 c) {
    c = clamp(fit(c), 0.0, 65408.0);
    float top = max(c.r, max(c.g, c.b));
    int e = clamp(int(floor(log2(max(top, 1e-9)))) + 16, 0, 31);
    float scale = exp2(float(24 - e));
    if (top * scale >= 511.5) { e = min(e + 1, 31); scale = exp2(float(24 - e)); }
    uint3 m = min(uint3(c * scale + 0.5), 511u);
    return m.r | (m.g << 9) | (m.b << 18) | (uint(e) << 27);
}
[numthreads(8, 8, 1)]
void raise(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    if (at.x >= width || at.y >= height) return;
    int2 p = int2(at.xy);
    float3 c = seen(p, size);
    float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
    float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    // How open it is (beloooo's cd9f78ce).
    float open = 1.0;
    float px = min(radius * size.y / (2.0 * tan_y * c.z), 128.0);
    float noise = frac(52.9829189 * frac(dot(float2(p), float2(0.06711056, 0.00583715))));
    if (strength > 0.0 && px >= 1.5 && c.z < 400.0) {
        float sum = 0.0;
        const int N = 12;
        for (int i = 0; i < N; i++) {
            float a = i * 2.399963 + noise * 6.2831853;
            float2 o = float2(cos(a), sin(a)) * (sqrt((i + 0.5) / N) * px);
            float3 v = seen(p + int2(round(o)), size) - c;
            float vv = dot(v, v);
            float over = dot(v, n) - 0.004 * c.z - 0.005;
            sum += max(over, 0.0) / sqrt(vv + 1e-6) * saturate(1.0 - vv / (radius * radius));
        }
        open = saturate(1.0 - strength * 2.0 * sum / N);
    }
    // Between the four points around, those at its own depth first; which four is dithered a
    // little.
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float4 sr = 0, sg = 0, sb = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float z = seen(int2((float2(q) + 0.5) * size / float2(PX, PY)), size).z;
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        float w = (b.x * b.y + 1e-3) / (0.02 + abs(z - c.z) / c.z);
        uint at0 = (q.y * PX + q.x) * 3;
        sr += w * points[at0];
        sg += w * points[at0 + 1];
        sb += w * points[at0 + 2];
        sum += w;
    }
    float3 all = float3(sr.w, sg.w, sb.w) / sum;
    float3 found = all + 1.2 * float3(dot(sr.xyz, n), dot(sg.xyz, n), dot(sb.xyz, n)) / sum;
    found = clamp(found, 0.2 * all, 2.5 * all);
    found = lerp(found, cells[CELLS].rgb, 0.2) * level * open;
    // No number, infinite and negative light, per channel, is none (98c1cac2), both what was
    // found and what the title's program left.
    found = max(fit(found), 0.0);
    float3 was = max(fit(unpack(light[p])), 0.0);
    // Magenta probes, left by memory nothing wrote, are none (beloooo's e9428969).
    if (was.g < 0.5 * min(was.r, was.b) && max(was.r, was.b) > 0.02) was = 0.0;
    // What the program left counts as far as it can be true: the sky's light outdoors, not
    // the blocks of other memory.
    float top = max(dot(found, LUMA) * most, 1e-6);
    float has = dot(was, LUMA);
    was *= min(1.0, top / max(has, 1e-6));
    light[p] = pack(max(was, found));
}
#endif
"#;

/// The passes: the part of [`SOURCE`] and the entry.
const PASSES: [(&str, &str); 6] =
    [("KEEP", "keep"), ("KEEP", "mean"), ("PLACE", "place"), ("GATHER", "gather"), ("RAISE", "raise"), ("AIR", "clear_air")];

/// The constants' 32-bit values (`Set` in [`SOURCE`]).
const CONSTANTS: u32 = 12;

/// Bytes of the cells' buffer and of the points'.
const CELLS: u64 = 64 * 36;
const CELL_BYTES: u64 = (2 * CELLS + 1) * 16;
const POINT_BYTES: u64 = 160 * 90 * 48;

/// Views in our heap, used as a ring: a use writes two (the depth or a null view, the
/// title's image), which last until its list has run (the passes run up to three times a
/// frame).
const VIEWS: u32 = 192;

struct Pass {
    root: ID3D12RootSignature,
    /// One a part of [`PASSES`], in its order.
    pipelines: [ID3D12PipelineState; 6],
    cells: ID3D12Resource,
    points: ID3D12Resource,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
    /// Whether the card loads and stores R11G11B10_FLOAT through unordered access (the
    /// light of visible surfaces and of the air).
    floats: bool,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        make(device)
            .inspect_err(|e| tracing::warn!(error = %e, "no stand-in for the indirect light: its passes could not be made"))
            .ok()
    })
    .as_ref()
}

/// The root signature: the constants (b0), a table of the depth's view and the title's image
/// (t0, u0), the cells (u1) and the points (u2) as root views.
fn root(device: &ID3D12Device) -> windows::core::Result<ID3D12RootSignature> {
    let range = |kind, at| D3D12_DESCRIPTOR_RANGE {
        RangeType: kind,
        NumDescriptors: 1,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: at,
    };
    let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1)];
    let params = [
        crate::host::root_param_constants(0, CONSTANTS),
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                    NumDescriptorRanges: ranges.len() as u32,
                    pDescriptorRanges: ranges.as_ptr(),
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 1),
        crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 2),
    ];
    crate::host::root_signature_from_params(device, &params)
}

fn make(device: &ID3D12Device) -> windows::core::Result<Pass> {
    let host = crate::host::host().ok_or_else(windows::core::Error::empty)?;
    let root = root(device)?;
    let pipeline = |(part, entry): (&str, &str)| -> windows::core::Result<ID3D12PipelineState> {
        let source = format!("#define {part}\n{SOURCE}");
        let entry = std::ffi::CString::new(entry).map_err(|_| windows::core::Error::empty())?;
        let code = crate::host::compile(&source, windows::core::PCSTR(entry.as_ptr().cast()), s!("cs_5_1"))?;
        // SAFETY: the description points at the live code and root signature through the call.
        unsafe {
            device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })
        }
    };
    let pipelines = [
        pipeline(PASSES[0])?,
        pipeline(PASSES[1])?,
        pipeline(PASSES[2])?,
        pipeline(PASSES[3])?,
        pipeline(PASSES[4])?,
        pipeline(PASSES[5])?,
    ];
    // (Committed buffers start zeroed: the slow mean's fourth part 0 is "nothing kept yet".)
    let buffer = |bytes| {
        host.uav_buffer(crate::hostmem::Pool::RayTracing, bytes).ok_or_else(windows::core::Error::empty)
    };
    let cells = buffer(CELL_BYTES)?;
    let points = buffer(POINT_BYTES)?;
    crate::host::name(&cells, || "the stand-in for the indirect light: cells".into());
    crate::host::name(&points, || "the stand-in for the indirect light: points".into());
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
    let floats = typed_load_store(device, DXGI_FORMAT_R11G11B10_FLOAT);
    if !floats {
        tracing::warn!(
            "stand-in for the indirect light: this card does not load R11G11B10_FLOAT through unordered access; \
             without the light of visible surfaces there is no estimate, and the title's light stays as it is"
        );
    }
    Ok(Pass { root, pipelines, cells, points, views, cpu, gpu, step, next: AtomicU32::new(0), floats })
}

/// Whether shaders on the card load and store `format` through a typed unordered access view.
fn typed_load_store(device: &ID3D12Device, format: DXGI_FORMAT) -> bool {
    let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut support).cast(), size_of_val(&support) as u32)
    };
    asked.is_ok()
        && support.Support2.0 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_LOAD.0 != 0
        && support.Support2.0 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE.0 != 0
}

/// The host copy of the texture a view of the title's names: of a resource, or of a texture
/// the title placed in memory (as the host's views of it name it).
pub(crate) fn texture(view: &View) -> Option<ID3D12Resource> {
    let title = match view {
        View::Shader(r, _) | View::Unordered(r, ..) => *r,
        View::Placed(false, ..) => match crate::descriptor::host::placed_texture(view)? {
            View::Shader(r, _) => r,
            _ => return None,
        },
        _ => return None,
    };
    crate::resource::host_resource(title as crate::object::This).cloned()
}

/// The format the depth is read in as a float, by its texture's format (a depth format or its
/// typeless family); `None` for any other.
pub(crate) fn depth_read(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match format {
        DXGI_FORMAT_D32_FLOAT | DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_R32_FLOAT => Some(DXGI_FORMAT_R32_FLOAT),
        DXGI_FORMAT_D32_FLOAT_S8X24_UINT | DXGI_FORMAT_R32G8X24_TYPELESS => Some(DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS),
        DXGI_FORMAT_D24_UNORM_S8_UINT | DXGI_FORMAT_R24G8_TYPELESS => Some(DXGI_FORMAT_R24_UNORM_X8_TYPELESS),
        DXGI_FORMAT_D16_UNORM | DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_R16_UNORM => Some(DXGI_FORMAT_R16_UNORM),
        _ => None,
    }
}

/// How the passes view the title's image and its depth, if the textures are what the role
/// takes: one sample, one plane of the image's dimension, a format the role writes
/// (R9G9B9E5 packed in R32_UINT for the resolve, R11G11B10_FLOAT for the others), unordered
/// access allowed; for the resolve a depth of the image's size, readable by shaders. Else why
/// not.
fn views_of(
    role: Role,
    image: &D3D12_RESOURCE_DESC,
    depth: Option<&D3D12_RESOURCE_DESC>,
) -> Result<(DXGI_FORMAT, Option<DXGI_FORMAT>), &'static str> {
    let volume = role == Role::Air;
    let dimension = if volume { D3D12_RESOURCE_DIMENSION_TEXTURE3D } else { D3D12_RESOURCE_DIMENSION_TEXTURE2D };
    if image.Dimension != dimension || image.SampleDesc.Count != 1 || (!volume && image.DepthOrArraySize != 1) {
        return Err("the image is of another dimension");
    }
    if image.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0 {
        return Err("the image allows no unordered access");
    }
    let written = match (role, image.Format) {
        (Role::Resolve, DXGI_FORMAT_R32_UINT | DXGI_FORMAT_R32_TYPELESS) => DXGI_FORMAT_R32_UINT,
        (Role::Radiance | Role::Air, DXGI_FORMAT_R11G11B10_FLOAT) => DXGI_FORMAT_R11G11B10_FLOAT,
        _ => return Err("the image is of another format"),
    };
    if role != Role::Resolve {
        return Ok((written, None));
    }
    let Some(depth) = depth else {
        return Err("no depth");
    };
    if depth.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || depth.SampleDesc.Count != 1
        || (depth.Width, depth.Height) != (image.Width, image.Height)
    {
        return Err("the depth is not of the image's size");
    }
    if depth.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 != 0 {
        return Err("the depth cannot be read by shaders");
    }
    let read = depth_read(depth.Format).ok_or("the depth is of another format")?;
    Ok((written, Some(read)))
}

/// Whether the light of a frame has been kept: the estimate has something to begin with.
static KEPT: AtomicBool = AtomicBool::new(false);

/// Uses recorded (`after`), for the first lines.
static USES: AtomicU64 = AtomicU64::new(0);

fn uav_barrier(list: &ID3D12GraphicsCommandList) {
    let barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
    // SAFETY: an open list; the barrier names no resource.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

/// After a dispatch of the title's program of `role` in `list`: the stand-in's passes, with
/// `view` the title's view at (root parameter, dword of its table) of the dispatch's compute
/// roots. They set a heap, root signature and pipeline of their own: true if any was recorded,
/// and the title's state must be set again.
pub(crate) fn after(list: &HostList, role: Role, view: impl Fn((u8, u32)) -> Option<View>) -> bool {
    let level = level();
    if level <= 0.0 || (role != Role::Radiance && !KEPT.load(Relaxed)) || (role == Role::Air && air() <= 0.0) {
        return false;
    }
    let Some(host) = crate::host::host() else {
        return false;
    };
    let Some(pass) = pass(&host.device) else {
        return false;
    };
    if !pass.floats {
        return false;
    }
    let at = match role {
        Role::Resolve => LIGHT,
        Role::Radiance => RADIANCE,
        Role::Air => AIR,
    };
    let Some(image) = view(at).as_ref().and_then(texture) else {
        once!(?role, "no stand-in for the indirect light: the program's image has no host texture");
        return false;
    };
    let depth = if role == Role::Resolve {
        let Some(depth) = view(DEPTH).as_ref().and_then(texture) else {
            once!(?role, "no stand-in for the indirect light: the program's depth has no host texture");
            return false;
        };
        Some(depth)
    } else {
        None
    };
    // SAFETY: live resources.
    let (of, seen) = unsafe { (image.GetDesc(), depth.as_ref().map(|d| d.GetDesc())) };
    let (written, read) = match views_of(role, &of, seen.as_ref()) {
        Ok(formats) => formats,
        Err(why) => {
            once!(?role, why, format = of.Format.0, "no stand-in for the indirect light: another image");
            return false;
        }
    };
    let (width, height, slices) = (of.Width as u32, of.Height, u32::from(of.DepthOrArraySize));
    if USES.fetch_add(1, Relaxed) < 4 {
        tracing::info!(?role, size = ?[width, height, slices], level, air = air(), "a stand-in for the indirect light");
    }
    let slot = pass.next.fetch_add(1, Relaxed) % (VIEWS / 2) * 2;
    let cpu = |k: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu + ((slot + k) * pass.step) as usize };
    let srv = |format| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    };
    let uav = if role == Role::Air {
        D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: written,
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE3D,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Texture3D: D3D12_TEX3D_UAV { MipSlice: 0, FirstWSlice: 0, WSize: slices },
            },
        }
    } else {
        D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: written,
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
        }
    };
    // (Only the keeping's mean reads the frame's time and how far the mean follows.)
    let ms = if role == Role::Radiance { frame_ms() } else { 33.0 };
    let follow = 1.0 - (-ms / SETTLE_MS).exp();
    let floats = [level, SHADE[0], SHADE[1], NEAR, TAN_Y];
    let mut words = [0u32; CONSTANTS as usize];
    for (to, v) in words.iter_mut().zip(floats) {
        *to = v.to_bits();
    }
    words[5] = width;
    words[6] = height;
    words[7] = follow.to_bits();
    words[8] = MOST.to_bits();
    words[9] = air().to_bits();
    words[10] = JUMP.to_bits();
    words[11] = (ms / 1000.0).to_bits();
    crate::cardzones::own(list, "layer: the stand-in for the indirect light");
    #[cfg(feature = "diagnostics")]
    list.note_op(|| format!("the stand-in for the indirect light (ours), after the title's {role:?} program"));
    list.keep(&image);
    if let Some(depth) = &depth {
        list.keep(depth);
    }
    let l = &list.list;
    let [keep, mean, place, gather, raise, clear_air] = &pass.pipelines;
    // SAFETY: an open list; two slots of our heap the ring hands out, written with views of
    // textures checked for them ([`views_of`]), which the list keeps; the title's program has
    // just used both textures, so they are in the layouts these views need; our heap, root
    // signature, pipelines and buffers live as long as the process; constants of the root
    // signature's count.
    unsafe {
        match (&depth, read) {
            (Some(depth), Some(format)) => {
                host.device.CreateShaderResourceView(depth, Some(&srv(format)), cpu(0));
                crate::shows::wrote(cpu(0), Some(depth), "as the stand-in's view of the depth");
            }
            _ => {
                host.device.CreateShaderResourceView(None, Some(&srv(DXGI_FORMAT_R32_FLOAT)), cpu(0));
                crate::shows::wrote(cpu(0), None, "as the stand-in's null view");
            }
        }
        host.device.CreateUnorderedAccessView(&image, None::<&ID3D12Resource>, Some(&uav), cpu(1));
        crate::shows::wrote(cpu(1), Some(&image), "as the stand-in's view of the title's light");
        uav_barrier(l);
        l.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, CONSTANTS, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(slot * pass.step) });
        l.SetComputeRootUnorderedAccessView(2, pass.cells.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(3, pass.points.GetGPUVirtualAddress());
        let run = |pso: &ID3D12PipelineState, x, y, z| {
            l.SetPipelineState(pso);
            l.Dispatch(x, y, z);
            uav_barrier(l);
        };
        match role {
            Role::Radiance => {
                run(keep, 8, 9, 1);
                run(mean, 1, 1, 1);
                KEPT.store(true, Relaxed);
            }
            Role::Air => run(clear_air, width.div_ceil(8), height.div_ceil(8), slices.div_ceil(2)),
            Role::Resolve => {
                run(place, 8, 9, 1);
                run(gather, 20, 45, 1);
                run(raise, width.div_ceil(8), height.div_ceil(8), 1);
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings() {
        assert_eq!(parse_level(None), 0.8);
        assert_eq!(parse_level(Some("")), 0.8);
        assert_eq!(parse_level(Some("0")), 0.0);
        assert_eq!(parse_level(Some("off")), 0.0);
        assert_eq!(parse_level(Some("0.4")), 0.4);
        assert_eq!(parse_level(Some(" 1 ")), 1.0);
        assert_eq!(parse_level(Some("3")), 1.0);
        assert_eq!(parse_level(Some("-1")), 0.0);
        assert_eq!(parse_level(Some("nan")), 0.8);
        assert_eq!(parse_level(Some("bright")), 0.8);
        assert_eq!(parse_air(None), 1.5);
        assert_eq!(parse_air(Some("0")), 0.0);
        assert_eq!(parse_air(Some("3")), 3.0);
        assert_eq!(parse_air(Some("-2")), 1.5);
        assert_eq!(parse_air(Some("inf")), 1.5);
    }

    #[test]
    fn roles_by_name() {
        assert_eq!(role(b"..CS_ScreenProbes_TemporalResolve_a911b49c_Wrapped.."), Some(Role::Resolve));
        assert_eq!(role(b"..CS_CacheScreenSpaceRadiance_eed2fc35.."), Some(Role::Radiance));
        assert_eq!(role(b"CS_AccumulateLocalLightInscatteringVolume_7e2f5eef"), Some(Role::Air));
        assert_eq!(role(b"CS_TemporalResolve"), None);
        assert_eq!(role(b"ScreenProbes_TraceRays_BVH_Shared_ShaderBinning"), None);
    }

    fn desc(dimension: D3D12_RESOURCE_DIMENSION, format: DXGI_FORMAT, size: [u32; 3], flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: dimension,
            Width: u64::from(size[0]),
            Height: size[1],
            DepthOrArraySize: size[2] as u16,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: flags,
            ..Default::default()
        }
    }

    #[test]
    fn views_only_of_what_the_role_takes() {
        let two = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        let uav = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        let light = desc(two, DXGI_FORMAT_R32_UINT, [1920, 1080, 1], uav);
        let depth = desc(two, DXGI_FORMAT_D32_FLOAT, [1920, 1080, 1], D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
        assert_eq!(views_of(Role::Resolve, &light, Some(&depth)), Ok((DXGI_FORMAT_R32_UINT, Some(DXGI_FORMAT_R32_FLOAT))));
        assert!(views_of(Role::Resolve, &light, None).is_err());
        let small = desc(two, DXGI_FORMAT_D32_FLOAT, [960, 540, 1], D3D12_RESOURCE_FLAG_NONE);
        assert!(views_of(Role::Resolve, &light, Some(&small)).is_err());
        let denied = desc(two, DXGI_FORMAT_D32_FLOAT, [1920, 1080, 1], D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE);
        assert!(views_of(Role::Resolve, &light, Some(&denied)).is_err());
        let colour = desc(two, DXGI_FORMAT_R8G8B8A8_UNORM, [1920, 1080, 1], D3D12_RESOURCE_FLAG_NONE);
        assert!(views_of(Role::Resolve, &light, Some(&colour)).is_err());
        let fixed = desc(two, DXGI_FORMAT_R32_UINT, [1920, 1080, 1], D3D12_RESOURCE_FLAG_NONE);
        assert!(views_of(Role::Resolve, &fixed, Some(&depth)).is_err());
        let radiance = desc(two, DXGI_FORMAT_R11G11B10_FLOAT, [960, 540, 1], uav);
        assert_eq!(views_of(Role::Radiance, &radiance, None), Ok((DXGI_FORMAT_R11G11B10_FLOAT, None)));
        assert!(views_of(Role::Resolve, &radiance, Some(&depth)).is_err());
        assert!(views_of(Role::Air, &radiance, None).is_err());
        let volume = desc(D3D12_RESOURCE_DIMENSION_TEXTURE3D, DXGI_FORMAT_R11G11B10_FLOAT, [160, 90, 64], uav);
        assert_eq!(views_of(Role::Air, &volume, None), Ok((DXGI_FORMAT_R11G11B10_FLOAT, None)));
        assert!(views_of(Role::Radiance, &volume, None).is_err());
    }

    #[test]
    fn depth_formats() {
        assert_eq!(depth_read(DXGI_FORMAT_R32_TYPELESS), Some(DXGI_FORMAT_R32_FLOAT));
        assert_eq!(depth_read(DXGI_FORMAT_D32_FLOAT_S8X24_UINT), Some(DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS));
        assert_eq!(depth_read(DXGI_FORMAT_R24G8_TYPELESS), Some(DXGI_FORMAT_R24_UNORM_X8_TYPELESS));
        assert_eq!(depth_read(DXGI_FORMAT_D16_UNORM), Some(DXGI_FORMAT_R16_UNORM));
        assert_eq!(depth_read(DXGI_FORMAT_R16G16_FLOAT), None);
    }

    /// No pass tests a light for no number or infinity with `isnan` or `isinf`, which the
    /// system's compiler leaves out (bfaa63ad).
    #[test]
    fn no_test_the_compiler_leaves_out() {
        assert!(!SOURCE.contains("isnan(") && !SOURCE.contains("isinf("));
    }

    /// Every pass compiles with the system's compiler, at the model it is made with.
    #[test]
    fn the_passes_compile() {
        for (part, entry) in PASSES {
            let source = format!("#define {part}\n{SOURCE}");
            let entry = std::ffi::CString::new(entry).unwrap();
            crate::host::compile(&source, windows::core::PCSTR(entry.as_ptr().cast()), s!("cs_5_1"))
                .unwrap_or_else(|e| panic!("{part} {entry:?}: {e}"));
        }
    }
}
