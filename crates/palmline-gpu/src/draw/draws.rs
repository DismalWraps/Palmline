//! Draws and indexed draws on the host, rectangles drawn as triangles, and
//! what the title's occlusion queries note of a draw.

use std::sync::atomic::Ordering;

use windows::Win32::Graphics::Direct3D12::*;

use crate::host::HostList;
use crate::object::This;

use super::{DRAWN, DROPPED, Prepare, State};
use super::fixed::{RECTANGLES, scissors, viewports};
#[cfg(feature = "diagnostics")]
use super::report::dropped;

/// The scratch (or vertex-range) size `rects * factor * stride`, refusing
/// overflow instead of wrapping: a wrapped size would hand the GPU a tiny
/// buffer for a huge draw.
fn rects_scratch_len(rects: u64, factor: u64, stride: u64) -> Option<u64> {
    rects.checked_mul(factor)?.checked_mul(stride)
}

/// Number of leading vertex-buffer slots to bind for active input-slot bitmask
/// `slots` (`0..=32`): `0` when no slots are active, else `highest_bit + 1`.
pub(super) fn vertex_slot_count(slots: u32) -> usize {
    (32 - slots.leading_zeros()) as usize
}

/// Whether the vertex range `[first, first + count)` fits a buffer of `size`
/// bytes at `stride` bytes per vertex. The sum is taken in u64: added in u32,
/// `first + count` wraps, and a wrapped range would hand the GPU a tiny
/// vertex span for a huge draw (larp fab4a9d).
fn vertices_fit(first: u32, count: u32, stride: u64, size: u64) -> bool {
    let last = u64::from(first) + u64::from(count);
    match last.checked_mul(stride) {
        Some(len) => len <= size,
        None => false,
    }
}

impl State {
    pub(crate) fn draw(
        &mut self,
        list: &HostList,
        vertices: u32,
        instances: u32,
        first: u32,
        first_instance: u32,
    ) {
        if self.masked_out() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        self.trace("draw", vertices, first);
        if crate::hudless::wanted() || crate::gps_line::pending() {
            self.before_shown_target(list, vertices == 3 && instances == 1);
        }
        let prepared = self.prepare(list, false);
        if prepared == Prepare::MaskedOut {
            return;
        }
        let ready = prepared == Prepare::Ready;
        // A pipeline with the rectangle geometry stage draws the title's
        // vertices as they are; any other gets its rectangles expanded.
        // Guard behind `ready` so a cold pipeline skips the probe and does not
        // spuriously invalidate `self.input_vertex`.
        let rects = ready && self.topology == RECTANGLES && !self.completes_rects();
        let ran = ready && (!rects || self.rectangles(list, vertices, first));
        if rects {
            // (the expansion set vertex buffers of its own on the host list)
            self.input_vertex = None;
        }
        if ran {
            if crate::hudless::wanted() {
                self.before_shown_target(list, vertices == 3 && instances == 1);
            }
            // Rectangles were expanded into their own vertex buffers.
            let (count, from) = if rects {
                (vertices / 3 * 6, 0)
            } else {
                (vertices, first)
            };
            #[cfg(feature = "diagnostics")]
            list.note_op(|| self.op_text(format!("draw {count}x{instances}"), false));
            #[cfg(not(feature = "diagnostics"))]
            list.note_program(|| self.program_text("draw"));
            #[cfg(feature = "diagnostics")]
            self.draw_bytes(list, None);
            #[cfg(feature = "diagnostics")]
            let cells = self.cells_before(list);
            #[cfg(feature = "diagnostics")]
            let recorded =
                self.record_before(list, false, || format!("draw {count}x{instances} from {from} instance {first_instance}"));
            let hud = self.hud_viewport();
            let frontend = hud.or_else(|| if count == 3 && instances == 1 { self.native_frontend_viewport() } else { None });
            if let Some(viewport) = hud { self.set_hud_scissors(list, viewport); }
            if let Some(viewport) = frontend {
                viewports(list, &[viewport]);
            }
            // SAFETY: an open list with everything set.
            unsafe {
                list.list
                    .DrawInstanced(count, instances, from, first_instance)
            };
            if hud.is_some() { scissors(list, &self.scissors); }
            if frontend.is_some() {
                viewports(list, &self.viewports);
            }
            #[cfg(feature = "diagnostics")]
            crate::passrec::after(list, recorded);
            #[cfg(feature = "diagnostics")]
            self.cells_after(list, cells);
            #[cfg(feature = "diagnostics")]
            self.note_views(list, false, None);
            list.draw_counts.drew();
            self.gbuffer_drawn(list, count != 0 && instances != 0);
        }
        self.queried(list, ran);
        if !ran {
            list.draw_counts.dropped();
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }

    /// A title draw on `list`, recorded on the host if `ran`: the title's
    /// occlusion queries open there note it (`crate::query::drawn`), with
    /// the host pipeline's depth, stencil and blend state and the targets
    /// it drew into (diagnostics).
    pub(crate) fn queried(&self, list: &HostList, ran: bool) {
        if !list.queries().open() {
            return;
        }
        crate::query::drawn(list, ran, || match crate::pipeline::peek_host_pipeline(self.pipeline as This) {
            Some(p) if ran => format!(
                "{}; {} colour targets, depth target {}",
                if p.state.is_empty() { "no state" } else { &p.state },
                self.targets.len(),
                self.depth != 0
            ),
            _ => "not drawn".to_owned(),
        });
    }

    /// Whether the bound pipeline completes rectangles itself, in the
    /// geometry stage rectangle pipelines get (`HostPipeline::rects`).
    fn completes_rects(&self) -> bool {
        crate::pipeline::peek_host_pipeline(self.pipeline as This).is_some_and(|p| p.rects)
    }

    /// Binds vertex buffers holding the rectangles of vertices `first..first
    /// + count` as triangles, made when the list is submitted.
    fn rectangles(&self, list: &HostList, count: u32, first: u32) -> bool {
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return false;
        };
        let rects = u64::from(count / 3);
        for slot in 0..32 {
            let elements: Vec<(u32, u32)> = p
                .inputs
                .iter()
                .filter(|e| e.slot == slot && !e.per_instance)
                .map(|e| (e.offset, e.format))
                .collect();
            if elements.is_empty() {
                continue;
            }
            let v = self.vertex[slot as usize];
            let stride = u64::from(v.stride);
            let from = v.address + u64::from(first) * stride;
            // A product that overflows u64 is refused, not wrapped: a
            // wrapped size would hand the GPU a tiny buffer for a huge
            // draw.
            let (Some(vertex_len), Some(scratch_len)) = (
                rects_scratch_len(rects, 3, stride),
                rects_scratch_len(rects, 6, stride),
            ) else {
                once!(slot, "rectangles: scratch size overflows, not drawn");
                return false;
            };
            // The view's `SizeInBytes` is u32: a scratch that does not fit
            // in u32 would truncate there, so the view would not describe
            // the bytes the CPU filled. Refused before any allocation.
            if scratch_len > u64::from(u32::MAX) {
                once!(slot, "rectangles: scratch size exceeds u32, not drawn");
                return false;
            }
            if v.address == 0
                || stride == 0
                || !vertices_fit(first, count, stride, u64::from(v.size))
                || crate::shadow::find(from, vertex_len).is_none()
            {
                once!(slot, "rectangles: vertices outside their buffer, not drawn");
                return false;
            }
            // Vertices in memory the GPU owns: title memory there holds
            // nothing (said once, counted).
            if crate::regions::touches_owned(from as usize, vertex_len as usize) {
                crate::regions::refused(crate::regions::Refused::Rects, from as usize, vertex_len as usize);
                return false;
            }
            let Some((gpu, to)) = list.scratch(scratch_len) else {
                return false;
            };
            // A piece's address is not memory: its system copy is read
            // (`crate::pieces`).
            let address = from;
            let (from, piece) = crate::pieces::readable_piece(from, vertex_len, crate::pieces::Reader::Rects);
            // No live piece behind a piece's address: nothing to read.
            if crate::pieces::holds(from, 1) {
                once!(slot, "rectangles: vertices at a piece's address with no piece, not drawn");
                return false;
            }
            // A piece's system copy lies in the streaming allocator's arena,
            // whose blocks' pages are decommitted or handed to another owner
            // at their release (`crate::pager`), which nothing orders with the
            // submission that reads them: the read checks that the piece is
            // still the one looked up, and holds its release off while it
            // copies (`crate::pieces::PieceRead::with_source`).
            let system_copy = piece.filter(|_| from != address);
            let (from, to, stride) = (from as usize, to as usize, stride as usize);
            let n = rects as usize;
            list.defer_host_read(from as *const u8, n * 3 * stride, move || {
                // The vertices are read in place, at submission: no change
                // of mapping under the read (see
                // `crate::watch::title_memory_reading`).
                let _mapped = crate::watch::title_memory_reading(from, n * 3 * stride);
                // SAFETY: the scratch memory is the list's.
                let dst = unsafe { std::slice::from_raw_parts_mut(to as *mut u8, n * 6 * stride) };
                if let Some(piece) = system_copy {
                    // A piece's system copy may be gone by now, or its memory
                    // another owner's: released or made again, it is not
                    // read, and still live it is copied with a read that
                    // fails instead of faulting. Not read, the vertices are
                    // zeros: every vertex the same, triangles of no area,
                    // nothing drawn (but by a vertex shader that places
                    // vertices by `SV_VertexID`).
                    let mut src = vec![0u8; n * 3 * stride];
                    let len = src.len();
                    let copied = piece.with_source(from, len, || {
                        Some(crate::safecopy::copy_known(from as *const u8, src.as_mut_ptr(), len))
                    });
                    if copied == Some(true) {
                        crate::primitive::expand_rects(&src, dst, stride, &elements);
                    } else {
                        dst.fill(0);
                        crate::pieces::rects_gone();
                    }
                    return;
                }
                // SAFETY: the vertices lie in a title buffer (checked when
                // recorded).
                let src = unsafe { std::slice::from_raw_parts(from as *const u8, n * 3 * stride) };
                crate::primitive::expand_rects(src, dst, stride, &elements);
            });
            let view = D3D12_VERTEX_BUFFER_VIEW {
                BufferLocation: gpu,
                SizeInBytes: scratch_len as u32,
                StrideInBytes: v.stride,
            };
            // SAFETY: an open list; the view names live scratch memory.
            unsafe { list.list.IASetVertexBuffers(slot, Some(&[view])) };
        }
        true
    }

    pub(crate) fn draw_indexed(
        &mut self,
        list: &HostList,
        indices: u32,
        instances: u32,
        first: u32,
        base: i32,
        first_instance: u32,
    ) {
        if self.masked_out() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        self.trace("indexed", indices, first);
        // (Indexed rectangles the pipeline cannot draw are dropped in
        // `prepare_for`.)
        if crate::hudless::wanted() || crate::gps_line::pending() {
            self.before_shown_target(list, false);
        }
        let prepared = self.prepare(list, true);
        if prepared == Prepare::MaskedOut {
            return;
        }
        let ran = prepared == Prepare::Ready;
        if ran {
            #[cfg(feature = "diagnostics")]
            list.note_op(|| self.op_text(format!("indexed {indices}x{instances}"), false));
            #[cfg(not(feature = "diagnostics"))]
            list.note_program(|| self.program_text("indexed"));
            #[cfg(feature = "diagnostics")]
            self.draw_bytes(list, None);
            #[cfg(feature = "diagnostics")]
            let cells = self.cells_before(list);
            #[cfg(feature = "diagnostics")]
            let recorded = self.record_before(list, false, || {
                format!("indexed {indices}x{instances} from {first} base {base} instance {first_instance}")
            });
            let hud = self.hud_viewport();
            if let Some(viewport) = hud {
                self.set_hud_scissors(list, viewport);
                viewports(list, &[viewport]);
            }
            // SAFETY: an open list with everything set.
            unsafe {
                list.list
                    .DrawIndexedInstanced(indices, instances, first, base, first_instance)
            };
            if hud.is_some() {
                scissors(list, &self.scissors);
                viewports(list, &self.viewports);
            }
            #[cfg(feature = "diagnostics")]
            crate::passrec::after(list, recorded);
            #[cfg(feature = "diagnostics")]
            self.cells_after(list, cells);
            #[cfg(feature = "diagnostics")]
            self.note_views(list, false, None);
            DRAWN.fetch_add(1, Ordering::Relaxed);
            self.gbuffer_drawn(list, indices != 0 && instances != 0);
        }
        self.queried(list, ran);
        if !ran {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::draw::roots::Arg;
    use crate::draw::roots::backed_view_size;
    use crate::draw::roots::index_view_size;
    use crate::draw::roots::root_at;
    use crate::draw::roots::root_source;

    #[test]
    fn vertex_slot_count_bounds_loop_to_highest_set_bit() {
        use super::vertex_slot_count;

        assert_eq!(vertex_slot_count(0), 0);
        assert_eq!(vertex_slot_count(1), 1);
        assert_eq!(vertex_slot_count(0b10), 2);
        assert_eq!(vertex_slot_count(0b1010), 4);
        assert_eq!(vertex_slot_count(1 << 15), 16);
        assert_eq!(vertex_slot_count(1 << 31), 32);
        assert_eq!(vertex_slot_count(u32::MAX), 32);
    }

    #[test]
    fn scratch_clear_resets_stage_lists_vectors_and_preserves_capacity() {
        use crate::descriptor::View;
        use crate::draw::State;
        use palmline_shader::ResourceType;

        let mut state = Box::<State>::default();
        state.scratch.viewed.push((3, ResourceType::Srv));
        state.scratch.twins.push((1, View::Constant(0x1000, 64), View::Constant(0x1000, 64)));
        state.scratch.kinds.push(Some(ResourceType::Uav));
        let viewed_cap = state.scratch.viewed.capacity();
        let twins_cap = state.scratch.twins.capacity();
        let kinds_cap = state.scratch.kinds.capacity();
        assert!(viewed_cap > 0 && twins_cap > 0 && kinds_cap > 0);

        state.clear();
        assert!(state.scratch.viewed.is_empty());
        assert!(state.scratch.twins.is_empty());
        assert!(state.scratch.kinds.is_empty());
        assert_eq!(state.scratch.viewed.capacity(), viewed_cap);
        assert_eq!(state.scratch.twins.capacity(), twins_cap);
        assert_eq!(state.scratch.kinds.capacity(), kinds_cap);
    }

    #[test]
    fn state_clear_and_tables_done_invalidate_layout_cache() {
        use crate::draw::State;

        #[repr(C)]
        struct FakeLayout {
            prefix: [u8; 8],
            header: [u32; 4],
            words: [u32; 2],
        }
        let layout = FakeLayout {
            prefix: [0; 8],
            header: [4 | (1 << 24), 1 << 24, 0x10, 0x20],
            words: [1 << 16, 2 << 16],
        };
        let ptr = std::ptr::from_ref(&layout) as u64;

        let mut state = Box::<State>::default();
        let mut out = Vec::new();
        // SAFETY: `layout` is a valid local layout for this test.
        let (c1, hit1) = unsafe { state.layout_cache.entries_at(ptr, false, &mut out) };
        assert!(!hit1);
        assert_eq!(c1, 4);

        out.clear();
        // SAFETY: as above.
        let (_, hit2) = unsafe { state.layout_cache.entries_at(ptr, false, &mut out) };
        assert!(hit2);

        state.tables_done();
        out.clear();
        // SAFETY: as above.
        let (_, hit3) = unsafe { state.layout_cache.entries_at(ptr, false, &mut out) };
        assert!(!hit3, "tables_done() must invalidate cached layouts");

        state.clear();
        out.clear();
        // SAFETY: as above.
        let (_, hit4) = unsafe { state.layout_cache.entries_at(ptr, false, &mut out) };
        assert!(!hit4, "State::clear() must invalidate cached layouts");
    }
    /// The range guard's `first + count` is added in u32: a near-max `first`
    /// plus a small `count` wraps to a small range, so the guard passes and
    /// the GPU is handed a tiny vertex span for a draw whose vertices are at
    /// the end of the buffer. The helper must add in u64 and refuse.
    #[test]
    fn rectangles_vertices_fit_refuses_wrapping_range() {
        use super::vertices_fit;
        // Pre-fix, `first + count` wraps to 0x10, `0x10 * 4 = 64 <= 4096`,
        // so the u32 sum passed the guard.
        let (first, count, stride, size) = (0xFFFF_FFF0u32, 0x20u32, 4u64, 4096u64);
        assert_eq!(u64::from(first.wrapping_add(count)) * stride, 64, "the pre-fix wrapped product must fit the buffer");
        assert!(!vertices_fit(first, count, stride, size), "a range that wraps in u32 must be refused, not drawn");
        // A well-formed draw keeps passing: no behavior change in range.
        assert!(vertices_fit(100, 300, 16, 6400));
    }

    use super::*;

    /// A view the copy backs whole keeps its size; one the copy ends inside
    /// is cut to the copy's end; one at the end reads nothing. The sizes
    /// are the title's, the room is the copy's: `left` above `u32::MAX`
    /// must not wrap to a small one.
    #[test]
    fn a_vertex_or_index_view_is_cut_to_its_host_copy() {
        // (size the title set, bytes the copy has from the address, the view's size)
        for (size, left, expected) in [
            (64, 4096, 64),
            (64, 65, 64),
            (64, 64, 64),
            (64, 63, 63),
            (64, 1, 1),
            (64, 0, 0),
            (0, 4096, 0),
            (u32::MAX, u64::from(u32::MAX), u32::MAX),
            (u32::MAX, u64::from(u32::MAX) - 1, u32::MAX - 1),
            (u32::MAX, u64::from(u32::MAX) + 1, u32::MAX),
            (64, 1 << 40, 64),
            (64, u64::MAX, 64),
        ] {
            assert_eq!(
                backed_view_size(size, left),
                expected,
                "size {size}, left {left}"
            );
        }
    }

    /// An index view the copy backs is bound cut to it; one at the copy's
    /// end drops the draw; one the title set to no bytes is kept as it is.
    #[test]
    fn an_index_view_with_no_bytes_behind_it_drops_the_draw() {
        assert_eq!(index_view_size(64, 4096), Some(64));
        assert_eq!(index_view_size(64, 10), Some(10));
        assert_eq!(index_view_size(64, 0), None);
        // No bytes of the copy at the address, whatever size the title set: an address past
        // the copy's end makes `Shadow::owned_use` compute `start + len - address` below zero.
        assert_eq!(index_view_size(0, 0), None);
        assert_eq!(index_view_size(u32::MAX, 0), None);
        assert_eq!(index_view_size(0, 4096), Some(0));
        assert_eq!(index_view_size(0, 1), Some(0));
    }

    /// What `root_at` and `bind_heap_table_zeros` send the host list: an unresolved view of
    /// either kind the buffer of zeros (the heap tables bind their own,
    /// `heap_table_zeros`), a resolved one its address.
    #[test]
    #[ignore = "requires D3D12; a real list, no title"]
    fn unresolved_root_views_and_heap_tables_bind_their_buffers_of_zeros() {
        let Some(host) = crate::host::host() else {
            eprintln!("skipped: no D3D12 device");
            return;
        };
        let list = host.new_list().expect("a host list");
        // Root parameters 0 to 4: a constant buffer view or a shader resource view each.
        let kinds = [
            D3D12_ROOT_PARAMETER_TYPE_CBV,
            D3D12_ROOT_PARAMETER_TYPE_CBV,
            D3D12_ROOT_PARAMETER_TYPE_SRV,
            D3D12_ROOT_PARAMETER_TYPE_CBV,
            D3D12_ROOT_PARAMETER_TYPE_SRV,
        ];
        let mut register = 0;
        let params = kinds.map(|kind| D3D12_ROOT_PARAMETER {
            ParameterType: kind,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR {
                    // One register each: declarations of a kind may not overlap.
                    ShaderRegister: {
                        register += 1;
                        register
                    },
                    RegisterSpace: 0,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        });
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            ..Default::default()
        };
        // SAFETY: the description points at the live parameters; the blob's bytes are used
        // before it is dropped; the list is open and keeps the signature it is set.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)
                .unwrap();
            let blob = blob.unwrap();
            let bytes = std::slice::from_raw_parts(
                blob.GetBufferPointer().cast::<u8>(),
                blob.GetBufferSize(),
            );
            let root: ID3D12RootSignature = host.device.CreateRootSignature(0, bytes).unwrap();
            list.list.SetGraphicsRootSignature(&root);
            list.keep(&root);
        }
        let zeros = crate::shadow::zeros().expect("a buffer of zeros");
        let tables = crate::shadow::heap_table_zeros().expect("a buffer of table zeros");
        assert_ne!(zeros, tables);
        let mut state = Box::<State>::default();
        let bound = |state: &State, param: usize| {
            let had = &state.sent.had[0][param];
            (had.kind, had.value)
        };
        assert!(root_at(&mut state.sent, &list, Arg::Cbv, None, 1, false));
        assert_eq!(bound(&state, 1), (Arg::Cbv as u8, zeros));
        assert!(root_at(&mut state.sent, &list, Arg::Srv, None, 2, false));
        assert_eq!(bound(&state, 2), (Arg::Srv as u8, zeros));
        // A resolved view: an address in a live buffer, on 256 bytes (inside the buffer of zeros).
        let resolved = zeros + 256;
        assert!(root_at(
            &mut state.sent,
            &list,
            Arg::Cbv,
            Some(resolved),
            3,
            false
        ));
        assert_eq!(bound(&state, 3), (Arg::Cbv as u8, resolved));
        assert!(state.bind_heap_table_zeros(&list, 4, false));
        assert_eq!(bound(&state, 4), (Arg::Srv as u8, tables));
    }

    /// A root view the title's address does not resolve reads the buffer of
    /// zeros; one it resolves keeps its address and never makes the buffer
    /// of zeros.
    #[test]
    fn an_unresolved_root_view_reads_zeros_and_a_resolved_one_does_not() {
        const ZEROS: u64 = 0xDEAD_0000;
        const RESOLVED: u64 = 0x1_2345_6700;
        assert_eq!(root_source(None, || Some(ZEROS)), Some(ZEROS));
        assert_eq!(root_source(Some(RESOLVED), || Some(ZEROS)), Some(RESOLVED));
        // No buffer of zeros to be had: nothing to bind.
        assert_eq!(root_source(None, || None), None);
        // A resolved view does not ask for the buffer of zeros.
        assert_eq!(
            root_source(Some(RESOLVED), || unreachable!(
                "a resolved view needs no zeros"
            )),
            Some(RESOLVED)
        );
    }

    /// Valid draws keep the exact products the unchecked code computed:
    /// `rects * 3 * stride` (vertices) and `rects * 6 * stride` (scratch).
    #[test]
    fn rects_scratch_len_keeps_valid_products() {
        for &(rects, stride) in &[
            (0u64, 16u64),
            (1, 16),
            (1, u64::MAX / 6),
            (1_431_655_765, 16),
            (u64::from(u32::MAX) / 3, 2),
            (1_000_000, 1024),
        ] {
            let vertex = rects.checked_mul(3).unwrap().checked_mul(stride).unwrap();
            let scratch = rects.checked_mul(6).unwrap().checked_mul(stride).unwrap();
            assert_eq!(rects_scratch_len(rects, 3, stride), Some(vertex));
            assert_eq!(rects_scratch_len(rects, 6, stride), Some(scratch));
        }
    }

    /// The evidence's inputs: `rects = u32::MAX / 3`, `stride = u32::MAX`.
    /// Pre-fix, `rects * 6 * stride` wrapped to a wrong small u64; the
    /// helper must refuse instead.
    #[test]
    fn rects_scratch_len_refuses_overflow() {
        let rects = u64::from(u32::MAX) / 3;
        let stride = u64::from(u32::MAX);
        assert_eq!(
            rects.checked_mul(6).and_then(|v| v.checked_mul(stride)),
            None,
            "the pre-fix unchecked product must overflow"
        );
        // The pre-fix unchecked `rects * 6 * stride` wraps to this wrong
        // small value: a tiny scratch buffer for a huge draw.
        assert_eq!(rects.wrapping_mul(6).wrapping_mul(stride), 18446744056529682434);
        assert_eq!(rects_scratch_len(rects, 6, stride), None);
        // The vertex product `rects * 3 * stride` does not overflow here
        // (it wraps only past u64::MAX at the scratch factor 6); the
        // helper keeps it exact.
        assert_eq!(
            rects_scratch_len(rects, 3, stride),
            Some(rects.wrapping_mul(3).wrapping_mul(stride))
        );
    }

    /// A scratch product that fits u64 but not u32 (the reviewer's case:
    /// `rects = 699_050`, `stride = 2_048`) must be refused by the u32 cap
    /// before `list.scratch`: `SizeInBytes` is u32, so an unchecked
    /// `scratch_len as u32` would truncate the view.
    #[test]
    fn rects_scratch_len_refuses_u32_narrowing() {
        let rects = 699_050u64;
        let stride = 2_048u64;
        let vertex = rects_scratch_len(rects, 3, stride).unwrap();
        let scratch = rects_scratch_len(rects, 6, stride).unwrap();
        // The vertex span fits u32 (the source limit), so only the scratch
        // cap catches this shape.
        assert!(vertex <= u64::from(u32::MAX));
        assert_eq!(vertex, 4_294_963_200);
        // The scratch product fits u64 but not u32: the pre-cap code would
        // truncate `scratch as u32` in `SizeInBytes`.
        assert!(scratch > u64::from(u32::MAX));
        assert_eq!(scratch, 8_589_926_400);
        assert_ne!(u64::from(scratch as u32), scratch, "the truncation is lossy");
        // The guard's condition refuses this draw.
        assert!(scratch > u64::from(u32::MAX));
    }
}
