//! Making the host side of ray tracing at the first ask, or why there is
//! none ([`Off`]); the empty top level and the buffers of ours.

use std::sync::atomic::Ordering;

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::host;
use crate::sparse::{Class, Sparse};

use super::{C, COUNTS_BYTES, C_NO_MEMORY, Copies, CountsHeap, Ready, TIER, counts_heap_for, made};
use super::misses::{MISSES, make_misses};
use super::passes::{COPY_ROOT, DECODE_ROOT, INSTANCES_ROOT, POSITIONS_ROOT, TRIANGLES_ROOT, pass};
use super::pool::{POOL_CHUNK, Pool, pool_bytes, ranges};
use super::shaders::{COPY, DECODE, POSITIONS, TRIANGLES, instances_source};

/// Whether the host traces the title's rays: [`Ready`] is made. Before the title's first
/// call into the builder, and for the run once it is refused, it does not (the programs that
/// trace are dropped, or every ray misses: [`Misses`]).
pub(crate) fn rays() -> bool {
    made().is_some()
}

/// Whether the card runs the translated ray queries: ray-tracing tier 1.1 (asked once, when
/// the host device is made, before any program is translated:
/// `palmline_shader::emit::set_host_inline_rt`). Below it (a GTX 16 series card has tier 1.0,
/// a card without DXR none) no program is translated with ray queries and no replacement with
/// them is used (`crate::shader_replace`): the programs keep the title's own walks, whose
/// node tests miss without reading anything, so every ray misses and the passes write a
/// defined result instead of being dropped. The shadow traces stay dropped
/// ([`super::misses::shadow_trace_dropped`]), as with ray tracing switched off on a card
/// that has the tier: their tiles keep what the shadow maps gave. A card with the tier is
/// not changed by this, ray tracing on or off.
pub(crate) fn inline_rt(device: &ID3D12Device) -> bool {
    let tier = crate::host::raytracing_tier(device).unwrap_or(0);
    let on = tier >= D3D12_RAYTRACING_TIER_1_1.0;
    if !on {
        tracing::warn!(
            tier = %crate::host::tier_text(tier),
            "host ray tracing: the card has no inline ray queries (needs tier 1.1): the programs that trace run \
             their own walks, every ray a miss; the shadow traces are dropped"
        );
    }
    on
}

/// Whether host ray tracing is wanted: `PALMLINE_BVH_BUILDER` unset or anything but `0`,
/// `off`, `false`, `no` (it then runs where the card has tier 1.1).
pub(super) fn builder_wanted(set: Option<&str>) -> bool {
    !set.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// Whether host ray tracing is wanted with `PALMLINE_BVH_BUILDER` set to `set` (or unset) on a
/// card that is an Arc A-series card or not: as [`builder_wanted`], but off when unset on the
/// A-series (`crate::arc::a_series_card`).
pub(super) fn wanted_on(set: Option<&str>, a_series: bool) -> bool {
    match set {
        None if a_series => false,
        _ => builder_wanted(set),
    }
}

/// Why the host has no ray tracing ([`make_ready`]).
pub(super) enum Off {
    /// `PALMLINE_BVH_BUILDER=0`.
    Switch,
    /// The card's ray-tracing tier, below 1.1 (as D3D12 numbers it: 10 for 1.0).
    Card(i32),
    /// Its interface, passes, pool, counters or empty top level could not be made.
    SetUp,
}

impl std::fmt::Display for Off {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Off::Switch => write!(f, "PALMLINE_BVH_BUILDER=0"),
            Off::Card(0) => write!(f, "the card has no ray tracing; inline ray queries need tier 1.1"),
            Off::Card(tier) => write!(f, "the card has ray-tracing tier {}.{}; inline ray queries need 1.1", tier / 10, tier % 10),
            Off::SetUp => write!(f, "its set-up failed, see the lines before"),
        }
    }
}

pub(super) fn make_ready() -> Result<Ready, Off> {
    let set = std::env::var("PALMLINE_BVH_BUILDER").ok();
    let wanted = wanted_on(set.as_deref(), crate::arc::a_series_card());
    if set.is_none() && !wanted {
        tracing::warn!(
            "ray tracing: off by default on an Intel Arc A-series card (most runs with it lost a host command list in \
             the first frames with ray-traced light); the substitute light stands in, PALMLINE_BVH_BUILDER=1 turns it on"
        );
    }
    let _zone = palmline_tracy::zone!("ray tracing: set-up");
    let host = host().ok_or(Off::SetUp)?;
    let tier = crate::host::raytracing_tier(&host.device).unwrap_or(0);
    TIER.store(tier as u64, Ordering::Relaxed);
    tracing::info!(tier = %crate::host::tier_text(tier), "host ray tracing: the device's ray-tracing tier");
    if tier < D3D12_RAYTRACING_TIER_1_1.0 {
        // (inline ray queries, the tier-1.1 vertex formats)
        return Err(Off::Card(tier));
    }
    if !wanted {
        match make_misses(host) {
            Some(m) => {
                let _ = MISSES.set(m);
            }
            None => tracing::warn!("ray tracing: the empty structure could not be made; the programs that trace are dropped"),
        }
        return Err(Off::Switch);
    }
    let device = host.device.cast::<ID3D12Device5>().map_err(|_| Off::SetUp)?;
    let decode = pass(&host.device, "packed indices", DECODE, &DECODE_ROOT).ok_or(Off::SetUp)?;
    let positions = pass(&host.device, "quantised positions", POSITIONS, &POSITIONS_ROOT).ok_or(Off::SetUp)?;
    let size = pool_bytes();
    let Some(copies) = make_copies(&host.device, size) else {
        tracing::warn!(
            mb = size >> 20,
            "host ray tracing: the positions' pool or passes could not be made (its size: PALMLINE_RT_POSITIONS_MB)"
        );
        return Err(Off::SetUp);
    };
    tracing::info!(mb = size >> 20, "host ray tracing: on, the triangles' positions are copied into a pool");
    // Only diagnostics builds read the counts on the CPU; elsewhere they live in the
    // card's own memory, where the passes' atomics on them do not cross the bus.
    #[cfg(feature = "diagnostics")]
    let (counts, counts_data) = match counts_heap_for(true) {
        CountsHeap::CpuShared => {
            let (counts, data) =
                host.shared_buffer(crate::hostmem::Pool::RayTracing, COUNTS_BYTES).ok_or(Off::SetUp)?;
            // SAFETY: the mapping of a buffer of that many bytes.
            unsafe { std::ptr::write_bytes(data, 0, COUNTS_BYTES as usize) };
            (counts, data as usize)
        }
        CountsHeap::DeviceLocal => unreachable!(),
    };
    #[cfg(not(feature = "diagnostics"))]
    let counts = match counts_heap_for(false) {
        CountsHeap::DeviceLocal => host.uav_buffer(crate::hostmem::Pool::RayTracing, COUNTS_BYTES).ok_or(Off::SetUp)?,
        CountsHeap::CpuShared => unreachable!(),
    };
    crate::host::name(&counts, || "host ray tracing counts".into());
    let empty = make_empty(host, &device).ok_or(Off::SetUp)?;
    // SAFETY: live buffers owned by `Ready` for the process lifetime.
    let empty_gpu = unsafe { empty.top.GetGPUVirtualAddress() };
    let counts_gpu = unsafe { counts.GetGPUVirtualAddress() };
    Ok(Ready {
        device,
        decode,
        positions,
        empty,
        empty_gpu,
        counts,
        counts_gpu,
        #[cfg(feature = "diagnostics")]
        counts_data,
        copies,
    })
}

/// `PALMLINE_RT_NO_HITS=1`: the rays of the title's passes meet nothing, every instance of
/// every top level masked out. Reflections, bounced light and traced shadows go wrong or away;
/// the structures are built and the passes run as ever. To tell whether a card that stops in
/// the passes that trace stops in the tracing, and for a player to get past a place where it
/// does. Off by default.
fn no_hits() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = palmline_core::switch::on("PALMLINE_RT_NO_HITS");
        if on {
            tracing::warn!(
                "host ray tracing: rays meet nothing (PALMLINE_RT_NO_HITS): a test, the picture is wrong with it"
            );
        }
        on
    })
}

/// The pool (in unordered access for good: it is written on some lists and read on others,
/// on both queues, and no list knows at its recording what state another left it in; a buffer
/// is promoted to it from the common state at its first use in a list) and its passes. The
/// pool is a reserved buffer ([`Sparse`], chunks of [`POOL_CHUNK`]): a run uses what its
/// triangles need of it, and its offsets stay where they are. Where one cannot be made it is
/// made whole.
fn make_copies(device: &ID3D12Device, size: u64) -> Option<Copies> {
    let triangles = pass(device, "triangle positions", TRIANGLES, &TRIANGLES_ROOT)?;
    let copy = pass(device, "copies of positions", COPY, &COPY_ROOT)?;
    let instances = pass(device, "instances with their copies", &instances_source(no_hits()), &INSTANCES_ROOT)?;
    let sparse = Sparse::new(size, POOL_CHUNK, D3D12_RESOURCE_STATE_COMMON, Class::Positions);
    let pool = match &sparse {
        Some(s) => {
            crate::host::note_buffer(BufferUse::Positions.name(), s.resource(), size);
            s.resource().clone()
        }
        None => {
            crate::sparse::whole(Class::Positions);
            buffer(size, BufferUse::Positions)?
        }
    };
    crate::host::name(&pool, || "host ray tracing: the positions' pool".into());
    // SAFETY: a live buffer.
    let gpu = unsafe { pool.GetGPUVirtualAddress() };
    *ranges() = Some(Pool::new(size, sparse));
    Some(Copies { pool, gpu, triangles, copy, instances })
}

/// The empty top level ([`make_empty`]): the structure every unbuilt view is bound to, and the
/// bottom level its one instance names (`None` with `PALMLINE_RT_EMPTY_TOP=0`). Both are held
/// for the process's life by their owner ([`Ready`], [`super::misses::Misses`]): a top level
/// only names its bottom level's address, so that must live as long as it is bound.
pub(super) struct Empty {
    pub(super) top: ID3D12Resource,
    /// Held, not read: the top level's instance names it by address.
    #[allow(dead_code)]
    pub(super) bottom: Option<ID3D12Resource>,
}

/// Whether the empty top level holds one instance that no ray reaches ([`make_empty`]):
/// `PALMLINE_RT_EMPTY_TOP` unset or anything but `0`, `off`, `false`, `no`.
pub(super) fn far_instance_wanted(set: Option<&str>) -> bool {
    !set.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// How far from the origin the empty top level's one triangle lies, in the title's units
/// (metres): 10 000 km, a thousand times past the longest ray the title traces (10 km), and
/// still below 2^24, where a 32-bit float stops holding whole numbers, so the triangle's
/// corners one unit apart stay apart and it is not degenerate.
const FAR: f32 = 1.0e7;

/// The corners of the empty top level's one triangle (x, y, z each), 1 m wide, [`FAR`] out.
fn far_triangle() -> [f32; 9] {
    [FAR, -FAR, FAR, FAR + 1.0, -FAR, FAR, FAR, -FAR, FAR + 1.0]
}

/// The empty top level's one instance of the bottom level at `bottom_gpu`: the identity
/// transform (the triangle stays [`FAR`] out), instance id 0, mask 0xFF (any ray's mask
/// takes it in, so the card walks it as any other and still finds nothing), hit group 0, no
/// flags.
fn far_instance(bottom_gpu: u64) -> D3D12_RAYTRACING_INSTANCE_DESC {
    D3D12_RAYTRACING_INSTANCE_DESC {
        Transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        // InstanceID in bits 0-23, InstanceMask in 24-31.
        _bitfield1: 0xFF << 24,
        // InstanceContributionToHitGroupIndex in bits 0-23, Flags in 24-31.
        _bitfield2: 0,
        AccelerationStructure: bottom_gpu,
    }
}

/// The empty top level, built on a list of ours and run now; and the bottom level it names.
///
/// "Empty" for the title, not for the card: it holds one instance (mask 0xFF) of a bottom
/// level of one triangle [`FAR`] from the origin, past any ray's reach, so every ray the
/// title traces still misses. A top level of no instances is legal D3D12, but RDNA cards
/// hung walking one: an RX 6650 XT lost its device (`DXGI_ERROR_DEVICE_HUNG`, no page fault)
/// about 2.6 s into the world with ray tracing off, where every query traces it, and an
/// RX 7900 XT the same way one second after the first world frames. One far instance costs
/// the walk of a single box on every card, so it is made on every card maker.
/// `PALMLINE_RT_EMPTY_TOP=0` builds the top level of no instances, as before.
pub(super) fn make_empty(host: &'static crate::host::Host, device: &ID3D12Device5) -> Option<Empty> {
    let far = far_instance_wanted(std::env::var("PALMLINE_RT_EMPTY_TOP").ok().as_deref());
    // The inputs, in a buffer the card reads: the 3 corners (36 bytes), then at 64 the
    // instance (64 bytes; an instance array must be 16-byte aligned).
    let shared = if far {
        Some(host.shared_buffer(crate::hostmem::Pool::RayTracing, 128)?)
    } else {
        None
    };
    // SAFETY: a live buffer.
    let inputs_gpu = shared.as_ref().map_or(0, |(b, _)| unsafe { b.GetGPUVirtualAddress() });
    // Read by the bottom level's prebuild and build only (through `bottom_inputs`), within this
    // function.
    let geometry = D3D12_RAYTRACING_GEOMETRY_DESC {
        Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
        Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
        Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
            Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                Transform3x4: 0,
                IndexFormat: DXGI_FORMAT_UNKNOWN,
                VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                IndexCount: 0,
                VertexCount: 3,
                IndexBuffer: 0,
                VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: inputs_gpu, StrideInBytes: 12 },
            },
        },
    };
    let bottom_inputs = shared.as_ref().map(|(_, data)| {
        let corners = far_triangle();
        // SAFETY: the mapping of a buffer of 128 bytes; 36 bytes at its start.
        unsafe { std::ptr::copy_nonoverlapping(corners.as_ptr().cast::<u8>(), *data, 36) };
        D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
            NumDescs: 1,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: &geometry },
            ..Default::default()
        }
    });
    let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
        NumDescs: u32::from(far),
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
            InstanceDescs: if far { inputs_gpu + 64 } else { 0 },
        },
        ..Default::default()
    };
    let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    // SAFETY: plain inputs; the instances' address is read by the build only.
    unsafe { device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
    let mut scratch_size = info.ScratchDataSizeInBytes;
    let bottom = match &bottom_inputs {
        Some(b) => {
            let mut binfo = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
            // SAFETY: inputs naming one geometry description that lives through the call.
            unsafe { device.GetRaytracingAccelerationStructurePrebuildInfo(b, &mut binfo) };
            // One scratch for both builds, one after the other.
            scratch_size = scratch_size.max(binfo.ScratchDataSizeInBytes);
            let made = buffer(binfo.ResultDataMaxSizeInBytes, BufferUse::Structure("ray tracing structure"))?;
            crate::host::name(&made, || "host ray tracing: the empty top level's bottom level".into());
            Some(made)
        }
        None => None,
    };
    let structure = buffer(info.ResultDataMaxSizeInBytes, BufferUse::Structure("ray tracing structure"))?;
    let scratch = buffer(scratch_size.max(256), BufferUse::Scratch)?;
    crate::host::name(&structure, || "host ray tracing: the empty top level".into());
    if let (Some(b), Some((_, data))) = (&bottom, &shared) {
        // SAFETY: a live buffer.
        let instance = far_instance(unsafe { b.GetGPUVirtualAddress() });
        const _: () = assert!(size_of::<D3D12_RAYTRACING_INSTANCE_DESC>() == 64);
        // SAFETY: the mapping of a buffer of 128 bytes; 64 bytes at 64.
        unsafe { std::ptr::write_unaligned(data.add(64).cast::<D3D12_RAYTRACING_INSTANCE_DESC>(), instance) };
    }
    let list = host.new_list().ok()?;
    let l4 = list.list.cast::<ID3D12GraphicsCommandList4>().ok()?;
    // SAFETY: an open list of ours and live buffers.
    unsafe {
        if let (Some(b), Some(bi)) = (&bottom, &bottom_inputs) {
            let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                DestAccelerationStructureData: b.GetGPUVirtualAddress(),
                Inputs: *bi,
                SourceAccelerationStructureData: 0,
                ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
            };
            l4.BuildRaytracingAccelerationStructure(&desc, None);
            // The top level's build reads the bottom level and takes the same scratch: the
            // bottom level's build must have ended.
            l4.ResourceBarrier(&[super::passes::uav_barrier()]);
        }
        let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: structure.GetGPUVirtualAddress(),
            Inputs: inputs,
            SourceAccelerationStructureData: 0,
            ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
        };
        l4.BuildRaytracingAccelerationStructure(&desc, None);
        // Whatever binds it next is on a later list, behind this submission's end: no barrier
        // more is needed.
    }
    list.keep(&scratch);
    if let Some((b, _)) = &shared {
        // The corners and the instance are read by the builds only.
        list.keep(b);
    }
    list.close();
    host.execute(&[&list]);
    if far {
        tracing::info!("host ray tracing: the empty top level holds one instance that no ray reaches");
    } else {
        tracing::info!("host ray tracing: the empty top level has no instances (PALMLINE_RT_EMPTY_TOP=0)");
    }
    Some(Empty { top: structure, bottom })
}

/// What a ray tracing buffer ([`buffer`]) is for: where it is placed
/// (`PALMLINE_CARD_SPLIT`), its first state and its name in the log.
#[derive(Clone, Copy)]
pub(super) enum BufferUse {
    Structure(&'static str),
    /// Another long-lived buffer shaders write, by its name.
    Other(&'static str),
    Positions,
    KeptIndices,
    Scratch,
    DecodedInputs,
    Instances,
}

impl BufferUse {
    fn kind(self, split: bool) -> crate::heaps::Kind {
        use crate::heaps::Kind;
        match self {
            Self::Scratch | Self::DecodedInputs | Self::Instances if split => Kind::Brief,
            _ => Kind::Card,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Structure(what) | Self::Other(what) => what,
            Self::Positions => "ray tracing positions' pool",
            Self::KeptIndices => "ray tracing kept indices",
            Self::Scratch => "ray tracing scratch",
            Self::DecodedInputs => "ray tracing decoded inputs",
            Self::Instances => "ray tracing instances",
        }
    }
}

#[cfg(test)]
mod card_split_tests {
    use super::BufferUse;
    use crate::heaps::Kind;

    #[test]
    fn card_split_only_separates_per_build_buffers_when_enabled() {
        for (split, expected) in [(false, Kind::Card), (true, Kind::Brief)] {
            for usage in [BufferUse::Scratch, BufferUse::DecodedInputs, BufferUse::Instances] {
                assert_eq!(usage.kind(split), expected, "{}", usage.name());
            }
            for usage in [BufferUse::Structure("AS"), BufferUse::Positions, BufferUse::KeptIndices] {
                assert_eq!(usage.kind(split), Kind::Card, "{}", usage.name());
            }
        }
    }
}

/// A device-local RT buffer, committed if placement fails or it exceeds the piece limit.
#[track_caller]
pub(super) fn buffer(size: u64, usage: BufferUse) -> Option<ID3D12Resource> {
    let host = host()?;
    let kind = usage.kind(crate::heaps::card_split());
    let what = usage.name();
    let requested_state = match usage {
        BufferUse::Structure(_) => D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        _ => D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
    };
    let state = crate::heaps::placed_buffer_initial_state(kind, requested_state);
    // A piece of a heap of ours (`crate::heaps`): a build writes its
    // structure and uses its scratch as it likes, and the decoded inputs and
    // instance arrays are written before the build reads them.
    if let Some(made) = crate::heaps::buffer(
        &host.device,
        kind,
        crate::hostmem::Pool::RayTracing,
        size.max(256).next_multiple_of(256),
        state,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    ) {
        crate::host::note_buffer(what, &made, size);
        return Some(made);
    }
    committed_buffer(size, state, what)
}

/// A committed device-local buffer for ray tracing (`crate::hostmem::Pool::RayTracing`).
#[track_caller]
fn committed_buffer(size: u64, state: D3D12_RESOURCE_STATES, what: &'static str) -> Option<ID3D12Resource> {
    let host = host()?;
    crate::made::at(what, size);
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(256).next_multiple_of(256),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a buffer.
    let r = unsafe {
        host.device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made)
    };
    match r {
        Ok(()) => made.inspect(|b| {
            crate::hostmem::committed(crate::hostmem::Pool::RayTracing, &heap, b);
            crate::host::note_buffer(what, b, size);
        }),
        Err(e) => {
            C[C_NO_MEMORY].fetch_add(1, Ordering::Relaxed);
            tracing::warn!(error = %e, size, "host ray tracing: no buffer");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_empty_top_switch() {
        for on in [None, Some(""), Some("1"), Some("on")] {
            assert!(far_instance_wanted(on), "{on:?}");
        }
        for off in [Some("0"), Some(" 0 "), Some("off"), Some("FALSE"), Some("no")] {
            assert!(!far_instance_wanted(off), "{off:?}");
        }
    }

    #[test]
    fn the_far_instance_is_seen_by_every_mask_and_not_moved() {
        let d = far_instance(0x1234_5600);
        assert_eq!(d._bitfield1 >> 24, 0xFF, "mask");
        assert_eq!(d._bitfield1 & 0x00FF_FFFF, 0, "instance id");
        assert_eq!(d._bitfield2, 0, "hit group and flags");
        assert_eq!(d.AccelerationStructure, 0x1234_5600);
        assert_eq!(d.Transform, [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    }

    #[test]
    fn the_far_triangle_is_out_of_reach_and_not_degenerate() {
        let c = far_triangle();
        let corners = [[c[0], c[1], c[2]], [c[3], c[4], c[5]], [c[6], c[7], c[8]]];
        for p in corners {
            // Every corner (and so the whole triangle) lies over 1000 km along some axis from
            // the origin: past any ray the title traces (10 km), from anywhere in its world.
            assert!(p.iter().all(|v| v.abs() >= 1.0e6), "{p:?}");
        }
        // Two edges of 1 m that are not parallel: a triangle with an area.
        let e1 = [corners[1][0] - corners[0][0], corners[1][1] - corners[0][1], corners[1][2] - corners[0][2]];
        let e2 = [corners[2][0] - corners[0][0], corners[2][1] - corners[0][1], corners[2][2] - corners[0][2]];
        assert_eq!(e1, [1.0, 0.0, 0.0]);
        assert_eq!(e2, [0.0, 0.0, 1.0]);
    }
}
