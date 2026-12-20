//! The builder's calls in place of the DLL's: build, rehydrate and copy,
//! their scratch and compacted-size asks, and the geometry transforms put
//! in a list's upload memory.

use std::collections::BTreeMap;
#[cfg(feature = "diagnostics")]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::*;

use crate::host::HostList;
use crate::sparse::Span;

use super::{
    C, C_CALL_BUILDS, C_CALL_COPIES, C_CALL_REHYDRATES, C_COMPACTED, C_COMPACTED_FROM,
    C_COMPACTED_TO, C_COMPACT_UNREAD, C_COPIES, C_COPY_OTHER_MODE,
    C_COPY_WITHOUT, C_NO_LIST, C_NO_MEMORY, C_POST_ASKED, C_POST_OTHER_TYPE, C_REHYDRATE_OVER,
    C_SCRATCH_NONE, C_SCRATCH_NOT_OWNED, C_SCRATCH_UNALIGNED, C_TRANSFORMS, ready,
};
use super::blocks::{BlockRange, placed};
#[cfg(feature = "diagnostics")]
use super::hits::{MADE, Made, Source, TOPS, with};
use super::inputs::{COPIES, Header, decode_header, header_with, job_with_header, size_job};
#[cfg(feature = "diagnostics")]
use super::leaves::leaf_flags;
use super::live::keep_span;
use super::passes::{MOST_GROUPS, decoded_indices, pre_copy_uav_targets, structure_copy_wait, uav_barrier_for};
use super::pool::{POS, Range, X_COPIED, allocate};
use super::record::{ALLOW_UPDATE, AsClone, BuildPlan, BuildSource, keeps_whole, plan_build, record};
use super::structures::{Kept, Refusal, Structure, gone, map, map_read, put_on};

// ---- the hooks ----

/// # Safety
/// Implementors must be plain old data with no invalid bit patterns and no
/// padding gaps relied upon as initialized bytes.
pub(super) unsafe trait PlainBytes: Copy {}
unsafe impl PlainBytes for u32 {}
unsafe impl PlainBytes for u64 {}
unsafe impl<const N: usize> PlainBytes for [u8; N] {}
unsafe impl<const N: usize> PlainBytes for [u32; N] {}
unsafe impl PlainBytes for RawInputsHeader {}
unsafe impl PlainBytes for RawGeometryDesc {}
unsafe impl PlainBytes for RawBuildDescPrefix {}
unsafe impl PlainBytes for RawBuildDesc {}
unsafe impl PlainBytes for RawPostBuildDesc {}
unsafe impl PlainBytes for RawRehydrateDesc {}

#[inline]
pub(super) fn read_title_bytes(at: u64, dst: &mut [u8]) -> bool {
    crate::host::read_into(at as *const u8, dst)
}

pub(super) fn read_with<T: PlainBytes + Default>(
    at: u64,
    read_bytes: &mut impl FnMut(u64, &mut [u8]) -> bool,
) -> Option<T> {
    if at == 0 || at.checked_add(size_of::<T>() as u64).is_none() {
        return None;
    }
    let mut v = T::default();
    // SAFETY: `T: PlainBytes` accepts any initialized bit pattern across `size_of::<T>()` bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut((&raw mut v).cast::<u8>(), size_of::<T>()) };
    read_bytes(at, bytes).then_some(v)
}

pub(super) fn read_slice_with<T: PlainBytes>(
    at: u64,
    dst: &mut [T],
    read_bytes: &mut impl FnMut(u64, &mut [u8]) -> bool,
) -> bool {
    if at == 0 || dst.is_empty() {
        return false;
    }
    let byte_len = std::mem::size_of_val(dst);
    if u64::try_from(byte_len).ok().and_then(|n| at.checked_add(n)).is_none() {
        return false;
    }
    // SAFETY: `T: PlainBytes` accepts any byte pattern and `dst` spans `byte_len` bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut(dst.as_mut_ptr().cast::<u8>(), byte_len) };
    read_bytes(at, bytes)
}

/// Reads a `T` of title memory.
pub(super) fn read<T: PlainBytes + Default>(at: u64) -> Option<T> {
    read_with(at, &mut read_title_bytes)
}

/// Wire layout of the 24-byte `D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS` header.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct RawInputsHeader {
    pub(super) kind: u32,
    pub(super) flags: u32,
    pub(super) count: u32,
    pub(super) layout: u32,
    pub(super) descs: u64,
}
const _: () = assert!(size_of::<RawInputsHeader>() == 24);
const _: () = assert!(std::mem::offset_of!(RawInputsHeader, kind) == 0);
const _: () = assert!(std::mem::offset_of!(RawInputsHeader, flags) == 4);
const _: () = assert!(std::mem::offset_of!(RawInputsHeader, count) == 8);
const _: () = assert!(std::mem::offset_of!(RawInputsHeader, layout) == 12);
const _: () = assert!(std::mem::offset_of!(RawInputsHeader, descs) == 16);

/// Wire layout of the 56-byte `D3D12_RAYTRACING_GEOMETRY_DESC` (triangles arm).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct RawGeometryDesc {
    pub(super) kind: u32,
    pub(super) flags: u32,
    pub(super) transform: u64,
    pub(super) index_format: u32,
    pub(super) vertex_format: u32,
    pub(super) indices: u32,
    pub(super) vertices: u32,
    pub(super) ib: u64,
    pub(super) vb: u64,
    pub(super) stride_word: u64,
}
const _: () = assert!(size_of::<RawGeometryDesc>() == 56);
const _: () = assert!(std::mem::offset_of!(RawGeometryDesc, kind) == 0);
const _: () = assert!(std::mem::offset_of!(RawGeometryDesc, flags) == 4);
const _: () = assert!(std::mem::offset_of!(RawGeometryDesc, transform) == 8);
const _: () = assert!(std::mem::offset_of!(RawGeometryDesc, index_format) == 16);
const _: () = assert!(std::mem::offset_of!(RawGeometryDesc, vertex_format) == 20);
const _: () = assert!(std::mem::offset_of!(RawGeometryDesc, indices) == 24);
const _: () = assert!(std::mem::offset_of!(RawGeometryDesc, vertices) == 28);
const _: () = assert!(std::mem::offset_of!(RawGeometryDesc, ib) == 32);
const _: () = assert!(std::mem::offset_of!(RawGeometryDesc, vb) == 40);
const _: () = assert!(std::mem::offset_of!(RawGeometryDesc, stride_word) == 48);

/// Accessed 64-byte prefix (`+0x00..+0x40`) of an 80-byte batched build description.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct RawBuildDescPrefix {
    pub(super) dest: u64,
    pub(super) inputs: RawInputsHeader,
    pub(super) source: u64,
    pub(super) scratch: u64,
    pub(super) post_count: u32,
    pub(super) _pad_34: u32,
    pub(super) post_at: u64,
}
const _: () = assert!(size_of::<RawBuildDescPrefix>() == 64);
const _: () = assert!(std::mem::offset_of!(RawBuildDescPrefix, dest) == 0x00);
const _: () = assert!(std::mem::offset_of!(RawBuildDescPrefix, inputs) == 0x08);
const _: () = assert!(std::mem::offset_of!(RawBuildDescPrefix, source) == 0x20);
const _: () = assert!(std::mem::offset_of!(RawBuildDescPrefix, scratch) == 0x28);
const _: () = assert!(std::mem::offset_of!(RawBuildDescPrefix, post_count) == 0x30);
const _: () = assert!(std::mem::offset_of!(RawBuildDescPrefix, post_at) == 0x38);

/// Full 80-byte (`0x50`) batched build description in `BuildRaytracingAccelerationStructureBatched2X`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct RawBuildDesc {
    pub(super) prefix: RawBuildDescPrefix,
    pub(super) _tail: [u64; 2],
}
const _: () = assert!(size_of::<RawBuildDesc>() == 80);
const _: () = assert!(std::mem::offset_of!(RawBuildDesc, prefix) == 0);

/// 16-byte `D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC` (12 active bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct RawPostBuildDesc {
    pub(super) dest: u64,
    pub(super) kind: u32,
    pub(super) _pad: u32,
}
pub(super) const POST_BUILD_ACTIVE_BYTES: usize = 12;
const _: () = assert!(size_of::<RawPostBuildDesc>() == 16);
const _: () = assert!(std::mem::offset_of!(RawPostBuildDesc, dest) == 0);
const _: () = assert!(std::mem::offset_of!(RawPostBuildDesc, kind) == 8);

/// 48-byte (`0x30`) batched rehydrate description in `RehydrateRaytracingAccelerationStructureBatched2X`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct RawRehydrateDesc {
    pub(super) dest: u64,
    pub(super) inputs: RawInputsHeader,
    pub(super) _tail: [u64; 2],
}
const _: () = assert!(size_of::<RawRehydrateDesc>() == 48);
const _: () = assert!(std::mem::offset_of!(RawRehydrateDesc, dest) == 0x00);
const _: () = assert!(std::mem::offset_of!(RawRehydrateDesc, inputs) == 0x08);

/// Decodes a 12-byte post-build descriptor entry `(dest, kind)`; `None` on a short slice.
pub(super) fn decode_post_build_entry(bytes: &[u8]) -> Option<(u64, u32)> {
    let b: &[u8; POST_BUILD_ACTIVE_BYTES] = bytes.get(..POST_BUILD_ACTIVE_BYTES)?.try_into().ok()?;
    let dest = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
    let kind = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
    Some((dest, kind))
}

#[cfg(test)]
pub(super) fn decode_build_prefix_bytes(bytes: &[u8]) -> Option<RawBuildDescPrefix> {
    let b: &[u8; 64] = bytes.get(..64)?.try_into().ok()?;
    let u32_at = |off: usize| u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]);
    let u64_at = |off: usize| {
        u64::from_le_bytes([
            b[off], b[off + 1], b[off + 2], b[off + 3], b[off + 4], b[off + 5], b[off + 6], b[off + 7],
        ])
    };
    Some(RawBuildDescPrefix {
        dest: u64_at(0x00),
        inputs: RawInputsHeader {
            kind: u32_at(0x08),
            flags: u32_at(0x0C),
            count: u32_at(0x10),
            layout: u32_at(0x14),
            descs: u64_at(0x18),
        },
        source: u64_at(0x20),
        scratch: u64_at(0x28),
        post_count: u32_at(0x30),
        _pad_34: u32_at(0x34),
        post_at: u64_at(0x38),
    })
}

#[cfg(test)]
pub(super) fn decode_rehydrate_bytes(bytes: &[u8]) -> Option<RawRehydrateDesc> {
    let b: &[u8; 32] = bytes.get(..32)?.try_into().ok()?;
    let u32_at = |off: usize| u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]);
    let u64_at = |off: usize| {
        u64::from_le_bytes([
            b[off], b[off + 1], b[off + 2], b[off + 3], b[off + 4], b[off + 5], b[off + 6], b[off + 7],
        ])
    };
    Some(RawRehydrateDesc {
        dest: u64_at(0x00),
        inputs: RawInputsHeader {
            kind: u32_at(0x08),
            flags: u32_at(0x0C),
            count: u32_at(0x10),
            layout: u32_at(0x14),
            descs: u64_at(0x18),
        },
        _tail: [0; 2],
    })
}

/// One structure of a call, as the host builds it.
#[derive(Default)]
pub(super) struct Job {
    pub(super) dest: u64,
    /// A refused build, kept in the call's order only to end the structure at its destination
    /// there ([`refuse_build`]): no inputs or resources are prepared for it.
    pub(super) refused: bool,
    pub(super) top: bool,
    pub(super) flags: u32,
    pub(super) count: u32,
    /// Bottom level: the geometry descriptions (host addresses).
    pub(super) geometries: Vec<D3D12_RAYTRACING_GEOMETRY_DESC>,
    /// Bottom level: packed index buffers to decode (geometry, source, triangles, corner swap,
    /// the packed buffer's bytes from the source's address and bias).
    pub(super) decodes: Vec<(usize, (u64, u64), u32, bool, u32)>,
    /// Bottom level, an update: the decoded indices the structure it updates kept ([`Kept`]),
    /// as the map had them before the call was recorded. Taken in place of
    /// [`decodes`](Job::decodes) only once the structure standing there is checked again, under
    /// the map's lock, to still hold these very indices.
    pub(super) cached: Option<Arc<Kept>>,
    /// Bottom level: the decoded indices this build records and keeps for its updates.
    pub(super) kept: Option<Arc<Kept>>,
    /// Bottom level: quantised positions (vertex format 16) to decode (geometry, source of the
    /// header and vertices, vertices, stride).
    pub(super) positions: Vec<(usize, (u64, u64), u32, u32)>,
    /// Bottom level: each geometry's 3x4 transform (geometry, title address, its 48 bytes as
    /// read at the call), put in the list's upload memory where the build reads it
    /// ([`place_transforms`]). The title writes a transform only where it makes the record
    /// that holds it (`rt_MakeBvhRecord_Prebuild`, `rt_make_blob_bvh_record`,
    /// `rt_bvh_record_copy`), before it hands the record to the call, in memory of the
    /// coherent heap no object holds; nothing on the GPU but the builder reads it.
    pub(super) transforms: Vec<(usize, u64, [u32; 12])>,
    /// Top level: the title's instance array (host address, its bias from 16 bytes).
    pub(super) instances: Option<(u64, u32)>,
    /// Top level: its instance array's range ([`instance_array`]).
    pub(super) array: Option<Arc<Range>>,
    /// The host's sizes of the structure, built in full ([`size_job`]).
    pub(super) info: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO,
    /// What an update of the structure must keep of its geometries or instances
    /// ([`geom_signature`](super::record::geom_signature)), of the inputs as the build takes
    /// them, transforms still to be put in upload memory included ([`size_job`]).
    pub(super) geom_sig: u64,
    /// A build's: the [`Block`] its destination lies in, with the range the title gave it and
    /// the destination's place in a reserved buffer ([`placed`]). `None` for a rehydrate's (a
    /// prebuilt structure, in a [`Slab`]).
    pub(super) block: Option<BlockRange>,
    /// A build's in a reserved block: the span of its destination's bytes ([`placed`]).
    pub(super) span: Option<Arc<Span>>,
    /// A build's: the bytes reserved for it at the call ([`Job::reservation`]), which a later
    /// update of the same structure in the call takes as its source's size.
    pub(super) placed_bytes: u64,
    /// A build's: its range of the title's scratch buffer, the host address and the bytes
    /// ([`title_scratch`]). `None` for a rehydrate's: the title gives a rehydrate no scratch,
    /// and the layer's own is used.
    pub(super) scratch: Option<(u64, u64)>,
    /// Where the title asks for the structure's compacted size (its post-build
    /// descriptions' destinations).
    pub(super) posts: Vec<u64>,
    /// Top level: the title's instance descriptions as read at the call, for the report.
    #[cfg(feature = "diagnostics")]
    pub(super) described: Vec<[u32; 16]>,
    /// Bottom level: where each geometry's triangles are in title memory, for the report.
    #[cfg(feature = "diagnostics")]
    pub(super) sources: Vec<Source>,
}

impl Job {
    /// A refused build at `dest` ([`Job::refused`]).
    pub(super) fn refusal(dest: u64) -> Self {
        Self { dest, refused: true, ..Default::default() }
    }

    /// The bytes its packed indices take decoded ([`decoded_indices`]); with any at all, at
    /// least 256: a build whose packed geometries have no triangles still needs a live index
    /// buffer, on 256 bytes.
    pub(super) fn index_len(&self) -> u64 {
        if self.decodes.is_empty() {
            return 0;
        }
        self.decodes.iter().map(|d| decoded_indices(d.2)).sum::<u64>().max(256)
    }

    /// The build reserved for at the call: an update of the structure an earlier job of the
    /// call builds at the same destination takes that build as its source (none, where that
    /// build was refused); else of the structure mapped there now (`mapped`).
    pub(super) fn reservation(&self, earlier: &[Job], mapped: impl FnOnce() -> Option<BuildSource>) -> BuildPlan {
        let current = if self.flags & 0x20 == 0 {
            None
        } else if let Some(prior) = earlier.iter().rev().find(|j| j.dest == self.dest) {
            (!prior.refused).then_some(BuildSource {
                layout: (prior.top, prior.flags & ALLOW_UPDATE != 0, prior.flags & !0x20, prior.geom_sig),
                bytes: prior.placed_bytes,
                gpu: self.dest,
            })
        } else {
            mapped()
        };
        self.plan(current, self.dest)
    }

    /// The build of this job over the structure `current` at card address `gpu` ([`plan_build`]).
    pub(super) fn plan(&self, current: Option<BuildSource>, gpu: u64) -> BuildPlan {
        plan_build(current, self.top, self.flags, self.geom_sig, gpu, self.info.ResultDataMaxSizeInBytes)
    }
}

/// The structure at `dest` ends: it is not built, and nothing names it.
pub(super) fn clear_destination(dest: u64) {
    map().as_mut().and_then(|m| gone(m, dest));
}

/// A build at `dest` is refused. Where an earlier job of the call builds or updates that
/// structure, or is a top level whose instances may name it, the structure ends only where the
/// call's builds are recorded, in their order ([`recording_jobs`]): an earlier update keeps its
/// source and its compacted size, and an earlier top level the bottom levels it names. Else it
/// ends here (`clear`).
pub(super) fn refuse_build(jobs: &mut Vec<Job>, dest: u64, clear: impl FnOnce(u64)) {
    if jobs.iter().any(|j| j.dest == dest || j.instances.is_some()) {
        jobs.push(Job::refusal(dest));
    } else {
        clear(dest);
    }
}

/// The jobs to record with their index in the call (which the instance tables, the copies and
/// the compacted sizes go by); a refused one's structure ends where it comes (`clear`).
pub(super) fn recording_jobs(jobs: &mut [Job], mut clear: impl FnMut(u64)) -> impl Iterator<Item = (usize, &mut Job)> {
    jobs.iter_mut().enumerate().filter_map(move |(k, job)| {
        if job.refused {
            clear(job.dest);
            None
        } else {
            Some((k, job))
        }
    })
}

/// In place of the DLL's `BuildRaytracingAccelerationStructureBatched2X(list, count, descs)`:
/// the title's asks for compacted sizes (the descriptions' post-build information) are
/// answered from the host structures.
///
/// Each structure is built at its destination, in the block of the title's structure memory
/// it lies in, when its host size fits the range the title gave it ([`placed`], decided here,
/// where no lock of the layer is held: the arena's entries take a lock of the title's), with
/// the scratch the title gave it ([`title_scratch`]).
pub(super) fn read_build_batch_with(
    base: u64,
    count: usize,
    read_bytes: &mut impl FnMut(u64, &mut [u8]) -> bool,
) -> (Vec<u64>, Vec<(usize, u64, Result<Header, Refusal>, Vec<u64>)>) {
    if count == 0 || base == 0 {
        return (Vec::new(), Vec::new());
    }
    // Batch-read all 80-byte build descriptions in one call when contiguous and readable;
    // fall back to per-entry reads if the batch spans an unreadable boundary.
    let batch: Option<Vec<RawBuildDesc>> = count
        .checked_mul(size_of::<RawBuildDesc>())
        .and_then(|bytes| u64::try_from(bytes).ok())
        .and_then(|bytes| base.checked_add(bytes))
        .and_then(|_| {
            let mut raw = vec![RawBuildDesc::default(); count];
            read_slice_with(base, &mut raw, read_bytes).then_some(raw)
        });
    let scratches: Vec<u64> = match &batch {
        Some(raw) => raw.iter().map(|r| r.prefix.scratch).collect(),
        None => (0..count as u64)
            .map(|i| {
                i.checked_mul(80)
                    .and_then(|off| base.checked_add(off))
                    .and_then(|d| d.checked_add(0x28))
                    .and_then(|a| read_with::<u64>(a, read_bytes))
                    .unwrap_or(0)
            })
            .collect(),
    };
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let entry = if let Some(raw) = &batch {
            let p = raw[i].prefix;
            if p.dest == 0 {
                continue;
            }
            (p.dest, decode_header(p.inputs), post_asks_from_with(p.post_count, p.post_at, read_bytes))
        } else {
            let Some(d) = (i as u64).checked_mul(80).and_then(|off| base.checked_add(off)) else {
                continue;
            };
            if let Some(p) = read_with::<RawBuildDescPrefix>(d, read_bytes) {
                if p.dest == 0 {
                    continue;
                }
                (p.dest, decode_header(p.inputs), post_asks_from_with(p.post_count, p.post_at, read_bytes))
            } else {
                let Some(dest) = read_with::<u64>(d, read_bytes).filter(|&a| a != 0) else { continue };
                let posts = match (
                    d.checked_add(0x30).and_then(|a| read_with::<u32>(a, read_bytes)),
                    d.checked_add(0x38).and_then(|a| read_with::<u64>(a, read_bytes)),
                ) {
                    (Some(n), Some(at)) => post_asks_from_with(n, at, read_bytes),
                    _ => Vec::new(),
                };
                let hdr = d
                    .checked_add(8)
                    .map_or(Err(Refusal::Unreadable), |a| header_with(a, read_bytes));
                (dest, hdr, posts)
            }
        };
        entries.push((i, entry.0, entry.1, entry.2));
    }
    (scratches, entries)
}

pub(crate) fn built(list: usize, count: u32, descs: *const u8) {
    let Some(ready) = ready() else { return };
    C[C_CALL_BUILDS].fetch_add(1, Ordering::Relaxed);
    let count = count.min(4096) as usize;
    // Every description's scratch address (+0x28): each build's range ends where the next of
    // the call begins.
    let (scratches, entries) = read_build_batch_with(descs as u64, count, &mut read_title_bytes);
    let mut jobs: Vec<Job> = Vec::new();
    for (i, dest, hdr, posts) in entries {
        if let Some(mut job) = job_with_header(dest, hdr) {
            job.posts = posts;
            size_job(ready, &mut job);
            // An update writes where its source stands and needs the source's bytes (D3D12: "the
            // memory requirement for the output acceleration structure is the same as in the
            // input"), not a full build's: the title updates a compacted structure in the range
            // it allocated at the compacted size. An update its source does not take (none
            // there, other flags or geometries) is made a full build ([`record_jobs`]) and
            // needs a full build's. The source is an earlier build of the call at the same
            // destination, else the structure mapped there; it is checked again where the
            // build is recorded.
            let plan = job.reservation(&jobs, || map_read().as_ref().and_then(|m| m.get(&dest)).map(BuildSource::from));
            let need = plan.bytes;
            let what = match (plan.updating(), job.flags & 0x20 != 0) {
                (true, _) => "an update",
                (_, true) => "an update its structure does not take, a full build",
                _ => "a build",
            };
            let Some((block, span)) = placed(dest, need, what) else {
                refuse_build(&mut jobs, dest, clear_destination);
                continue;
            };
            let Some(scratch) = title_scratch(scratches[i], &scratches) else {
                refuse_build(&mut jobs, dest, clear_destination);
                continue;
            };
            job.block = Some(block);
            job.span = span;
            job.placed_bytes = need;
            job.scratch = Some(scratch);
            jobs.push(job);
        } else {
            refuse_build(&mut jobs, dest, clear_destination);
        }
    }
    record(list, jobs, false);
}

/// The scratch the title gave a build: its address `at` in the
/// title's scratch buffer (`rt_BuildBvhBatch_dup` hands each build of a batch the next range
/// of it, on 256 bytes, of the size its prebuild returned, the host's), as the host address
/// of the buffer's copy, and the bytes to the next build's range in the same call (`all`, the
/// call's scratch addresses) or to the buffer's end. The title's buffer is memory the card
/// owns (`gbuf_new_rw_transient`: the alias pool or the write-combined heap), whose copy is a
/// buffer in the card's memory with unordered access that nothing copies in or out
/// (`crate::shadow`, `owned_copy`), kept by the list it is used on; between batches that
/// reuse the buffer the title puts an unordered access barrier, as on the console. Refused,
/// counted (the caller ends the structure), when the description names no scratch, the address
/// is in no memory the card owns, or its host address is not on 256 bytes.
fn title_scratch(at: u64, all: &[u64]) -> Option<(u64, u64)> {
    let refuse = |why: usize| {
        C[why].fetch_add(1, Ordering::Relaxed);
        None
    };
    if at == 0 {
        return refuse(C_SCRATCH_NONE);
    }
    let Some(copy) = crate::shadow::find(at, 1).filter(|c| c.owned()) else {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                at = format_args!("{at:#x}"),
                "host ray tracing: a build's scratch is not in memory the card owns; refused"
            );
        });
        return refuse(C_SCRATCH_NOT_OWNED);
    };
    let left = copy.left(at);
    let range = all.iter().filter(|&&s| s > at).min().map_or(left, |&next| (next - at).min(left));
    let gpu = copy.gpu(at);
    // D3D12 wants a build's scratch on 256 bytes; the title's are (its cursor steps by 256 from
    // its buffer's start), so the host's are when the copy begins where the title's buffer does.
    if !gpu.is_multiple_of(256) {
        return refuse(C_SCRATCH_UNALIGNED);
    }
    COPIES.with(|c| c.borrow_mut().push((copy, at, range)));
    Some((gpu, range))
}

pub(super) fn post_asks_from_with(
    n: u32,
    at: u64,
    read_bytes: &mut impl FnMut(u64, &mut [u8]) -> bool,
) -> Vec<u64> {
    let entries = n.min(16) as usize;
    if entries == 0 || at == 0 {
        return Vec::new();
    }
    // Read all `entries` descriptors in one stack-buffered call (up to 16 * 16 = 256 bytes,
    // stopping after the last entry's 12 active bytes so trailing padding never touches an
    // adjacent page); fall back to one 12-byte read per entry if the batch read fails.
    let mut buf = [0u8; 16 * size_of::<RawPostBuildDesc>()];
    let span = (entries - 1) * size_of::<RawPostBuildDesc>() + POST_BUILD_ACTIVE_BYTES;
    let batch_ok = at.checked_add(span as u64).is_some() && read_bytes(at, &mut buf[..span]);
    let mut asks = Vec::new();
    for p in 0..entries {
        let entry = if batch_ok {
            let off = p * size_of::<RawPostBuildDesc>();
            decode_post_build_entry(&buf[off..off + POST_BUILD_ACTIVE_BYTES])
        } else {
            at.checked_add((p as u64) * 16)
                .and_then(|addr| read_with::<[u8; POST_BUILD_ACTIVE_BYTES]>(addr, read_bytes))
                .and_then(|raw| decode_post_build_entry(&raw))
        };
        let Some((dest, kind)) = entry else { continue };
        if dest == 0 {
            continue;
        }
        if kind == D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE.0 as u32 {
            C[C_POST_ASKED].fetch_add(1, Ordering::Relaxed);
            asks.push(dest);
            continue;
        }
        C[C_POST_OTHER_TYPE].fetch_add(1, Ordering::Relaxed);
        static SAID: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if !said.contains(&kind) {
            said.push(kind);
            tracing::warn!(
                kind,
                dest = format_args!("{dest:#x}"),
                "host ray tracing: the title asks for post-build information of a type other \
                 than the compacted size; not answered"
            );
        }
    }
    asks
}

/// The compacted-size asks of a build description's post-build descriptions (`n` entries at
/// `at`, each D3D12's 16 bytes: destination then info type). Asks of another type are counted
/// and not answered (the first of each type said once).
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn post_asks_from(n: u32, at: u64) -> Vec<u64> {
    post_asks_from_with(n, at, &mut read_title_bytes)
}

pub(super) fn read_rehydrate_batch_with(
    base: u64,
    count: usize,
    read_bytes: &mut impl FnMut(u64, &mut [u8]) -> bool,
) -> Vec<(u64, u64, u64, Result<Header, Refusal>)> {
    if count == 0 || base == 0 {
        return Vec::new();
    }
    let batch: Option<Vec<RawRehydrateDesc>> = count
        .checked_mul(size_of::<RawRehydrateDesc>())
        .and_then(|bytes| u64::try_from(bytes).ok())
        .and_then(|bytes| base.checked_add(bytes))
        .and_then(|_| {
            let mut raw = vec![RawRehydrateDesc::default(); count];
            read_slice_with(base, &mut raw, read_bytes).then_some(raw)
        });
    match &batch {
        Some(raw) => raw
            .iter()
            .enumerate()
            .filter(|(_, r)| r.dest != 0)
            .filter_map(|(i, r)| {
                let d = (i as u64).checked_mul(48).and_then(|off| base.checked_add(off))?;
                Some((i as u64, d, r.dest, decode_header(r.inputs)))
            })
            .collect(),
        None => (0..count as u64)
            .filter_map(|i| {
                let d = i.checked_mul(48).and_then(|off| base.checked_add(off))?;
                if let Some(r) = read_with::<RawRehydrateDesc>(d, read_bytes) {
                    (r.dest != 0).then(|| (i, d, r.dest, decode_header(r.inputs)))
                } else {
                    let dest = read_with::<u64>(d, read_bytes).filter(|&a| a != 0)?;
                    let hdr = d
                        .checked_add(8)
                        .map_or(Err(Refusal::Unreadable), |a| header_with(a, read_bytes));
                    Some((i, d, dest, hdr))
                }
            })
            .collect(),
    }
}

/// In place of the DLL's `RehydrateRaytracingAccelerationStructureBatched2X(list, count, descs,
/// cpu)`: full builds from the descriptions' inputs. Diagnostics builds also count the opaque
/// bits of the dehydrated leaves against the geometries' flags ([`leaf_flags`]).
pub(crate) fn rehydrated(list: usize, count: u32, descs: *const u8, cpu: *const u64) {
    let Some(ready) = ready() else { return };
    C[C_CALL_REHYDRATES].fetch_add(1, Ordering::Relaxed);
    #[cfg(not(feature = "diagnostics"))]
    let _ = cpu;
    let count = count.min(4096) as usize;
    let mut jobs = Vec::new();
    // (the description's index, its address, its destination, its pre-decoded inputs header)
    let dests = read_rehydrate_batch_with(descs as u64, count, &mut read_title_bytes);
    // A rehydrate where a structure stands: the title rehydrates a blob again while its
    // resource is loaded (or names one where its memory was not seen taken back).
    let over = map_read().as_ref().map_or(0, |m| dests.iter().filter(|e| m.contains_key(&e.2)).count());
    C[C_REHYDRATE_OVER].fetch_add(over as u64, Ordering::Relaxed);
    for (i, d, dest, hdr) in dests {
        #[cfg(not(feature = "diagnostics"))]
        let _ = (i, d);
        if let Some(mut job) = job_with_header(dest, hdr) {
            job.flags &= !0x20;
            size_job(ready, &mut job);
            #[cfg(feature = "diagnostics")]
            leaf_flags(&job, d, cpu as u64, i);
            jobs.push(job);
        } else {
            refuse_build(&mut jobs, dest, clear_destination);
        }
    }
    record(list, jobs, true);
}

/// In place of the DLL's `CopyRaytracingAccelerationStructure(list, dest, source, mode)`: a
/// copy in the compacting mode (D3D12's, 1) of a source built with `ALLOW_COMPACTION`, not kept
/// whole ([`super::record::kept_whole`]), whose compacted size the card has written compacts the host structure to that size; any other
/// copy is a clone, counted by why. The copy is made at its destination, in its block, when
/// its size fits the range the title gave it ([`placed`]).
pub(crate) fn copied(list: usize, dest: u64, source: u64, mode: u32) {
    let Some(ready) = ready() else { return };
    const COMPACT: u32 = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT.0 as u32;
    C[C_CALL_COPIES].fetch_add(1, Ordering::Relaxed);
    if mode != COMPACT && mode != D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_CLONE.0 as u32 {
        C[C_COPY_OTHER_MODE].fetch_add(1, Ordering::Relaxed);
        static SAID: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if !said.contains(&mode) {
            said.push(mode);
            tracing::warn!(
                mode,
                "host ray tracing: a structure copy of a mode other than clone and compact; made as a clone"
            );
        }
    }
    // The compacted size when this copy compacts, read once (the card writes it), and the
    // bytes the copy needs: the map is not held over the title's arena entries ([`placed`]).
    let sized = map_read().as_ref().and_then(|m| m.get(&source)).map(|from| {
        let compact = (mode == COMPACT)
            .then(|| {
                if let Some(why) = AsClone::of(from.compactable, || keeps_whole(from.updatable)) {
                    why.count();
                    return None;
                }
                let n = from.compacted_size();
                if n.is_none() {
                    C[C_COMPACT_UNREAD].fetch_add(1, Ordering::Relaxed);
                }
                n
            })
            .flatten();
        (compact, compact.unwrap_or(from.size))
    });
    let Some((compact, size)) = sized else {
        C[C_COPY_WITHOUT].fetch_add(1, Ordering::Relaxed);
        map().as_mut().and_then(|m| gone(m, dest));
        return;
    };
    // At the destination, in its block, when it fits the range the title gave it.
    let Some((placement, span)) = placed(dest, size, if compact.is_some() { "a compaction copy" } else { "a copy" }) else {
        clear_destination(dest);
        return;
    };
    let block = placement.resource;
    let done = crate::list::with_recording(list as crate::object::This, |l, state| {
        let mut m = map();
        let m = m.get_or_insert_with(BTreeMap::new);
        let Some(from) = m.get(&source) else {
            C[C_COPY_WITHOUT].fetch_add(1, Ordering::Relaxed);
            gone(m, dest);
            return;
        };
        // (rebuilt to take updates since its size was read: not compacted, and too small a
        // range for a clone)
        if compact.is_some() && keeps_whole(from.updatable) {
            gone(m, dest);
            return;
        }
        let (from_gpu, top, holds) = (from.gpu, from.top, from.holds.clone());
        let (build_flags, geom_sig) = (from.build_flags, from.geom_sig);
        // A compacted structure takes updates as its source did (D3D12 keeps in it what an
        // update needs while ALLOW_UPDATE is set, and an update's output needs its input's
        // bytes: the title updates it in place, in the range of the compacted size) and is not
        // compacted again; a clone keeps the source's flags and compacted size.
        let (updatable, compactable, compacted, updated) = match compact {
            Some(_) => (from.updatable, false, None, None),
            None => (from.updatable, from.compactable, from.compacted.clone(), from.updated.clone()),
        };
        if let Some(n) = compact {
            C[C_COMPACTED].fetch_add(1, Ordering::Relaxed);
            C[C_COMPACTED_FROM].fetch_add(from.size, Ordering::Relaxed);
            C[C_COMPACTED_TO].fetch_add(n, Ordering::Relaxed);
        }
        let (from_resource, from_span) = (from.resource.clone(), from.span.clone());
        let from_indices = from.indices.clone();
        let (from_range, ranges) = (from.range.clone(), from.ranges.clone());
        let Ok(l4) = l.list.cast::<ID3D12GraphicsCommandList4>() else {
            gone(m, dest);
            return;
        };
        let (resource, gpu) = (block, dest);
        // The copy's positions: the destination's own range again where it holds them, else a
        // new one.
        let fits = |s: &Structure| s.range.as_ref().zip(from_range.as_ref()).is_some_and(|(d, f)| d.len >= f.len);
        let range = from_range.as_ref().and_then(|f| {
            let own = m.get(&dest).filter(|s| s.top == top && fits(s)).and_then(|s| s.range.clone());
            own.or_else(|| allocate(f.len, f.triangles, f.array))
        });
        if top && from_range.is_some() && range.is_none() {
            // No room for the instance array: no host structure.
            gone(m, dest);
            return;
        }
        let how = if compact.is_some() {
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT
        } else {
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_CLONE
        };
        // The copy writes the destination's buffer and, with positions, the pool: what this
        // list did to them before (a build into a reused buffer, a positions write) is finished
        // first, as is the write of the source.
        let copy_positions = from_range.is_some() && range.is_some();
        let (targets, len) =
            pre_copy_uav_targets(&from_resource, &resource, copy_positions.then_some(&ready.copies.pool));
        let before = targets.map(uav_barrier_for);
        l.note_rt_write();
        l.noted_barrier();
        structure_copy_wait(l, crate::barriers::Wait::StructureCopyBefore);
        // SAFETY: an open list; both structures live while the list holds them, the pool as
        // long as the process.
        unsafe {
            l4.ResourceBarrier(&before[..len]);
            l4.CopyRaytracingAccelerationStructure(gpu, from_gpu, how);
        }
        if let (Some(f), Some(r)) = (&from_range, &range) {
            let copies = &ready.copies;
            copies.copy.bind(l);
            let quads = (f.len / 16) as u32;
            let groups = quads.div_ceil(64).clamp(1, MOST_GROUPS);
            // SAFETY: an open list; the pool lives as long as the process, both ranges while
            // the list holds them.
            unsafe {
                let constants = [f.at as u32, r.at as u32, quads, groups * 64];
                l.list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
                l.list.SetComputeRootUnorderedAccessView(1, copies.gpu);
                l.list.Dispatch(groups, 1, 1);
            }
            l.hold(Box::new([f.clone(), r.clone()]));
            state.host_compute_lost();
            POS[X_COPIED].fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: an open list; targeted UAV barriers on the written AS (and positions pool if copied).
        unsafe {
            if copy_positions {
                l4.ResourceBarrier(&[uav_barrier_for(&resource), uav_barrier_for(&ready.copies.pool)]);
            } else {
                l4.ResourceBarrier(&[uav_barrier_for(&resource)]);
            }
        }
        structure_copy_wait(l, crate::barriers::Wait::StructureCopyAfter);
        l.keep(&from_resource);
        l.keep(&resource);
        keep_span(l, &from_span);
        keep_span(l, &span);
        put_on(
            l,
            m,
            dest,
            Structure {
                resource,
                gpu,
                size,
                lease: None,
                span,
                top,
                updatable,
                build_flags,
                geom_sig,
                holds,
                range,
                ranges,
                compactable,
                compacted,
                updated,
                indices: from_indices,
                versions: Default::default(),
            },
        );
        C[C_COPIES].fetch_add(1, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        if top {
            with(&TOPS, |m| {
                if let Some(d) = m.get(&source).cloned() {
                    m.insert(dest, d);
                }
            });
        } else {
            with(&MADE, |m| {
                let geometries = m.get(&source).map(|f| f.geometries.clone()).unwrap_or_default();
                m.insert(dest, Made { how: format!("copied from {source:#x}"), geometries });
            });
        }
    });
    if done.is_none() {
        C[C_NO_LIST].fetch_add(1, Ordering::Relaxed);
    }
}

/// Puts the jobs' transforms ([`Job::transforms`]) in `l`'s upload memory, 48 bytes each (on
/// 16 bytes, as D3D12 asks), and points their geometries' `Transform3x4` there. Without
/// upload memory the jobs that have transforms are refused (counted: no buffer) and their
/// structures lose any host structure, in the order of the call's builds. In diagnostics builds the title's bytes are read again when the list is submitted, where the mirror read
/// them before, and compared ([`transforms_checked`]).
pub(super) fn place_transforms(l: &HostList, jobs: &mut [Job]) {
    let n: usize = jobs.iter().map(|j| j.transforms.len()).sum();
    if n == 0 {
        return;
    }
    let Some((gpu, data)) = l.scratch(48 * n as u64) else {
        C[C_NO_MEMORY].fetch_add(1, Ordering::Relaxed);
        for job in jobs {
            if !job.transforms.is_empty() {
                *job = Job::refusal(job.dest);
            }
        }
        return;
    };
    let mut at = 0u64;
    for job in jobs.iter_mut() {
        for &(g, _, bytes) in &job.transforms {
            // SAFETY: `data` maps `48 * n` bytes of upload memory the list holds until it is
            // reset; `at` stays below that.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr().cast::<u8>(), data.add(at as usize), 48) };
            job.geometries[g].Anonymous.Triangles.Transform3x4 = gpu + at;
            at += 48;
        }
    }
    C[C_TRANSFORMS].fetch_add(n as u64, Ordering::Relaxed);
    #[cfg(feature = "diagnostics")]
    {
        let kept: Vec<(u64, [u32; 12])> =
            jobs.iter().flat_map(|j| j.transforms.iter().map(|&(_, at, bytes)| (at, bytes))).collect();
        l.defer_host(move || transforms_checked(&kept));
    }
}

/// The transforms' check (diagnostics builds), at the
/// submission of the list a call's builds were recorded on: the title's 48 bytes at each
/// transform's address against those read at the call ([`TRANSFORM_CHECK`]).
#[cfg(feature = "diagnostics")]
fn transforms_checked(kept: &[(u64, [u32; 12])]) {
    for &(at, bytes) in kept {
        let mut now = [0u32; 12];
        // SAFETY: plain data of 48 bytes.
        let to = unsafe { std::slice::from_raw_parts_mut(now.as_mut_ptr().cast::<u8>(), 48) };
        let i = if !crate::host::read_title(at as *const u8, to) {
            T_UNREADABLE
        } else if now != bytes {
            static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::warn!(
                    at = format_args!("{at:#x}"),
                    "host ray tracing: a geometry transform changed in title memory between the title's build call and \
                     the submission of its list, the build used the bytes at the call (the first 8 are said)"
                );
            }
            T_CHANGED
        } else {
            T_SAME
        };
        TRANSFORM_CHECK[i].fetch_add(1, Ordering::Relaxed);
    }
}

/// The transforms' check since the last report: the same at the submission, changed, not
/// readable.
#[cfg(feature = "diagnostics")]
pub(super) static TRANSFORM_CHECK: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

#[cfg(feature = "diagnostics")]
pub(super) const T_SAME: usize = 0;

#[cfg(feature = "diagnostics")]
pub(super) const T_CHANGED: usize = 1;

#[cfg(feature = "diagnostics")]
pub(super) const T_UNREADABLE: usize = 2;
