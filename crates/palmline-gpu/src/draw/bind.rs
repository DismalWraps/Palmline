//! Bringing the host list up to date for a draw or dispatch: the
//! preparation, the vertex and index buffers, and the bind of heaps, root
//! signature, pipeline, user data, root views and tables.

use crate::draw::roots::backed_view_size;
use crate::draw::roots::index_view_size;
use crate::draw::roots::root_at;
#[cfg(feature = "diagnostics")]
use std::sync::atomic::{AtomicU64, Ordering};

use palmline_shader::RootType;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

use crate::askwhy::{Ask, Who};
use crate::host::HostList;
use crate::object::This;
use crate::pipeline::host::HostPipeline;

use super::{CAST_USE, Prepare, Root, STORES, State};
use super::draws::vertex_slot_count;
use super::fixed::RECTANGLES;
use super::memo::Asker;
use super::readable::CastUse;
use super::roots::{Arg, root_cbv_zeros, root_view, view_bias};

/// Draws that recorded their vertex buffers or index buffer on the host
/// list, and draws that found both as recorded ([`State::input_buffers`]).
#[cfg(feature = "diagnostics")]
static INPUT_SETS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// The diagnostics report's line of [`INPUT_SETS`].
#[cfg(feature = "diagnostics")]
pub(crate) fn input_report(frames: f64) {
    let n = |k: usize| INPUT_SETS[k].swap(0, Ordering::Relaxed) as f64 / frames;
    tracing::debug!(
        "vertex and index buffers per frame: draws that recorded them on their host list {:.0}, draws that found them as \
         recorded {:.0}",
        n(0),
        n(1)
    );
}

impl State {
    /// Brings the host list up to date for a draw.
    pub(crate) fn prepare(&mut self, list: &HostList, indexed: bool) -> Prepare {
        self.prepare_for(list, indexed, false)
    }

    /// As [`State::prepare`], for draws (`mesh` false) or mesh dispatches.
    pub(crate) fn prepare_for(&mut self, list: &HostList, indexed: bool, mesh: bool) -> Prepare {
        let _split = super::bindsplit::span(super::bindsplit::PREP);
        if crate::pipeline::is_skipped(self.pipeline as This) {
            return Prepare::Dropped;
        }
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return Prepare::Dropped;
        };
        // Re-check quad mask immediately after cold resolution to preserve exact
        // warm/cold parity with the pre-check in `draw`/`draw_indexed`/`dispatch_mesh`
        // (mesh pipelines normally carry no quad mask).
        if self.is_masked_out(p) {
            return Prepare::MaskedOut;
        }
        if p.compute || p.mesh != mesh {
            once!(mesh, "draw: a draw or mesh dispatch with another kind of pipeline is dropped");
            return Prepare::Dropped;
        }
        if indexed && !mesh && self.topology == RECTANGLES && !p.rects {
            // Indexed rectangles are drawn by the rectangle geometry stage
            // alone (nothing expands them on the CPU); reject before binding
            // or marking targets written.
            once!("rectangles: indexed ones not drawn");
            return Prepare::Dropped;
        }
        if p.rects && self.topology != RECTANGLES {
            // Its geometry stage would turn each triangle into a rectangle.
            once!("rectangle pipeline: drawn with another topology");
        }
        let p = self.quad_pipeline(p);
        if !self.bind(list, p, false) {
            return Prepare::Dropped;
        }
        if crate::rt::hold_marked() {
            // A held ray-tracing draw is dropped, as it was before its outputs were filled
            // (only dispatches fill them, `crate::rt::take_fill`).
            crate::rt::hold_reset();
            return Prepare::Dropped;
        }
        let input = {
            let _split = super::bindsplit::span(super::bindsplit::INPUT);
            self.input_buffers(list, p.slots, indexed)
        };
        if !input {
            return Prepare::Dropped;
        }
        self.targets_used(list);
        #[cfg(feature = "diagnostics")]
        {
            use std::hash::{Hash, Hasher};
            let mut key = std::collections::hash_map::DefaultHasher::new();
            (&self.target_handles, self.depth_handle).hash(&mut key);
            crate::barriers::drawn(list, key.finish());
        }
        Prepare::Ready
    }

    /// The vertex buffers the pipeline's input layout reads (`slots`) and,
    /// for an indexed draw, the index buffer, on the host list, each brought
    /// up to date when the list is submitted. Recorded where the title set
    /// them anew or what a recording rests on moved ([`InputKey`]); a draw
    /// that finds both as recorded notes its use of the copies and records
    /// nothing. False if the index buffer has no host copy (the draw is
    /// dropped).
    fn input_buffers(&mut self, list: &HostList, slots: u32, indexed: bool) -> bool {
        let l = &list.list;
        // Before the finds: a change they do not see moves the count after.
        let at = (list.refresh_key(), crate::descriptor::stage::seq(), crate::frame::current());
        let vertex_key = (at.0, at.1, at.2, slots);
        let index_key = (at.0, at.1, at.2, 0);
        let vertex_stands = self.input_vertex == Some(vertex_key);
        let index_stands = !indexed || self.input_index == Some(index_key);
        // What stands: its copies' use noted.
        for (index, shadow, address, len) in &self.input_copies {
            let (stands, who) = if *index { (indexed && index_stands, Who::Index) } else { (vertex_stands, Who::Vertex) };
            if stands {
                shadow.used_by(list, *address, *len, Ask::sized(who, *len));
            }
        }
        #[cfg(feature = "diagnostics")]
        INPUT_SETS[usize::from(vertex_stands && index_stands)].fetch_add(1, Ordering::Relaxed);
        if !vertex_stands {
            self.input_vertex = None;
            self.input_copies.retain(|c| c.0);
            // Whether every slot the layout reads got its host copy (one
            // without is asked again by the next draw).
            let mut whole = true;
            let count = vertex_slot_count(slots);
            if count > 0 {
                let mut views = [std::mem::MaybeUninit::<D3D12_VERTEX_BUFFER_VIEW>::uninit(); 32];
                for (slot, (dst, &v)) in views[..count].iter_mut().zip(&self.vertex[..count]).enumerate() {
                    let mut view = D3D12_VERTEX_BUFFER_VIEW::default();
                    if slots & (1 << slot) != 0 && v.address != 0 && v.size != 0 {
                        if let Some(shadow) = self.memo.find(v.address, u64::from(v.size), Asker::Vertex) {
                            let size = backed_view_size(v.size, shadow.left(v.address));
                            if size == 0 {
                                // No bytes of the copy at the address: left unbound, asked again by the next
                                // draw.
                                once!(
                                    "vertex buffer view: left unbound, its host copy has no bytes at the view's address"
                                );
                                whole = false;
                            } else {
                                if size < v.size {
                                    once!("vertex buffer view: cut to the bytes its host copy has");
                                }
                                shadow.refresh(
                                    list,
                                    v.address,
                                    u64::from(size),
                                    Ask::sized(Who::Vertex, u64::from(size)),
                                );
                                view = D3D12_VERTEX_BUFFER_VIEW {
                                    BufferLocation: shadow.gpu(v.address),
                                    SizeInBytes: size,
                                    StrideInBytes: v.stride,
                                };
                                self.input_copies
                                    .push((false, shadow, v.address, u64::from(size)));
                            }
                        } else {
                            whole = false;
                        }
                    }
                    dst.write(view);
                }
                // SAFETY: the loop above initialized every element in `views[..count]`
                // (no early exit or `continue` before `dst.write`), `MaybeUninit<T>`
                // has the same layout as `T`, and `l` is an open list with live host buffers.
                unsafe {
                    let bound = std::slice::from_raw_parts(
                        views.as_ptr().cast::<D3D12_VERTEX_BUFFER_VIEW>(),
                        count,
                    );
                    l.IASetVertexBuffers(0, Some(bound));
                }
            }
            if whole {
                self.input_vertex = Some(vertex_key);
            }
        }
        if !index_stands {
            self.input_index = None;
            self.input_copies.retain(|c| !c.0);
            let v = self.index;
            let Some(shadow) = self.memo.find(v.address, u64::from(v.size), Asker::Index) else {
                return false;
            };
            // An indexed draw needs its index buffer, so a copy with no bytes there drops the draw
            // (a vertex slot, above, is left unbound).
            let Some(size) = index_view_size(v.size, shadow.left(v.address)) else {
                once!(
                    "index buffer view: dropped the draw, its host copy has no bytes at the view's address"
                );
                return false;
            };
            if size < v.size {
                once!("index buffer view: cut to the bytes its host copy has");
            }
            shadow.refresh(
                list,
                v.address,
                u64::from(size),
                Ask::sized(Who::Index, u64::from(size)),
            );
            let view = D3D12_INDEX_BUFFER_VIEW {
                BufferLocation: shadow.gpu(v.address),
                SizeInBytes: size,
                Format: DXGI_FORMAT(v.format as i32),
            };
            // SAFETY: an open list; the view names a live host buffer.
            unsafe { l.IASetIndexBuffer(Some(&view)) };
            self.input_copies
                .push((true, shadow, v.address, u64::from(size)));
            self.input_index = Some(index_key);
        }
        true
    }


    /// A descriptor a shader reads through a table: its host slot made if
    /// it changed, constant data copied, textures made readable.
    /// What draws and dispatches share: heaps, our root signature, the
    /// pipeline, and per stage the user data, root views and the
    /// descriptors its tables hold.
    /// False if the draw or dispatch must not run: a root SRV it reads
    /// could not be given a view.
    pub(crate) fn bind(&mut self, list: &HostList, p: &HostPipeline, compute: bool) -> bool {
        let _zone = palmline_tracy::zone_fine!("draw: bind (pipeline, roots, tables)");
        let _split = super::bindsplit::span(super::bindsplit::BIND);
        let head = super::bindsplit::span(super::bindsplit::HEAD);
        // No held ray-tracing dispatch yet (`crate::rt::take_fill`).
        crate::rt::hold_reset();
        // Scope thread-local weak shadow lookups (`descriptor::host::find_in_list`)
        // to this list while binding this draw/dispatch (zero TLS traffic when off).
        let _memo = crate::descriptor::host::copy_memo()
            .then(|| crate::descriptor::host::memo_scope(std::ptr::from_ref(list) as usize));
        // Copies on the card of this bind's constants share their barriers;
        // the buffer is readable again when the bind returns.
        let _card_group = list.card_group();
        // The pass that gave a depth plane what shaders wrote to its twin
        // (`HostList::twin_out`) left the list with state of its own.
        if list.pass_state_left() {
            self.set_again(list);
        }
        if compute || crate::cardzones::draws_by_pipeline() {
            crate::cardzones::mark(list, p.pso.as_raw() as u64, || crate::cardzones::pipeline(p));
        } else {
            crate::cardzones::mark(list, self.targets_key | 2, || self.targets_name());
        }
        let l = &list.list;
        CAST_USE.with_borrow_mut(CastUse::clear);
        #[cfg(feature = "diagnostics")]
        self.watch_picks(p, compute);
        // Heaps first: a root signature with directly indexed heaps must be
        // set after them.
        if self.host_heaps != self.heaps {
            let mut heaps: [Option<ID3D12DescriptorHeap>; 2] = [None, None];
            let mut n = 0usize;
            for &h in &self.heaps {
                if h != 0
                    && let Some(host_heap) = crate::descriptor::heap(h as This).host()
                {
                    list.keep(&host_heap.heap);
                    if n < heaps.len() {
                        heaps[n] = Some(host_heap.heap.clone());
                        n += 1;
                    }
                }
            }
            // SAFETY: an open list and shader-visible heaps.
            unsafe { l.SetDescriptorHeaps(&heaps[..n]) };
            self.host_heaps = self.heaps;
            self.host_roots = [0; 2];
        }
        let root = p.root.as_raw() as usize;
        self.bind_root_if_changed(compute, root, || {
            // SAFETY: an open list and a live root signature.
            unsafe {
                if compute {
                    l.SetComputeRootSignature(&p.root);
                } else {
                    l.SetGraphicsRootSignature(&p.root);
                }
            }
        });
        // By host object: a title pipeline released and another made at its
        // address is another host pipeline (the list keeps the old one).
        if self.host_pipeline != p.pso.as_raw() as usize {
            // SAFETY: an open list and a live pipeline.
            unsafe { l.SetPipelineState(&p.pso) };
            self.host_pipeline = p.pso.as_raw() as usize;
            // The title may release the pipeline before it submits the list.
            // `keep_pipeline` keeps `pso` and `root` under one lock and
            // reports whether `pso` is bound on this list for the first time
            // since reset (tracked separately from `kept_ids` so an earlier
            // `keep` cannot hide a pipeline from hang/TDR reports).
            if list.keep_pipeline(&p.pso, &p.root) {
                list.used_pipeline(&p.name);
            }
        }
        drop(head);
        for stage in &p.stages {
            let t = stage.translated();
            let plan = &stage.plan;
            // Diagnostics, with the fed heap's check: what the stage's roots
            // and tables ask of the fed heap is this program's.
            #[cfg(feature = "diagnostics")]
            let _fed = crate::heapfeed::Binding::stage(stage.shader.stage, &stage.shader.hash);
            #[cfg(feature = "diagnostics")]
            if plan.memory || plan.structures {
                crate::bvh::walker_bound(&stage.shader.hash);
            }
            if stage.walks_listed {
                crate::rt::walks_bound(&stage.shader.hash);
            }
            // Structures it picks from the view heap: kept for the list, or the dispatch is
            // dropped before the host side is ready.
            if stage.heap_structures && !crate::rt::heap_structures(list, &stage.shader.hash) {
                return false;
            }
            // Below ray-tracing tier 1.1 every ray misses: a shadow trace would write "lit"
            // over the shadow maps' result, so it is dropped (`crate::rt::shadow_trace_dropped`).
            if crate::rt::shadow_trace_dropped(&stage.shader.hash) {
                return false;
            }
            // A program that reads title memory by address and traces no host structure walks
            // the console's structures, which nothing builds: the dispatch is dropped
            // (`PALMLINE_DROP_UNBUILT_RT=0` runs it).
            if plan.memory && !plan.structures && !crate::rt::walks_unbuilt(&stage.shader.hash) {
                return false;
            }
            STORES.set(t.stores);
            #[cfg(feature = "diagnostics")]
            crate::nullviews::begin();
            // A stage that reads a view descriptor through a table reads
            // its view tables through lists (`t<SLOT_TABLES>`).
            let mut made = std::mem::take(&mut self.scratch.made);
            made.clear();
            let list_view = if plan.lists {
                let _split = super::bindsplit::span(super::bindsplit::LISTS);
                match self.table_lists(list, t, plan, compute, &mut made) {
                    Some(view) => Some(view),
                    None => {
                        made.clear();
                        made.push((0, u32::MAX));
                        None
                    }
                }
            } else {
                #[cfg(feature = "diagnostics")]
                if !plan.table_used.is_empty() {
                    crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::LIST_NONE, 1);
                }
                let _split = super::bindsplit::span(super::bindsplit::SAMPLERS);
                self.sampler_tables(list, &plan.table_used, compute);
                None
            };
            #[cfg(feature = "diagnostics")]
            crate::nullviews::end(stage.shader.stage, &stage.shader.hash);
            STORES.set(true);
            if made.iter().any(|m| m.1 == u32::MAX) {
                once!(
                    "draw: dropped, its tables' lists could not be made (a table nothing described, no scratch memory or \
                     no free slot)"
                );
                return false;
            }
            // What the shader stores through root views and raw addresses is
            // copied back into title memory afterwards.
            let writes = t.stores;
            // Title memory by address: what the shader finds it by.
            let memory = if plan.memory {
                // A shader that stores only through its views declares no copy of title memory
                // by address written (every one was, each list: GBs a frame compared on the
                // CPU).
                let writes = writes && t.stores_by_address;
                let Some(ready) = self.memory_ready(list, compute, writes) else {
                    once!("draw: dropped, its shader reads title memory by address and no view heap holds its views");
                    return false;
                };
                Some(ready)
            } else {
                None
            };
            if let Some((param, dwords)) = stage.user_data {
                let _split = super::bindsplit::span(super::bindsplit::USER);
                let mut values = std::mem::take(&mut self.scratch.values);
                values.clear();
                values.resize(dwords as usize, 0);
                for u in &t.host.user_data {
                    if u.root == RootType::Other(palmline_shader::emit::USER_VIEW_BIAS) {
                        let roots = if compute { &self.compute } else { &self.graphics };
                        values[u.index as usize] = view_bias(roots, &self.upload_blocks, u.slot, |a| {
                            self.memo.find(a, 1, Asker::ViewBias)
                        });
                        continue;
                    }
                    if let RootType::Other(kind) = u.root {
                        values[u.index as usize] =
                            self.host_word(compute, kind, u.slot, u.dword, memory.as_ref());
                        continue;
                    }
                    let listed = made
                        .iter()
                        .find(|m| m.0 == u.slot && u.root == RootType::Table);
                    values[u.index as usize] = match listed {
                        Some(&(_, offset)) => offset,
                        None => self.user_value(compute, u.slot, u.root, u.dword),
                    };
                }
                // SAFETY: an open list; `values` covers the parameter.
                unsafe { self.sent.constants(list, compute, param, &values) };
                self.scratch.values = values;
            }
            self.scratch.made = made;
            // The instance arrays of the top levels bound to the structure views (`crate::rt`).
            let mut arrays = [None; palmline_shader::emit::sites::RTAS_VIEWS as usize];
            let _roots = super::bindsplit::span(super::bindsplit::ROOTS);
            for (views, srv) in [(&stage.root_cbvs, false), (&stage.root_srvs, true)] {
                for &(slot, param) in views {
                    if srv && slot == palmline_shader::emit::SLOT_MEMORY {
                        // Ours: the directory of title memory by address.
                        if let Some(m) = &memory {
                            // SAFETY: an open list; the directory lives as
                            // long as the process and the list holds it.
                            unsafe { self.sent.set(list, compute, param, Arg::Srv, m.directory) };
                        }
                        continue;
                    }
                    if srv && palmline_shader::emit::sites::is_rtas_slot(slot) {
                        // Ours: the host top level of the structure view the shader's
                        // query traces (`crate::rt`).
                        let k = u32::from(slot - palmline_shader::emit::sites::SLOT_RTAS);
                        let title = plan.structure_user[k as usize]
                            .and_then(|(slot, dword)| self.structure_view_address(compute, slot, dword));
                        let Some((gpu, array)) = crate::rt::structure(list, title, &stage.shader.hash, k) else {
                            return false;
                        };
                        // (its instance array, from the same look-up, for `u<SLOT_INSTANCES + k>`)
                        arrays[k as usize] = Some(array);
                        // SAFETY: an open list; the structure lives while the list holds it.
                        unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) };
                        continue;
                    }
                    if srv && slot == palmline_shader::emit::SLOT_TABLES {
                        // Ours: the stage's table lists, a one-view table of
                        // the scratch chunk that holds them.
                        if let Some(handle) = list_view {
                            // SAFETY: an open list; the slot is in the bound
                            // view heap and the list holds the chunk.
                            unsafe { self.sent.set(list, compute, param, Arg::Table, handle.ptr) };
                        }
                        continue;
                    }
                    if srv && slot == palmline_shader::emit::SLOT_STRIDES {
                        // Ours, not the title's: the shader picks buffers
                        // from the view heap by an index it computes.
                        match self.heap_buffers(list) {
                            // SAFETY: an open list; the table lives as long
                            // as the heap the list holds.
                            Some(gpu) => unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) },
                            None => {
                                once!("view heap: a shader picks buffers from one that is not set");
                                // A root view left unset is undefined: zeros.
                                if !self.bind_heap_table_zeros(list, param, compute) {
                                    return false;
                                }
                            }
                        }
                        continue;
                    }
                    if srv && slot == palmline_shader::emit::SLOT_SHIFTS {
                        // Ours, not the title's: the bytes each raw buffer
                        // view of the bound view heap begins before the
                        // title's view, which the shader adds to its offsets.
                        match self.view_shifts(list) {
                            // SAFETY: an open list; the list holds the table.
                            Some(gpu) => unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) },
                            None => {
                                once!(
                                    "view heap: a shader reads buffers through one that is not set"
                                );
                                // A root view left unset is undefined: zeros.
                                if !self.bind_heap_table_zeros(list, param, compute) {
                                    return false;
                                }
                            }
                        }
                        continue;
                    }
                    let Some(&Root::View(address, size)) = self.roots_ref(compute).get(usize::from(slot))
                    else {
                        once!(slot, "root view: a shader reads one the title did not set");
                        // A root view left unset is undefined: zeros. A constant
                        // buffer left so would keep no address, and its loads read at
                        // address 0, a page fault of the card (nocx a1a6b5b, GPL-3.0).
                        if srv {
                            if !root_at(&mut self.sent, list, Arg::Srv, None, param, compute) {
                                return false;
                            }
                        } else if !root_cbv_zeros(&mut self.sent, list, param, compute) {
                            return false;
                        }
                        continue;
                    };
                    if srv {
                        #[cfg(feature = "diagnostics")]
                        crate::nullviews::clear();
                        // The shader adds the bytes a raw view begins early by.
                        let gpu = self.root_srv(list, address, size, plan.biased(slot));
                        if !root_at(&mut self.sent, list, Arg::Srv, gpu, param, compute) {
                            return false;
                        }
                        #[cfg(feature = "diagnostics")]
                        crate::nullviews::root_made(stage.shader.stage, &stage.shader.hash);
                        continue;
                    }
                    // A constant buffer view inside a block the list handed
                    // out: the block's bytes (on 256 bytes of it only).
                    let block = self
                        .upload_view(list, address)
                        .map(|(_, _, gpu, _)| gpu)
                        .filter(|gpu| gpu % 256 == 0);
                    let Some(gpu) = block.or_else(|| root_view(list, &mut self.memo, address, size)) else {
                        // No host copy of its memory: zeros, as a null view reads, and
                        // not what the parameter held (nothing after a root signature
                        // was set, and then a read at address 0).
                        once!("root constant buffer: no host copy of its memory, it reads zeros");
                        // (Without even the buffer of zeros the draw goes on as before.)
                        let _ = root_cbv_zeros(&mut self.sent, list, param, compute);
                        continue;
                    };
                    // SAFETY: an open list; the address is in live memory.
                    unsafe { self.sent.set(list, compute, param, Arg::Cbv, gpu) };
                }
            }
            for &(slot, param) in &stage.root_uavs {
                if crate::rt::is_positions_slot(slot) {
                    // Ours: the positions' pool, or the instance array of the top level bound
                    // to structure view k (`crate::rt`; a replacement that declares positions).
                    let gpu = match crate::rt::instances_view(slot) {
                        Some(k) => arrays[k],
                        None => crate::rt::pool(),
                    };
                    let Some(gpu) = gpu else {
                        once!(slot, "dispatch: dropped, its shader reads positions the host side does not have (or its structure view is not bound)");
                        return false;
                    };
                    // SAFETY: an open list; the pool lives as long as the process, the array
                    // while the list holds it.
                    unsafe { self.sent.set(list, compute, param, Arg::Uav, gpu) };
                    continue;
                }
                if slot == palmline_shader::emit::sites::SLOT_RT_COUNTS {
                    // Ours: comparison mode's counters (`crate::rt`).
                    let Some(gpu) = crate::rt::counters() else { return false };
                    // SAFETY: an open list; the buffer lives as long as the process.
                    unsafe { self.sent.set(list, compute, param, Arg::Uav, gpu) };
                    continue;
                }
                if slot == palmline_shader::emit::SLOT_FAULTS {
                    // Ours: where shaders note the pages they found empty.
                    if let Some(m) = &memory {
                        // SAFETY: an open list; the buffer lives as long as
                        // the process and the list holds it.
                        unsafe { self.sent.set(list, compute, param, Arg::Uav, m.faults) };
                    }
                    continue;
                }
                let address = match self.roots_ref(compute).get(usize::from(slot)) {
                    Some(&Root::View(address, _)) => Some(address),
                    _ => {
                        once!(slot, "root view: a shader writes through one the title did not set");
                        None
                    }
                };
                #[cfg(feature = "diagnostics")]
                crate::nullviews::clear();
                if !self.root_uav(list, address, param, compute, writes) {
                    return false;
                }
                #[cfg(feature = "diagnostics")]
                crate::nullviews::root_made(stage.shader.stage, &stage.shader.hash);
            }
        }
        #[cfg(feature = "diagnostics")]
        if CAST_USE.with_borrow(|c| c.both) {
            crate::formatviews::both_ways(&p.name);
        }
        true
    }
}
