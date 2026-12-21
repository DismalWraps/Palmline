//! The title's reflections, given to Ray Reconstruction as they were traced.
//!
//! The title traces its reflections at half the render size and denoises them in two steps: a
//! spatial filter over tiles of the screen ([`FILTERS`]: `CS_SpatialFilter_Std` and
//! `CS_SpatialFilter` of `sr_denoising`, both dispatched indirectly), then temporal resolves.
//! Ray Reconstruction denoises them once more, from what is left after both. With
//! "Ray Reconstruction: raw reflections" asked for (and Ray Reconstruction running), a pass of
//! ours runs right after each of the two filters:
//!
//! - It writes the distance each reflection ray went before it hit something (the trace's
//!   output, `T1[2].x`, at the render size), which Ray Reconstruction is given as
//!   `DLSSD.SpecularHitDistance`. A ray that hit nothing gets 10,000 (the title's own bound, also
//!   the most given for one that hit); a pixel whose ray the
//!   title did not trace this frame gets the nearest of its four neighbours' distances, or 0.
//! - Where a ray was traced, it writes the traced light (`T1[8]`) into the filter's output
//!   (`T1[9]`) in place of the filtered light, scaled as the filter scales it (the two
//!   factors the filter reads from its exposure buffer, `T0[176]`), at the pixels the filter
//!   writes (those its mask, `T1[5]`'s stencil, lets through). Pixels without a traced ray
//!   keep the filter's fill.
//!
//! What is left alone: the filter's second output (the reflection vector and signed distance,
//! `T1[10]`), the temporal resolves, the highest quality's resolve
//! (`CS_TemporalResolveOpaque_FrameStatistics`, `4031c6c05fa7ec48`) and the blur after it
//! (`dce085c07b9414b6`): replacing those changed the reflections' brightness.
//!
//! The pass only runs while Ray Reconstruction has evaluated a frame lately
//! ([`RECENT_FRAMES`]); any view, format or buffer that is not as expected leaves the filter's
//! output as it is (said once), and a pass that could not be made gives up for the session.
//! Which of the filter's views hold what was worked out from the signal map of VexFlint's
//! Flint-VI (`docs/TODO.md`, GPL-3.0-or-later, see NOTICE.md) and checked against the
//! programs' code.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use crate::barriers::{ACCESS_UNORDERED_ACCESS, FULL, LAYOUT_COMMON, WHOLE};
use crate::descriptor::View;
use crate::host::HostList;

macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

/// The title's spatial filters of its reflections (`sr_denoising`): `CS_SpatialFilter_Std`
/// and `CS_SpatialFilter`, by the layer's hash of their programs.
pub(crate) const FILTERS: [&str; 2] = ["63381c3250b287fa", "ff6fdf23ce0b9048"];

/// Where the filters' views are: (table, dword of the table). Table 1 is the second of the
/// dispatch's tables (`T1[n]` at dword `8 n`), table 0 the first.
const HITS: (u8, u32) = (1, 16);
const MASK: (u8, u32) = (1, 40);
const RAYS: (u8, u32) = (1, 32);
const RADIANCE: (u8, u32) = (1, 64);
const FILTERED: (u8, u32) = (1, 72);
const EXPOSURE: (u8, u32) = (0, 176);

/// How many frames after Ray Reconstruction last evaluated one the pass still runs; past
/// that the filter's output stays (a menu, a fall back to super resolution).
pub(crate) const RECENT_FRAMES: u64 = 2;

/// Hit-distance textures kept: one a frame, in turn, so that a frame's is not written over
/// while an evaluation before may still read it.
const RING: usize = 3;

/// The pass's views in our heap, used as a ring of [`VIEWS_PER_USE`] each.
const VIEWS_PER_USE: u32 = 7;
const USES: u32 = 64;

/// Root constants of the pass.
const CONSTANTS: u32 = 8;

static ASKED: AtomicBool = AtomicBool::new(false);
/// The frame Ray Reconstruction last evaluated (0: none yet).
static EVALUATED: AtomicU64 = AtomicU64::new(0);
static GIVEN_UP: OnceLock<String> = OnceLock::new();
/// Passes recorded (in all, for the status); since the last report line: passes, those with
/// the raw light, and evaluations given the hit distances.
static RUNS: AtomicU64 = AtomicU64::new(0);
static PASSES: AtomicU64 = AtomicU64::new(0);
static RAW_RUNS: AtomicU64 = AtomicU64::new(0);
static GIVEN: AtomicU64 = AtomicU64::new(0);
static LOGGED: AtomicU32 = AtomicU32::new(0);
static RAW_SAID: AtomicU32 = AtomicU32::new(0);
static GIVEN_SAID: AtomicBool = AtomicBool::new(false);

/// Asks for the raw reflections (`Some(true)`) or not (`Some(false)`, `None`: off). From any
/// thread; in effect at the next frame.
pub fn ask(on: Option<bool>) {
    let on = on == Some(true);
    if ASKED.swap(on, Relaxed) != on {
        tracing::info!("ray reconstruction, raw reflections: {}", if on { "asked for" } else { "off" });
        if on {
            warm_up();
        }
    }
}

/// The raw reflections are asked for.
pub fn asked() -> bool {
    ASKED.load(Relaxed)
}

/// Whether the pass runs after the filters: asked for, with Ray Reconstruction running, and
/// not given up.
#[inline]
pub(crate) fn wanted() -> bool {
    ASKED.load(Relaxed) && super::active() && GIVEN_UP.get().is_none()
}

/// Whether `hash` names one of the title's spatial filters of its reflections.
pub(crate) fn follows(hash: &str) -> bool {
    FILTERS.iter().any(|f| hash.eq_ignore_ascii_case(f))
}

/// Ray Reconstruction has evaluated the frame `frame`.
pub(crate) fn evaluated(frame: u64) {
    EVALUATED.fetch_max(frame, Relaxed);
}

/// Whether the raw light goes in at `now`: Ray Reconstruction evaluated a frame up to
/// [`RECENT_FRAMES`] before.
fn recent(evaluated: u64, now: u64) -> bool {
    evaluated != 0 && now >= evaluated && now - evaluated <= RECENT_FRAMES
}

/// The menu's text key and its English text, for a locale that does not have it: nothing while
/// it is not asked for, else what it waits for or that it runs.
fn status_text(asked: bool, given_up: bool, active: bool, runs: u64) -> Option<(&'static str, &'static str)> {
    if !asked {
        None
    } else if given_up {
        Some(("status.rr_raw_given_up", "Raw reflections could not start; the game's filter stays."))
    } else if !active {
        Some(("status.rr_raw_waiting", "Raw reflections wait for Ray Reconstruction."))
    } else if runs == 0 {
        Some(("status.rr_raw_no_filter", "Raw reflections wait for the game's reflections."))
    } else {
        Some(("status.rr_raw_on", "Raw reflections on."))
    }
}

/// What the menu says of the option: empty while it is not asked for.
pub fn status() -> String {
    let text = status_text(asked(), GIVEN_UP.get().is_some(), super::active(), RUNS.load(Relaxed));
    text.map_or_else(String::new, |(key, english)| palmline_core::i18n::lookup(key).unwrap_or(english).to_owned())
}

/// Appends the raw reflections' part of Ray Reconstruction's report line, with the counts since
/// the last call: nothing while it is not asked for and has nothing to count.
pub(crate) fn report_into(line: &mut String) {
    let (passes, raw, given) = (PASSES.swap(0, Relaxed), RAW_RUNS.swap(0, Relaxed), GIVEN.swap(0, Relaxed));
    if !asked() && passes == 0 && given == 0 {
        return;
    }
    if !line.is_empty() {
        line.push_str("; ");
    }
    line.push_str(&format!(
        "raw reflections: {passes} passes after the filter, {raw} with the raw light, {given} evaluations given hit distances"
    ));
}

fn give_up(why: String) {
    tracing::warn!("ray reconstruction, raw reflections: given up, the title's filter stays: {why}");
    let _ = GIVEN_UP.set(why);
}

const SOURCE: &str = r#"
cbuffer Constants : register(b0)
{
    uint2 full;      // the filter's output (the render size)
    uint2 half_size; // the traced light
    uint raw;        // 1: the traced light goes into the filter's output
    uint3 unused;
};

Texture2D<uint> rays : register(t0);
Texture2D<float2> hits : register(t1);
Texture2D<float3> radiance : register(t2);
Texture2D<uint2> mask : register(t3);
ByteAddressBuffer exposure : register(t4);
RWTexture2D<float> hit_out : register(u0);
RWTexture2D<float4> filtered : register(u1);

static const float MISS = 10000.0;

// By the bits: the system's compiler takes isnan and isinf for never true.
bool finite(float x)
{
    return (asuint(x) & 0x7f800000u) != 0x7f800000u;
}

// The ray word: all ones where no ray goes, bit 29 where the ray was not traced this frame.
bool traced(uint ray)
{
    return ray != 0xffffffffu && (ray & 0x20000000u) == 0;
}

// The distance at a traced pixel, below 0 where none was traced.
float distance_at(int2 p)
{
    if (!traced(rays[p])) {
        return -1.0;
    }
    float d = hits[p].x;
    if (!finite(d) || d < 0.0) {
        return MISS;
    }
    return min(d, MISS);
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= full.x || id.y >= full.y) {
        return;
    }
    int2 last = int2(half_size) - 1;
    int2 p = min(int2(id.xy >> 1), last);
    float d = distance_at(p);
    if (d < 0.0) {
        float nearest = MISS + 1.0;
        int2 around[4] = { int2(-1, 0), int2(1, 0), int2(0, -1), int2(0, 1) };
        [unroll] for (int k = 0; k < 4; k++) {
            float e = distance_at(clamp(p + around[k], int2(0, 0), last));
            if (e >= 0.0) {
                nearest = min(nearest, e);
            }
        }
        d = nearest <= MISS ? nearest : 0.0;
    }
    hit_out[id.xy] = d;
    if (raw == 0 || !traced(rays[p])) {
        return;
    }
    uint m = mask[id.xy].y;
    if (m == 0 || (m & 4u) != 0) {
        return;
    }
    float3 c = radiance[p];
    float scale = asfloat(exposure.Load(0)) * asfloat(exposure.Load(4));
    if (!finite(c.r) || !finite(c.g) || !finite(c.b) || !finite(scale) || scale <= 0.0) {
        return;
    }
    c = max(c * scale, 0.0);
    if (c.r == 0.0 && c.g == 0.0 && c.b == 0.0) {
        c = 1e-5;
    }
    filtered[id.xy] = float4(c, 0.0);
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| make(device).map_err(|e| give_up(format!("its pass could not be made ({e})"))).ok()).as_ref()
}

/// The pass made ahead of the first frame that needs it, on a thread of its own (the compiler
/// takes a moment), where the device is there.
fn warm_up() {
    if crate::host::host().is_none() {
        return;
    }
    let _ = std::thread::Builder::new().name("rr-reflections-warm-up".into()).spawn(|| {
        if let Some(host) = crate::host::host() {
            let _ = pass(&host.device);
        }
    });
}

fn make(device: &ID3D12Device) -> windows::core::Result<Pass> {
    // The constants (b0) and one table: t0 to t4, u0 and u1.
    let range = |kind, count, at| D3D12_DESCRIPTOR_RANGE {
        RangeType: kind,
        NumDescriptors: count,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: at,
    };
    let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 5, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 2, 5)];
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
    ];
    let root = crate::host::root_signature_from_params(device, &params)?;
    let code = crate::host::compile(SOURCE, s!("main"), s!("cs_5_1"))?;
    // SAFETY: the description points at the live code and root signature through the call;
    // plain heap creation and queries.
    unsafe {
        let pipeline = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        })?;
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: kind,
            NumDescriptors: VIEWS_PER_USE * USES,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        })?;
        crate::host::name(&views, || "Ray Reconstruction raw reflections views".to_owned());
        let cpu = views.GetCPUDescriptorHandleForHeapStart().ptr;
        let gpu = views.GetGPUDescriptorHandleForHeapStart().ptr;
        let step = device.GetDescriptorHandleIncrementSize(kind);
        Ok(Pass { root, pipeline, views, cpu, gpu, step, next: AtomicU32::new(0) })
    }
}

/// The hit-distance textures of one render size.
struct Hits {
    size: [u32; 2],
    textures: [ID3D12Resource; RING],
    /// The frame written last and its texture's place in the ring.
    last: Option<(u64, usize)>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Hits {}

static HIT_TEXTURES: Mutex<Option<Hits>> = Mutex::new(None);

const HIT_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16_FLOAT;

fn make_hits(device: &ID3D12Device, size: [u32; 2]) -> Option<Hits> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size[0]),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: HIT_FORMAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made = Vec::with_capacity(RING);
    for n in 0..RING {
        let mut texture: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a texture; the common state is the common layout.
        let result = unsafe {
            device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut texture)
        };
        let Some(texture) = result.ok().and(texture) else {
            once!(width = size[0], height = size[1], "ray reconstruction, raw reflections: no hit-distance texture could be made");
            return None;
        };
        crate::hostmem::committed(crate::hostmem::Pool::RayReconstruction, &heap, &texture);
        crate::residency::set_resource(device, &texture, crate::residency::Priority::Critical);
        crate::host::name(&texture, || format!("Ray Reconstruction hit distance {n} {}x{}", size[0], size[1]));
        made.push(texture);
    }
    Some(Hits { size, textures: made.try_into().ok()?, last: None })
}

/// Lets the hit-distance textures go (Ray Reconstruction's targets are let go).
pub(crate) fn release() {
    *HIT_TEXTURES.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The hit distances of the frame `frame` for an evaluation at `render`, if a pass of ours
/// wrote them for it (or the frame before): in the common layout once the list has run to
/// the evaluation.
pub(crate) fn hit_guide(frame: u64, render: [u32; 2]) -> Option<ID3D12Resource> {
    if !wanted() {
        return None;
    }
    let hits = HIT_TEXTURES.lock().unwrap_or_else(|e| e.into_inner());
    let hits = hits.as_ref()?;
    let (written, at) = hits.last?;
    if hits.size != render || frame < written || frame - written > 1 {
        return None;
    }
    GIVEN.fetch_add(1, Relaxed);
    if !GIVEN_SAID.swap(true, Relaxed) {
        tracing::info!(frame, written, size = ?render, "ray reconstruction, raw reflections: hit distances given to an evaluation");
    }
    Some(hits.textures[at].clone())
}

/// The format a texture is read as, by the format the title's view or the texture has.
fn read_format(format: DXGI_FORMAT, wanted: &[(DXGI_FORMAT, DXGI_FORMAT)]) -> Option<DXGI_FORMAT> {
    wanted.iter().find(|(from, _)| *from == format).map(|(_, to)| *to)
}

const RAY_FORMATS: [(DXGI_FORMAT, DXGI_FORMAT); 2] =
    [(DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R32_UINT), (DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_R32_UINT)];
const HIT_FORMATS: [(DXGI_FORMAT, DXGI_FORMAT); 4] = [
    (DXGI_FORMAT_R16G16_FLOAT, DXGI_FORMAT_R16G16_FLOAT),
    (DXGI_FORMAT_R16G16_TYPELESS, DXGI_FORMAT_R16G16_FLOAT),
    (DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32G32_FLOAT),
    (DXGI_FORMAT_R32G32_TYPELESS, DXGI_FORMAT_R32G32_FLOAT),
];
const RADIANCE_FORMATS: [(DXGI_FORMAT, DXGI_FORMAT); 5] = [
    (DXGI_FORMAT_R11G11B10_FLOAT, DXGI_FORMAT_R11G11B10_FLOAT),
    (DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R16G16B16A16_FLOAT),
    (DXGI_FORMAT_R16G16B16A16_TYPELESS, DXGI_FORMAT_R16G16B16A16_FLOAT),
    (DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_FORMAT_R32G32B32A32_FLOAT),
    (DXGI_FORMAT_R32G32B32A32_TYPELESS, DXGI_FORMAT_R32G32B32A32_FLOAT),
];
/// The filter's output is written in the same formats as the traced light is read.
const FILTERED_FORMATS: [(DXGI_FORMAT, DXGI_FORMAT); 5] = RADIANCE_FORMATS;

/// How the mask (the stencil, read in `.y`) is viewed: the format and plane, by the texture's
/// format.
fn mask_view(format: DXGI_FORMAT) -> Option<(DXGI_FORMAT, u32)> {
    Some(match format {
        DXGI_FORMAT_D24_UNORM_S8_UINT | DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_X24_TYPELESS_G8_UINT => {
            (DXGI_FORMAT_X24_TYPELESS_G8_UINT, 1)
        }
        DXGI_FORMAT_D32_FLOAT_S8X24_UINT | DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_X32_TYPELESS_G8X24_UINT => {
            (DXGI_FORMAT_X32_TYPELESS_G8X24_UINT, 1)
        }
        DXGI_FORMAT_R8G8_UINT | DXGI_FORMAT_R8G8_TYPELESS => (DXGI_FORMAT_R8G8_UINT, 0),
        DXGI_FORMAT_R8G8B8A8_UINT | DXGI_FORMAT_R8G8B8A8_TYPELESS => (DXGI_FORMAT_R8G8B8A8_UINT, 0),
        DXGI_FORMAT_R16G16_UINT | DXGI_FORMAT_R16G16_TYPELESS => (DXGI_FORMAT_R16G16_UINT, 0),
        DXGI_FORMAT_R32G32_UINT | DXGI_FORMAT_R32G32_TYPELESS => (DXGI_FORMAT_R32G32_UINT, 0),
        _ => return None,
    })
}

/// The format a view of the title's names (its own description's, else its texture's).
fn view_format(view: &View, texture: &D3D12_RESOURCE_DESC) -> DXGI_FORMAT {
    match view {
        View::Shader(_, Some(words)) | View::Unordered(_, _, Some(words)) => {
            DXGI_FORMAT(crate::resource::pc_format(words[0]) as i32)
        }
        _ => texture.Format,
    }
}

/// Whether the card stores `format` through a typed unordered access view.
fn typed_store(device: &ID3D12Device, format: DXGI_FORMAT) -> bool {
    let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut support).cast(), size_of_val(&support) as u32)
    };
    asked.is_ok() && support.Support2.0 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE.0 != 0
}

/// A 2D texture of the title's, of one sample and one slice: the texture and its description.
fn texture_2d(view: Option<View>) -> Option<(View, ID3D12Resource, D3D12_RESOURCE_DESC)> {
    let view = view?;
    let texture = crate::ambient::texture(&view)?;
    // SAFETY: a live resource.
    let desc = unsafe { texture.GetDesc() };
    (desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && desc.SampleDesc.Count == 1 && desc.DepthOrArraySize == 1)
        .then_some((view, texture, desc))
}

/// The exposure buffer the filter reads: its host copy and the byte its view starts at, if
/// the view reads at least the two factors.
fn exposure(view: Option<View>) -> Option<(ID3D12Resource, u64)> {
    let view = view?;
    let (_, bytes) = crate::descriptor::host::buffer_range(&view)?;
    if bytes < 8 {
        return None;
    }
    let (copy, at, _) = crate::descriptor::host::buffer_copy(&view)?;
    let offset = copy.buffer_offset(at);
    (offset % 4 == 0).then(|| (copy.buffer.clone(), offset))
}

/// What the pass reads and writes the light with: the traced light, the mask's view and the
/// exposure buffer, the filter's output in its format.
struct Raw {
    radiance: (ID3D12Resource, DXGI_FORMAT),
    mask: (ID3D12Resource, DXGI_FORMAT, u32),
    exposure: (ID3D12Resource, u64),
    filtered: (ID3D12Resource, DXGI_FORMAT),
}

/// The raw light's inputs at a dispatch of the filter with the traced light of `half` pixels
/// into an output of `full`, or why not.
fn raw_inputs(
    device: &ID3D12Device,
    view: &impl Fn((u8, u32)) -> Option<View>,
    half: [u32; 2],
    full: [u32; 2],
) -> Result<Raw, &'static str> {
    let (rv, radiance, rd) = texture_2d(view(RADIANCE)).ok_or("the traced light is no texture")?;
    if [rd.Width as u32, rd.Height] != half {
        return Err("the traced light is not of the rays' size");
    }
    let rf = read_format(view_format(&rv, &rd), &RADIANCE_FORMATS).ok_or("the traced light is of another format")?;
    let (_, mask, md) = texture_2d(view(MASK)).ok_or("the mask is no texture")?;
    if [md.Width as u32, md.Height] != full {
        return Err("the mask is not of the output's size");
    }
    if md.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 != 0 {
        return Err("the mask cannot be read by shaders");
    }
    let (mf, plane) = mask_view(md.Format).ok_or("the mask is of another format")?;
    let exposure = exposure(view(EXPOSURE)).ok_or("the exposure buffer has no host copy")?;
    let (fv, filtered, fd) = texture_2d(view(FILTERED)).ok_or("the filter's output is no texture")?;
    if fd.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0 {
        return Err("the filter's output allows no unordered access");
    }
    let ff = read_format(view_format(&fv, &fd), &FILTERED_FORMATS).ok_or("the filter's output is of another format")?;
    if !typed_store(device, ff) {
        return Err("the card does not store the filter's output's format through unordered access");
    }
    Ok(Raw { radiance: (radiance, rf), mask: (mask, mf, plane), exposure, filtered: (filtered, ff) })
}

fn srv_2d(format: DXGI_FORMAT, plane: u32) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, PlaneSlice: plane, ResourceMinLODClamp: 0.0 },
        },
    }
}

fn srv_raw(first_word: u64, words: u32) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R32_TYPELESS,
        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_SRV {
                FirstElement: first_word,
                NumElements: words,
                StructureByteStride: 0,
                Flags: D3D12_BUFFER_SRV_FLAG_RAW,
            },
        },
    }
}

fn uav_2d(format: DXGI_FORMAT) -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
    D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
    }
}

/// After a dispatch of one of the title's [`FILTERS`] in `list`, with `view` the title's view
/// at (table, dword of the table) of the dispatch's compute roots: our pass (module comment).
/// It sets a heap, root signature and pipeline of its own: true if it was recorded, and the
/// title's state must be set again.
pub(crate) fn after_filter(list: &HostList, view: impl Fn((u8, u32)) -> Option<View>) -> bool {
    if !wanted() {
        return false;
    }
    // Only while Ray Reconstruction evaluates frames (not while super resolution stands in, a
    // dispatch on the compute queue for one): its first frame goes without hit distances.
    let frame = crate::frame::current();
    if !recent(EVALUATED.load(Relaxed), frame) {
        return false;
    }
    let Some(host) = crate::host::host() else {
        return false;
    };
    let device = &host.device;
    let Some(pass) = pass(device) else {
        return false;
    };
    let Some((rv, rays, rd)) = texture_2d(view(RAYS)) else {
        once!("ray reconstruction, raw reflections: the filter's rays are no texture; the title's filter stays");
        return false;
    };
    let Some((hv, hits_texture, hd)) = texture_2d(view(HITS)) else {
        once!("ray reconstruction, raw reflections: the filter's hit distances are no texture; the title's filter stays");
        return false;
    };
    let half = [rd.Width as u32, rd.Height];
    let (Some(ray_format), Some(hit_format)) =
        (read_format(view_format(&rv, &rd), &RAY_FORMATS), read_format(view_format(&hv, &hd), &HIT_FORMATS))
    else {
        once!(rays = rd.Format.0, hits = hd.Format.0, "ray reconstruction, raw reflections: rays or hit distances of another format; the title's filter stays");
        return false;
    };
    if [hd.Width as u32, hd.Height] != half {
        once!("ray reconstruction, raw reflections: the hit distances are not of the rays' size; the title's filter stays");
        return false;
    }
    // The output's size: the filter's (the render size); twice the rays' but for an odd one.
    let full = match texture_2d(view(FILTERED)) {
        Some((_, _, fd)) => [fd.Width as u32, fd.Height],
        None => [half[0] * 2, half[1] * 2],
    };
    if full[0].div_ceil(2) != half[0] || full[1].div_ceil(2) != half[1] {
        once!(?half, ?full, "ray reconstruction, raw reflections: the filter's output is not twice the rays' size; the title's filter stays");
        return false;
    }
    let raw = match raw_inputs(device, &view, half, full) {
        Ok(raw) => Some(raw),
        Err(why) => {
            once!(why, "ray reconstruction, raw reflections: the filtered light stays (hit distances are still given)");
            None
        }
    };
    // The frame's hit-distance texture, made for the size where it changed.
    let hit = {
        let mut hits = HIT_TEXTURES.lock().unwrap_or_else(|e| e.into_inner());
        if hits.as_ref().is_none_or(|h| h.size != full) {
            *hits = make_hits(device, full);
        }
        let Some(hits) = hits.as_mut() else {
            return false;
        };
        let at = (frame % RING as u64) as usize;
        hits.last = Some((frame, at));
        hits.textures[at].clone()
    };
    if LOGGED.fetch_add(1, Relaxed) < 2 {
        tracing::info!(
            rays = ?half,
            output = ?full,
            raw = raw.is_some(),
            filtered = raw.as_ref().map(|r| r.filtered.1 .0),
            mask = raw.as_ref().map(|r| r.mask.1 .0),
            "ray reconstruction, raw reflections: a pass after the title's filter"
        );
    }
    RUNS.fetch_add(1, Relaxed);
    PASSES.fetch_add(1, Relaxed);
    if let Some(r) = &raw
        && RAW_SAID.fetch_add(1, Relaxed) < 2
    {
        tracing::info!(
            radiance = r.radiance.1 .0,
            mask = r.mask.1 .0,
            plane = r.mask.2,
            filtered = r.filtered.1 .0,
            exposure_at = r.exposure.1,
            "ray reconstruction, raw reflections: the traced light goes into the filter's output"
        );
    }
    if raw.is_some() {
        RAW_RUNS.fetch_add(1, Relaxed);
    }
    let base = pass.next.fetch_add(1, Relaxed) % USES * VIEWS_PER_USE;
    let cpu = |k: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu + ((base + k) * pass.step) as usize };
    let mut words = [0u32; CONSTANTS as usize];
    words[..5].copy_from_slice(&[full[0], full[1], half[0], half[1], u32::from(raw.is_some())]);
    crate::cardzones::own(list, "layer: Ray Reconstruction raw reflections");
    #[cfg(feature = "diagnostics")]
    list.note_op(|| "Ray Reconstruction raw reflections (ours), after the title's spatial filter".to_owned());
    list.keep(&rays);
    list.keep(&hits_texture);
    list.keep(&hit);
    if let Some(r) = &raw {
        list.keep(&r.radiance.0);
        list.keep(&r.mask.0);
        list.keep(&r.exposure.0);
        list.keep(&r.filtered.0);
    }
    let hit_pair = crate::barriers::around(&hit, WHOLE, LAYOUT_COMMON, ACCESS_UNORDERED_ACCESS);
    // SAFETY: an open list; seven slots of our heap the ring hands out, written with views of
    // textures and a buffer checked for them, which the list keeps; the title's filter has just
    // read the rays, hit distances, traced light, mask and exposure and written its output
    // through views like these, so they are in layouts these views take; our hit-distance
    // texture rests in the common layout and is moved to unordered access around the pass;
    // our heap, root signature and pipeline live as long as the process; constants of the root
    // signature's count.
    unsafe {
        device.CreateShaderResourceView(&rays, Some(&srv_2d(ray_format, 0)), cpu(0));
        device.CreateShaderResourceView(&hits_texture, Some(&srv_2d(hit_format, 0)), cpu(1));
        device.CreateUnorderedAccessView(&hit, None::<&ID3D12Resource>, Some(&uav_2d(HIT_FORMAT)), cpu(5));
        match &raw {
            Some(r) => {
                device.CreateShaderResourceView(&r.radiance.0, Some(&srv_2d(r.radiance.1, 0)), cpu(2));
                device.CreateShaderResourceView(&r.mask.0, Some(&srv_2d(r.mask.1, r.mask.2)), cpu(3));
                // (By byte offset where the device has it: a view by element that ends past the
                // buffer's first 4 GiB is made null, and the raw light is then not written.)
                crate::byteviews::srv(device, &r.exposure.0, &srv_raw(r.exposure.1 / 4, 2), 4, cpu(4));
                device.CreateUnorderedAccessView(&r.filtered.0, None::<&ID3D12Resource>, Some(&uav_2d(r.filtered.1)), cpu(6));
            }
            None => {
                device.CreateShaderResourceView(None, Some(&srv_2d(DXGI_FORMAT_R11G11B10_FLOAT, 0)), cpu(2));
                device.CreateShaderResourceView(None, Some(&srv_2d(DXGI_FORMAT_R8G8_UINT, 0)), cpu(3));
                device.CreateShaderResourceView(None, Some(&srv_raw(0, 2)), cpu(4));
                device.CreateUnorderedAccessView(None, None::<&ID3D12Resource>, Some(&uav_2d(DXGI_FORMAT_R11G11B10_FLOAT)), cpu(6));
            }
        }
        crate::barriers::record_global(list, Some(&FULL), &hit_pair[..1]);
        let l = &list.list;
        l.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        l.SetComputeRootSignature(&pass.root);
        l.SetPipelineState(&pass.pipeline);
        l.SetComputeRoot32BitConstants(0, CONSTANTS, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(base * pass.step) });
        l.Dispatch(full[0].div_ceil(8), full[1].div_ceil(8), 1);
        crate::barriers::record_global(list, Some(&FULL), &hit_pair[1..]);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pass_compiles_under_fxc() {
        let code = crate::host::compile(SOURCE, s!("main"), s!("cs_5_1"));
        let code = code.unwrap_or_else(|e| panic!("the raw reflections' pass does not compile: {e}"));
        assert!(!code.is_empty());
    }

    #[test]
    fn follows_the_two_spatial_filters_only() {
        assert!(follows("63381c3250b287fa"));
        assert!(follows("FF6FDF23CE0B9048"));
        // The resolves and the blur after them are never followed.
        for other in ["71883e40620a567a", "4031c6c05fa7ec48", "dce085c07b9414b6", "34992f2b65a789a5", ""] {
            assert!(!follows(other), "{other}");
        }
    }

    #[test]
    fn the_raw_light_goes_in_only_shortly_after_an_evaluation() {
        assert!(!recent(0, 5), "nothing evaluated yet");
        assert!(recent(10, 10));
        assert!(recent(10, 12));
        assert!(!recent(10, 13));
        assert!(!recent(10, 9), "a frame before the evaluation's");
    }

    #[test]
    fn views_are_read_in_the_formats_the_pass_takes() {
        assert_eq!(read_format(DXGI_FORMAT_R32_TYPELESS, &RAY_FORMATS), Some(DXGI_FORMAT_R32_UINT));
        assert_eq!(read_format(DXGI_FORMAT_R16G16_TYPELESS, &HIT_FORMATS), Some(DXGI_FORMAT_R16G16_FLOAT));
        assert_eq!(read_format(DXGI_FORMAT_R11G11B10_FLOAT, &RADIANCE_FORMATS), Some(DXGI_FORMAT_R11G11B10_FLOAT));
        assert_eq!(read_format(DXGI_FORMAT_R8G8B8A8_UNORM, &FILTERED_FORMATS), None);
        assert_eq!(mask_view(DXGI_FORMAT_R24G8_TYPELESS), Some((DXGI_FORMAT_X24_TYPELESS_G8_UINT, 1)));
        assert_eq!(mask_view(DXGI_FORMAT_D32_FLOAT_S8X24_UINT), Some((DXGI_FORMAT_X32_TYPELESS_G8X24_UINT, 1)));
        assert_eq!(mask_view(DXGI_FORMAT_R8G8_UINT), Some((DXGI_FORMAT_R8G8_UINT, 0)));
        assert_eq!(mask_view(DXGI_FORMAT_R32_FLOAT), None, "one channel: no .y to read");
    }

    #[test]
    fn asking_switches_it_and_off_it_says_nothing() {
        ask(Some(true));
        assert!(asked());
        ask(None);
        assert!(!asked());
        assert_eq!(status(), "");
    }

    #[test]
    fn the_status_says_what_it_waits_for() {
        assert_eq!(status_text(false, false, true, 5), None);
        assert_eq!(status_text(true, true, true, 5).map(|t| t.0), Some("status.rr_raw_given_up"));
        assert_eq!(status_text(true, false, false, 5).map(|t| t.0), Some("status.rr_raw_waiting"));
        assert_eq!(status_text(true, false, true, 0).map(|t| t.0), Some("status.rr_raw_no_filter"));
        assert_eq!(status_text(true, false, true, 1).map(|t| t.0), Some("status.rr_raw_on"));
    }
}
