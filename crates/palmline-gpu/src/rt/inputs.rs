//! The D3D12 inputs of a structure as the host builds them: the header,
//! geometry descriptions, vertex formats, and the prebuild's sizes.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::{
    C, C_PREBUILD_BOTTOM, C_PREBUILD_CONSOLE, C_PREBUILD_STREAM, C_PREBUILD_TOP, Ready, ready,
};
use super::calls::{Job, RawGeometryDesc, RawInputsHeader, read, read_slice_with, read_title_bytes, read_with};
#[cfg(feature = "diagnostics")]
use super::hits::Source;
use super::shaders::HEADER;
use super::record::geom_signature;
use super::structures::Refusal;

/// The host form of a structure's D3D12 inputs header, read ahead in a batch (type, flags,
/// count, layout, pointer), for a structure at `dest`; `None` when refused (counted): the
/// caller ends the structure there in the order of the call's builds
/// ([`refuse_build`](super::calls::refuse_build)).
pub(super) fn job_with_header(dest: u64, hdr: Result<Header, Refusal>) -> Option<Job> {
    let refuse = |r: Refusal| -> Option<Job> {
        r.count();
        None
    };
    let Header { top, flags, count, descs: at } = match hdr {
        Ok(h) => h,
        Err(r) => return refuse(r),
    };
    let mut job = Job { dest, top, flags, count, ..Default::default() };
    if count == 0 {
        return Some(job);
    }
    if top {
        // 64-byte instance descriptions in title memory.
        let len = u64::from(count) * 64;
        let Some(copy) = crate::shadow::find(at, len).filter(|c| c.left(at) >= len) else {
            return refuse(Refusal::NoCopy);
        };
        let gpu = copy.gpu(at);
        if gpu % 4 != 0 {
            return refuse(Refusal::Alignment);
        }
        job.instances = Some((gpu, (gpu & 15) as u32));
        #[cfg(feature = "diagnostics")]
        {
            let mut d = vec![[0u32; 16]; count.min(1 << 16) as usize];
            // SAFETY: plain data of that many bytes.
            let bytes = unsafe { std::slice::from_raw_parts_mut(d.as_mut_ptr().cast::<u8>(), d.len() * 64) };
            // Title memory holds the descriptions as the CPU wrote them, which is
            // what the build reads, also when the ring member is a buffer the GPU
            // owns (its shader writes come after the build): not a stale read.
            if crate::host::read_title(at as *const u8, bytes) {
                job.described = d;
            }
        }
        COPIES.with(|c| c.borrow_mut().push((copy, at, len)));
        return Some(job);
    }
    let mut copies = Vec::new();
    let res = for_each_geometry_desc(at, count.min(MOST_GEOMETRIES), 0, |described| {
        let (g, decode, positions, transform, seen) = geometry_from_described(described, &mut copies)?;
        if let Some((source, triangles, swap, bytes)) = decode {
            job.decodes.push((job.geometries.len(), source, triangles, swap, bytes));
        }
        if let Some((source, stride)) = positions {
            // SAFETY: triangle descriptions (`geometry_from_described` makes only those).
            let vertices = unsafe { g.Anonymous.Triangles.VertexCount };
            job.positions.push((job.geometries.len(), source, vertices, stride));
        }
        if let Some((at, bytes)) = transform {
            job.transforms.push((job.geometries.len(), at, bytes));
        }
        job.geometries.push(g);
        #[cfg(feature = "diagnostics")]
        job.sources.push(seen);
        #[cfg(not(feature = "diagnostics"))]
        let () = seen;
        Ok(())
    });
    if let Err(r) = res {
        return refuse(r);
    }
    COPIES.with(|c| c.borrow_mut().extend(copies));
    Some(job)
}

/// The host's sizes of `job` built in full (an update's scratch beside them), into
/// [`Job::info`]: the prebuild of the inputs the build will take, with the addresses the
/// build sets later (transforms, decoded indices and positions, the instances) present.
pub(super) fn size_job(ready: &Ready, job: &mut Job) {
    let stand_in = ready.empty_gpu;
    let mut geometries = job.geometries.clone();
    for g in job.transforms.iter().map(|t| t.0) {
        geometries[g].Anonymous.Triangles.Transform3x4 = stand_in;
    }
    for g in job.decodes.iter().map(|d| d.0) {
        geometries[g].Anonymous.Triangles.IndexBuffer = stand_in;
    }
    for g in job.positions.iter().map(|p| p.0) {
        geometries[g].Anonymous.Triangles.VertexBuffer.StartAddress = stand_in;
    }
    let instances = if job.top && job.count > 0 { stand_in } else { 0 };
    // (the geometries as the build takes them, a transform still to be put in upload memory
    // included: what an update of the structure must match, [`Job::geom_sig`])
    job.geom_sig = geom_signature(job.top, job.count, &geometries);
    let inputs = host_inputs(job.top, job.flags & !0x20, job.count, &geometries, instances);
    // SAFETY: inputs whose descriptions live through the call; D3D12 reads no address.
    unsafe { ready.device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut job.info) };
}

thread_local! {
    /// Host copies the jobs being made read, with the title range: brought up to date on the
    /// list the jobs are recorded on.
    pub(super) static COPIES: std::cell::RefCell<Vec<(Arc<crate::shadow::Shadow>, u64, u64)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The component bytes of a vertex format the host builds from (tier 1.1), `None` for
/// others.
pub(super) fn component(format: u32) -> Option<u64> {
    match format {
        6 | 16 | 24 => Some(4),
        10 | 34 | 13 | 37 | 11 | 35 => Some(2),
        28 | 31 | 49 | 51 => Some(1),
        _ => None,
    }
}

/// The bytes of one vertex of a format [`component`] takes.
pub(super) fn vertex_bytes(format: u32) -> u64 {
    match format {
        6 => 12,
        16 | 10 | 13 | 11 => 8,
        34 | 37 | 35 | 24 | 28 | 31 => 4,
        _ => 2,
    }
}

/// What [`geometry`] says of the title's side of a geometry: its [`Source`] in diagnostics
/// builds, nothing in others.
#[cfg(feature = "diagnostics")]
type Seen = Source;

#[cfg(not(feature = "diagnostics"))]
type Seen = ();

/// Geometries of one bottom level the host builds and sizes at most (the rest of a longer
/// list are not built).
const MOST_GEOMETRIES: u32 = 1 << 16;

/// The 24-byte D3D12 inputs at `at` (type, flags, count, layout, pointer) as the host takes
/// them: the level, the D3D12 build flags (the title's bits above them dropped), the count, the
/// title address of the instance or geometry descriptions. A layout other than an array is
/// refused (with descriptions to read).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Header {
    pub(super) top: bool,
    pub(super) flags: u32,
    pub(super) count: u32,
    pub(super) descs: u64,
}

pub(super) fn decode_header(raw: RawInputsHeader) -> Result<Header, Refusal> {
    if raw.count > 0 && raw.layout != 0 {
        return Err(Refusal::Layout);
    }
    Ok(Header { top: raw.kind == 0, flags: raw.flags & 0x3F, count: raw.count, descs: raw.descs })
}

#[cfg(test)]
pub(super) fn decode_header_bytes(bytes: &[u8]) -> Result<Header, Refusal> {
    let b: &[u8; 24] = bytes.get(..24).and_then(|s| s.try_into().ok()).ok_or(Refusal::Unreadable)?;
    decode_header(RawInputsHeader {
        kind: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        flags: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
        count: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
        layout: u32::from_le_bytes([b[12], b[13], b[14], b[15]]),
        descs: u64::from_le_bytes([b[16], b[17], b[18], b[19], b[20], b[21], b[22], b[23]]),
    })
}

pub(super) fn header_with(
    at: u64,
    read_bytes: &mut impl FnMut(u64, &mut [u8]) -> bool,
) -> Result<Header, Refusal> {
    let raw = read_with::<RawInputsHeader>(at, read_bytes).ok_or(Refusal::Unreadable)?;
    decode_header(raw)
}

pub(super) fn header(at: u64) -> Result<Header, Refusal> {
    header_with(at, &mut read_title_bytes)
}

/// A geometry description as the host builds it, from its 56 bytes alone ([`describe`]), and
/// the title's side of it that the build reads buffers by.
pub(super) struct Described {
    pub(super) desc: D3D12_RAYTRACING_GEOMETRY_DESC,
    /// The title's index and vertex formats, the description's transform field (an address, or
    /// at a prebuild a marker: 0 none, else one), index and vertex counts, index and vertex
    /// buffers (title addresses), stride (the low 15 bits), corner swap (stride bit 15).
    pub(super) index_format: u32,
    pub(super) vertex_format: u32,
    pub(super) transform: u64,
    pub(super) indices: u32,
    pub(super) vertices: u32,
    pub(super) ib: u64,
    pub(super) vb: u64,
    pub(super) stride: u64,
    pub(super) swap: bool,
}

pub(super) fn decode_geometry(raw: RawGeometryDesc, stand_in: u64) -> Result<Described, Refusal> {
    if raw.kind != 0 {
        return Err(Refusal::Procedural);
    }
    let flags = raw.flags;
    let transform = raw.transform;
    let (index_format, vertex_format) = (raw.index_format, raw.vertex_format);
    let (indices, vertices) = (raw.indices, raw.vertices);
    let (ib, vb) = (raw.ib, raw.vb);
    let stride_word = raw.stride_word;
    // The console's stride is the low 15 bits; bit 15 swaps corners 0 and 2 of a packed
    // index buffer's triangles.
    let stride = stride_word & 0x7FFF;
    let swap = stride_word & 0x8000 != 0;
    let comp = component(vertex_format).ok_or(Refusal::VertexFormat)?;
    if vertices > 0 && !stride.is_multiple_of(comp) {
        return Err(Refusal::Alignment);
    }
    // What the build reads: the decoded positions of format 16, else the title's vertices.
    let (vertex_host, stride_host) =
        if vertex_format == 16 { (DXGI_FORMAT_R32G32B32_FLOAT, 12) } else { (DXGI_FORMAT(vertex_format as i32), stride) };
    let (index_host, count_host) = match index_format {
        0 => (DXGI_FORMAT_UNKNOWN, indices),
        57 | 42 => (DXGI_FORMAT(index_format as i32), indices),
        53 => (DXGI_FORMAT_R16_UINT, indices / 3 * 3),
        _ => return Err(Refusal::IndexFormat),
    };
    let present = |yes: bool| if yes { stand_in } else { 0 };
    let desc = D3D12_RAYTRACING_GEOMETRY_DESC {
        Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
        Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(flags as i32 & 3),
        Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
            Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                Transform3x4: present(transform != 0),
                IndexFormat: index_host,
                VertexFormat: vertex_host,
                IndexCount: count_host,
                VertexCount: vertices,
                IndexBuffer: present(index_format != 0),
                VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                    StartAddress: present(vertices > 0),
                    StrideInBytes: stride_host,
                },
            },
        },
    };
    Ok(Described { desc, index_format, vertex_format, transform, indices, vertices, ib, vb, stride, swap })
}

#[cfg(test)]
pub(super) fn decode_geometry_bytes(bytes: &[u8], stand_in: u64) -> Result<Described, Refusal> {
    if bytes.len() < size_of::<RawGeometryDesc>() {
        if let Some(kind_bytes) = bytes.get(..4) {
            let kind = u32::from_le_bytes([kind_bytes[0], kind_bytes[1], kind_bytes[2], kind_bytes[3]]);
            if kind != 0 {
                return Err(Refusal::Procedural);
            }
        }
        return Err(Refusal::Unreadable);
    }
    let u32_at = |off: usize| u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
    let u64_at = |off: usize| {
        u64::from_le_bytes([
            bytes[off],
            bytes[off + 1],
            bytes[off + 2],
            bytes[off + 3],
            bytes[off + 4],
            bytes[off + 5],
            bytes[off + 6],
            bytes[off + 7],
        ])
    };
    decode_geometry(
        RawGeometryDesc {
            kind: u32_at(0),
            flags: u32_at(4),
            transform: u64_at(8),
            index_format: u32_at(16),
            vertex_format: u32_at(20),
            indices: u32_at(24),
            vertices: u32_at(28),
            ib: u64_at(32),
            vb: u64_at(40),
            stride_word: u64_at(48),
        },
        stand_in,
    )
}

pub(super) fn describe_with(
    g: u64,
    stand_in: u64,
    read_bytes: &mut impl FnMut(u64, &mut [u8]) -> bool,
) -> Result<Described, Refusal> {
    let Some(raw) = read_with::<RawGeometryDesc>(g, read_bytes) else {
        // Preserve legacy error precedence when a procedural descriptor's type dword is
        // readable at a page boundary even though the full 56-byte triangle layout is not.
        if read_with::<u32>(g, read_bytes).is_some_and(|kind| kind != 0) {
            return Err(Refusal::Procedural);
        }
        return Err(Refusal::Unreadable);
    };
    decode_geometry(raw, stand_in)
}

/// The geometry description (56 bytes: type, flags, transform, index format, vertex format,
/// index count, vertex count, index buffer, vertex buffer, stride) at `g` in host form, reading
/// no buffer: what the build takes ([`geometry_from_described`] sets its addresses) and the
/// prebuild sizes ([`prebuild`]), so that the title is told the sizes of what the host builds.
/// The host's formats: format 16 (quantised positions) decoded to R32G32B32_FLOAT with a stride
/// of 12, the packed index format 53 decoded to R16_UINT, three indices a triangle (what the
/// title tells its prebuilds: 57 and that count). D3D12's prebuild may look at whether an
/// address is null and at nothing behind it: each address the build will have (a transform where
/// the field is not 0, an index buffer where there is an index format, a vertex buffer where
/// there are vertices) is `stand_in` here, the others 0.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn describe(g: u64, stand_in: u64) -> Result<Described, Refusal> {
    describe_with(g, stand_in, &mut read_title_bytes)
}

pub(super) fn for_each_geometry_desc_with(
    at: u64,
    count: u32,
    stand_in: u64,
    read_bytes: &mut impl FnMut(u64, &mut [u8]) -> bool,
    mut f: impl FnMut(Described) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    const CHUNK: usize = 64;
    let total = count as usize;
    let mut buf = [RawGeometryDesc::default(); CHUNK];
    let mut done = 0usize;
    while done < total {
        let take = (total - done).min(CHUNK);
        if at == 0 {
            return Err(Refusal::Unreadable);
        }
        let Some(chunk_at) = (done as u64).checked_mul(56).and_then(|off| at.checked_add(off)) else {
            return Err(Refusal::Unreadable);
        };
        let chunk_ok = chunk_at.checked_add((take as u64) * 56).is_some()
            && read_slice_with(chunk_at, &mut buf[..take], read_bytes);
        if chunk_ok {
            for &raw in &buf[..take] {
                f(decode_geometry(raw, stand_in)?)?;
            }
        } else {
            for j in 0..take {
                let Some(entry_at) = chunk_at.checked_add((j as u64) * 56) else {
                    return Err(Refusal::Unreadable);
                };
                f(describe_with(entry_at, stand_in, read_bytes)?)?;
            }
        }
        done += take;
    }
    Ok(())
}

/// Reads and decodes `count` contiguous 56-byte geometry descriptions at `at` in stack-buffered
/// chunks of up to 64, falling back to per-entry [`describe`] if a chunk read fails.
pub(super) fn for_each_geometry_desc(
    at: u64,
    count: u32,
    stand_in: u64,
    f: impl FnMut(Described) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    for_each_geometry_desc_with(at, count, stand_in, &mut read_title_bytes, f)
}

/// How `PALMLINE_RT_MINIMIZE` asks static bottom-level structures to be built ([`minimized`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Minimize {
    Off,
    /// On a card whose memory budget is under [`MINIMIZE_BELOW`].
    Auto,
    On,
}

/// The card memory budget under which [`Minimize::Auto`] builds static bottom-level
/// structures to use less memory: 9 GiB, so 8 GB cards.
const MINIMIZE_BELOW: u64 = 9 << 30;

/// `PALMLINE_RT_MINIMIZE` as read: unset, empty or `auto` by the card's budget, an on word
/// always, an off word never; anything else is taken as unset.
fn minimize_asked(value: Option<&str>) -> Minimize {
    match value.map(str::trim) {
        None | Some("") => Minimize::Auto,
        Some(v) if v.eq_ignore_ascii_case("auto") => Minimize::Auto,
        Some(v) => match palmline_core::switch::on_off(v) {
            Some(true) => Minimize::On,
            Some(false) => Minimize::Off,
            None => Minimize::Auto,
        },
    }
}

/// `flags` with D3D12's `MINIMIZE_MEMORY` added where `minimize` is on for the structure: a
/// bottom level the title builds once and never updates (neither `ALLOW_UPDATE` nor
/// `PERFORM_UPDATE`) and asks no `PREFER_FAST_TRACE` of. A structure that is updated keeps its
/// flags as they were, so its builds and in-place updates take the same ones; a top level is
/// rebuilt every frame and is left alone.
fn minimize_flags(top: bool, flags: u32, minimize: bool) -> u32 {
    let update = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0 as u32 | 0x20;
    let fast_trace = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32;
    if minimize && !top && flags & (update | fast_trace) == 0 {
        flags | D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_MINIMIZE_MEMORY.0 as u32
    } else {
        flags
    }
}

/// Whether static bottom-level structures are built with `MINIMIZE_MEMORY` this run
/// (`PALMLINE_RT_MINIMIZE`; by default on a card whose budget is under [`MINIMIZE_BELOW`]):
/// decided once, at the first structure, so that every prebuild and build of the run takes
/// the same flags and the sizes the title was told hold. From Nimbuuuuu/Luffy a9bff48 and
/// shadder6/SHADDER 02ce6d8 (GPL-3.0-or-later).
fn minimized() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let asked = minimize_asked(std::env::var("PALMLINE_RT_MINIMIZE").ok().as_deref());
        let budget = crate::cardmem::figures().map_or(0, |f| f.budget);
        let on = match asked {
            Minimize::Off => false,
            Minimize::On => true,
            Minimize::Auto => budget != 0 && budget < MINIMIZE_BELOW,
        };
        if on || asked != Minimize::Auto {
            tracing::info!(
                on,
                budget_mib = budget >> 20,
                "host ray tracing: static bottom-level structures built to use less memory (MINIMIZE_MEMORY; \
                 by default under a 9 GiB budget, PALMLINE_RT_MINIMIZE=0 turns it off, 1 on)"
            );
        }
        on
    })
}

/// D3D12 inputs of a structure: `count` instances at `instances` for a top level, `geometries`
/// for a bottom level. The prebuild and the build make theirs here, with [`minimized`]'s
/// `MINIMIZE_MEMORY` on a static bottom level alike.
pub(super) fn host_inputs(
    top: bool,
    flags: u32,
    count: u32,
    geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC],
    instances: u64,
) -> D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
    D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: if top {
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL
        } else {
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL
        },
        Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS(minimize_flags(top, flags, minimized()) as i32),
        NumDescs: if top { count } else { geometries.len() as u32 },
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        Anonymous: if top {
            D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { InstanceDescs: instances }
        } else {
            D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: geometries.as_ptr() }
        },
    }
}

/// In place of the DLL's `GetRaytracingAccelerationStructurePrebuildInfo(inputs, stream,
/// info)`: the sizes (result, scratch, update scratch) the title is told for a structure of the
/// 24-byte D3D12 inputs at `inputs` (descriptions as the build's, [`header`] and [`describe`]),
/// the host device's prebuild of them; 0 for inputs the layer does not build by their
/// description (counted by why), which the title takes as no structure. `None` without host
/// ray tracing ([`ready`]): the console library answers ([`crate::bvh`]). The stream
/// description (the console's, of a dehydrated structure) is null at every call the title
/// makes; one that is not is said once, counted and not read.
pub(crate) fn prebuild(inputs: u64, stream: u64) -> Option<[u64; 3]> {
    let Some(ready) = ready() else {
        C[C_PREBUILD_CONSOLE].fetch_add(1, Ordering::Relaxed);
        return None;
    };
    if stream != 0 {
        C[C_PREBUILD_STREAM].fetch_add(1, Ordering::Relaxed);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                stream = format_args!("{stream:#x}"),
                "host ray tracing: a prebuild with a stream description; answered with the host's sizes of its \
                 inputs, the description not read"
            );
        });
    }
    let stand_in = ready.empty_gpu;
    let sized = header(inputs).and_then(|h| {
        let mut geometries = Vec::new();
        if !h.top {
            let n = h.count.min(MOST_GEOMETRIES);
            geometries.reserve(n as usize);
            for_each_geometry_desc(h.descs, n, stand_in, |d| {
                geometries.push(d.desc);
                Ok(())
            })?;
        }
        let instances = if h.top && h.count > 0 { stand_in } else { 0 };
        // (as a build is sized, [`size_job`]: without `PERFORM_UPDATE`)
        let inputs = host_inputs(h.top, h.flags & !0x20, h.count, &geometries, instances);
        let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        // SAFETY: inputs whose descriptions live through the call; D3D12 reads no address.
        unsafe { ready.device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
        Ok((h.top, h.top.then_some(h.count), info))
    });
    match sized {
        Ok((top, top_count, info)) => {
            C[if top { C_PREBUILD_TOP } else { C_PREBUILD_BOTTOM }].fetch_add(1, Ordering::Relaxed);
            if let Some(count) = top_count.filter(|_| info.ResultDataMaxSizeInBytes > 0) {
                let mut asked = top_asks();
                let most = asked.entry(info.ResultDataMaxSizeInBytes).or_insert(0);
                *most = (*most).max(count);
            }
            // A scratch of 0 is the title's word for no structure as much as a result of 0;
            // D3D12 may need none for a structure it builds: the title is told 256 bytes (the
            // scratch's alignment) for it.
            let result = info.ResultDataMaxSizeInBytes;
            let scratch = if result > 0 { info.ScratchDataSizeInBytes.max(256) } else { info.ScratchDataSizeInBytes };
            Some([result, scratch, info.UpdateScratchDataSizeInBytes])
        }
        Err(r) => {
            r.zero();
            Some([0; 3])
        }
    }
}

/// A geometry description (56 bytes) at `g` in host form ([`describe`], with the build's
/// addresses), the packed index buffer to decode for it: (host address and bias, triangles,
/// corner swap, its bytes, the bound of [`DECODE`]'s reads), the quantised positions to decode for it: (host address and bias of the
/// header, stride), its transform (title address, the 48 bytes there now; the description's
/// `Transform3x4` is set by [`place_transforms`]), and its title side.
#[allow(clippy::type_complexity)]
fn geometry_from_described(
    described: Described,
    copies: &mut Vec<(Arc<crate::shadow::Shadow>, u64, u64)>,
) -> Result<
    (
        D3D12_RAYTRACING_GEOMETRY_DESC,
        Option<((u64, u64), u32, bool, u32)>,
        Option<((u64, u64), u32)>,
        Option<(u64, [u32; 12])>,
        Seen,
    ),
    Refusal,
> {
    let Described { mut desc, index_format, vertex_format, transform, indices, vertices, ib, vb, stride, swap } =
        described;
    let comp = component(vertex_format).ok_or(Refusal::VertexFormat)?;
    let mut copy_of = |at: u64, len: u64| -> Result<u64, Refusal> {
        let c = crate::shadow::find(at, len).ok_or(Refusal::NoCopy)?;
        if c.left(at) < len {
            return Err(Refusal::NoCopy);
        }
        let gpu = c.gpu(at);
        copies.push((c, at, len));
        Ok(gpu)
    };
    // The title's bytes now: it wrote them before the call and does not again while the
    // record is in use ([`Job::transforms`]).
    let transform_bytes = if transform != 0 {
        Some((transform, read::<[u32; 12]>(transform).ok_or(Refusal::Unreadable)?))
    } else {
        None
    };
    // Vertex format 16, the console's quantised position ([`POSITIONS`]): its header, before
    // the vertex buffer, is read with the vertices from the same host copy.
    let quantised = vertex_format == 16;
    let mut positions = None;
    let vertex_gpu = if vertices > 0 {
        let len = u64::from(vertices - 1) * stride + vertex_bytes(vertex_format);
        let gpu = if quantised {
            let header = vb.checked_sub(HEADER).ok_or(Refusal::Header)?;
            // Readable title memory: a page that is not reads as zeros in a
            // copy. A piece's address is not memory: its system copy is
            // read (`crate::pieces`), and a header outside the vertex
            // buffer's piece is counted.
            crate::pieces::header(header, vb);
            read::<[u32; 8]>(crate::pieces::readable(header, HEADER, crate::pieces::Reader::Header)).ok_or(Refusal::Header)?;
            copy_of(header, HEADER + len)? + HEADER
        } else {
            copy_of(vb, len)?
        };
        if gpu % comp != 0 {
            return Err(Refusal::Alignment);
        }
        if quantised {
            let header = gpu - HEADER;
            // (the decoded buffer's address is set when it is made)
            positions = Some(((header & !15, header & 15), stride as u32));
            0
        } else {
            gpu
        }
    } else {
        0
    };
    let (index_gpu, decode) = match index_format {
        0 => (0, None),
        57 | 42 => {
            let size = if index_format == 57 { 2 } else { 4 };
            let gpu = copy_of(ib, u64::from(indices) * size)?;
            if gpu % size != 0 {
                return Err(Refusal::Alignment);
            }
            (gpu, None)
        }
        // 53 ([`describe`] takes no other)
        _ => {
            let len = crate::bvh::packed_indices(ib);
            if len == 0 {
                return Err(Refusal::Unreadable);
            }
            // The bound of the decode's reads, past the bias (larpcity c5f9a1d).
            let bytes = u32::try_from(len).ok().filter(|&n| n <= u32::MAX - 16).ok_or(Refusal::Unreadable)?;
            let gpu = copy_of(ib, len)?;
            if gpu % 4 != 0 {
                return Err(Refusal::Alignment);
            }
            // (the decoded buffer's address is set when it is made)
            (0, Some(((gpu & !15, gpu & 15), indices / 3, swap, bytes)))
        }
    };
    // SAFETY: triangle descriptions (`describe` makes only those).
    unsafe {
        let t = &mut desc.Anonymous.Triangles;
        t.Transform3x4 = 0;
        t.IndexBuffer = index_gpu;
        t.VertexBuffer.StartAddress = vertex_gpu;
    }
    #[cfg(feature = "diagnostics")]
    let seen = Source {
        vertices_at: vb,
        indices_at: ib,
        transform_at: transform,
        stride,
        vertex_format,
        index_format,
        swap,
        vertices,
        indices,
    };
    #[cfg(not(feature = "diagnostics"))]
    let seen = ();
    Ok((desc, decode, positions, transform_bytes, seen))
}

/// The instance counts the title asked top-level sizes for ([`prebuild`]): the host's size to
/// the largest count answered with it. The title sizes a top level's memory once, by a
/// prebuild of its capacity (`xmem_bvh_tlas_prebuild`), and builds any count up to that there.
static TOP_ASKS: Mutex<BTreeMap<u64, u32>> = Mutex::new(BTreeMap::new());

pub(super) fn top_asks() -> std::sync::MutexGuard<'static, BTreeMap<u64, u32>> {
    TOP_ASKS.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod minimize_tests {
    use super::*;

    #[test]
    fn minimize_memory_goes_only_on_static_bottom_levels_without_fast_trace() {
        let compaction = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION.0 as u32;
        let update = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0 as u32;
        let fast_trace = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32;
        let minimize = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_MINIMIZE_MEMORY.0 as u32;
        assert_eq!(minimize, 0x10);
        // A static bottom level, compactable or not.
        assert_eq!(minimize_flags(false, compaction, true), compaction | minimize);
        assert_eq!(minimize_flags(false, 0, true), minimize);
        // Off: as the title asked.
        assert_eq!(minimize_flags(false, compaction, false), compaction);
        // A top level, an updatable structure, an update, a fast trace: as asked.
        assert_eq!(minimize_flags(true, compaction, true), compaction);
        assert_eq!(minimize_flags(false, update, true), update);
        assert_eq!(minimize_flags(false, update | 0x20, true), update | 0x20);
        assert_eq!(minimize_flags(false, fast_trace | compaction, true), fast_trace | compaction);
    }

    #[test]
    fn the_switch_reads_auto_on_and_off() {
        for v in [None, Some(""), Some(" auto "), Some("AUTO"), Some("maybe")] {
            assert_eq!(minimize_asked(v), Minimize::Auto, "{v:?}");
        }
        for v in ["1", "on", "true", " yes "] {
            assert_eq!(minimize_asked(Some(v)), Minimize::On, "{v:?}");
        }
        for v in ["0", "off", "false", "no"] {
            assert_eq!(minimize_asked(Some(v)), Minimize::Off, "{v:?}");
        }
    }
}
