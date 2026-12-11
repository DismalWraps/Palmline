//! Making the host side of ray tracing at the first ask, or why there is
//! none ([`Off`]); the empty top level and the buffers of ours.

use std::sync::atomic::Ordering;

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::host;
use crate::sparse::{Class, Sparse};

use super::{C, COUNTS_DWORDS, C_NO_MEMORY, Copies, Ready, TIER, made};
use super::misses::{MISSES, make_misses};
use super::passes::{COPY_ROOT, DECODE_ROOT, INSTANCES_ROOT, POSITIONS_ROOT, TRIANGLES_ROOT, pass};
use super::pool::{POOL_CHUNK, Pool, pool_bytes, ranges};
use super::shaders::{COPY, DECODE, INSTANCES, POSITIONS, TRIANGLES};

/// Whether the host traces the title's rays: [`Ready`] is made. Before the title's first
/// call into the builder, and for the run once it is refused, it does not (the programs that
/// trace are dropped, or every ray misses: [`Misses`]).
pub(crate) fn rays() -> bool {
    made().is_some()
}

/// Whether host ray tracing is wanted: `PALMLINE_BVH_BUILDER` unset or anything but `0`,
/// `off`, `false`, `no` (it then runs where the card has tier 1.1).
pub(super) fn builder_wanted(set: Option<&str>) -> bool {
    !set.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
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
    let wanted = builder_wanted(std::env::var("PALMLINE_BVH_BUILDER").ok().as_deref());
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
    let dwords = COUNTS_DWORDS;
    let (counts, data) =
        host.shared_buffer(crate::hostmem::Pool::RayTracing, u64::from(dwords) * 4).ok_or(Off::SetUp)?;
    crate::host::name(&counts, || "host ray tracing counts".into());
    // SAFETY: the mapping of a buffer of that many bytes.
    unsafe { std::ptr::write_bytes(data, 0, dwords as usize * 4) };
    let empty = make_empty(host, &device).ok_or(Off::SetUp)?;
    // SAFETY: live buffers owned by `Ready` for the process lifetime.
    let empty_gpu = unsafe { empty.GetGPUVirtualAddress() };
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
        counts_data: data as usize,
        copies,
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
    let instances = pass(device, "instances with their copies", INSTANCES, &INSTANCES_ROOT)?;
    const WHAT: &str = "ray tracing positions' pool";
    let sparse = Sparse::new(size, POOL_CHUNK, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, Class::Positions);
    let pool = match &sparse {
        Some(s) => {
            crate::host::note_buffer(WHAT, s.resource(), size);
            s.resource().clone()
        }
        None => {
            crate::sparse::whole(Class::Positions);
            buffer(size, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, WHAT)?
        }
    };
    crate::host::name(&pool, || "host ray tracing: the positions' pool".into());
    // SAFETY: a live buffer.
    let gpu = unsafe { pool.GetGPUVirtualAddress() };
    *ranges() = Some(Pool::new(size, sparse));
    Some(Copies { pool, gpu, triangles, copy, instances })
}

/// The empty top level, built on a list of ours and run now.
pub(super) fn make_empty(host: &'static crate::host::Host, device: &ID3D12Device5) -> Option<ID3D12Resource> {
    let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        ..Default::default()
    };
    let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    // SAFETY: plain inputs, no descriptions.
    unsafe { device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
    let structure = buffer(
        info.ResultDataMaxSizeInBytes,
        D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        "ray tracing structure",
    )?;
    let scratch =
        buffer(info.ScratchDataSizeInBytes.max(256), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, "ray tracing scratch")?;
    crate::host::name(&structure, || "host ray tracing: the empty top level".into());
    let list = host.new_list().ok()?;
    let l4 = list.list.cast::<ID3D12GraphicsCommandList4>().ok()?;
    // SAFETY: an open list of ours and live buffers.
    unsafe {
        let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: structure.GetGPUVirtualAddress(),
            Inputs: inputs,
            SourceAccelerationStructureData: 0,
            ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
        };
        l4.BuildRaytracingAccelerationStructure(&desc, None);
    }
    list.keep(&scratch);
    list.close();
    host.execute(&[&list]);
    Some(structure)
}

/// A device-local buffer that shaders may write, starting in `state`; `what` it is for, as
/// `crate::host::note_buffer` logs it. Counted as ray tracing's (`crate::hostmem`): every
/// caller is.
#[track_caller]
pub(super) fn buffer(size: u64, state: D3D12_RESOURCE_STATES, what: &'static str) -> Option<ID3D12Resource> {
    let host = host()?;
    // A piece of a heap of ours (`crate::heaps`): a build writes its
    // structure and uses its scratch as it likes, and the decoded inputs and
    // instance arrays are written before the build reads them.
    if let Some(made) = crate::heaps::buffer(
        &host.device,
        crate::heaps::Kind::Card,
        crate::hostmem::Pool::RayTracing,
        size.max(256).next_multiple_of(256),
        state,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    ) {
        crate::host::note_buffer(what, &made, size);
        return Some(made);
    }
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
