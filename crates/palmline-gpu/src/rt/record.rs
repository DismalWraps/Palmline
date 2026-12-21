//! Recording a call's jobs on the host list: decodes and instance passes,
//! the builds, and the compacted sizes given to the title after them.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::*;

use crate::askwhy::{Ask, Who};
use crate::host::{HostList, host, transition};
use crate::sparse::Span;

use super::{
    C, C_BUILDS, C_COMPACT_UNFLAGGED, C_COMPACT_WHOLE, C_DECODED, C_DECODES_KEPT, C_UPDATE_UNSIZED, C_IN_PLACE, C_LARGER, C_NO_LIST, C_NO_MEMORY, C_POSITIONS,
    C_POSITION_VERTICES, C_POST_GIVEN, C_POST_NO_BUFFER, C_POST_NO_COPY, C_POST_UNFLAGGED,
    C_REHYDRATES, C_SCRATCH_SHORT, C_TOPS, C_UPDATES, C_UPDATE_RESIZED, C_UPDATE_WITHOUT, Ready,
    SCRATCH_MOST, made,
};
use super::blocks::range_at;
use super::calls::{Job, clear_destination, place_transforms, recording_jobs};
#[cfg(feature = "diagnostics")]
use super::hits::{Geometry, KEPT_BUILDS, MADE, Made, TOPS, with};
use super::inputs::{COPIES, host_inputs};
use super::live::{Holds, keep_holds, keep_span, live};
use super::passes::{decoded_indices, instance_array, uav_barrier, uav_barrier_for, write_copies};
#[cfg(feature = "diagnostics")]
use super::passes::count_instances;
use super::pool::{POS, Range, X_ARRAYS, X_IN_PLACE, allocate, copy_len};
use super::setup::{BufferUse, buffer};
use super::slabs::Lease;
use super::structures::{Kept, PostBuild, Refusal, SLOTS, Structure, gone, map, map_read, put_on};
use super::views::shown_built;

/// The runs of consecutive jobs of one level, recorded one after the other. A run snapshots the
/// bottom levels alive for its instance tables before it records its builds, so the bottom
/// levels built and refused before a top level in the call are finished first: its table sees
/// their addresses, copies and holds as published, and no removal that comes after it. A
/// refused job is a bottom level here (`top == false`).
pub(super) fn build_runs(jobs: &mut [Job]) -> impl Iterator<Item = &mut [Job]> {
    jobs.chunk_by_mut(|a, b| a.top == b.top)
}

/// Records `jobs` on the host list of the title's list `list`, run by run ([`build_runs`]):
/// the decodes and instance passes, then the builds and the compacted sizes.
pub(super) fn record(list: usize, mut jobs: Vec<Job>, rehydrate: bool) {
    let copies = COPIES.with(|c| std::mem::take(&mut *c.borrow_mut()));
    if jobs.is_empty() {
        return;
    }
    let Some(ready) = made() else {
        clear_refusals(&jobs);
        return;
    };
    let done = crate::list::with_recording(list as crate::object::This, |l, state| {
        for (copy, at, len) in &copies {
            copy.refresh(l, *at, *len, Ask::sized(Who::RtRange, *len));
        }
        let mut passes = false;
        for run in build_runs(&mut jobs) {
            passes |= record_jobs(ready, l, run, rehydrate);
        }
        if passes {
            // Our passes set the compute root signature and pipeline.
            state.host_compute_lost();
        }
    });
    if done.is_none() {
        C[C_NO_LIST].fetch_add(1, Ordering::Relaxed);
        clear_refusals(&jobs);
    }
}

/// No list to record the builds on: the structures of the refused builds still end.
fn clear_refusals(jobs: &[Job]) {
    for job in jobs.iter().filter(|j| j.refused) {
        clear_destination(job.dest);
    }
}

/// Takes the next entry for a job index from an index-sorted table list.
#[inline]
fn next_indexed<'a, T>(items: &'a [(usize, T)], cursor: &mut usize, index: usize) -> Option<&'a T> {
    while items.get(*cursor).is_some_and(|(at, _)| *at < index) {
        *cursor += 1;
    }
    let (at, item) = items.get(*cursor)?;
    if *at != index {
        return None;
    }
    *cursor += 1;
    Some(item)
}

#[cfg(test)]
mod indexed_table_tests {
    use super::next_indexed;

    #[test]
    fn sorted_cursor_matches_linear_lookup_for_sparse_indices() {
        let tables = [(1usize, 10usize), (4, 40), (7, 70)];
        let mut cursor = 0;

        for index in 0..9 {
            let expected = tables
                .iter()
                .find(|(at, _)| *at == index)
                .map(|(_, value)| value);
            assert_eq!(next_indexed(&tables, &mut cursor, index), expected);
        }
        assert_eq!(cursor, tables.len());
    }

    #[test]
    #[ignore = "microbenchmark; run in release mode with --ignored --nocapture"]
    fn benchmark_sorted_table_cursor() {
        use std::{hint::black_box, time::Instant};

        for (jobs, rounds) in [(64usize, 1_000usize), (256, 250), (1_024, 50), (4_096, 5)] {
            // Half the jobs have a table, matching a sparse set of top-level builds.
            let tables: Vec<(usize, usize)> =
                (0..jobs).step_by(2).map(|index| (index, index)).collect();

            let begin = Instant::now();
            for _ in 0..rounds {
                for job in 0..jobs {
                    black_box(
                        tables
                            .iter()
                            .find(|(at, _)| *at == job)
                            .map(|(_, value)| value),
                    );
                }
            }
            let linear = begin.elapsed();

            let begin = Instant::now();
            for _ in 0..rounds {
                let mut cursor = 0;
                for job in 0..jobs {
                    black_box(next_indexed(&tables, &mut cursor, job));
                }
            }
            let sorted = begin.elapsed();

            println!(
                "rt_table_lookup jobs={jobs} tables={} rounds={rounds} linear_find={:.2} ms sorted_cursor={:.2} ms speedup={:.2}x",
                tables.len(),
                linear.as_secs_f64() * 1_000.0,
                sorted.as_secs_f64() * 1_000.0,
                linear.as_secs_f64() / sorted.as_secs_f64().max(1e-9),
            );
        }
    }
}

/// Decodes `job`'s packed indices into `output` (a buffer's address and the next byte of it to
/// write) on `l`, with the decode pass bound, and points its geometries at them; the indices
/// kept for its updates where `keep` is the buffer they are in.
fn record_indices(
    l: &HostList,
    job: &mut Job,
    output: &mut (u64, u64),
    keep: Option<&ID3D12Resource>,
) -> Option<Arc<Kept>> {
    decode_indices(job, output, keep, |constants, source, to| {
        // SAFETY: an open list; the source is the title's packed buffer its copy holds
        // ([`geometry`]), the output has `decoded_indices(triangles)` bytes at `to`, and the
        // list keeps both.
        unsafe {
            l.list.SetComputeRoot32BitConstants(0, 5, constants.as_ptr().cast(), 0);
            l.list.SetComputeRootShaderResourceView(1, source);
            l.list.SetComputeRootUnorderedAccessView(2, to);
            l.list.Dispatch(constants[0].div_ceil(2).div_ceil(64), 1, 1);
        }
        C[C_DECODED].fetch_add(1, Ordering::Relaxed);
    })
}

/// [`record_indices`], with the dispatch of each decode (`dispatch`: its constants, source and
/// output address) given. A geometry with no triangles is not decoded: its (empty) index
/// buffer is the output's base, which may be its end, so its description and its copy's view
/// still name live memory.
pub(super) fn decode_indices<R: Clone>(
    job: &mut Job,
    (base, offset): &mut (u64, u64),
    keep: Option<&R>,
    mut dispatch: impl FnMut([u32; 5], u64, u64),
) -> Option<Arc<Kept<R>>> {
    let mut at_kept = Vec::new();
    for &(g, (source, bias), triangles, swap, ib_bytes) in &job.decodes {
        let to = if triangles == 0 {
            *base
        } else {
            let to = *base + *offset;
            // SAFETY: triangle descriptions (`geometry` makes only those).
            let vertex_count = unsafe { job.geometries[g].Anonymous.Triangles.VertexCount };
            let constants = [triangles, u32::from(swap), bias as u32, vertex_count, ib_bytes];
            dispatch(constants, source, to);
            *offset += decoded_indices(triangles);
            to
        };
        job.geometries[g].Anonymous.Triangles.IndexBuffer = to;
        if keep.is_some() {
            at_kept.push((g, to, triangles, swap));
        }
    }
    keep.map(|r| Arc::new(Kept { resource: r.clone(), at: at_kept }))
}

/// The next qword of the call's post-build buffer `post`, for a build that writes its
/// compacted size there (`sizes`).
pub(super) fn post_slot<T: Clone>(post: Option<&T>, sizes: bool, slots: &mut u32) -> Option<(T, u32)> {
    post.filter(|_| sizes).map(|p| {
        *slots += 1;
        (p.clone(), *slots - 1)
    })
}

/// [`record`] of one run of `jobs` ([`build_runs`]) on the host list `l`; whether a pass of
/// ours ran.
fn record_jobs(ready: &Ready, l: &HostList, jobs: &mut [Job], rehydrate: bool) -> bool {
    let _zone = palmline_tracy::zone!("ray tracing: host structure builds recorded");
    let Ok(l4) = l.list.cast::<ID3D12GraphicsCommandList4>() else {
        clear_refusals(jobs);
        return false;
    };
    place_transforms(l, jobs);
    // An update in place of a bottom level whose full build kept its decoded indices
    // ([`Kept`]) may take them and decode none: noted here from the map as it is now, and
    // taken only where the build is recorded, once the structure standing there under the
    // map's lock is checked to hold these very indices ([`BuildPlan::install_cached_indices`]).
    {
        let m = map_read();
        for i in 0..jobs.len() {
            let job = &jobs[i];
            if job.decodes.is_empty() || job.flags & 0x20 == 0 {
                continue;
            }
            let kept = m
                .as_ref()
                .and_then(|m| m.get(&job.dest))
                .filter(|s| standing(job, &jobs[..i], BuildSource::from(*s)))
                .and_then(|s| s.indices.as_ref())
                .filter(|k| k.takes(&job.decodes))
                .cloned();
            jobs[i].cached = kept;
        }
    }
    // A full build of a bottom level that takes updates decodes its indices into a buffer of
    // their own, kept with the structure for those updates; the rest of the call's decoded
    // indices ([`decoded_indices`]) and positions (12 bytes a vertex) go in one buffer for the
    // call, which only the list holds.
    let keeps = |j: &Job| j.cached.is_none() && !j.top && j.flags & ALLOW_UPDATE != 0 && !j.decodes.is_empty();
    let keeping: u64 = jobs.iter().filter(|j| keeps(j)).map(Job::index_len).sum();
    let kept_out = (keeping > 0).then(|| buffer(keeping, BufferUse::KeptIndices)).flatten();
    // (without that buffer, a structure's decoded indices are not kept: the call's buffer has them)
    let in_call = |j: &Job| j.cached.is_none() && !(kept_out.is_some() && keeps(j));
    let decoded: u64 = jobs
        .iter()
        .map(|j| {
            let indices = if in_call(j) { j.index_len() } else { 0 };
            indices + j.positions.iter().map(|p| (u64::from(p.2) * 12).next_multiple_of(256)).sum::<u64>()
        })
        .sum();
    let out = (decoded > 0).then(|| buffer(decoded, BufferUse::DecodedInputs)).flatten();
    let mut passes = false;
    let mut written: Vec<ID3D12Resource> = Vec::new();
    if decoded > 0 && out.is_none() {
        // No buffer: the structures with indices or quantised positions to decode in it get none.
        for job in jobs.iter_mut() {
            if (in_call(job) && !job.decodes.is_empty()) || !job.positions.is_empty() {
                *job = Job::refusal(job.dest);
            }
        }
    }
    // (a buffer and the next byte of it to write)
    let mut call = out.as_ref().map(|o| {
        // SAFETY: a live buffer.
        (unsafe { o.GetGPUVirtualAddress() }, 0u64)
    });
    let mut own = kept_out.as_ref().map(|o| {
        // SAFETY: a live buffer.
        (unsafe { o.GetGPUVirtualAddress() }, 0u64)
    });
    // Our passes read title memory that the title's shaders may have written just before on
    // this list (skinned positions, packed indices, instance descriptions), in buffers not
    // known here: the first of them waits for every earlier write (a barrier on all
    // resources). A barrier on our own buffers alone lets the card start the pass while those
    // writes are still running, and the pass then reads a half-written mesh or instance.
    let mut after_title_writes = false;
    if call.is_some() || own.is_some() {
        // SAFETY: an open list.
        unsafe { l.list.ResourceBarrier(&[uav_barrier()]) };
        after_title_writes = true;
    }
    if jobs.iter().any(|j| j.cached.is_none() && !j.decodes.is_empty()) {
        ready.decode.bind(l);
        passes = true;
    }
    for job in jobs.iter_mut() {
        if let Some(cache) = &job.cached {
            l.keep(&cache.resource);
            continue;
        }
        if job.decodes.is_empty() {
            continue;
        }
        let keep = kept_out.as_ref().filter(|_| keeps(job));
        if let Some(output) = if keep.is_some() { own.as_mut() } else { call.as_mut() } {
            job.kept = record_indices(l, job, output, keep);
        }
    }
    if let Some((base, at)) = call.as_mut() {
        if jobs.iter().any(|j| !j.positions.is_empty()) {
            ready.positions.bind(l);
            passes = true;
        }
        for job in jobs.iter_mut() {
            for &(g, (source, bias), vertices, stride) in &job.positions {
                // SAFETY: an open list, live buffers (the copy is held by the list).
                unsafe {
                    let constants = [vertices, stride, bias as u32, 0];
                    l.list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
                    l.list.SetComputeRootShaderResourceView(1, source);
                    l.list.SetComputeRootUnorderedAccessView(2, *base + *at);
                    l.list.Dispatch(vertices.div_ceil(64).max(1), 1, 1);
                    job.geometries[g].Anonymous.Triangles.VertexBuffer.StartAddress = *base + *at;
                }
                *at += (u64::from(vertices) * 12).next_multiple_of(256);
                C[C_POSITIONS].fetch_add(1, Ordering::Relaxed);
                C[C_POSITION_VERTICES].fetch_add(u64::from(vertices), Ordering::Relaxed);
            }
        }
    }
    written.extend(out.into_iter().chain(kept_out));
    // Top levels: the instances with host addresses, and each instance's copy in the top
    // level's instance array. Entries stay in job-index order for the cursor below.
    type InstanceTable = (ID3D12Resource, Arc<Holds>, Arc<Vec<Arc<Range>>>);
    let mut tables: Vec<(usize, InstanceTable)> = Vec::new();
    for (k, job) in jobs.iter_mut().enumerate() {
        // (an empty top level has its array too: a list recorded while it was empty binds it, and
        // may run after a build with instances)
        if job.top {
            job.array = instance_array(job);
        }
        let Some((source, bias)) = job.instances else { continue };
        let Some(array) = job.array.clone() else {
            // No room for its instance array: the top level gets no host structure.
            continue;
        };
        let Some(out) = buffer(u64::from(job.count) * 64, BufferUse::Instances) else {
            continue;
        };
        let live = live();
        let (table, offsets, holds) = (&live.table, &live.offsets, live.holds.clone());
        let ranges = live.ranges.clone();
        let bytes = (table.len() as u64 * 8).max(16);
        let Some((table_gpu, data)) = l.scratch(bytes) else { continue };
        // SAFETY: `bytes` of upload memory the list holds; the table fits.
        unsafe { std::ptr::copy_nonoverlapping(table.as_ptr().cast::<u8>(), data, table.len() * 8) };
        let bytes = (offsets.len() as u64 * 4).max(16);
        let Some((offsets_gpu, data)) = l.scratch(bytes) else { continue };
        // SAFETY: `bytes` of upload memory the list holds; the offsets fit.
        unsafe { std::ptr::copy_nonoverlapping(offsets.as_ptr().cast::<u8>(), data, offsets.len() * 4) };
        ready.copies.instances.bind(l);
        l.hold(Box::new(array.clone()));
        #[cfg(feature = "diagnostics")]
        count_instances(&job.described, table, offsets);
        let array_gpu = ready.copies.gpu + array.at;
        // SAFETY: an open list, live buffers.
        unsafe {
            let constants = [job.count, (table.len() / 2) as u32, bias, 0];
            l.list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
            l.list.SetComputeRootShaderResourceView(1, source - u64::from(bias));
            l.list.SetComputeRootShaderResourceView(2, table_gpu);
            l.list.SetComputeRootShaderResourceView(3, offsets_gpu);
            l.list.SetComputeRootUnorderedAccessView(4, out.GetGPUVirtualAddress());
            l.list.SetComputeRootUnorderedAccessView(
                5,
                ready.counts_gpu + u64::from(palmline_shader::emit::sites::RT_COUNTS) * 4,
            );
            l.list.SetComputeRootUnorderedAccessView(6, array_gpu);
            // The array and counts may be written again in place: order writes into
            // `ready.copies.pool` and `ready.counts` without a global UAV barrier. The first of
            // our passes waits for the title's writes as well.
            if after_title_writes {
                l.list.ResourceBarrier(&[uav_barrier_for(&ready.copies.pool), uav_barrier_for(&ready.counts)]);
            } else {
                l.list.ResourceBarrier(&[uav_barrier()]);
                after_title_writes = true;
            }
            l.list.Dispatch(job.count.div_ceil(64), 1, 1);
        }
        l.keep(&ready.counts);
        POS[X_ARRAYS].fetch_add(1, Ordering::Relaxed);
        passes = true;
        tables.push((k, (out.clone(), holds, ranges)));
        written.push(out);
    }
    if !written.is_empty() {
        let mut barriers = Vec::with_capacity(written.len() + 2);
        barriers.push(uav_barrier_for(&ready.copies.pool));
        barriers.push(uav_barrier_for(&ready.counts));
        barriers.extend(written.iter().map(|w| {
            transition(w, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)
        }));
        // SAFETY: an open list, live buffers in unordered access.
        unsafe { l.list.ResourceBarrier(&barriers) };
        for w in &written {
            l.keep(w);
        }
    }
    // The builds.
    let mut descs = Vec::new();
    // Each build's scratch: the title's (a host address) or a range of the layer's buffer (an
    // offset in it, for a rehydrate), with the bytes the build writes of it and of its
    // destination.
    let mut scratch_at: Vec<(Result<u64, u64>, u64, u64)> = Vec::new();
    let mut scratch_len = 0u64;
    // The bottom levels' copies to write (job, range).
    let mut writes: Vec<(usize, Arc<Range>)> = Vec::new();
    // The call's post-build buffer: a qword for each build that may write its compacted size
    // (one built with ALLOW_COMPACTION, whichever way it is recorded), made when the first
    // build recorded writes one ([`emit_post_build_query`]); none where no build does (an
    // update often writes none). One taken by a structure skipped below stays unused.
    let mut post_capacity = Some(jobs.iter().filter(|j| j.flags & ALLOW_COMPACTION != 0).count() as u64);
    let mut post = None;
    let mut slots = 0u32;
    // The top levels built (dest, buffer, address, span, holds): the heap slots that show them
    // ([`shown_built`]), once the builds are recorded.
    #[allow(clippy::type_complexity)]
    let mut tops: Vec<(u64, ID3D12Resource, u64, Option<Arc<Span>>, Option<Arc<Holds>>)> = Vec::new();
    // The buffers the builds write their structures into, for a wait after them scoped to them
    // ([`after_builds`]).
    let mut built: Vec<ID3D12Resource> = Vec::new();
    {
        let mut table_cursor = 0;
        'jobs: for (k, job) in recording_jobs(jobs, clear_destination) {
            let instances = next_indexed(&tables, &mut table_cursor, k);
            if job.top && job.array.is_none() {
                // No room for its instance array (counted): the structure there ends. An empty
                // top level is still built.
                clear_destination(job.dest);
                if job.count > 0 {
                    continue;
                }
            }
            if job.top && job.count > 0 && instances.is_none() {
                Refusal::NoCopy.count();
                map().as_mut().and_then(|m| gone(m, job.dest));
                continue;
            }
            // The range the title gave the structure at its address (its arena entry, or its
            // block) for a build into the title's memory, taken before the map is locked (the
            // arena's entries take a lock of the title's).
            let title_range = job.block.as_ref().map(|_| range_at(job.dest).map_or(0, |r| r.range));
            // SAFETY: the instance table's buffer is live.
            let instance_descs = instances.map_or(0, |t| unsafe { t.0.GetGPUVirtualAddress() });
            let info = job.info;
            // (buffer, address, the structure's range of a slab) it is built into. One the
            // title allocated: at its destination, in its block ([`placed`]), the console's
            // structure the same bytes; an update is in place there. A rehydrate's (a prebuilt
            // structure, [`Lease`]): into the mapped one's range where that is one and large
            // enough (the console's rehydrate is in place too, at the same address), else into
            // a new range, and the mapped one's goes back when the new one replaces it.
            let destination = match &job.block {
                Some(block) => Some((block.resource.clone(), job.dest, None)),
                None => {
                    let mapped = map_read().as_ref().and_then(|m| m.get(&job.dest)).and_then(|s| {
                        let lease = s.lease.as_ref()?;
                        (s.top == job.top && s.size >= info.ResultDataMaxSizeInBytes)
                            .then(|| (s.resource.clone(), s.gpu, Some(lease.clone())))
                    });
                    if mapped.is_some() {
                        C[C_IN_PLACE].fetch_add(1, Ordering::Relaxed);
                    }
                    mapped.or_else(|| {
                        Lease::take(info.ResultDataMaxSizeInBytes).map(|l| (l.resource.clone(), l.gpu, Some(Arc::new(l))))
                    })
                }
            };
            let Some((resource, gpu, lease)) = destination else {
                map().as_mut().and_then(|m| gone(m, job.dest));
                continue;
            };
            // How it is built (an update in place, or in full), what it writes and its compacted
            // size's qword are chosen under the map's lock, from the structure standing there
            // now: earlier jobs of the call have put theirs. Where the span taken at the call is
            // too small for that build and the range the title gave the structure holds it, a
            // larger span is taken once, with the map let go, and the build chosen again; as it
            // is where the post-build buffer is made, or the indices an update meant to take
            // are no longer the standing structure's and are decoded here.
            let mut span = job.span.take();
            let mut span_bytes = job.placed_bytes;
            let mut may_grow = true;
            let (mut guard, plan, compactable, query_post_build) = loop {
                let Some((m, plan)) = lock_for_span(
                    || {
                        let m = map();
                        let source = m.as_ref().and_then(|m| m.get(&job.dest)).map(BuildSource::from);
                        let plan = job.plan(source, gpu);
                        (m, plan)
                    },
                    span.as_ref().map(|_| span_bytes),
                    title_range,
                    &mut may_grow,
                    |bytes| {
                        let Some(grown) = job.block.as_ref().and_then(|b| b.sparse_span(bytes)) else { return false };
                        span = Some(grown);
                        span_bytes = bytes;
                        true
                    },
                ) else {
                    map().as_mut().and_then(|m| gone(m, job.dest));
                    continue 'jobs;
                };
                let current = m.as_ref().and_then(|m| m.get(&job.dest));
                let compactable = plan.flags & ALLOW_COMPACTION != 0;
                // Its compacted size's qword (omitted on Wine in-place updates; updates keep the
                // build's ALLOW_COMPACTION flag intact and fall back to the full build's slot).
                let query_post_build = emit_post_build_query(compactable, plan.updating(), skip_update_post_build());
                if query_post_build && let Some(capacity) = post_capacity.take() {
                    drop(m);
                    post = post_build(capacity);
                    continue;
                }
                if let Some(snapshot) = job.cached.take() {
                    let standing_indices = current.and_then(|s| s.indices.as_ref());
                    if plan.install_cached_indices(&snapshot, standing_indices, &mut job.geometries) {
                        C[C_DECODES_KEPT].fetch_add(snapshot.at.len() as u64, Ordering::Relaxed);
                        job.kept = Some(snapshot);
                    } else {
                        // The structure there is no longer the one whose indices this update
                        // meant to take, and the call's decodes passed it by: its own are
                        // decoded here, with the map let go, and the build chosen again.
                        drop(m);
                        let Some(out) = buffer(job.index_len(), BufferUse::KeptIndices) else {
                            map().as_mut().and_then(|m| gone(m, job.dest));
                            continue 'jobs;
                        };
                        if !after_title_writes {
                            // (the decode reads title memory: as the call's first pass, it
                            // waits for every earlier write)
                            // SAFETY: an open list.
                            unsafe { l.list.ResourceBarrier(&[uav_barrier()]) };
                            after_title_writes = true;
                        }
                        ready.decode.bind(l);
                        // SAFETY: a live buffer, of the bytes of every decode of this job.
                        let mut output = (unsafe { out.GetGPUVirtualAddress() }, 0);
                        job.kept = record_indices(l, job, &mut output, Some(&out));
                        let barrier = transition(
                            &out,
                            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                        );
                        // SAFETY: an open list; the decode just recorded wrote `out`, the build
                        // reads it after this transition.
                        unsafe { l.list.ResourceBarrier(&[barrier]) };
                        l.keep(&out);
                        passes = true;
                        continue;
                    }
                }
                break (m, plan, compactable, query_post_build);
            };
            let m = guard.get_or_insert_with(BTreeMap::new);
            let flags = plan.flags;
            let updating = plan.updating();
            if flags != job.flags {
                C[C_UPDATE_WITHOUT].fetch_add(1, Ordering::Relaxed);
            }
            let inputs = host_inputs(job.top, flags, job.count, &job.geometries, instance_descs);
            // The bytes the build writes (an update: the standing structure's; else the full
            // build's, [`plan_build`]) must fit the range the title gave it, and in a reserved
            // block the span taken for it ([`build_room`]). An update the structure there no
            // longer takes (other flags, other geometries) is a full build here, larger than a
            // compacted structure's range: it is refused as a structure larger than its range.
            // The check was made for spans alone; where structure memory is a whole buffer there
            // is no span, and such a full build wrote over the compacted structures packed after
            // it, which the next top-level build then read as garbage (NVIDIA Xid 13 at an
            // address no allocation had, or Xid 109).
            {
                let writes = plan.bytes;
                let room = build_room(span.as_ref().map(|_| span_bytes), title_range);
                if writes > room {
                    C[C_LARGER].fetch_add(1, Ordering::Relaxed);
                    super::TOTAL_LARGER.fetch_add(1, Ordering::Relaxed);
                    static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                    if SAID.fetch_add(1, Ordering::Relaxed) < 16 {
                        tracing::warn!(
                            at = format_args!("{:#x}", job.dest),
                            writes,
                            room,
                            update_asked = job.flags & 0x20 != 0,
                            updating,
                            "host ray tracing: a build larger than the range the title gave the structure; refused \
                             (an update made a full build; the first 16 are said)"
                        );
                    }
                    gone(m, job.dest);
                    continue;
                }
            }
            // (an update the layer makes a full build needs the full build's scratch, which may
            // be more than the title gave it)
            let Some(need) = plan.scratch_bytes(&info, job.scratch, || {
                C[C_SCRATCH_SHORT].fetch_add(1, Ordering::Relaxed);
                super::TOTAL_SCRATCH_SHORT.fetch_add(1, Ordering::Relaxed);
                gone(m, job.dest);
            }) else {
                continue;
            };
            let scratch_pos = match job.scratch {
                Some((at, _)) => Ok(at),
                None => {
                    let offset = scratch_len;
                    scratch_len += need.max(1).next_multiple_of(256);
                    Err(offset)
                }
            };
            // (a range of a slab keeps its size; an update keeps the structure's)
            let size = lease.as_ref().map_or(plan.bytes, |l| l.len);
            scratch_at.push((scratch_pos, need.max(1), size.max(1)));
            l.keep(&resource);
            if !built.contains(&resource) {
                built.push(resource.clone());
            }
            keep_span(l, &span);
            // (a prebuilt structure's range: not handed out again before this list has run,
            // should its memory be taken back first)
            if let Some(lease) = &lease {
                l.hold(Box::new(lease.clone()));
            }
            let holds = instances.map(|t| t.1.clone());
            if let Some(h) = &holds {
                keep_holds(l, h);
            }
            let ranges = instances.map(|t| t.2.clone());
            if let Some(r) = &ranges {
                l.hold(Box::new(r.clone()));
            }
            // A bottom level's copy: in its own range again where its structure is built in
            // place (an update always is) and the range is large enough, else in a new one. A
            // top level built before keeps the range it was built with, so a structure built
            // in place whose copy moved is read through its old copy until the next top-level
            // build: positions of before, bounded by that copy's own counts.
            let range = if job.top {
                job.array.clone()
            } else {
                let (len, triangles) = copy_len(&job.geometries);
                let own = m
                    .get(&job.dest)
                    .filter(|s| s.gpu == gpu)
                    .and_then(|s| s.range.clone())
                    .filter(|r| r.len >= len);
                let range = if triangles == 0 {
                    None
                } else if let Some(own) = own {
                    POS[X_IN_PLACE].fetch_add(1, Ordering::Relaxed);
                    Some(own)
                } else {
                    allocate(len, triangles, false)
                };
                if let Some(r) = &range {
                    writes.push((k, r.clone()));
                }
                range
            };
            // Its compacted size's qword ([`emit_post_build_query`], chosen above).
            let slot = post_slot(post.as_ref(), query_post_build, &mut slots);
            let at = slot.as_ref().map(|s| s.1);
            // One kept whole ([`kept_whole`]), built in full or updated: its compacted size is
            // its full size (the prebuild's), written here and not asked of the card, so the
            // title sizes its compaction copy's destination to that and the copy is a clone.
            if let (true, Some((p, s))) = (sized_here(slot.is_some(), flags, keeps_whole), &slot) {
                // SAFETY: the mapping of the call's post-build buffer, a qword a compactable
                // build; no query writes this one, and it is written under the map's lock
                // before `put` below (a compaction copy reads it from the map).
                unsafe {
                    std::ptr::write_volatile(p.data.cast::<u64>().add(*s as usize), info.ResultDataMaxSizeInBytes)
                };
            }
            let prev_compacted = if updating { m.get(&job.dest).and_then(|s| s.compacted.clone()) } else { None };
            let fallback_slot = (!query_post_build).then(|| prev_compacted.clone()).flatten();
            if job.top {
                tops.push((job.dest, resource.clone(), gpu, span.clone(), holds.clone()));
            }
            // (an update keeps the full build's qword of the structure it updates, and its own
            // is its newest update's, [`Structure::compacted_size`])
            if updating && m.get(&job.dest).is_some_and(Structure::resized) {
                C[C_UPDATE_RESIZED].fetch_add(1, Ordering::Relaxed);
            }
            let (compacted, updated) = if updating { (prev_compacted, slot) } else { (slot, None) };
            put_on(
                l,
                m,
                job.dest,
                Structure {
                    resource,
                    gpu,
                    size,
                    lease,
                    span,
                    top: job.top,
                    updatable: flags & ALLOW_UPDATE != 0,
                    build_flags: flags & !0x20,
                    geom_sig: job.geom_sig,
                    holds,
                    range,
                    ranges,
                    compactable,
                    compacted,
                    updated,
                    indices: job.kept.clone(),
                    versions: Default::default(),
                },
            );
            descs.push((
                D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                    DestAccelerationStructureData: gpu,
                    Inputs: inputs,
                    SourceAccelerationStructureData: plan.source,
                    ScratchAccelerationStructureData: 0,
                },
                k,
                at,
                fallback_slot,
            ));
            let counter = match (rehydrate, job.top, updating) {
                (true, ..) => C_REHYDRATES,
                (_, true, _) => C_TOPS,
                (_, _, true) => C_UPDATES,
                _ => C_BUILDS,
            };
            C[counter].fetch_add(1, Ordering::Relaxed);
            // (bottom levels built or rehydrated: a loading screen's, for the hold)
            if matches!(counter, C_BUILDS | C_REHYDRATES) {
                super::hold::world_built();
            }
            #[cfg(feature = "diagnostics")]
            if job.top {
                let described = Arc::new(std::mem::take(&mut job.described));
                with(&TOPS, |m| {
                    let builds = m.entry(job.dest).or_default();
                    builds.push_front(described);
                    builds.truncate(KEPT_BUILDS);
                });
            } else {
                let how = match (rehydrate, updating, job.flags & 0x20 != 0) {
                    (true, ..) => "rehydrated",
                    (_, true, _) => "updated",
                    (_, false, true) => "built (an update without a structure)",
                    _ => "built",
                };
                let geometries = job
                    .geometries
                    .iter()
                    .enumerate()
                    .map(|(g, d)| {
                        // SAFETY: triangle descriptions (`geometry` makes only those).
                        let t = unsafe { d.Anonymous.Triangles };
                        Geometry {
                            vertex_format: t.VertexFormat.0 as u32,
                            stride: t.VertexBuffer.StrideInBytes,
                            vertices: t.VertexCount,
                            index_format: t.IndexFormat.0 as u32,
                            indices: t.IndexCount,
                            transform: t.Transform3x4 != 0,
                            packed: job.decodes.iter().any(|x| x.0 == g),
                            quantised: job.positions.iter().any(|x| x.0 == g),
                            opaque: d.Flags.0 & 1 != 0,
                            source: job.sources[g],
                        }
                    })
                    .collect();
                with(&MADE, |m| m.insert(job.dest, Made { how: how.to_owned(), geometries }));
            }
        }
    }
    if descs.is_empty() {
        return passes;
    }
    // The layer's scratch, for a rehydrate call's builds.
    SCRATCH_MOST.fetch_max(scratch_len, Ordering::Relaxed);
    let scratch = if scratch_len == 0 {
        None
    } else {
        let Some(scratch) = buffer(scratch_len, BufferUse::Scratch) else {
            // The structures stay mapped but unbuilt this time: they are taken out.
            let mut m = map();
            for (_, k, _, _) in &descs {
                m.as_mut().and_then(|m| gone(m, jobs[*k].dest));
            }
            return passes;
        };
        Some(scratch)
    };
    // SAFETY: a live buffer.
    let base = scratch.as_ref().map_or(0, |s| unsafe { s.GetGPUVirtualAddress() });
    // One barrier for the builds and the copies of the positions: both read what shaders
    // wrote earlier on this list (skinned vertices), and a copy written again in place may
    // have been read by a dispatch before it.
    let mut before = vec![uav_barrier()];
    if let Some(p) = &post {
        before.push(transition(&p.resource, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS));
    }
    // SAFETY: an open list; the post-build buffer is new, in the common state.
    unsafe { l4.ResourceBarrier(&before) };
    l.note_rt_write();
    l.used_pipeline("[layer: host ray-tracing builds]");
    // The copies of the positions, from what the builds read.
    let copied = !writes.is_empty();
    if copied {
        write_copies(&ready.copies, l, jobs, &writes);
        passes = true;
    }
    // A workaround for the driver, not a D3D12 hazard ([`barrier_after_copies`]).
    if barrier_here(copied) {
        // SAFETY: an open list.
        unsafe { l4.ResourceBarrier(&[uav_barrier()]) };
    }
    crate::cardzones::own(l, "layer: ray-tracing structure builds");
    // SAFETY: an open list; the structures, scratch and inputs live while the list holds
    // them; the geometry descriptions live through the calls.
    unsafe {
        // (the post-build buffer's GPU address: a live buffer)
        let post_gpu = post.as_ref().map_or(0, |p| p.resource.GetGPUVirtualAddress());
        // The scratch and destination bytes written since the last barrier: a build whose
        // scratch or destination meets them (the title gave two builds one scratch, or builds
        // and updates one structure in one call) waits for them; builds apart get no barrier.
        let mut scratch_written: Vec<(u64, u64)> = Vec::new();
        let mut dest_written: Vec<(u64, u64)> = Vec::new();
        for ((desc, _, slot, _), &(at, need, dest_len)) in descs.iter_mut().zip(&scratch_at) {
            let scratch = match at {
                Ok(title) => title,
                Err(offset) => base + offset,
            };
            let dest = desc.DestAccelerationStructureData;
            let scratch_range = (scratch, scratch.saturating_add(need));
            let dest_range = (dest, dest.saturating_add(dest_len));
            if batch_needs_barrier(&mut scratch_written, &mut dest_written, scratch_range, dest_range) {
                l4.ResourceBarrier(&[uav_barrier()]);
            }
            desc.ScratchAccelerationStructureData = scratch;
            // (none for one kept whole: its qword was written by the CPU above)
            let info = slot.filter(|_| !sized_here(true, desc.Inputs.Flags.0 as u32, keeps_whole)).map(|s| {
                D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC {
                    DestBuffer: post_gpu + 8 * u64::from(s),
                    InfoType: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE,
                }
            });
            l4.BuildRaytracingAccelerationStructure(desc, info.as_ref().map(std::slice::from_ref));
        }
        // Global ([`after_builds`]): it also orders the title's later writes to the geometry
        // the builds read, and the positions' pool and counts the passes above wrote.
        let title_scratch = scratch_at.iter().any(|(at, ..)| at.is_ok());
        match after_builds(scoped_barriers(), title_scratch, copied, !tables.is_empty()) {
            None => l4.ResourceBarrier(&[uav_barrier()]),
            Some(AfterBuilds { pool, counts }) => {
                let mut after: Vec<_> = built.iter().map(uav_barrier_for).collect();
                after.extend(scratch.as_ref().map(uav_barrier_for));
                if pool {
                    after.push(uav_barrier_for(&ready.copies.pool));
                }
                if counts {
                    after.push(uav_barrier_for(&ready.counts));
                }
                if built.is_empty() {
                    after = vec![uav_barrier()];
                }
                l4.ResourceBarrier(&after);
            }
        }
    }
    for (dest, resource, gpu, span, holds) in &tops {
        shown_built(l, *dest, resource, *gpu, span, holds);
    }
    give_sizes(l, post.as_ref(), jobs, &descs);
    if let Some(scratch) = &scratch {
        l.keep(scratch);
    }
    passes
}

/// D3D12's (and the title's build descriptions') `ALLOW_COMPACTION` build flag.
pub(super) const ALLOW_COMPACTION: u32 = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION.0 as u32;

/// D3D12's (and the title's build descriptions') `ALLOW_UPDATE` build flag.
pub(super) const ALLOW_UPDATE: u32 = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0 as u32;

/// Whether a build call puts a UAV barrier between its copies of the positions
/// ([`write_copies`]) and its first build: on an NVIDIA card under Wine, when the call recorded
/// copies.
///
/// D3D12 needs none there: the copies and the builds share no memory but their inputs
/// (vertices, indices, transforms), which both only read; the copies write only the pool, which
/// no build reads, and the builds write only their structures, scratch and compacted sizes.
///
/// The barrier is for the driver: on NVIDIA under vkd3d-proton, builds recorded right after the
/// copies' dispatches with no barrier between them can hang the card (Xid 109 CTX SWITCH
/// TIMEOUT, reported 4 of 4 runs at one spot on two machines, 0 of 3 with it), and making the
/// copies finish first avoids that hang. Native Windows records none, and other vendors none
/// until such a hang is shown there. It is gated on Wine because vkd3d-proton is the D3D12
/// there, and no vkd3d-proton or driver release is known to fix the hang.
/// The most bytes a build into the title's memory may write: the span taken for it in a
/// reserved block (`spanned`), and the range the title gave the structure (`title`: its arena
/// entry or its block, [`range_at`]; 0 where none is left), the smaller of those there are.
pub(crate) fn build_room(spanned: Option<u64>, title: Option<u64>) -> u64 {
    spanned.unwrap_or(u64::MAX).min(title.unwrap_or(u64::MAX))
}

pub(crate) fn barrier_after_copies(copied: bool, wine: bool, nvidia: bool) -> bool {
    copied && wine && nvidia
}

/// Puts the barrier after the position copies on any host (`1`) or on none (`0`); unset, as
/// [`barrier_after_copies`] says. For tests on native Windows, where a card that removes its
/// device while ray tracing builds structures can show whether the copies and the builds
/// overlapping is the cause.
const COPY_BARRIER: &str = "PALMLINE_RT_COPY_BARRIER";

/// [`barrier_after_copies`] on this host, or as [`COPY_BARRIER`] asks; said once.
fn barrier_here(copied: bool) -> bool {
    let HostFacts { wine, nvidia } = host_facts();
    static ASKED: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    let asked = *ASKED.get_or_init(|| palmline_core::switch::asked(COPY_BARRIER));
    let barrier = copied && asked.unwrap_or_else(|| barrier_after_copies(true, wine, nvidia));
    if barrier {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| match asked {
            Some(true) => tracing::info!("host ray tracing: builds wait for the position copies ({COPY_BARRIER}=1)"),
            _ => tracing::info!("host ray tracing: builds wait for the position copies (NVIDIA under Wine)"),
        });
    }
    barrier
}

/// What the wait after a call's structure builds is scoped to, where it is not global: the
/// built structures' buffers and the layer's scratch always, and the positions' pool and counts
/// where the call wrote them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AfterBuilds {
    /// The call copied positions into the pool ([`write_copies`]).
    pub(super) pool: bool,
    /// The call wrote instance arrays, and with them the counts.
    pub(super) counts: bool,
}

/// The wait after a call's structure builds: global (`None`) unless `scoped`
/// ([`SCOPED_BARRIERS`]), and global then too where a build used the title's scratch
/// (`title_scratch`), whose buffer is not known here.
///
/// The global wait orders more than the builds' own writes: the title's later writes to the
/// geometry the builds read (a vertex buffer skinned again while a build still reads it leaves
/// a corrupt structure, which traces can hang on), and everything the call's passes wrote
/// before the builds. The scoped one waits only on what the call names by its buffer; it is
/// for measuring what the global wait costs.
pub(super) fn after_builds(scoped: bool, title_scratch: bool, copied: bool, tables: bool) -> Option<AfterBuilds> {
    (scoped && !title_scratch).then_some(AfterBuilds { pool: copied || tables, counts: tables })
}

/// Scopes the wait after a call's structure builds to the buffers it knows (`1`;
/// [`after_builds`]); unset or `0`, it is global.
const SCOPED_BARRIERS: &str = "PALMLINE_RT_SCOPED_BARRIERS";

/// [`SCOPED_BARRIERS`], read once; said once when on.
fn scoped_barriers() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = palmline_core::switch::on(SCOPED_BARRIERS);
        if on {
            tracing::info!("host ray tracing: the wait after structure builds is scoped to their buffers ({SCOPED_BARRIERS}=1)");
        }
        on
    })
}

/// What host workarounds ask of this host: Wine, and the card's vendor.
#[derive(Clone, Copy)]
struct HostFacts {
    /// It runs under Wine.
    wine: bool,
    /// Its card is a discrete NVIDIA one.
    nvidia: bool,
}

/// This host's [`HostFacts`]; asked once.
fn host_facts() -> HostFacts {
    static FACTS: std::sync::OnceLock<HostFacts> = std::sync::OnceLock::new();
    *FACTS.get_or_init(|| HostFacts {
        wine: crate::host::on_wine(),
        nvidia: host().is_some_and(|h| h.is_discrete_nvidia()),
    })
}

/// Whether a structure is kept whole: on an NVIDIA card under Wine, one built with
/// `ALLOW_UPDATE`. Its compacted size is answered as its full size (written by the CPU, no
/// post-build query, for its full build and its updates alike) and a compaction copy of it is
/// a clone, so no compacted structure is ever updated in place. D3D12 allows such updates, but
/// on NVIDIA under vkd3d-proton they fault (Xid 13 / 109 with reads of never-bound addresses)
/// once the title updates its compacted skinned structures every frame; other vendors keep the
/// memory compaction saves until the fault is shown there. It is gated on Wine because
/// vkd3d-proton is the D3D12 there, and no vkd3d-proton or driver release is known to fix the
/// fault. To retire it: on a release that names a fix, make this false and run a scene that
/// faulted every time without it (a cutscene whose skinned structures the title updates every
/// frame) several times on NVIDIA under vkd3d-proton.
pub(super) fn kept_whole(updatable: bool, wine: bool, nvidia: bool) -> bool {
    updatable && wine && nvidia
}

/// Whether a build with these flags has its compacted size written by the CPU, so no
/// post-build query is attached to it: one with a compacted size's qword (`slot`) that is kept
/// whole (`whole`, given whether it takes updates: [`keeps_whole`]).
fn sized_here(slot: bool, flags: u32, whole: impl FnOnce(bool) -> bool) -> bool {
    slot && whole(flags & ALLOW_UPDATE != 0)
}

/// Why a compaction copy is made as a clone, each counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AsClone {
    /// Its source was built without `ALLOW_COMPACTION`.
    Unflagged,
    /// Its source is kept whole ([`kept_whole`]).
    Whole,
}

impl AsClone {
    /// Why a compaction copy of a source is made as a clone (`compactable`: built with
    /// `ALLOW_COMPACTION`; `whole`: whether it is kept whole, [`keeps_whole`]); `None`: it
    /// compacts, to the size the card wrote.
    pub(super) fn of(compactable: bool, whole: impl FnOnce() -> bool) -> Option<Self> {
        if !compactable {
            Some(Self::Unflagged)
        } else if whole() {
            Some(Self::Whole)
        } else {
            None
        }
    }

    /// Counts a compaction copy made as a clone for this reason.
    pub(super) fn count(self) {
        let at = match self {
            Self::Unflagged => C_COMPACT_UNFLAGGED,
            Self::Whole => C_COMPACT_WHOLE,
        };
        C[at].fetch_add(1, Ordering::Relaxed);
    }
}

/// [`kept_whole`] on this host; said once.
pub(super) fn keeps_whole(updatable: bool) -> bool {
    let HostFacts { wine, nvidia } = host_facts();
    let whole = kept_whole(updatable, wine, nvidia);
    if whole {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::info!("host ray tracing: NVIDIA under Wine, structures that take updates are not compacted");
        });
    }
    whole
}

/// Normalizes `PERFORM_UPDATE` (`0x20`) if no compatible updatable structure is mapped, while
/// keeping all other build flags (notably `ALLOW_COMPACTION`) unchanged so updates match their
/// source AS's last build flags (`VUID-vkCmdBuildAccelerationStructuresKHR-pInfos-03759`).
pub(super) fn normalize_update_flags(mut flags: u32, can_update: bool) -> (u32, bool, bool) {
    let fell_back = flags & 0x20 != 0 && !can_update;
    if fell_back {
        flags &= !0x20;
    }
    let updating = flags & 0x20 != 0;
    (flags, updating, fell_back)
}

/// Whether in-place updates leave out their post-build `COMPACTED_SIZE` query: under Wine
/// (vkd3d-proton on NVIDIA hung on it, `NVRM: Xid 109 CTX SWITCH TIMEOUT`, gamingwithhomie/larp
/// pull request 1690) unless `PALMLINE_WINE_AS_UPDATE_QUERY=1` keeps it; never on Windows.
fn skip_update_post_build() -> bool {
    static SKIP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SKIP.get_or_init(|| {
        crate::host::on_wine() && !std::env::var("PALMLINE_WINE_AS_UPDATE_QUERY").is_ok_and(|v| v.trim() == "1")
    })
}

/// Whether a host AS build should attach a post-build `COMPACTED_SIZE` query.
///
/// Under Wine/vkd3d-proton, in-place updates omit only the post-build query while keeping
/// `ALLOW_COMPACTION` and `compactable` intact.
pub(super) fn emit_post_build_query(compactable: bool, updating: bool, on_wine: bool) -> bool {
    compactable && !(updating && on_wine)
}

/// A [`PostBuild`] of `qwords` qwords, zeroed; `None` (counted: no buffer) when it cannot be
/// made, and then the call's structures have no compacted size.
fn post_build(qwords: u64) -> Option<Arc<PostBuild>> {
    let (resource, data) = host()?.shared_scratch(crate::hostmem::Pool::RayTracing, qwords * 8).or_else(|| {
        C[C_NO_MEMORY].fetch_add(1, Ordering::Relaxed);
        None
    })?;
    crate::host::name(&resource, || "host ray tracing: compacted sizes".into());
    // SAFETY: the mapping of a buffer of that many bytes.
    unsafe { std::ptr::write_bytes(data, 0, qwords as usize * 8) };
    Some(Arc::new(PostBuild { resource, data }))
}

/// After the builds of [`record_jobs`] on `l` (their post-build information
/// written into `post`, in unordered access), each title ask for a compacted size of a
/// structure built here is answered: the qword copied from `post` into the host copy of the
/// title's destination, declared written, so that the layer puts it back into title memory
/// after the submission, where the title reads it (`gbuf_readback_size_qword_then_alloc_q`,
/// two BVH frames later). As a title copy into that memory is (`list.rs` `copy_owned`): a
/// buffer object there leaves its class first; a destination whose copy is the GPU's own
/// memory, or that has no copy, is not answered (counted).
fn give_sizes(
    l: &HostList,
    post: Option<&Arc<PostBuild>>,
    jobs: &[Job],
    descs: &[(
        D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC,
        usize,
        Option<u32>,
        Option<(Arc<PostBuild>, u32)>,
    )],
) {
    if let Some(post) = post {
        // SAFETY: an open list; the buffer was written by this list's builds.
        unsafe {
            l.list.ResourceBarrier(&[
                transition(&post.resource, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE),
                uav_barrier(),
            ]);
        }
        l.keep(&post.resource);
    }
    for (_, k, slot, fallback) in descs {
        let job = &jobs[*k];
        if job.posts.is_empty() {
            continue;
        }
        let source = match (post, slot) {
            (Some(post), Some(slot)) => Some((post, *slot)),
            _ => fallback.as_ref().map(|(p, s)| (p, *s)),
        };
        let Some((src_post, src_slot)) = source else {
            // Built without ALLOW_COMPACTION, or the call's post-build buffer could not be
            // made.
            let why = if job.flags & ALLOW_COMPACTION == 0 { C_POST_UNFLAGGED } else { C_POST_NO_BUFFER };
            C[why].fetch_add(job.posts.len() as u64, Ordering::Relaxed);
            continue;
        };
        for &dest in &job.posts {
            // At a piece's address (`crate::pieces`): not memory; refused.
            if crate::pieces::holds(dest, 8) {
                crate::pieces::refused(crate::pieces::Refused::PostBuild, dest, 8);
                continue;
            }
            crate::bufobj::destination(dest as usize, 8);
            // The destination is a slot of the title's staging buffer, memory the GPU owns
            // (the write-combined heap): the size is stored there when the list has run, and
            // the slot remembers its answer for the title's own copy of it into the entry's
            // readback buffer ([`size_copied`]), which is what its CPU reads.
            if crate::regions::owned(dest as usize, 8) {
                let from = src_post.data as usize + 8 * src_slot as usize;
                l.defer_write(dest as *mut u8, crate::queue::Written::Mapped(from), 8);
                SLOTS.lock().unwrap_or_else(|e| e.into_inner()).insert(dest, (src_post.clone(), from));
                continue;
            }
            let Some(copy) = crate::shadow::find(dest, 8).filter(|c| c.left(dest) >= 8 && !c.owned() && !c.uploaded())
            else {
                C[C_POST_NO_COPY].fetch_add(1, Ordering::Relaxed);
                continue;
            };
            copy.refresh(l, dest, 8, Ask::sized(Who::RtRange, 8));
            copy.gpu_writes(l, dest, 8);
            l.keep(&src_post.resource);
            // SAFETY: an open list; both buffers live while the list holds them (the copy is
            // kept by its refresh and `src_post.resource` is kept above).
            unsafe {
                l.list.CopyBufferRegion(&copy.buffer, copy.offset(dest), &src_post.resource, 8 * u64::from(src_slot), 8);
            }
            C[C_POST_GIVEN].fetch_add(1, Ordering::Relaxed);
        }
    }
    // SAFETY: an open list.
    unsafe { l.list.ResourceBarrier(&[uav_barrier()]) };
}

/// Whether the byte ranges `[a0, a1)` and `[b0, b1)` share a byte.
fn ranges_overlap((a0, a1): (u64, u64), (b0, b1): (u64, u64)) -> bool {
    a0 < b1 && b0 < a1
}

/// Whether the next build of a call, writing `scratch` and `dest`, meets a scratch or
/// destination range written since the last barrier (`scratch_written`, `dest_written`) and
/// so needs a UAV barrier before it. On a barrier the written ranges start again from this
/// build's.
fn batch_needs_barrier(
    scratch_written: &mut Vec<(u64, u64)>,
    dest_written: &mut Vec<(u64, u64)>,
    scratch: (u64, u64),
    dest: (u64, u64),
) -> bool {
    let meets = scratch_written.iter().any(|&r| ranges_overlap(scratch, r))
        || dest_written.iter().any(|&r| ranges_overlap(dest, r));
    if meets {
        scratch_written.clear();
        dest_written.clear();
    }
    scratch_written.push(scratch);
    dest_written.push(dest);
    meets
}

/// What a build may update in place: a structure's level, whether it takes updates, the flags
/// and geometry signature of its full build ([`update_compatible`]), its size and its card
/// address.
#[derive(Clone, Copy)]
pub(super) struct BuildSource {
    pub(super) layout: (bool, bool, u32, u64),
    pub(super) bytes: u64,
    pub(super) gpu: u64,
}

impl From<&Structure> for BuildSource {
    fn from(s: &Structure) -> Self {
        Self { layout: (s.top, s.updatable, s.build_flags, s.geom_sig), bytes: s.size, gpu: s.gpu }
    }
}

impl BuildSource {
    /// Whether a build asking for an update (`PERFORM_UPDATE` in `flags`) at card address `gpu`
    /// updates this structure in place: it stands at that address and takes the update.
    pub(super) fn can_update(self, top: bool, flags: u32, sig: u64, gpu: u64) -> bool {
        flags & 0x20 != 0 && self.gpu == gpu && update_compatible(self.layout, top, flags, sig)
    }
}

/// How a build is recorded ([`plan_build`]): its flags (`PERFORM_UPDATE` only for an update in
/// place), its source's card address (0 for a full build), and the bytes it writes at its
/// destination.
pub(super) struct BuildPlan {
    pub(super) flags: u32,
    pub(super) source: u64,
    pub(super) bytes: u64,
}

impl BuildPlan {
    pub(super) fn updating(&self) -> bool {
        self.flags & 0x20 != 0
    }

    /// Points `geometries` at the indices an update meant to take (`snapshot`, [`Job::cached`])
    /// where it is an update and the structure standing there now keeps these very indices
    /// (`standing`); false where not, and its own are decoded. A structure of the same layout
    /// may stand there with other indices (rebuilt since): only this cache holds the values
    /// the update's build had.
    pub(super) fn install_cached_indices<R>(
        &self,
        snapshot: &Arc<Kept<R>>,
        standing: Option<&Arc<Kept<R>>>,
        geometries: &mut [D3D12_RAYTRACING_GEOMETRY_DESC],
    ) -> bool {
        if !self.updating() || !standing.is_some_and(|s| Arc::ptr_eq(s, snapshot)) {
            return false;
        }
        for &(g, at, ..) in &snapshot.at {
            geometries[g].Anonymous.Triangles.IndexBuffer = at;
        }
        true
    }

    /// The scratch bytes the build needs (an update's or a full build's); `None`, after
    /// `refuse`, where the title's range of its scratch (`scratch`) is smaller.
    pub(super) fn scratch_bytes(
        &self,
        info: &D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO,
        scratch: Option<(u64, u64)>,
        refuse: impl FnOnce(),
    ) -> Option<u64> {
        let bytes = if self.updating() { info.UpdateScratchDataSizeInBytes } else { info.ScratchDataSizeInBytes };
        if scratch.is_some_and(|(_, range)| bytes > range) {
            refuse();
            return None;
        }
        Some(bytes)
    }
}

/// The build chosen under the map's lock (`select`: the lock's guard and the plan). Where the
/// plan writes more than the span taken for it (`span`) and no more than the range the title
/// gave the structure (`range`), the lock is let go, a larger span taken (`grow`) and the build
/// chosen again; once a job (`may_grow`), so a structure that keeps changing does not hold the
/// recording up, also where the post-build buffer is made or indices decoded in between.
/// `None` where no span can be had.
pub(super) fn lock_for_span<G>(
    mut select: impl FnMut() -> (G, BuildPlan),
    span: Option<u64>,
    range: Option<u64>,
    may_grow: &mut bool,
    grow: impl FnOnce(u64) -> bool,
) -> Option<(G, BuildPlan)> {
    let (guard, plan) = select();
    if *may_grow && span.is_some_and(|bytes| plan.bytes > bytes) && range.is_some_and(|bytes| plan.bytes <= bytes) {
        drop(guard);
        *may_grow = false;
        return grow(plan.bytes).then(select);
    }
    Some((guard, plan))
}

/// How a build is recorded over the structure standing at its destination now (`current`): an
/// update in place where that structure takes it ([`BuildSource::can_update`]), writing its
/// bytes; else a full build ([`normalize_update_flags`]), writing `full`.
pub(super) fn plan_build(current: Option<BuildSource>, top: bool, flags: u32, sig: u64, gpu: u64, full: u64) -> BuildPlan {
    let can_update = current.is_some_and(|s| s.can_update(top, flags, sig, gpu));
    let (flags, updating, _) = normalize_update_flags(flags, can_update);
    match current.filter(|_| updating) {
        Some(s) => BuildPlan { flags, source: gpu, bytes: s.bytes },
        None => BuildPlan { flags, source: 0, bytes: full },
    }
}

/// Whether an update may take the indices the structure standing at its destination kept
/// (`source`), as the call is recorded: it takes the update at the title's destination (a
/// slab's range may put another structure's storage behind that address), and no earlier job
/// of the call builds there first.
pub(super) fn standing(job: &Job, earlier: &[Job], source: BuildSource) -> bool {
    source.can_update(job.top, job.flags, job.geom_sig, job.dest) && !earlier.iter().any(|j| j.dest == job.dest)
}

/// Whether a build with `flags` writes its compacted size (D3D12 post-build information) into
/// a qword of the call's [`PostBuild`]: built with `ALLOW_COMPACTION`, and, for an update
/// (`standing`: whether the structure it updates may still be compacted), only while that
/// structure may be compacted, whose copy reads its newest size ([`Structure::compacted_size`]),
/// or where the title asks. A compacted structure the title updates every frame asks for
/// nothing: each size it wrote was a query and a copy on the card for no reader.
/// The call's buffer is now sized for every build with `ALLOW_COMPACTION`, so only the
/// tests ask this.
#[cfg(test)]
pub(super) fn takes_size(flags: u32, standing: Option<bool>, asked: bool) -> bool {
    flags & ALLOW_COMPACTION != 0 && (standing.unwrap_or(true) || asked)
}

/// Whether a structure mapped as `(top, updatable, build_flags, geom_sig)` takes an update in
/// place with build flags `flags` over geometries summed up as `geom_sig`. D3D12 and Vulkan
/// (`VUID-vkCmdBuildAccelerationStructuresKHR-primitiveCount-03769`) ask the same level, the
/// same flags but `PERFORM_UPDATE`, and the same geometry count, types, flags, formats,
/// transform use and primitive or instance counts as its full build.
pub(super) fn update_compatible(existing: (bool, bool, u32, u64), top: bool, flags: u32, geom_sig: u64) -> bool {
    existing.0 == top && existing.1 && existing.2 == (flags & !0x20) && existing.3 == geom_sig
}

/// A sum of what an update must keep of a structure's geometries (or a top level's instance
/// count): not their addresses, which an update may move.
pub(super) fn geom_signature(top: bool, count: u32, geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    top.hash(&mut h);
    count.hash(&mut h);
    if !top {
        geometries.len().hash(&mut h);
        for d in geometries {
            d.Type.0.hash(&mut h);
            d.Flags.0.hash(&mut h);
            if d.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES {
                // SAFETY: the description is of triangles.
                let t = unsafe { d.Anonymous.Triangles };
                t.VertexFormat.0.hash(&mut h);
                t.VertexCount.hash(&mut h);
                t.IndexFormat.0.hash(&mut h);
                t.IndexCount.hash(&mut h);
                (t.Transform3x4 != 0).hash(&mut h);
            } else if d.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS {
                // SAFETY: the description is of boxes.
                let a = unsafe { d.Anonymous.AABBs };
                a.AABBCount.hash(&mut h);
            }
        }
    }
    h.finish()
}

#[cfg(test)]
mod update_and_batch_tests {
    use super::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R16_UINT, DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R32G32B32_FLOAT};

    #[test]
    fn builds_of_a_call_wait_only_where_their_bytes_meet() {
        let mut scratch = Vec::new();
        let mut dest = Vec::new();
        assert!(!batch_needs_barrier(&mut scratch, &mut dest, (0x1000, 0x2000), (0x10000, 0x11000)));
        assert!(!batch_needs_barrier(&mut scratch, &mut dest, (0x2000, 0x3000), (0x11000, 0x12000)));
        assert_eq!((scratch.len(), dest.len()), (2, 2));
        // One scratch given to two builds.
        assert!(batch_needs_barrier(&mut scratch, &mut dest, (0x1800, 0x2800), (0x12000, 0x13000)));
        assert_eq!(scratch, vec![(0x1800, 0x2800)]);
        assert_eq!(dest, vec![(0x12000, 0x13000)]);
        // What came before the barrier is finished.
        assert!(!batch_needs_barrier(&mut scratch, &mut dest, (0x1000, 0x1800), (0x10000, 0x11000)));
        // A build and an update of one structure.
        assert!(batch_needs_barrier(&mut scratch, &mut dest, (0x4000, 0x5000), (0x12800, 0x13800)));
        assert_eq!(scratch, vec![(0x4000, 0x5000)]);
        assert_eq!(dest, vec![(0x12800, 0x13800)]);
    }

    #[test]
    fn an_update_needs_the_flags_and_geometries_of_its_full_build() {
        let tri = |vertices, indices, format, transform, flags| D3D12_RAYTRACING_GEOMETRY_DESC {
            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
            Flags: flags,
            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                    Transform3x4: transform,
                    IndexFormat: format,
                    VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                    IndexCount: indices,
                    VertexCount: vertices,
                    IndexBuffer: 0,
                    VertexBuffer: Default::default(),
                },
            },
        };
        let opaque = D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE;
        let base = [tri(100, 300, DXGI_FORMAT_R16_UINT, 0, opaque)];
        let sig = geom_signature(false, 1, &base);
        // Built with ALLOW_UPDATE and PREFER_FAST_TRACE.
        let existing = (false, true, 0x05, sig);
        assert!(update_compatible(existing, false, 0x25, sig));
        // Other buffer addresses over the same geometries still update.
        let mut moved = base;
        moved[0].Anonymous.Triangles.IndexBuffer = 0x9000;
        assert!(update_compatible(existing, false, 0x25, geom_signature(false, 1, &moved)));
        // Other flags, another level, or a structure built without ALLOW_UPDATE do not.
        assert!(!update_compatible(existing, false, 0x29, sig));
        assert!(!update_compatible(existing, true, 0x25, sig));
        assert!(!update_compatible((false, false, 0x05, sig), false, 0x25, sig));
        for other in [
            [tri(101, 300, DXGI_FORMAT_R16_UINT, 0, opaque)],
            [tri(100, 303, DXGI_FORMAT_R16_UINT, 0, opaque)],
            [tri(100, 300, DXGI_FORMAT_R32_UINT, 0, opaque)],
            [tri(100, 300, DXGI_FORMAT_R16_UINT, 0x1000, opaque)],
            [tri(100, 300, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_NONE)],
        ] {
            assert!(!update_compatible(existing, false, 0x25, geom_signature(false, 1, &other)));
        }
        // A top level with another instance count.
        let ten = geom_signature(true, 10, &[]);
        assert!(update_compatible((true, true, 0x01, ten), true, 0x21, ten));
        assert!(!update_compatible((true, true, 0x01, ten), true, 0x21, geom_signature(true, 11, &[])));
    }
}

#[cfg(test)]
mod kept_whole_tests {
    use std::cell::Cell;

    use super::{ALLOW_UPDATE, AfterBuilds, AsClone, after_builds, barrier_after_copies, kept_whole, sized_here};

    #[test]
    fn the_wait_after_builds_is_global_unless_scoped_and_the_scratch_is_known() {
        for (title_scratch, copied, tables) in [(false, false, false), (true, true, true), (false, true, true)] {
            assert_eq!(after_builds(false, title_scratch, copied, tables), None);
        }
        assert_eq!(after_builds(true, true, true, false), None);
        assert_eq!(after_builds(true, false, false, false), Some(AfterBuilds { pool: false, counts: false }));
        assert_eq!(after_builds(true, false, true, false), Some(AfterBuilds { pool: true, counts: false }));
        assert_eq!(after_builds(true, false, false, true), Some(AfterBuilds { pool: true, counts: true }));
    }

    #[test]
    fn a_compaction_copy_of_a_source_kept_whole_is_a_clone_and_of_one_not_it_compacts() {
        assert_eq!(AsClone::of(true, || true), Some(AsClone::Whole));
        assert_eq!(AsClone::of(true, || false), None);
    }

    #[test]
    fn an_unflagged_source_is_counted_unflagged_kept_whole_or_not() {
        assert_eq!(AsClone::of(false, || false), Some(AsClone::Unflagged));
        assert_eq!(AsClone::of(false, || true), Some(AsClone::Unflagged));
    }

    #[test]
    fn a_compaction_copy_of_an_unflagged_source_never_asks_whether_it_is_kept_whole() {
        let asked = Cell::new(false);
        let whole = || {
            asked.set(true);
            true
        };
        assert_eq!(AsClone::of(false, whole), Some(AsClone::Unflagged));
        assert!(!asked.get());
    }

    #[test]
    fn a_build_with_no_compacted_size_qword_never_asks_whether_it_is_kept_whole() {
        let asked = Cell::new(false);
        let whole = |_| {
            asked.set(true);
            true
        };
        assert!(!sized_here(false, ALLOW_UPDATE, whole));
        assert!(!asked.get());
    }

    #[test]
    fn a_build_with_a_qword_is_sized_here_exactly_when_it_is_kept_whole() {
        assert!(sized_here(true, ALLOW_UPDATE, |updatable| updatable));
        assert!(!sized_here(true, 0, |updatable| updatable));
        assert!(!sized_here(true, ALLOW_UPDATE, |_| false));
    }

    #[test]
    fn on_nvidia_under_wine_a_structure_that_takes_updates_is_kept_whole() {
        assert!(kept_whole(true, true, true));
    }

    #[test]
    fn static_structures_native_windows_and_other_vendors_keep_compaction() {
        assert!(!kept_whole(false, true, true));
        assert!(!kept_whole(true, false, true));
        assert!(!kept_whole(true, true, false));
        assert!(!kept_whole(false, false, false));
    }

    #[test]
    fn on_nvidia_under_wine_a_call_with_copies_asks_for_a_barrier() {
        assert!(barrier_after_copies(true, true, true));
    }

    #[test]
    fn calls_without_copies_native_windows_and_other_vendors_put_none() {
        assert!(!barrier_after_copies(false, true, true));
        assert!(!barrier_after_copies(false, false, false));
        assert!(!barrier_after_copies(true, false, true));
        assert!(!barrier_after_copies(true, false, false));
        assert!(!barrier_after_copies(true, true, false));
    }
}

#[cfg(test)]
mod room_tests {
    use super::build_room;

    #[test]
    fn a_build_is_bounded_by_the_title_range_without_a_span_too() {
        // A whole buffer (no span): the title's range bounds it, as a compacted structure's
        // range of 42 112 bytes refuses a full build of 64 896.
        assert_eq!(build_room(None, Some(42_112)), 42_112);
        assert!(64_896 > build_room(None, Some(42_112)));
        // A reserved block: the smaller of its span and the range.
        assert_eq!(build_room(Some(65_536), Some(42_112)), 42_112);
        assert_eq!(build_room(Some(4_096), Some(42_112)), 4_096);
        // The range gone since the call: nothing fits.
        assert_eq!(build_room(None, Some(0)), 0);
        // Not the title's memory (a rehydrate's own range): unbounded here, as before.
        assert_eq!(build_room(None, None), u64::MAX);
        assert_eq!(build_room(Some(8_192), None), 8_192);
    }
}
