//! The hooks we place in the title's own code, by build: where each
//! function is, what its first instructions are (the signature a detour
//! checks before it writes, and what it moves), and what the function
//! means to us. Offsets are for one exact executable.

/// A title function to detour.
#[derive(Debug, Clone, Copy)]
pub struct Function {
    /// Its offset in the image.
    pub rva: usize,
    /// Its first whole instructions, five bytes or more: what the detour's
    /// jump displaces. None is a relative branch or a branch's target.
    pub entry: &'static [u8],
    /// Offsets in `entry` of the 32-bit displacements of RIP-relative
    /// operands.
    pub rip_relative: &'static [usize],
}

/// Streamed buffers on the card as pieces of the layer's buffers
/// (`palmline_gpu` `pieces`, `apps/palmline` `pieces.rs`): the title functions
/// that give a buffer object its GPU address or read one, replaced whole
/// (each with its first instructions, compared before the replacement's
/// jump is written over them), the loads of +0x18 as a GPU address
/// rewritten to read +0x38, and the title functions, globals and offsets the
/// replacements use.
#[derive(Debug, Clone, Copy)]
pub struct Pieces {
    /// `gbuf_create_resource(buf, init) -> byte`: the buffer's memory (its
    /// own allocation when `init` is null or its +0x10 is 0, with `init`'s
    /// +0 source of +8 bytes copied in), a resource object at its GPU
    /// address for a buffer that wants one, +0x18 the memory, +0x38 the GPU
    /// address or, for bind & 4, a constant-view record made from it.
    pub create: Function,
    /// `tex_lock(lock) -> byte`: points the lock at a texture's or a
    /// buffer's memory (`rage_tex_lock`: +0 the pointer, +8 and +0xC the
    /// pitches, +0x10 the resource to unmap, +0x18 the size, +0x30 the
    /// resource, +0x38 the subresource).
    pub lock: Function,
    /// `gctx_set_root_srv(context, address, size) -> size` and
    /// `cctx_set_root_srv`: store a root shader resource view's address and
    /// size in the recording context.
    pub graphics_root_view: Function,
    pub compute_root_view: Function,
    /// `xmem_bvh_title_geometry_from_drawable_q(out, geometry, opaque,
    /// own_format)`: a 48-byte ray-tracing geometry from a drawable's.
    pub bvh_geometry: Function,
    /// `gbuf_uav_alias_slot_create_q(slot, key, source) -> byte`: an
    /// unordered-access buffer over the compute graph's constants.
    pub uav_alias: Function,
    /// The thirteen `mov rdx, [reg+18h]` that load a buffer's memory as the
    /// address given to a root view setter.
    pub loads: &'static [Load],
    pub calls: PiecesCalls,
    pub globals: PiecesGlobals,
    /// In the graphics context: the root view's address and size, the
    /// dirty byte (bit 0x10), the transient page whose reference the setter
    /// lets go. In the compute context: the address, the size, the dirty
    /// byte.
    pub graphics_address_at: usize,
    pub graphics_size_at: usize,
    pub graphics_dirty_at: usize,
    pub graphics_page_at: usize,
    pub compute_address_at: usize,
    pub compute_size_at: usize,
    pub compute_dirty_at: usize,
}

/// A load in title code rewritten in place: its bytes and what they become
/// (the same length).
#[derive(Debug, Clone, Copy)]
pub struct Load {
    pub rva: usize,
    pub old: &'static [u8],
    pub new: &'static [u8],
}

/// Title functions the pieces' replacements call, by offset in the image.
#[derive(Debug, Clone, Copy)]
pub struct PiecesCalls {
    /// `xmem_alloc_gpu_memory(gpu_kind, cpu_kind, size, align) -> memory`.
    pub alloc_gpu_memory: usize,
    /// `xmem_free_gpu_memory(cpu_kind, memory)`.
    pub free_gpu_memory: usize,
    /// `gbuf_wants_d3d_resource(buf) -> byte`.
    pub wants_d3d_resource: usize,
    /// `rdev_check_hresult_fatal_q(hr)`.
    pub check_hresult: usize,
    /// `desc_view_pool_alloc_thunk(out)`: a slot of the view pool, its
    /// record's address at `out+0` (56 bytes of room).
    pub view_pool_alloc: usize,
    /// `gctx_transient_page_release_ref(context, page) -> byte`.
    pub transient_page_release: usize,
    /// `tex_get_plane_layout_cached(out, desc, bind, swizzle, plane)`: a
    /// plane's layout (0x6C8 bytes): +0x10 an array slice's bytes; per mip
    /// from +0x38, 0x70 apart: +0 the size, +8 the offset, +0x10 the dword
    /// the lock takes at +0xC, +0x1C the one it takes at +8 (the pitches).
    pub plane_layout: usize,
    /// `d3dx_format_bits_per_element_q(format) -> bits`.
    pub bits_per_element: usize,
    /// `gbuf_new_rw(count, stride, cpu_kind, init, bind, gpu_kind, format,
    /// format2, owner) -> buffer`.
    pub new_rw: usize,
    /// `gbuf_uav_alias_slot_make_views_q(views, buffer)`; the views' release
    /// `sub_141190230(views)`; `gbuf_release_q(buffer)`.
    pub alias_make_views: usize,
    pub alias_views_release: usize,
    pub buffer_release: usize,
}

/// Title globals the pieces' replacements read, by offset in the image.
#[derive(Debug, Clone, Copy)]
pub struct PiecesGlobals {
    /// `g_rdev_device` (its method +0x428 makes a resource at an address)
    /// and `g_rdev_device_main` (byte +0x18: its method +0x88 writes a
    /// constant-view record; else the record is written inline).
    pub device: usize,
    pub device_main: usize,
    /// The resource interface's identifier the creation passes, and the
    /// qword of the buffer description's format, sample count, quality and
    /// layout (`qword_14615C080`).
    pub resource_iid: usize,
    pub buffer_desc: usize,
    /// The pager's windows: A's base, their size, B's base.
    pub window_a: usize,
    pub window_size: usize,
    pub window_b: usize,
    /// The vtables a buffer object has at its creation when placed in a
    /// streamed resource (`gbuf_place_from_resource`) and when a vertex
    /// buffer (`gbuf_vertex_buffer_create`, a vertex copy's in the arena).
    pub placed_vtable: usize,
    pub vertex_vtable: usize,
}

/// The streaming pager's statements about its physical chunks, the bytes
/// the GPU reads of a streamed resource.
#[derive(Debug, Clone, Copy)]
pub struct StreamedChunks {
    /// `xmem_pager_writeback_ranges_if_unaliased_q(map)`: every store's
    /// place function ends with it, on the resource's map, once the
    /// resource is built. It walks the map's physical chunks and on the
    /// console writes their cache lines back only when the pager's two
    /// windows are one: the title's own point at which those chunks are
    /// final. The map: byte +0 the virtual chunks' count, +1 the physical
    /// chunks', chunks of 24 bytes `{source, destination, size}` from +16,
    /// the physical ones after the virtual ones; a destination is an
    /// address in window A.
    pub place: Function,
    /// `xmem_stream_free_single_chunk_q(address, size, is_physical)`:
    /// gives one chunk's range back to the pager (its address space is
    /// free at once, for the next hand-out).
    pub release: Function,
    /// `xmem_resource_map_release_q(manager, map)`: releases a resource's
    /// chunks, the last first. Chunks under 0x801 bytes go back to the tiny
    /// slab one by one (`release` sees only a slab block that empties),
    /// and a map with a page count at +2 goes back whole
    /// (`xmem_stream_free_resource_map`), neither through `release`.
    pub release_map: Function,
    /// Offsets in the image of the title's globals: window A's base (the
    /// CPU's), the windows' size, window B's base (the GPU's).
    pub window_a: usize,
    pub window_size: usize,
    pub window_b: usize,
    /// The three functions that write the vertices of a vertex-buffer
    /// editor copy, each `fn(owner, ...)` of at most four integer
    /// arguments: `gbuf_vertex_copy_fill_q`,
    /// `gbuf_vertex_copy_fill_from_editor_q`, `gbuf_vertex_copy_fill_b_q`.
    /// The copy's memory is an allocation in the pager's windows that its
    /// vertex buffer uses in place (made before any vertex is written); the
    /// bytes are final when the function returns, with the copy at
    /// owner +32 and its memory at copy +24.
    pub vertex_copy_fills: [Function; 3],
}

/// The write-combined heap's write windows: where a buffer there is
/// written by the CPU and where it stops being written (`palmline_gpu`
/// `wcheap`). `tex_lock` and `gbuf_create_resource`, whose events it hears
/// too, are replaced whole with them inside ([`Pieces`]). The lock (`rage_tex_lock`, 64 bytes): +0 the pointer, +0x18
/// the size (four bytes), +0x30 the resource, +0x3C the mode (a byte: 1
/// read, 2 write, 3 read-write, 4 discard, 5 no-overwrite). The buffer
/// (`rage_gpu_buffer`): +8 the count (four bytes), +0xC the stride (low 12
/// bits of two bytes), +0x10 mem_flags (two bytes: cpu_kind in bits 0-1,
/// bit 2 memory it owns, & 0x1F80 is 0x980 for a texture), +0x18 the
/// memory.
#[derive(Debug, Clone, Copy)]
pub struct WcHeapWrites {
    /// `gbuf_ring_lock_write(ring, lock) -> bool`: sets the lock's resource
    /// to the ring's member for this frame and mode 2, then jumps to
    /// `tex_lock`. Detoured in diagnostics builds only, for the watched
    /// rings below.
    pub ring_lock: Function,
    /// `tex_unlock(lock)`: the end of every write window; called even when
    /// the lock failed (the caller zeroed the lock).
    pub unlock: Function,
    /// `gbuf_release_parts(parts)`: gives a buffer's memory back (+0x18,
    /// the memory if the buffer owns it, else 0; +0x10 cpu_kind, a byte).
    pub release: Function,
    /// `gbuf_ring_fill(ring, flags, factory) -> bool` (a byte): makes the
    /// ring's two or three members through `factory->make`, synchronously
    /// on the calling thread; every buffer ring makes its members here,
    /// whatever their bind: ring members are told apart by it.
    pub ring_fill: Function,
    /// The functions that make rings whose members are the GPU's from their
    /// creation (each at most three arguments): the ring members with a
    /// GPU-write bind made while one runs on its thread are taken; a write
    /// lock's close sends the whole member up, and shader writes stay on the
    /// card. Each makes its rings through `gbuf_ring_create` and so
    /// `gbuf_ring_fill`, synchronously on its thread:
    /// - `sub_145D158A0(sim)`, the shallow-water simulation's two rings
    ///   (`gbuf_ring_create_rw_q`, two members, bind 0x88): no CPU code
    ///   writes or locks them after their creation; shaders write them and
    ///   read them;
    /// - `gbuf_rtobj_create_instance_rings_q(object)`, the ray-tracing
    ///   scene object's instance rings (+104[i], `gbuf_ring_create_rw_q`):
    ///   the CPU writes whole instance descriptions under the ring lock in
    ///   `rt_MakeBvhRecord_Prebuild`, then in the same `rt_scene_fill` the
    ///   top-level build reads them and `instance_rotation_fixup` rewrites
    ///   them in place, which the frame's resolve programs read; no CPU code
    ///   reads them. It also makes each object's u16 index rings (+120[i],
    ///   bind 8), which are not taken;
    /// - `gbuf_ring_create_rw_uav3_q(ring, count, stride)`, one ring of three
    ///   members, bind 0x88, per call; its only callers make ring
    ///   14AB1A5A8+0x10 (`sub_1415E2A60`, 128 records of 1472 B) and the
    ///   per-view record writer's ring (`sub_14577D1E0`, writer+40, 6976
    ///   records of 164 B). The CPU writes each between a lock and its
    ///   unlock in one render-update run (nodes 44 and 103) or one run of
    ///   graph b (nodes 228 and 235), before the frame that dispatches the
    ///   programs reading it is recorded; programs rewrite +180 of each
    ///   record (`BuildProjDecalTrailProjectionBoxInstances`) or whole
    ///   records below the count (`FarScatter`); no CPU code reads them.
    pub taken_rings: [Function; 4],
    /// The functions that make rings whose members are buffer objects of
    /// the CPU-written class despite a
    /// copy-destination bind (each at most three arguments): the ring
    /// members made while one runs on its thread are in the class, so the
    /// whole member goes up at each close of a write lock on it and nothing
    /// asks the write watch for it. Each makes its ring through
    /// `gbuf_ring_create` and so `gbuf_ring_fill`, synchronously on its
    /// thread:
    /// - `gbuf_rec64_ring_create()`, the rec64 ring (`g_gbuf_rec64_ring`,
    ///   two members of 24,000 x 64 B, bind 0x108, so a resource and a
    ///   state-track slot) and nothing else that reaches
    ///   `gbuf_create_resource`; one caller. The CPU writes a member whole
    ///   from its shadow between `gbuf_ring_lock_write` and `tex_unlock` in
    ///   `gbuf_rec64_ring_upload_shadow`; the ring's other users bind the
    ///   current member's SRV, transition it to the SRV state, or release
    ///   it: no copy or unordered view reaches a member.
    pub object_rings: [Function; 1],
    /// `gbuf_release(buf)`: what a buffer object's destructor calls while
    /// its memory or resource is set; passes `gbuf_release_parts` the
    /// memory only when the buffer allocated it (mem_flags bit 2), so a
    /// buffer on borrowed memory is named here only.
    pub buffer_release: Function,
    /// The rings and the thread state of the open-lock diagnostic.
    pub watched_rings: WatchedRings,
}

/// The two rings whose write lock stays open while the render side
/// records and submits, and what the ring functions read of the calling
/// thread to choose a member (`gbuf_ring_lock_write`, `gbuf_ring_current_index`).
#[derive(Debug, Clone, Copy)]
pub struct WatchedRings {
    /// Offsets in the image of the globals that hold them
    /// (`rage_gpu_buffer_ring *`: members +0, flags +0x18, counter +0x20).
    pub rings: &'static [usize],
    /// The thread's flags byte in the title's static TLS block, and the
    /// bits tested: set, the snapshot count is used, else the live one.
    pub thread_flags: usize,
    pub thread_mask: u8,
    /// Offsets of the live game tick count (a dword) and of the pointer to
    /// the snapshot count.
    pub live_counter: usize,
    pub snapshot_counter: usize,
}

/// The title's viewport records (`g_frame_viewports_q`), from which its
/// post-processing pass takes the planes and the field of view it gives
/// its upscaler: the camera of the frame being drawn, for frame generation
/// (`palmline_gpu::dlssfg`).
#[derive(Debug, Clone, Copy)]
pub struct Viewports {
    /// Offset in the image of the records, and the size of one.
    pub table: usize,
    pub record: usize,
    /// Offsets in the image of the two indices of the record in use (two
    /// dwords): the first for a thread whose flags have none of
    /// `thread_mask`, the second for the others (the threads that draw).
    pub index: [usize; 2],
    /// The thread's flags in the title's static TLS block.
    pub thread_flags: usize,
    pub thread_mask: u32,
    /// In a record: the camera matrix (sixteen floats: the rows right, up,
    /// back and position in the world), and the near and far distance, the
    /// vertical field of view in degrees and the aspect (four floats).
    pub camera: usize,
    pub perspective: usize,
}

/// The title's two stores of render-target memory sized for the console
/// it sees, each fixed at start and never grown, each ending the title at
/// a break when a set of targets does not fit. Offsets in the image.
#[derive(Debug, Clone, Copy)]
pub struct Capacities {
    /// The write-combined heap's size (memtype 2) in the two rows of
    /// `g_mem_memtype_size_table`, Series S then Series X: the u64 and its
    /// value. `xmem_init_memtype_heaps` commits that much once and gives
    /// it to the heap's allocator (`xmem_extheap_ctor`), which keeps
    /// offsets and lengths as u32: under 4 GiB. Every dedicated render
    /// target, and every buffer and texture made with CPU kind 0 or 1,
    /// draws on it; `xmem_allocator_alloc_or_break` breaks when no free
    /// range fits.
    pub wc_heap: [(usize, u64); 2],
    /// `g_mem_wc_heap_allocator`, that heap's allocator object: +48 the
    /// heap's size, +88 the bytes handed out (what its entry +0x60
    /// returns), +128 the largest allocation made.
    pub wc_heap_allocator: usize,
    /// `xmem_extheap_alloc_vfn(allocator, size, align) -> address` and
    /// `xmem_extheap_free_vfn(allocator, address)`: the two entries of the
    /// allocator's class (the heap's object and the ray-tracing structure
    /// arena's) that every allocation and every free of the heap ends in;
    /// the alloc returns 0 when no range fits, the free takes no size.
    pub wc_heap_alloc: Function,
    pub wc_heap_free: Function,
    /// The alias pool's count of 64 KiB pages, Series S then Series X: the
    /// instruction that loads it (`mov eax, imm32`, `mov esi, imm32`, in
    /// the pool's page allocation called from `rdev_graphics_init_q`), its
    /// opcode byte and the count. The count goes through a 32-bit `shl 16`
    /// to bytes: under 0x10000. `xmem_aliaspool_place_resources_q` breaks
    /// when the most bytes of aliased targets and buffers alive at one
    /// render step pass it.
    pub alias_pages: [(usize, u8, u32); 2],
    /// `g_mem_aliaspool_pages`, the pool's page numbers: a u64 a page, with
    /// room for 0x4000 before the next global.
    pub alias_page_table: usize,
    /// The four instructions that address that table, each `lea reg,
    /// [rip + disp32]` of seven bytes: its offset and its first three
    /// bytes (three in the placer, one in the page allocation). No other
    /// code names the table.
    pub alias_page_table_uses: [(usize, [u8; 3]); 4],
}

/// The title's 16-bit range allocator, whose two defects are issue #395's:
/// the slot ensure reads a slot's two sizes outside the allocator's lock and
/// only then runs helpers that each lock around themselves, so two workers
/// can both pass the size test on one slot and overwrite a live node (the
/// lists take a cycle: a walker spins, or a link becomes -1); and
/// `is_free_node` accepts -1 as an index, which the merge then scales by the
/// node's 20 bytes into a write far outside the array. Both fixes are ported
/// from Victory-xmem (`crates/victory-loader/src/range_allocator.rs`,
/// upstream PR #466, by vMohammad24, GPL-3.0-or-later; ported 2026-12-06):
/// same sites, same mechanism, with the detour's relay and copy of the
/// displaced instructions built by `palmline_loader::detour` (`apps/palmline`
/// `hooks.rs` `range_allocator`).
#[derive(Debug, Clone, Copy)]
pub struct RangeAllocator {
    /// `slot_ensure(this, size, slot) -> usize` (`+0xBC0380`, `.pdata`
    /// `0xBC0380..0xBC0442`, one caller at `+0x82CD41`): reads slot A's and
    /// slot B's sizes, then frees and allocates on whichever is short, and
    /// ends in a tail call that reads the slot again. Wrapped whole so the
    /// read, the four helper calls and the tail call are one step under the
    /// allocator's lock.
    pub slot_ensure: Function,
    /// Offset in the image of the allocator's recursive critical section:
    /// the lock object, its lock entry (`+0x4B40`, which counts its owner's
    /// re-entries) and its unlock entry (`+0x4D9DAB0`). The helpers the slot
    /// ensure calls take the same object, so the wrapper's lock nests.
    pub lock_object: usize,
    pub lock: usize,
    pub unlock: usize,
    /// `is_free_node`'s head check (`+0xAD52DB`), `je` -> `jbe`: the two
    /// list heads are the array's last two nodes (`capacity-2`,
    /// `capacity-1`), so "from the lower head up" is exactly the out-of-range
    /// half, -1 included, and every legal node index means what it did.
    pub is_free_node_head: Load,
    /// Offsets in the image of the allocator's globals: the node array's
    /// capacity (u32, `+0x908F01C`), the free-range watermark (u16,
    /// `+0x908F02E`) and the two reserved list heads (u16,
    /// `+0x908F030`/`+0x908F032`), which the init at `+0x5BA9270` sets to
    /// the capacity's last two nodes. Logged once at the first slot ensure,
    /// to see on the running image that they are what the patch assumes.
    pub capacity: usize,
    pub watermark: usize,
    pub head_a: usize,
    pub head_b: usize,
}

/// The title's record-set 16-bit capacity overflow guard: `reserve/grow`
/// (`+0x4DA2E30`) computes the new capacity in 32 bits but stores it with a
/// 16-bit move (`mov [r14+0x28], di` at `+0x4DA2EB0`), so once live records
/// pass `0xFFE0` bytes the capacity wraps modulo 65536 and later pushes
/// write ~64 KiB below the buffer. Type-`0x1a` records (48 bytes, pushed only
/// by `+0x4E4E010`) are exempt from compaction dedup (`+0x4E4E59E`), so long
/// sessions accumulate them until the wrap corrupts adjacent memory.
///
/// ZerefDragnee1l, larpcity/larp 7141785 (GPL-3.0), ported from GIMZZY larp
/// V4 (`recguard.rs`, GPL-3.0-or-later): an entry hook at the type-`0x1a`
/// pusher, placed only after every relied-on instruction sequence matched,
/// trims the oldest live records through the title's own kill (`+0x4E4E790`)
/// and compact (`+0x5296600`) whenever a push would cross `0xFF00` live bytes.
#[derive(Debug, Clone, Copy)]
pub struct RecordSetGuard {
    /// Type-`0x1a` pusher (`+0x4E4E010`) and its 9-byte position-independent
    /// prologue (`push r14; push rsi; push rdi; push rbx; sub rsp, 0x28`).
    pub pusher: Function,
    /// Record kill helper (`+0x4E4E790`, `fn(record_addr)`).
    pub kill: usize,
    /// Record-set compaction helper (`+0x5296600`, `fn(set_addr)`).
    pub compact: usize,
    /// Every instruction sequence relied on by the guard: `(rva, expected_bytes, label)`.
    /// All entries are verified against the mapped image before placing the hook.
    pub checks: &'static [(usize, &'static [u8], &'static str)],
}

/// The title's pick of its upscaler (`PALMLINE_UPSCALER`, `palmline_gpu::dlss`).
#[derive(Debug, Clone, Copy)]
pub struct UpscalerMode {
    /// `frame_upscaler_pick_mode() -> u32`: 7 (FidelityFX) when the device
    /// class is 6 (a Series S) and the caps have 0x40, else 6 (the title's
    /// own temporal upscaler). It fills the caps on first use.
    pub pick: Function,
    /// Offset in the image of `g_frame_upscaler_caps` (a byte is enough).
    pub caps: usize,
    /// `frame_upscaler_fsr_render_size(fsr, *width, *height, output width,
    /// output height)`, the FidelityFX object's render size: the output
    /// size times 0.6667 when the device class is 6, times 1.0 otherwise.
    pub render_size: Function,
    /// `frame_reset_cb_output_render_size()`, the frame reset's callback
    /// that sets the output and the render size from the current settings
    /// and the upscaler's answer: the first that makes anything again
    /// (after the one that commits the settings), called only by the
    /// reset.
    pub reset_sizes: Function,
    /// The title's own temporal upscaler's (TAA2, pick 6) render size, its
    /// object's slot 0x50: `(this, *width, *height, output width, output
    /// height)`, the output size times its scale clamped to 0.2..1, a
    /// scale its slot 0x48 sets to 0.6667 just before. The frame reset has
    /// just put the output size times the title's render scale
    /// (`advancedGraphics.scalingMode`) in `*width` and `*height`, and this
    /// writes over them: on this path the render scale has no effect.
    pub own_render_size: Function,
    /// The same object's size it resolves to, its slot 0x58, with the same
    /// arguments: the output size times the larger of 0.6667 and its
    /// scale on a Series X (1.0 in place of 0.6667 on a Series S), so that a
    /// Series X's picture is resolved at two thirds of the output and
    /// stretched to it. FidelityFX's slot 0x58 gives the output size.
    pub own_resolve_size: Function,
    /// Offset in the image of `g_frame_reset_request`, the byte the
    /// title's settings set to 1 to have the frame reset run.
    pub reset_request: usize,
}

/// The textures the card writes and the title's CPU reads by address
/// (`palmline_gpu` `copyback::buffers`): the title functions
/// `apps/palmline` `copyback.rs` replaces whole (each with its first
/// instructions, compared before the replacement's jump is written), the
/// query step's call it retargets, the title functions and globals the
/// replacements use, and the points where the diagnostics check judges the
/// water's reads.
#[derive(Debug, Clone, Copy)]
pub struct CopyBack {
    /// `tex_rtgt_cpu_view_init_q(view, rtgt, _)`: a region map's CPU view.
    pub view_init: Function,
    /// `tex_water_query_cpu_views_setup_q(query, slots, f, f, f) -> byte`
    /// (its one caller drops the result).
    pub views_setup: Function,
    /// `tex_water_uav_target_create_cpu_view_q(object, format, width,
    /// height, cpu)`: a water set target with its CPU pointer (+0x10).
    pub target_create: Function,
    /// `tex_water_targets_a_clear_cpu_q()`: set A's ten targets zeroed
    /// through their pointers.
    pub targets_a_clear: Function,
    /// `gctx_copy_from_texture_memory_q(context, item)`: a readback item's
    /// copy into its destination (+0x50).
    pub copy_from_texture: Function,
    /// `tex_readback_item_free_copy_dest_q(item)`: frees +0x50.
    pub free_copy_dest: Function,
    /// `tex_water_query_item_create(item, layout)`: one of the 32 water
    /// query items, with its target (+0x278 the target object, +0x288 its
    /// texture).
    pub query_item_create: Function,
    /// The call of `tex_cpu_address_of_q(memory, resource)` in
    /// `tex_water_query_readback_step_q` (state 3): a query target's address,
    /// read right after.
    pub query_read: CallSite,
    pub calls: CopyBackCalls,
    pub globals: CopyBackGlobals,
    /// The read points the check judges: `tex_water_region_map_sample_q(query,
    /// out, xy)`, whose query holds the views' count at +12 and their CPU
    /// addresses at +24 and +120, 32 bytes apart.
    pub region_sample: Function,
    /// The CPU water query's samplers, which the check judges:
    /// `tex_water_set_b_sample_cpu(kind, cells, count, out)` reads set B's
    /// slot `(slot + 1) % 3` ([`WaterSetB`]); `tex_water_query_sample_set_a_q(entry,
    /// xy, out, out)` reads set A through the CPU pointers in `entry` at
    /// `set_a_pointers` (the current and the previous slot of each of its
    /// three samplers).
    pub set_b_sample: Function,
    pub set_b: WaterSetB,
    pub set_a_sample: Function,
    pub set_a_pointers: &'static [usize],
}

/// The bounds scan of one of the title's pools (the function at
/// title+0x50E_7220, run on entity position updates): for every allocated
/// slot it loads `rcx = [entry + 0x188]` and calls a getter
/// (`lea rax, [rcx + 0x70]; ret`) for the slot's bounds, then reads them
/// (`vmovaps`, two 16-byte loads) and skips the slot when `min <= max`
/// fails on any axis. Unlike its sibling loop, it does not test the
/// pointer for null first, and a slot being streamed out or torn down can
/// hold null there: a read of 0x70.
#[derive(Debug, Clone, Copy)]
pub struct PoolBounds {
    /// The call of the getter, retargeted.
    pub call: CallSite,
    /// The code around it, compared before the call is changed: from the
    /// pointer's load to the skip's `jne`.
    pub context_rva: usize,
    pub context: &'static [u8],
    /// The getter, compared too.
    pub getter_rva: usize,
    pub getter: &'static [u8],
}

/// The title's three pools of the objects its worker threads take (of 192, 544 and 224 bytes),
/// made at start, each from the size the title's configuration lookup (`lookup`, `fn(buckets,
/// count: u32, hash: u32, fallback: u32) -> u32`) gives for the hash of the pool's name. A worker
/// finding one's free list empty (its head the empty mark 0x1FFFE) stops the title at its own
/// assertion: a session ended so 27 minutes in, seven workers at once.
#[derive(Debug, Clone, Copy)]
pub struct WorkerPools {
    /// The lookup's offset and first bytes, compared before any call is changed.
    pub lookup_rva: usize,
    pub lookup_start: &'static [u8],
    pub pools: [WorkerPool; 3],
}

/// One of [`WorkerPools`]' pools.
#[derive(Debug, Clone, Copy)]
pub struct WorkerPool {
    /// The call of the lookup that asks its size, retargeted.
    pub call: CallSite,
    /// The `mov r8d, <hash>` (`41 B8 <hash>`) before the call that names the pool's hash,
    /// compared too.
    pub names_rva: usize,
    pub hash: u32,
    /// The global that holds the pool once made: the pool keeps its room (objects) at +0xC and
    /// its objects in use at +0x10.
    pub global_rva: usize,
    /// The bytes of each of its objects.
    pub bytes: u32,
}

/// The world's teardown (a save loaded, or the mode changed): the function
/// at `rva` destroys one object of a list by its handle. It first asks the
/// object registry whether the handle is still live and breaks (`int3`)
/// when it is not; destroying one object of the list can take others of it
/// along, so a later handle of the same list can already be gone, and the
/// break ends the game. `bytes` is its head, from the prologue to the
/// `int3`: `push rsi; push rdi; push rbx; sub rsp, 30h; mov esi, ecx; call
/// <registered>; test al, al; jne +1; int3`.
#[derive(Debug, Clone, Copy)]
pub struct WorldUnload {
    pub rva: usize,
    pub bytes: &'static [u8],
    /// The registry's check its call names (`fn(handle: u32) -> bool`).
    pub registered_rva: usize,
}

/// One instruction run of a guarded site: where it is, its bytes, and
/// where a skipped one goes on (`skip_rva`, whose first bytes are
/// `skip_bytes`).
#[derive(Debug, Clone, Copy)]
pub struct SkipSite {
    pub rva: usize,
    pub bytes: &'static [u8],
    pub skip_rva: usize,
    pub skip_bytes: &'static [u8],
}

/// A composite entity's two loops over its children (an array at `+0x170`,
/// their count at `+0x16c`): the first passes its state on to each child
/// with a virtual call (`mov rax, [r15]; call [rax+28h]`, `pass_on`), the
/// second asks each child what it is (`mov edx, <type>` before `call
/// [rax+90h]`, `ask`). A child whose first eight bytes are zero (gone, its
/// memory given back or cleared, which the console, where freed memory
/// keeps its contents, never shows) reads a null vtable there: `0xc0000005
/// (read 0x28)`. `pass_on.skip_rva` is the first loop's test, past the
/// copy of the state into the child; `ask.skip_rva` the second loop's next
/// child.
#[derive(Debug, Clone, Copy)]
pub struct ChildGuard {
    pub pass_on: SkipSite,
    pub ask: SkipSite,
}

/// A character's ground check: it takes the contacts under the feet, a
/// list at `[rsi]` and their count at `[rsi+1Eh]`, and reads the list when
/// the count is not 0. Moved at that moment (a teleport), the list can be
/// gone while the count is not: a read near 0. `bytes` from the count's
/// load on: `movzx ebx, word [rsi+1Eh]; test bx, bx; je <none>; cmp byte
/// [rsp+D8h], 0`; `none_rva` the check's own way out for no contacts,
/// whose first bytes are `none_bytes` (`test bx, bx; setne al`).
#[derive(Debug, Clone, Copy)]
pub struct GroundCheck {
    pub rva: usize,
    pub bytes: &'static [u8],
    pub none_rva: usize,
    pub none_bytes: &'static [u8],
}

/// A direct call in title code: where it is and its five bytes.
pub use crate::mips::CallSite;

/// The rain collision volume's height range, read by the height map's
/// build after the next tick may have rewritten it
/// (`palmline_hle::rainrange`): where the layer copies it and the two reads
/// it points at the copy.
#[derive(Debug, Clone, Copy)]
pub struct RainHeightRange {
    /// `pass_rain_collision_render_prepare_q(phase) -> byte`, the phase's
    /// vt+0x88, run for every phase at the update/render sync: copies the
    /// phase's view (+32) to the copy its depth draws use (+1984).
    pub prepare: Function,
    /// The two calls of `pass_rain_collision_phase_get()` in
    /// `pass_weathering_heightmap_build`, each followed by one load from
    /// what it returns: the top (`[rax+range_at]`), then the bottom
    /// (`[rax+range_at+4]`). The function's other reads are of the render
    /// index's viewport.
    pub reads: [CallSite; 2],
    /// In the phase object: the top, then the bottom (two floats, world
    /// heights), written only by the phase's update
    /// (`pass_rain_collision_update_view`).
    pub range_at: usize,
}

/// Title functions the copy-back replacements call, by offset in the image.
#[derive(Debug, Clone, Copy)]
pub struct CopyBackCalls {
    /// `d3dx_format_bits_per_element_q(format) -> bits`.
    pub bits_per_element: usize,
    /// `sub_1400063F0() -> thread id` (`GetCurrentThreadId`, zero-extended),
    /// which the title keeps in its TLS block.
    pub thread_id: usize,
    /// `tex_water_uav_target_create_q(object, format, width, height, lifetime,
    /// cpu, _)`.
    pub uav_target_create: usize,
    /// `tex_water_uav_target_create_square_q(object, format, size, lifetime,
    /// bind)`.
    pub uav_target_create_square: usize,
    /// `sub_141FB66C0(buffer, layout)`: one of a query item's two plain
    /// CPU buffers.
    pub query_item_buffer: usize,
    /// The three CPU sampler view fills the query setup calls first:
    /// `tex_cpu_view_fill_watersystemheightmap_q`,
    /// `tex_cpu_view_fill_heightmap_bc7_q`, `tex_cpu_view_fill_rgba8_256x128_q`.
    pub fill_watersystemheightmap: usize,
    pub fill_heightmap_bc7: usize,
    pub fill_rgba8_256x128: usize,
    /// `tex_get_gpu_address(texture) -> address`.
    pub gpu_address: usize,
    /// `gctx_cmdlist_begin(context + list_begin_at)`.
    pub cmdlist_begin: usize,
    /// `j_j_xmem_free_any_allocator_0(memory)`.
    pub free: usize,
}

/// Title globals and offsets the copy-back replacements read.
#[derive(Debug, Clone, Copy)]
pub struct CopyBackGlobals {
    /// `g_tex_region_map_layout_q`: the region views' layout object.
    pub region_map_layout: usize,
    /// The three sampler views the query setup needs filled (their first
    /// qword: the view's address field is tested): `xmmword_147ED03D0`,
    /// `qword_147EC8950`, `xmmword_147ED0410`.
    pub views: [usize; 3],
    /// `qword_147EC8678`: what the setup puts at query+0xD0; and the float
    /// at `qword_14A91D740` it puts at query+0xD8.
    pub query_sampler: usize,
    pub query_scale: usize,
    /// In the graphics context: its command list (`+0x127C8`) and what
    /// `gctx_cmdlist_begin` takes (`+0x12780`).
    pub context_list: usize,
    pub context_begin: usize,
    /// In the calling thread's TLS block 0: the thread id cached (`+0x1438`)
    /// and its flag (`+0x1440`).
    pub tls_thread_id: usize,
    pub tls_thread_id_set: usize,
}

/// Water set B as `tex_water_set_b_sample_cpu` reads it: a ring of three
/// slots of records `{+0x10 CPU pointer, +0x28 CPU pointer, +0x30 written
/// flag}`; the GPU writes slot `[slot]`, the CPU reads `(slot + 1) % 3`.
#[derive(Debug, Clone, Copy)]
pub struct WaterSetB {
    /// Offset in the image of `g_tex_water_set_b_slot`.
    pub slot: usize,
    /// Per kind (0, 1, 2; a kind past 1 reads as 2): offset in the image of
    /// slot 0's first record, the stride of the slots, and the records a
    /// slot has, `record` apart.
    pub kinds: [(usize, usize, usize); 3],
    pub record: usize,
    /// Offsets in a record of its targets' CPU pointers and of its written
    /// flag (1 once the slot's write is recorded).
    pub pointers: [usize; 2],
    pub written: usize,
}

/// The video player's statement that a decoded frame is complete, which
/// the texture events (`palmline_gpu` `texevents`) hear for the movie's
/// planes: the decoder writes them through pointers it keeps, with no
/// lock.
#[derive(Debug, Clone, Copy)]
pub struct VideoPlanes {
    /// `tex_bink_writeback_frame_planes(player)`: called at the end of
    /// `tex_bink_decode_frame` after the decode was waited for; it covers
    /// every present plane of the set just decoded (CLWB), and does nothing
    /// unless the player has plane textures of its own and plays. One
    /// argument in rcx.
    pub writeback: Function,
    /// Offsets in the player: a byte that is 0 when the player has plane
    /// textures of its own (1: none, nothing is decoded), the state byte and
    /// its value while playing (the only state in which frames are decoded),
    /// the set just decoded (a dword, Bink's `FrameNum`), and the sets'
    /// planes: plane `p` of set `i` at `sets_at + set_stride * i +
    /// plane_stride * p`, its pointer (window A) at +0 and, present when not
    /// 0, its `Allocate` dword at +8.
    pub no_textures_at: usize,
    pub state_at: usize,
    pub playing: u8,
    pub set_at: usize,
    pub sets_at: usize,
    pub set_stride: usize,
    pub plane_stride: usize,
    /// Sets and planes a set the player has at most.
    pub sets: u32,
    pub planes: u32,
}

/// Mip streaming's decisions, for the diagnostics counts that follow each
/// mip slot (`palmline_gpu` `texevents` `mips`). Read in the title's code;
/// a mip slot is named by the u16 at texinfo+6, the index into the slot array.
#[derive(Debug, Clone, Copy)]
pub struct MipCounts {
    /// `tex_mip_job_add_entry_q(job, texinfo, target, prio) -> u32`: adds
    /// one entry to the job, cur = the slot's +13 byte, wanted = r8b
    /// `target` (a level count; more is a load). Returns 0 added, 1 the
    /// job's page budget (job+36) passed, 2 its ring full. Four register
    /// arguments, none on the stack; one caller,
    /// `tex_mip_job_fill_from_requests_q` @0x144F9A598, which sets
    /// `starved` on a 1.
    pub add_entry: Function,
    /// `tex_mip_request_eligible_q(class, slot, job, target, force) -> u8`:
    /// ecx the class key (low 12 bits the class), dx the slot, r8 the job,
    /// r9b the target, the fifth (force) on the stack. Unless force, 0
    /// when `(slot+12 == 0 || n >= target) && job+0x90 >= limits[0]`, or
    /// `job+0x70 >= limits[1]`, or `job+0x74 > limits[2]`, in that order
    /// (n = class word +4 bits 24-26); then 0 when the slot's +10 word is
    /// nonzero and the class has n >= 2 (or n == 1 with more than one
    /// level entry): one job per texture. One caller, the same @0x144F9A4C8.
    pub eligible: Function,
    /// `tex_stream_budget_lower_caps(&saved, shortfall, lo, hi) -> u32`:
    /// lowers the lowest-priority owners' caps one band until the
    /// shortfall (rdx, bytes) is covered, adding what it saves to the i64
    /// at rcx; does nothing for a shortfall of 0. Four register arguments.
    pub lower_caps: Function,
    /// `tex_stream_records_expire_q(map)`: ages every record and releases
    /// the handle of each whose age reached its timeout, through
    /// `release`. One argument.
    pub expire: Function,
    /// `tex_stream_handle_release(&handle)`: a live handle (low 29 bits
    /// nonzero) leaves its owner's band; the handle := 0x80000000. One
    /// argument; called from many sites.
    pub release: Function,
    /// `tex_stream_record_init_q(record, handle, band, ...)`: a stream
    /// record made (seven arguments, three on the stack, the sixth a float).
    pub record_init: Function,
    /// `tex_stream_owner_set_band(owner, band)`: the owner's band (byte
    /// +13 bits 4-6) moves to dl (0..3, 3 the finest; 4 none); returns at
    /// once when it is already that band. Two arguments.
    pub set_band: Function,
    /// Offsets in the image: `g_tex_mip_slots` (a pointer to the 16-byte
    /// slots: +0 texture, +10 load / +11 drop counters, +12 requested,
    /// +13 last queued, +14 resident), `g_tex_mip_class_table` (56-byte
    /// classes), the three job limits (u32 each, 4 apart), and
    /// `g_mem_stream_starved` (byte, set when a job's page budget refused
    /// an entry; cleared once a frame by `xmem_stream_pressure_frame_update_q`).
    /// The texture's `rage_tex_desc` is at +0x38 (u16 width, height, u8
    /// format at +7, mip levels at +0xA). Then `g_mem_stream_pressure`
    /// (byte, 1 while frames are starved), `g_mem_stream_pressure_reserve`,
    /// `g_mem_stream_pool_used`, `g_mem_stream_pool_budget` (u64 bytes
    /// each), `g_frame_step_ms_q` (u32). Then what scales the stream
    /// distance and the bands (`tex_stream_frame_tick_q`): `view`, the
    /// streaming tick's viewport (f32 field of view, f32 aspect, u32
    /// width); `scales`, four f32 (the projected scale at 3840x2160, the
    /// current viewport's, s = exp2(-mip bias) and s squared); and
    /// `mip_bias`, the samplers' global mip bias the upscaler sets (f32).
    /// `motion`, the streaming motion state: +0x10 the speed (f32), +0x1D
    /// the byte that lets `tex_stream_band_motion_demote_q` lower a rising
    /// band, +0x30 `g_tex_stream_speed_threshold_q` (f32).
    pub slots: usize,
    pub classes: usize,
    pub limits: usize,
    pub starved: usize,
    pub pressure: usize,
    pub reserve: usize,
    pub used: usize,
    pub budget: usize,
    pub step: usize,
    pub view: usize,
    pub scales: usize,
    pub mip_bias: usize,
    pub motion: usize,
}

/// The title's settings manager, through which the layer's settings
/// (`crate::settings`) reach it: at every apply of a settings block, and
/// for a change made while the game runs, by the route the title's own
/// changes take.
#[derive(Debug, Clone, Copy)]
pub struct SettingsManager {
    /// `frame_settings_mgr_apply(manager, settings, flag)`: copies a settings
    /// block (0x6F8 bytes) over the manager's current one and applies it. The
    /// only writer of the current block: the boot preset, the pending and the
    /// restart-pending blocks all go through it, the boot one before the
    /// device's frame interval and the game timer's least step are made from
    /// the frame-rate cap.
    pub apply: Function,
    /// `frame_settings_mgr_update(manager)`, the manager's vt+0x18: commits
    /// the pending block when its flag is set (`frame_settings_mgr_commit_pending`,
    /// then `apply`) and clears the flag. One argument; `al` returned.
    pub update: Function,
    /// `frame_settings_mgr_needs_update(manager) -> bool`, the manager's
    /// vt+0x20: the condition of the update's node in a job graph the title
    /// begins every frame. True while the settings file is being read or
    /// written or a pending block waits; in the world neither holds and
    /// the update is not entered.
    pub needs_update: Function,
    /// Offsets in the manager: the current block, the pending block's flag
    /// (a byte, 1 while a pending block waits for the update) and the
    /// restart-pending flag (a byte; while it is 1 the update commits
    /// nothing).
    pub current_at: usize,
    pub pending_flag_at: usize,
    pub restart_flag_at: usize,
    /// The manager's vtable slot of `frame_settings_mgr_set(manager, settings)
    /// -> bool`: nothing when the block equals the current one; else a copy
    /// of it becomes the restart-pending block when a field of the title's
    /// restart list differs (`frame_settings_needs_restart_cmp`), the pending
    /// block otherwise. The title's menu pages change a setting so: a copy
    /// of the current block, the field changed, this call.
    pub set_slot: usize,
}

/// The title's own globals for the world LOD scale and the distance made of
/// it (`palmline_hle::settings` `lod_scale_once`): the scale is a f32 at
/// +0xa15e200, reset to 1.0 by the LOD start-up (+0x1df5040, `vmovups
/// [0xa15e200], xmm0` at +0x1df504d) and to 0.0 by a subsystem init
/// (+0x5c7c855), while the layer's `lod_scale` option wanted another value
/// for the whole session. The hold puts that value back where the title's
/// per-frame consumer divides by it. The metres global at +0x6b520b0 is
/// written only by the title's settings apply and never clobbered, so the
/// hold never writes it.
///
/// The places and globals are ToLIManl/VIctory-Hydra's (ecbd78be7, "Stage 14"); the code here is ours.
#[derive(Debug, Clone, Copy)]
pub struct LodScale {
    /// Offset in the image of the world LOD scale (a f32).
    pub scale: usize,
    /// Offset in the image of the distance made of it (a f32).
    pub metres: usize,
}

/// The streaming pager's entry points, which the layer's allocator
/// (`palmline_gpu::pager`) replaces whole: every call the rest of the title
/// makes into the pager for memory, and the readback's destination, which
/// decides between a copy and a read in place by the pager's windows. Each
/// `entry` is the function's first whole instructions, compared before the
/// replacement's jump is written over them.
#[derive(Debug, Clone, Copy)]
pub struct StreamPager {
    /// `xmem_pager_init(window_size, pool_size) -> bool`: reserves (or takes
    /// the prereserved) windows, the pool's physical pages, its view and the
    /// pager's copy queue; 0 if window A is already set. Its one caller is
    /// `xmem_pager_init_from_budget`, at the graphics init, after the device.
    pub init: Function,
    /// `xmem_pager_alloc_resource_map(cmds, map) -> bool` and
    /// `xmem_pager_free_resource_map(cmds, map)`, under `g_xmem_pager_lock`;
    /// reached through the stream devices' vfns.
    pub alloc_map: Function,
    pub free_map: Function,
    /// `xmem_pager_span_encode(address, size) -> u64`: a read's destination
    /// as a span of pool pages, 0 for none (the read then names the address).
    pub span_encode: Function,
    /// `xmem_readback_item_alloc_dest_q(item) -> i64`, and the title
    /// functions it calls: the format substitution, the blocks of a
    /// dimension, the bits per element, the getter's make and set, whether
    /// a copy is wanted, `xmem_new16`, the size of a plain texture.
    pub readback_dest: Function,
    pub readback_calls: ReadbackCalls,
    /// Offsets in the image of `g_xmem_pager_lock` and the functions that
    /// take and give it.
    pub lock: usize,
    pub lock_fn: usize,
    pub unlock_fn: usize,
    /// `g_mem_stream_pool_used`, `g_mem_stream_pool_budget`,
    /// `g_mem_stream_starved`, the used count's peak.
    pub used: usize,
    pub budget: usize,
    pub starved: usize,
    pub peak: usize,
    /// `g_mem_stream_category_budgets`: ten budgets of eight bytes each,
    /// set with the pool's by `xmem_set_stream_budgets`.
    pub categories: usize,
    /// `g_sys_pause_q`: the title's pause reasons, a byte. Under its own
    /// lock `sys_pause_update_q` counts the pause requests held by kind and
    /// holds bit 0 while one of kind 1 is held, bit 1 while one of kind 2
    /// is; the one site that makes a request of kind 2 is the wait for the
    /// streaming around a point, while some of what it counts there is not
    /// in (`palmline_gpu::pager` `STREAMING_PAUSE`). `xmem_stream_pressure_frame_update_q`
    /// breaks into the debugger over a starved pool while the byte is over 1.
    pub pause: usize,
    /// `g_mem_pager_window_A_prereserved` and
    /// `g_mem_pager_window_size_prereserved`: the windows the boot reserved
    /// (`xmem_init_memtype_heaps`), whose size overrides the init's argument.
    pub prereserved: usize,
    pub prereserved_size: usize,
    /// The windows' bases and size.
    pub window_a: usize,
    pub window_size: usize,
    pub window_b: usize,
}

/// Title functions `xmem_readback_item_alloc_dest_q` calls, by offset.
#[derive(Debug, Clone, Copy)]
pub struct ReadbackCalls {
    /// `fn(format) -> format`, for formats 20, 40, 55 and 118.
    pub substitute: usize,
    /// `fn(dimension, format, 0) -> blocks`.
    pub blocks: usize,
    /// `d3dx_format_bits_per_element_q(format)`.
    pub bits: usize,
    /// `fn(&block) -> getter` and `fn(item, getter)`.
    pub getter: usize,
    pub set_getter: usize,
    /// `tex_readback_copy_wanted_q(attributes, flags)`.
    pub copy_wanted: usize,
    /// `xmem_new16(size)`.
    pub new16: usize,
    /// `fn(&item.desc) -> bytes`.
    pub plain_size: usize,
}

/// The title's shared tables of views, one per global shader block and
/// frame half (`g_desc_global_tables`): the first bind of a block in a
/// frame runs the block's setter and rewrites every entry of its table,
/// then sets the block's byte in `g_desc_global_table_written`; a bind
/// that finds the byte set binds the table's address alone. Nothing orders
/// the threads that record: each that binds a block before the first has
/// set its byte rewrites the same table, while one that has finished may be
/// recording draws that name it. The console reads the entries when the
/// card runs the draws; we read them when a draw is recorded.
#[derive(Debug, Clone, Copy)]
pub struct GlobalTables {
    /// `desc_global_table_bind_gfx_q(context, block)` and
    /// `desc_global_table_bind_compute_q(context, block)`, two integer
    /// arguments each.
    pub binds: [Function; 2],
    /// Offset in the image of `g_desc_global_table_written`, a byte per
    /// block (bit 0: written this frame), and the number of blocks.
    pub written: usize,
    pub blocks: usize,
}

/// What describes the title's descriptor tables to the layer
/// (`palmline_gpu` `tablefill`).
/// A transient table is filled whole by one of two functions and
/// bound right after, in the same call on the same thread; the persistent
/// tables of the global blocks are objects made once at the title's init.
#[derive(Debug, Clone, Copy)]
pub struct DescriptorTables {
    /// `descriptor_table_fill(binding block, layout, table)` (graphics, and
    /// dispatches on a graphics context) and
    /// `cctx_descriptor_table_fill_impl` (async compute), the same
    /// arguments; neither returns a value. Each is reached only through the
    /// jump of its thunk, and writes every entry the layout names into the
    /// table, which nothing writes after.
    pub fills: [Function; 2],
    /// Offset in the image of `g_desc_global_tables`, `count` pointers to
    /// the table objects (null until the title's init makes them, and for
    /// a block whose hash has no layout); of the byte
    /// `desc_global_tables_create_q` sets when it has made them all; in an
    /// object, the layout pointer (its low two bits the root table index)
    /// and the table's address.
    pub objects: usize,
    pub count: usize,
    pub made: usize,
    pub layout_at: usize,
    pub table_at: usize,
}

/// The render phases of a frame: the stretches the title's render thread
/// and its recording workers record one after another, each a numbered
/// kind of work.
#[derive(Debug, Clone, Copy)]
pub struct RenderPhases {
    /// `frame_render_phase_invoke(phase)`: calls a phase's function with
    /// its arguments, on the thread that records the phase into its
    /// contexts; the runner of serial phases and the workers' task
    /// function both go through it, and nothing else does.
    pub invoke: Function,
    /// The offset of the phase's number (32 bits) in the record it is
    /// called with.
    pub id: usize,
    /// Our names for the numbers we know.
    pub names: &'static [(u32, &'static str)],
}

/// The title's statements that a range of its graphics heap (regions R2 to
/// R4) is written, for the heap as a card buffer (`palmline_gpu` `heapfeed`).
/// Each function is reached only by direct
/// calls, a function pointer or a jump to its entry, and none has an
/// inlined copy, so a detour at the entry sees every call.
#[derive(Debug, Clone, Copy)]
pub struct HeapEvents {
    /// `xmem_cache_writeback_range(address, len) -> u64`: the only cache
    /// write-back form for R4; [address, address + len) is final at the
    /// call (a len of 0 still writes one line back: empty). The frame
    /// heaps' write-back job calls it with [base, base + bottom cursor) of
    /// heaps 1 to 3 and the whole gpupool region.
    pub writeback: Function,
    /// `frameheap_flip()`: moves each frame heap to its next buffer (new
    /// base, cursors reset). Runs on the update thread at the sync with the
    /// render thread idle; at its entry base and cursors of the ending
    /// frame still stand.
    pub flip: Function,
    /// `frame_gpuqueue_enqueue_lists(batch, ...) -> u64`: the graphics
    /// queue's enqueue. At its entry the pages on the freed chains of the
    /// batch's entries are final. Also the nested enqueue of `kick` and
    /// `end_phase_submit`, on their thread, after the list close and the
    /// trim of the cursor and before anything is posted.
    pub enqueue_lists: Function,
    /// `frame_gpuqueue_enqueue_batch(queue, batch, ...) -> u64`: the compute
    /// queues' enqueue (from the async scheduler); the same chains.
    pub enqueue_batch: Function,
    /// `frame_gpuqueue_discard_batch_items_q(queue, batch) -> u64`: a batch
    /// that is never executed (an async context that recorded nothing): the
    /// pages on its entries' freed chains go back to the free list through
    /// `transient_pages_release_marked_q`, the one release besides the
    /// enqueues'. The same chains as the enqueues; nothing is read there.
    pub discard_batch: Function,
    /// `gctx_kick_q(cmdbuf, &token, ctx) -> u64`: a graphics context's
    /// mid-frame enqueue that keeps its page; closes the list, trims the
    /// cursor, then calls `enqueue_lists` on the same thread.
    pub kick: Function,
    /// `cctx_kick_async_q(cmdbuf, &token, cctx) -> u64`: an async compute
    /// context's enqueue that keeps its page; hands the batch to the async
    /// scheduler, which may enqueue it later on another thread.
    pub kick_async: Function,
    /// `gctx_end_phase_submit(ctx)`: when the context's flag byte at
    /// `submit_flag_at` is 1, closes its lists keeping the page and calls
    /// `enqueue_lists` on the same thread.
    pub end_phase_submit: Function,
    /// The four writers of material constants in the matcb pool (R3), each
    /// `fn(material, ...)`, whose bytes are final at their return:
    /// `gbuf_material_cb_instances_create_q(material)` (every block and the
    /// texture-index table), `gbuf_material_set_cb_param_q(material, u8
    /// param, source, size)` (one block, copy-on-write when stamped),
    /// `gbuf_material_set_texture_index_q(material, slot) -> u64` and
    /// `gbuf_material_rebuild_texture_indices_q(material)` (the table).
    pub material_create: Function,
    pub material_set_param: Function,
    /// `gbuf_material_copy_param_q(material, u8 param, source material, u8
    /// source param)`: a fifth writer. It copies one parameter from another
    /// material; for a constant parameter it writes the parameter's whole
    /// block in place into the pool, whatever the instance's stamp (its
    /// callers write a material they have just made or cloned). The block
    /// is final at its return. (For a texture parameter it goes on into
    /// `gbuf_material_set_texture_index_q`.)
    pub material_copy_param: Function,
    pub material_set_texture: Function,
    pub material_rebuild_textures: Function,
    /// `gbuf_material_bind_instances_q(material, ctx, descriptor)`: binds
    /// the table and the blocks the descriptor names and stamps each named
    /// handle with the frame counter, bound or not; a handle not stamped
    /// since it was written is bound for the first time. Once per draw.
    pub material_bind: Function,
    /// `sub_144EE0570(geometry, record, ..)` (six arguments): writes one
    /// 116-byte ray-tracing hit record at `record`; `*geometry` is the
    /// material, and the record's dword at `hit_table_at` is not 0 when it
    /// names the material's texture-index table (H[n], which it stamps).
    /// Detoured in diagnostics builds only (`palmline_gpu` `tableslots`).
    pub hit_record: Function,
    pub hit_table_at: usize,
    /// `gpupool_record48_rebuild_q(set) -> u64`: writes one 48-byte record
    /// of the record pool (R3) when the set's word at `rebuild_at` is
    /// negative at entry; returns the record's index in its low bits.
    pub record_rebuild: Function,
    /// `drawpacket_build(item, model, u8, u32, u8 on the stack) -> u64`:
    /// writes the 92-byte draw record at item `record_at` (heap 1, top
    /// down) after its own write-backs, on every path; nothing writes it
    /// back.
    pub drawpacket_build: Function,
    /// `frameheap_view_finish_fill_items(vis) -> u64`: the first call of a
    /// view's finish job, on a job worker. For the view's entities that are
    /// not culled on the card it stores their instances into the per-LOD
    /// lists of their drawpacket items, which lie in frame heap 5 (R3,
    /// write-combined: no write-back announces them); the view's phases are
    /// recorded only after the job that follows releases the view's
    /// waiters, so at the function's return those lists are final. It ends
    /// in a jump to another function, whose return is its own.
    pub view_finish: Function,
    pub view_items: ViewItems,
    pub frame_heaps: FrameHeapGlobals,
    pub transient: TransientPages,
    pub materials: MaterialInstances,
    pub record_pool: RecordPool,
    /// Offset in the drawpacket item of the 92-byte record's address, and
    /// the record's size.
    pub draw_record_at: usize,
    pub draw_record: usize,
}

/// The instance lists a view's finish job fills on the CPU
/// (`HeapEvents::view_finish`), as the title's structures hold them.
#[derive(Debug, Clone, Copy)]
pub struct ViewItems {
    /// Offset in `vis` of the view's id (an i32).
    pub view_at: usize,
    /// `g_frameheap_view_cpu_instance_lists` (offset in the image): per
    /// view, `list_stride` bytes apart, a u32 count at `count_at` and the
    /// address of the entries at `entries_at`.
    pub lists: usize,
    pub list_stride: usize,
    pub count_at: usize,
    pub entries_at: usize,
    /// An entry's size, and where it holds its entity.
    pub entry: usize,
    pub entry_entity_at: usize,
    /// An entity is passed over when the byte at `skip_at` has `skip_bit`.
    pub skip_at: usize,
    pub skip_bit: u8,
    /// An entity's drawpacket items: a u32 count at `item_count_at`, their
    /// addresses from `items_at`, at most `items_most` stored; an address
    /// of 0 is no item.
    pub item_count_at: usize,
    pub items_at: usize,
    pub items_most: usize,
    /// The u32 of an item that names its view (the bits from `view_shift`
    /// up) and its sub-item (`sub_mask` at `sub_shift`): the finish job
    /// takes the view's item with sub-item 0
    /// (`pass_entity_view_item_find(entity, view, 0)`).
    pub item_key_at: usize,
    pub view_shift: u32,
    pub sub_shift: u32,
    pub sub_mask: u32,
    /// An item's per-LOD lists: `lods` addresses from `lod_lists_at` (0: no
    /// list), each of as many `list_entry`-byte entries as the u32 at
    /// `record_count_at` of the item's draw record
    /// (`HeapEvents::draw_record_at`) says.
    pub lod_lists_at: usize,
    pub lods: usize,
    pub list_entry: usize,
    pub record_count_at: usize,
    /// The frame's instance map, which the finish job asks for the slot of
    /// each listed object whose entity has an item, and asks without an end:
    /// its probe goes on to the next group until it finds the key, so an
    /// object the map does not hold keeps the job (and with it the frame)
    /// turning for ever. Offset in the image of the map's u32 count of
    /// groups (a power of two); its u32 count of entries follows, its
    /// groups' address at `map + 8`. A group is `map_group` bytes: 16
    /// control bytes (the hash's low 7 bits, 0x80 empty), then 16 slots of
    /// 8 bytes whose u32 key comes first.
    pub map: usize,
    pub map_group: usize,
    /// Where an entry holds the object whose key the job asks for (the
    /// entity is at `entry_entity_at`).
    pub entry_object_at: usize,
    /// The object's key: its pool's index is the byte at `pool_at`; the
    /// pools' descriptors are eight bytes apart from `pools` (offset in the
    /// image), each with the pool's base at 0, its u32 stride at
    /// `pool_stride_at` and the address of its u32 generations at
    /// `pool_generations_at`. The key is the object's index in the pool (17
    /// bits), the pool's index (5 bits) above it and the index's
    /// generation shifted left by five in the top ten bits; an entry
    /// without an object has key 0x1FFFF.
    pub pool_at: usize,
    pub pools: usize,
    pub pool_stride_at: usize,
    pub pool_generations_at: usize,
}

/// The frame heaps as the title's globals hold them (offsets in the image),
/// valid once `frameheap_init_layout` has run.
#[derive(Debug, Clone, Copy)]
pub struct FrameHeapGlobals {
    /// `g_frameheap_base`: per heap (index 0 to 5) the current buffer's
    /// base, eight bytes; written only by plain stores (the flip, the
    /// layout).
    pub base: usize,
    /// `g_frameheap_state`: per heap eight bytes, the low dword the bottom
    /// cursor and the high dword the top cursor, both byte offsets from
    /// the base; written only by `lock cmpxchg` and the flip.
    pub state: usize,
    /// `g_frameheap_buffers`: per heap `buffer_slots` buffers of eight
    /// bytes, `buffer_stride` apart; a slot past the heap's count is 0.
    pub buffers: usize,
    pub buffer_stride: usize,
    pub buffer_slots: usize,
    /// Per heap its size in bytes and its count of buffers (u32 each).
    pub sizes: usize,
    pub counts: usize,
    /// The heaps the CPU writes bottom up and the write-back job writes
    /// back (1 to 3, in R4), and the one only the card writes (4, in R3).
    /// Heap 5 (R3) the CPU writes: the instance lists of [`ViewItems`].
    pub written_back: [usize; 3],
    pub cards: [usize; 1],
    /// The gpupool region (in R4): its address and its size in bytes (u64
    /// each), which the write-back job writes back whole.
    pub gpupool: usize,
    pub gpupool_size: usize,
}

/// The transient pool (R2) and what the enqueues read of its pages.
#[derive(Debug, Clone, Copy)]
pub struct TransientPages {
    /// Offsets in the image, written once by `transient_pool_init`:
    /// `g_transient_pool_base` (u64, page 0's address), `g_transient_pool_size`
    /// (u64 bytes), `g_transient_page_count` and `g_transient_page_size`
    /// (u32 each). Page i is [base + i * size, + size).
    pub pool_base: usize,
    pub pool_size: usize,
    pub page_count: usize,
    pub page_size: usize,
    /// In a submit batch: its first entry (a pointer). In an entry: the
    /// next entry and the head of its freed page chain (pointers; both
    /// chains end at 0). In a page record: the next record and the page's
    /// memory.
    pub batch_entries_at: usize,
    pub entry_next_at: usize,
    pub entry_freed_at: usize,
    pub page_next_at: usize,
    pub page_memory_at: usize,
    /// In an entry: the head of the chain of pages first taken while it was
    /// its context's newest entry; in a page record: the next on that chain
    /// (`transient_page_take` links them; the chain ends at 0).
    pub entry_taken_at: usize,
    pub page_next_taken_at: usize,
    /// In a context's page state (`cmdbuf`): the current page record (0
    /// none), the top-down cursor (a pointer) and the bytes left (u32).
    pub page_at: usize,
    pub cursor_at: usize,
    pub left_at: usize,
    /// The granule of the trim before a keep-enqueue: the cursor is lowered
    /// by `min(cursor % trim, bytes left)`.
    pub trim: usize,
    /// In a graphics context: its page state, and the byte
    /// `gctx_end_phase_submit` acts on when it is `submit_flag`.
    pub context_cmdbuf_at: usize,
    pub submit_flag_at: usize,
    pub submit_flag: u8,
}

/// A material's constant instances in the matcb pool. P = *material,
/// S = *P; the handles H at `handles_at` in the material (16 bytes each,
/// `{ptr, stamp}`; 0 none): block i at H[i], the texture-index table at
/// H[n] when the table has slots.
#[derive(Debug, Clone, Copy)]
pub struct MaterialInstances {
    pub handles_at: usize,
    pub handle: usize,
    pub stamp_at: usize,
    /// In S: n, the count of constant blocks (a byte); the pointer to their
    /// sizes (u16 each); the pointer to the parameter table, whose entry
    /// for parameter p (from 1) is at `param_stride * (p - 1)` and holds
    /// its block's index (u16) at `param_block_at`.
    pub block_count_at: usize,
    pub block_sizes_at: usize,
    pub params_at: usize,
    pub param_stride: usize,
    pub param_block_at: usize,
    /// In a parameter's record: its kind (a byte) at `param_kind_at`;
    /// `param_constant` is a constant parameter, whose bytes lie in a block.
    pub param_kind_at: usize,
    pub param_constant: u8,
    /// In P: t, the texture-index table's slots (a byte; 4 bytes each).
    pub table_slots_at: usize,
    pub table_slot: usize,
    /// The title's global `g_desc_view_index_base`: the record of view slot
    /// 0, from which a table's slot numbers count in records.
    pub view_index_base: usize,
    /// In the bind descriptor (bytes): the table's root constant
    /// (`no_root_constant`: none) and its view flag (non-zero: bound as a
    /// view); either names the table. Then the count c of texture indices,
    /// the c indices, the count m of blocks and the m block indices.
    pub bind_root_at: usize,
    pub bind_view_at: usize,
    pub bind_textures_at: usize,
    pub no_root_constant: u8,
}

/// The record pool (R3) as `gpupool_record48_rebuild_q` writes it.
#[derive(Debug, Clone, Copy)]
pub struct RecordPool {
    /// In the set: the word that is negative when a record is to be
    /// written (i64).
    pub rebuild_at: usize,
    /// The bits of the return value that are the record's index.
    pub index_mask: u64,
    /// Offset in the image of the pool's descriptor Q (a pointer); in Q the
    /// records' base (a pointer) and their stride (u32); a record's size.
    pub pool: usize,
    pub records_at: usize,
    pub stride_at: usize,
    pub record: usize,
    /// In Q the word whose low bits are the head of the pool's free list
    /// (u64), those bits, and the head's value when no record is free: the
    /// test the pool's allocator makes before it hands a record out.
    pub free_at: usize,
    pub free_mask: u64,
    pub free_end: u64,
}

/// TEMPORARY (phone audio): the title's speech functions, detoured in a
/// diagnostics build to log each line played and each change of a speech
/// sound's prepare result (`apps/palmline` `hooks.rs` `speech`).
#[derive(Debug, Clone, Copy)]
pub struct Speech {
    /// `aud_speech_line_play_q(line, params) -> byte`: `line+48` points at
    /// the line's description (+0 and +8 its two names, +16 its volume
    /// type), `params+96` the route object's hash, `params+404` the player
    /// index the route set; after it, `line+24` holds the speech sound
    /// (state +532, 6 is dead) and that its owner at +456. 0 is failure.
    pub line_play: Function,
    /// `aud_speech_prepare_sound_q(owner, slot, a3)` and its override
    /// `aud_speech_prepare_with_dsp_q`: 0 ready, 1 pending, 2 failed.
    pub prepare_sound: Function,
    pub prepare_with_dsp: Function,
}

/// The audio mixer's lock leak, and the title's mode without an audio
/// output (`apps/palmline` `hooks.rs` `audio_mix_unlock`).
///
/// `aud_mix_output_streams_q(manager, params)` (title+0x526_7720) takes
/// the stream manager's lock (`manager+0`, a recursive lock of the title's)
/// and, when the manager has no output stream (`manager+0x52C` is 0),
/// returns at once without giving it back. It is the engine's vtable
/// +0x80 (`aud_engine_mix_q`, title+0x526_7350), which every engine update
/// (`aud_engine_update_q`, title+0x6D_8DA0, run on a job worker) calls
/// last; the output setup also calls it to prefill, once the streams
/// exist. The manager has no stream when the title's setup of the default
/// playback device failed (`aud_engine_init_devices_q`, title+0x43A_EA20:
/// the endpoint enumeration, then `ISpatialAudioClient` and its render
/// stream, all the host's own COM): the engine then runs in its mode
/// without an output (`aud_engine_set_no_output_q(engine, on)`,
/// title+0x5A6_5430, `engine+0x3CDF9`). Its first update leaves the lock
/// held by the job worker, the audio thread (title+0x1E9_5040) waits for it
/// forever on its next pass, nothing empties the effect command buffers the
/// game thread fills each tick, and the title breaks in
/// `aud_cmdbuf_write_q` (title+0x4DC_BC9D) once one is full, about 15 s in
/// (frame 82). On the console the setup does not fail, so the path is not
/// taken. The early return is pointed at the function's own unlocking
/// exit, which ends the same way otherwise: the title then runs, without
/// sound, and the layer says so when it enters that mode. Whether sound
/// comes back is up to the title: its recovery thread (title+0x1DA_8740)
/// sets the outputs up again on a device change and leaves the mode when
/// the setup had failed at init; entered from the audio loop (no render
/// endpoint), nothing seen leaves it until the title restarts. The mode is
/// also the engine's vtable +0x10, so a virtual call elsewhere would reach
/// the hook too; none was found.
///
/// Seen on one PC on its first runs, with the default playback device's
/// spatial sound never set; after it was set once (Windows Sonic for
/// Headphones, then Off again) the setup succeeded every time. On 1.0.2.1,
/// `aud_engine_init_devices_q` (`title+0x43A_EA20`) delegates device setup to
/// `SpatialAudioInit::init` (`title+0x1E7_F580`), which runs the COM chain
/// `IMMDevice::Activate(IID_ISpatialAudioClient)` ->
/// `GetSupportedAudioObjectFormatEnumerator` -> `GetCount` ->
/// `IsAudioObjectFormatSupported` -> `ActivateSpatialAudioStream`. Virtual
/// audio routers such as SteelSeries GG Sonar (#2451) or misconfigured
/// default endpoints (#3044) fail in this chain and return 0.
/// [`SpatialAudioInit`] (`palmline_hle::spatial_fallback`) diagnoses the failing
/// COM call and recovers via stereo retry or active physical endpoint
/// fallback; `AudioMixUnlock` remains the last-resort deadlock guard if zero
/// endpoints on the system support spatial audio.
#[derive(Debug, Clone, Copy)]
pub struct AudioMixUnlock {
    /// Offset in the image of the early return's `je rel32` (after the
    /// lock and `cmp dword [rdi+52Ch], 0`), with its bytes.
    pub rva: usize,
    pub bytes: [u8; 6],
    /// Offset in the image of the function's unlocking exit (`mov rcx,
    /// rdi`, the epilogue, `vzeroupper` and a jump to the unlock; `rdi`
    /// holds the manager from before the lock on), with all its bytes. The
    /// early return's epilogue is the same but for the unlock, so the frame
    /// is as the exit expects it.
    pub tail: usize,
    pub tail_bytes: [u8; 30],
    /// `aud_engine_set_no_output_q(engine, on)`: `on` (dl) 1 when the
    /// title gives up on an output, 0 when it has one again; hooked to say
    /// so, every register kept.
    pub no_output: Function,
}

impl AudioMixUnlock {
    /// The `je rel32` that goes to [`Self::tail`] in place of
    /// [`Self::bytes`]; `None` if the distance does not fit.
    pub fn patched(&self) -> Option<[u8; 6]> {
        let rel = i32::try_from(self.tail as i64 - (self.rva as i64 + 6)).ok()?;
        let mut code = [0x0F, 0x84, 0, 0, 0, 0];
        code[2..].copy_from_slice(&rel.to_le_bytes());
        Some(code)
    }
}

/// The player's radio, which the car radio (`apps/palmline` `radio`) only
/// reads: whether the player sits in a vehicle and whether the game's own
/// radio is on. Facts from tyuthesavage's radio mod (MIT, `asi/src/game.rs`,
/// fork of c4k3ss's), checked by us in the executable:
///
/// - [`Self::object`] is a pointer in `.data` (zero in the file: set at run
///   time) that the title loads 274 times; the object's first qword is
///   [`Self::vtable`], in `.rdata`, whose first sixteen entries but one (a
///   null) point into `.text`, and which its constructor
///   (`title+0x5A6_F696`) and destructor (`title+0x242_6647`) write into
///   the object's first qword.
/// - The object's update (`title+0xAD_8590`, `this` in `rsi`) writes
///   [`Self::on`] from its radio-on test (`title+0xDC_D060`, which also
///   reads it back), reads and passes on [`Self::vehicle`], and writes
///   [`Self::station`] last (`title+0xAD_8828`). Code that loads the global
///   reads the byte at `+0x1000` (`title+0x451_E3C7`) and the vehicle at
///   `+0xF90` (four places, e.g. `title+0x8F_7003`).
///
/// What a game run has to show: that `on` is 0 while the player has turned
/// the car radio off (the mod notes it is already 1 getting into a parked
/// car whose radio has not started yet), and that `vehicle` is the player's
/// vehicle as driver and as passenger.
#[derive(Debug, Clone, Copy)]
pub struct RadioState {
    /// Offset in the image of the global that holds the radio object (null
    /// before it is made).
    pub object: usize,
    /// Offset in the image of the object's vtable, compared with the
    /// object's first qword before each read of it.
    pub vtable: usize,
    /// In the object: the station playing for the player (a pointer, null
    /// out of a vehicle and, by the mod's reading, for a passenger).
    pub station: usize,
    /// In the object: the radio-on byte (1 on).
    pub on: usize,
    /// In the object: the player's vehicle, driver or passenger (null on foot).
    pub vehicle: usize,
}

/// A vehicle's wheels as the title holds them (mod ABI 1.3 `vehicle_wheels`,
/// `apps/palmline` `wheels.rs`), read the way the title's own
/// `_IS_VEHICLE_TYRE_BURST` reads them (handler `0x4A8_AAF0`, worker
/// `0x4AA_6B90`):
///
/// - [`Self::resolve`] `(&handle) -> entity` (0: the handle names no vehicle
///   now: the pool's lookup and the entity's own type check, by its vtable's
///   +8 with the vehicle's type hash). The worker then asks the entity's byte
///   +[`Self::kind`] to be at most [`Self::kind_most`].
/// - [`Self::wheels`] `(entity's u32 +`[`Self::part`]`) -> container` (0
///   none), [`Self::wheel`] `(container, wheel id) -> wheel` (0: the vehicle
///   has no such wheel: the id's byte in the container's map is 0xFF). The
///   ids are [`Self::ids`], by the command's numbers (its table at
///   `0x66C_EA50`: front left, front right, middle left, middle right, rear
///   left, rear right).
/// - The tyre's health record is the pointer at wheel +[`Self::tyre`]: its
///   health when sound is the f32 its qword +8 points at (that qword 0: the
///   one its definition's (its qword +0) qword +0x10 points at, 8 on), the
///   damage taken the f32 at +0x10; the health now is the one less the other
///   (`0x95_9840` and `0x95_9860`, which the worker calls). The command calls
///   a tyre damaged below 1000 and flat at 0.
/// - The wheel's own damage (mod ABI 1.4 `PlmWheel::damage`), as the title
///   measures it for the whole vehicle (`0x4FB_3E60`, reached through the
///   vehicle's switch `0x4FB_3D10`; and `0x4EB_EFE0`): the larger of the
///   wheel's bend and 1 less its health, both over the wheels.
///   - Its health is a second record of the tyre's layout, the pointer at
///     wheel +[`Self::wheel_health`] (the wheel's constructor `0x5F_0840`
///     sets it to the same default record as the tyre's; `0x4FB_3F40` and
///     `0x4FB_3FA0` read its health as the tyre's; `0x24F_7660` hands it
///     damage the way `0x24E_B660` hands the tyre's). The title counts it
///     against [`Self::wheel_full`]: 1 − 0.001 × min(health, 1000)
///     (`0x615_9C28`, `0x615_9EC4`, `0x615_A160`).
///   - Its bend is the f32 at wheel +[`Self::bend`]: its setter `0x1F8_17B0`
///     clamps it to 0..1, the wheel's set-up `0x136_3800` and its repair
///     `0x47A_7530` set it to 0, and `0x513_A160` turns it into the wheel's
///     angle (× 0.12, `0x615_A1E8`, signed by the wheel's side), which the
///     wheel's geometry takes: the pull a bent wheel gives the steering.
#[derive(Debug, Clone, Copy)]
pub struct VehicleWheels {
    pub resolve: Function,
    pub kind: usize,
    pub kind_most: u8,
    pub part: usize,
    pub wheels: Function,
    pub wheel: Function,
    pub ids: [u32; 6],
    pub tyre: usize,
    pub wheel_health: usize,
    pub wheel_full: f32,
    pub bend: usize,
}

/// A vehicle's gear as its gearbox holds it (mod ABI 1.4 `vehicle_gears`,
/// `apps/palmline` `wheels.rs`); the vehicle resolved as for
/// [`VehicleWheels`]. [`Self::gearbox`] `(entity's u32 +`[`VehicleWheels::part`]`)`
/// is the title's lookup of the vehicle's gearbox part (0 none), whose
/// transmission begins at its +0x10 (the physics step takes it from there,
/// `0x519_1270`). The fields, of the part:
///
/// - [`Self::gear`] (i32): the gear now, an index into the transmission's
///   per-gear tables (its ratios at transmission +0x28); [`Self::next`]
///   (i32) the gear it shifts to. The shift step (`0x519_B080`) moves it by
///   one (`inc`) and writes both, bounded by [`Self::count`] less one; the
///   command `0xAD16_95F6_26AD_9EE8` clamps both into its lowest and highest
///   gear (`0x24E_58A0`, the highest at most [`Self::count`] less one).
/// - [`Self::count`] (i32): how many gears there are, reverse included; the
///   command `0x5480_F51B_CA4D_D119` answers it as it is.
/// - [`Self::reverse`] (i32, -1 none) and [`Self::first`] (i32): the gear
///   the transmission takes going backwards and the lowest forward one
///   (`0x24E_57C3`: the gear is the i32 at +0xE4 + 4 x (going forward) of the
///   transmission); the forward gears are [`Self::first`] to
///   [`Self::count`] less one.
/// - A per-frame reader (`0x838_A2D`) takes a vehicle of at least 3 gears to
///   shift up while [`Self::next`] is above [`Self::gear`]; another
///   (`0x83E_914`) copies [`Self::gear`], [`Self::first`] and [`Self::count`]
///   together and goes its own way below [`Self::first`].
#[derive(Debug, Clone, Copy)]
pub struct VehicleGears {
    pub gearbox: Function,
    pub gear: usize,
    pub next: usize,
    pub count: usize,
    pub reverse: usize,
    pub first: usize,
}

/// The car radio's stations as one more station on the game's own radio
/// wheel, heard through the game's own audio (`apps/palmline`
/// `radio_menu`, `docs/radio.md`, `PALMLINE_RADIO_IN_MENU`). The method
/// and these places are c4k3ss's radio mod's (MIT, the Linux fork by
/// tyuthesavage at commit 6f5f68b, NOTICE.md), which puts a streaming app
/// on the wheel this way; the function entries and the wave player's
/// vtable slot were checked by us in the executable (each function begins
/// with the bytes below; the slot holds the address of [`Self::generate`]).
///
/// - The radio object ([`RadioState::object`]) holds the list of station
///   objects: the first [`Self::wheel`] of its [`Self::count`] are the
///   wheel's. A station of ours is a copy of an idle wheel station
///   ([`Self::template`]) in memory of ours, with the copy's runtime fields
///   set back as a fresh station has them, and inserted at the wheel's end.
/// - The wheel's rows (`[object + rows]`, [`Self::row_count`] of 0x18 bytes:
///   station hash, text key, icon) name and draw each wheel station; the row
///   of a station that is not on the wheel ([`Self::donor_row`]) is given to
///   ours, with its text key ([`Self::donor_text`]) and the template's icon.
/// - The game's radio plays a station by running wave players for its
///   songs; each one's first vtable entry ([`Self::generate`]) decodes one
///   mixer tick (256 frames) into the mixer's channel buffers. Ours gets a
///   real song of the template's (the carrier), whose frames are written
///   over with ours after each such call, raised by the song's headroom
///   (which the game takes off later).
/// - The wheel's song lines come from two helpers ([`Self::title_key`],
///   [`Self::artist_key`]) that give a text key for the station a radio
///   plays, and the text lookup ([`Self::text_lookup`]) that turns a key
///   into a text object (a vtable and a pointer to the string).
#[derive(Debug, Clone, Copy)]
pub struct RadioMenu {
    /// In the radio object: the station pointers, their count (u32), how
    /// many are on the wheel (u32), and a change flag (u32) the game reads
    /// to rebuild the wheel.
    pub list: usize,
    pub count: usize,
    pub wheel: usize,
    pub changed: usize,
    /// In the radio object: the wheel's rows (a pointer) and their count
    /// (the low 16 bits of a u32).
    pub rows: usize,
    pub row_count: usize,
    /// A station object: its size, its asset record (a pointer; the asset's
    /// station hash at [`Self::asset_hash`]), and the sound id the game
    /// gives it the first time it plays (u16, 0xFFFF none yet).
    pub station_size: usize,
    pub station_asset: usize,
    pub station_sound: usize,
    /// Pointers of a station into itself: (where, to what offset).
    pub station_links: &'static [(usize, usize)],
    /// A fresh station's runtime fields: byte ranges that are zero, and
    /// values (offset, value, width in bytes).
    pub station_cleared: &'static [(usize, usize)],
    pub station_set: &'static [(usize, u64, usize)],
    /// The asset record: at most this many bytes, ending where its next
    /// block's header begins (bytes at offsets from a candidate end, looked
    /// for from [`Self::asset_end_from`] on).
    pub asset_room: usize,
    pub asset_end: &'static [(usize, u8)],
    pub asset_end_from: usize,
    pub asset_hash: usize,
    /// Of a fresh asset record: no songs, no submix effect.
    pub asset_cleared: &'static [(usize, usize)],
    /// From here to its end the song list, cleared when the record is longer than [`Self::asset_songs_past`].
    pub asset_songs: usize,
    pub asset_songs_past: usize,
    pub asset_set: &'static [(usize, u32)],
    /// The station copied (an idle wheel station's hash), the row given to
    /// ours and that row's text key.
    pub template: u32,
    pub donor_row: u32,
    pub donor_text: u32,
    /// `(vehicle, flags, 0) -> radio emitter` (flags bit 0: the player
    /// drives), as the game finds the player's car radio; in the emitter,
    /// the station it is tuned to and its state (u32, [`Self::playing`]
    /// while it plays).
    pub emitter: usize,
    pub emitter_station: usize,
    pub emitter_state: usize,
    pub playing: u32,
    /// The wave players' vtable (its first entry is [`Self::generate`]).
    pub wave_vtable: usize,
    pub generate: usize,
    /// A global pointer to the mixer, whose channel buffers start at
    /// [`Self::mix_buffers`] (256 f32 each, by slot).
    pub mix: usize,
    pub mix_buffers: usize,
    /// A global pointer to the audio engine, whose mixer tick count (u32)
    /// is at [`Self::mix_tick`].
    pub engine: usize,
    pub mix_tick: usize,
    /// In a wave player: its channels' buffer slots (u16 each, 0xFFFF
    /// none), the sound id of the station it plays for (u16), its channel
    /// count (u16), and its song's headroom in dB (f32).
    pub wave_slots: usize,
    pub wave_sound: usize,
    pub wave_channels: usize,
    pub wave_headroom: usize,
    /// `(16-byte radio handle*) -> text key` of the playing song's title and
    /// artist (0 without a song), and `(context, key, flags, out) -> text
    /// object`.
    pub title_key: Function,
    pub artist_key: Function,
    pub text_lookup: Function,
    /// Our own icon on our station's row ([`WheelIcon`]).
    pub icon: Option<WheelIcon>,
}

/// An icon of ours on our station's wheel row (`apps/palmline`
/// `radio_menu/icon.rs`, `PALMLINE_RADIO_WHEEL_ICON`). The method is the
/// radio mod's ([`RadioMenu`], NOTICE.md); the functions' entries, the
/// globals' references and the draw path's reads were checked by us in the
/// executable. The functions are called, never detoured: each one's first
/// bytes are compared before the first call.
///
/// - A row's icon key (its qword +8, 64 bits) names an icon of the asset
///   registry: [`Self::lookup`] gives the icon's texture record, whose u16
///   at [`Self::slot_index`] is its slot in the streamed textures' slots
///   ([`Self::slots`], a pointer to 16-byte entries, the texture first).
///   The game streams an icon in when a row with its key is first shown.
/// - Our row (the donor's, whose station is not on the wheel) is given the
///   icon key the donor row carries when ours takes it over, if the
///   registry knows it and no other row shows it (games differ here: one
///   carried 0x4565_E746_0CD7_1E92), else [`Self::key`] (the donor's icon
///   as read when the method was proven), if known; once that icon's slot holds a
///   texture, a texture of ours goes in its place: made with the title's
///   creation thunk ([`Self::create`]) over a buffer of our pixels in rows
///   ([`Self::desc`]: R8G8B8A8, [`Self::side`] square, one level, swizzle 0,
///   which [`Self::d3d_desc`] gives as layout word [`Self::linear`], the
///   linear layout), as the title's mip sites call it.
/// - Title code called from the update thread wants the thread's static TLS
///   block made ([`Self::tls_init`] where the block's byte +8 is 0; the
///   block is the TLS array's entry [`Self::tls_index`]).
/// - The wheel draws a texture's view (texture +[`Self::view`]) by its
///   descriptor record (view +[`Self::view_record`]); a made texture
///   without them is not put up. A texture's memory field is at
///   [`Self::memory`].
#[derive(Debug, Clone, Copy)]
pub struct WheelIcon {
    pub key: u64,
    /// `(icon key) -> texture record` (0 none).
    pub lookup: Function,
    pub slot_index: usize,
    pub slots: usize,
    /// `tex_create_thunk(owner, desc, cpu, mapping, placement, bind, gpu,
    /// clear, packed, existing) -> texture`.
    pub create: Function,
    /// `tex_desc_to_d3d_desc_thunk(out, desc, bind, allow swizzle)`, the
    /// one the resource creation itself calls (writes 64 bytes).
    pub d3d_desc: Function,
    /// The description's layout word (u32 index in `out`) and its value
    /// for the linear layout.
    pub layout_word: usize,
    pub linear: u32,
    pub tls_init: Function,
    pub tls_index: usize,
    pub desc: [u8; 16],
    pub bind: u64,
    pub side: usize,
    pub view: usize,
    pub view_record: usize,
    pub memory: usize,
}

/// The title's spatial audio endpoint initializer (`title+0x1E7_F580` on
/// 1.0.2.1), called from `aud_engine_init_devices_q` (`title+0x43A_EA20`)
/// with the selected `IMMDevice*`.
///
/// Inside `0x1E7_F580`, the title runs:
/// 1. `IMMDevice::Activate(IID_ISpatialAudioClient)`
/// 2. `ISpatialAudioClient::GetSupportedAudioObjectFormatEnumerator`
/// 3. `IAudioFormatEnumerator::GetCount`
/// 4. `ISpatialAudioClient::IsAudioObjectFormatSupported`
/// 5. `ISpatialAudioClient::ActivateSpatialAudioStream`
///
/// When `*force_stereo` (`title+0x9AE_A534`, `u8`, read at `0x1E7_F739` and
/// `0x1E7_F760`) is non-zero, the initializer forces stereo format selection.
/// Detoured by `palmline_hle::spatial_fallback` to diagnose COM failures and fall
/// back to a working spatial endpoint while [`AudioMixUnlock`] remains the
/// last-resort deadlock guard if no endpoint supports spatial audio.
#[derive(Debug, Clone, Copy)]
pub struct SpatialAudioInit {
    /// `aud_spatial_init_q(this, device, headphones, device_changed, config) -> u32`
    /// (`rcx`, `rdx`, `r8d`, `r9d`, `[rsp+0x28]`; returns 1 on success, 0 on failure).
    pub init: Function,
    /// Offset in the image of the title's `u8` force-stereo flag.
    pub force_stereo_rva: usize,
}

/// The title's frame wait (`frame_wait_q`): it loops `monitorx; read;
/// mwaitx; read; Sleep(0)` on a fence's value until it reaches the frame's
/// target or is all ones (a lost device). With `PALMLINE_FRAME_WAIT=1` the
/// loop's call of its `Sleep(0)` helper calls `palmline_gpu`'s
/// `fence::frame_wait` (the value's address in `rdi`, the target in `rsi`)
/// through a stub of ours, placed only where the loop's bytes are these.
/// From a tester's fork (with their consent).
#[derive(Debug, Clone, Copy)]
pub struct FrameWait {
    /// Offset in the image of the loop's first instruction.
    pub loop_rva: usize,
    /// The loop's bytes, compared before anything is written.
    pub loop_bytes: &'static [u8],
    /// Offset in the image of its `call` of the `Sleep(0)` helper (five
    /// bytes inside the loop's).
    pub call_rva: usize,
}

/// The title's ring of parallel render-phase jobs, which its recording
/// threads take from: 128 entries, pushed under a lock by three places
/// (`frame_run_render_phases`: a phase's job and a null per thread at a
/// barrier; the recording threads' shutdown: a null per thread), each of
/// which tests the ring's count after it takes the lock and, when it is
/// full, drops the entry. A dropped job or barrier null hung the render
/// thread until the 30 s watchdog (`apps/palmline` `hooks::phase_queue_wait`
/// has a push wait for room instead). From VictoryX-dev/VictoryX f3a7a5e
/// (#92, its `PhaseJobs`, ported there from Edynu/larp-amd-rdna 03205382,
/// 790d789b, a16e4b3b); every offset and byte checked again against build
/// 1.0.2.1: these are the only three places that raise the count.
#[derive(Debug, Clone, Copy)]
pub struct PhaseJobs {
    /// Offsets in the image of the ring lock's take and give-back helpers
    /// (`lock(&lock)`, `unlock(&lock)`: a count at +8 and a wait on its slow
    /// path, not recursive).
    pub lock: usize,
    pub unlock: usize,
    /// Offset in the image of the ring's count of entries (`i32`), raised by
    /// a push and lowered by a take, both under the lock.
    pub queued: usize,
    /// The ring's entries (`cmp eax, 80h`).
    pub slots: i32,
    pub full_checks: &'static [QueueFullCheck],
}

/// A push's full test, right after its `call lock`: `mov eax, [queued]`
/// (6 bytes, rip-relative), `cmp eax, 80h` (5), `je <drop>` (6). The first
/// 11 bytes become a call of a stub of ours that waits for room and then
/// does the same `mov` and `cmp`, so the title's `je` still decides.
#[derive(Debug, Clone, Copy)]
pub struct QueueFullCheck {
    /// Offset in the image of the `mov`.
    pub rva: usize,
    /// The 17 bytes of the three instructions, compared before anything is
    /// written.
    pub old: &'static [u8; 17],
    /// Whether `rdi` holds the ring lock's address there (else `rbx`).
    pub lock_in_rdi: bool,
}

/// The title's fence wait and its default comparison helper.
#[derive(Debug, Clone, Copy)]
pub struct FenceWait {
    pub wait: Function,
    pub default_compare: usize,
}

/// The hooks of one build.
#[derive(Debug, Clone, Copy)]
pub struct Hooks {
    /// BLAKE3 of the original executable, hex.
    pub blake3: &'static str,
    pub pieces: Option<Pieces>,
    pub streamed: Option<StreamedChunks>,
    pub stream_pager: Option<StreamPager>,
    pub render_phases: Option<RenderPhases>,
    /// `frame_render_phases_create()`: builds every render phase once, in
    /// the session start that follows the start press. Its constructors
    /// create the title's second batch of pipelines, and it ends by
    /// waiting for all its pipeline jobs (`shd_pso_jobs_wait_all`).
    pub render_phases_create: Option<Function>,
    /// `frame_game_state_ingame_tick_q(state)`: one frame of the game in
    /// play, on the title's update thread, called by its state machine
    /// with the state object alone. It runs the tick's job graph (the pads
    /// are read in it, then the game updates), waits for the render thread
    /// and builds the frame's draws. The loading screen does not come
    /// through it.
    pub ingame_tick: Option<Function>,
    /// `frame_post_frame_token(token)`: the render thread, at the start of
    /// each of its frames (`frame_new_gpu_frame_q`, its one caller), posts
    /// the frame's token item to the submit thread. `token` is 0 for a
    /// frame whose record has none: the submit thread then runs the item as
    /// `WaitFrameEventX(origin)`. A record that has its token passes it,
    /// and the item makes no device call.
    pub post_frame_token: Option<Function>,
    pub fence_wait: Option<FenceWait>,
    /// The title's device lookup (path, read only) -> the device: every file
    /// the title opens by name passes it (`palmline_hle::filelog`,
    /// `PALMLINE_FILE_LOG`; located by VISE 0.3.2's notes, MIT, and
    /// DeV2047's port, GPL-3.0).
    pub file_device: Option<Function>,
    pub global_tables: Option<GlobalTables>,
    pub descriptor_tables: Option<DescriptorTables>,
    pub wcheap: Option<WcHeapWrites>,
    pub upscaler_mode: Option<UpscalerMode>,
    pub capacities: Option<Capacities>,
    /// The title's 16-bit range allocator: its slot ensure wrapped in the
    /// allocator's own lock, and its free-node check made to reject the -1
    /// link (issue #395, `apps/palmline` `hooks.rs` `range_allocator`).
    pub range_allocator: Option<RangeAllocator>,
    /// Guard against 16-bit capacity overflow in type-`0x1a` record sets
    /// (`apps/palmline` `hooks.rs` `record_set_guard`).
    pub record_set_guard: Option<RecordSetGuard>,
    /// More recording threads than the build's five (`crate::subrender`).
    pub subrender: Option<&'static crate::subrender::Subrender>,
    pub viewports: Option<Viewports>,
    /// `xmem_alloc_wc_256_or_break(size) -> address`: a block of ray-tracing structure memory
    /// from the write-combined heap (it calls `xmem_alloc_bvh_q(size, 1)` and breaks on a null
    /// return). Its callers: the structure arena's block (`xmem_bvh_arena_create_q`), each top
    /// level's block (`gbuf_rtobj_create_instance_rings_q`), the cube's and the quad's
    /// (`rt_make_single_geometry_bvh_record_q`). Its entry displaces the frame's allocation and
    /// `mov dl, 1`; the relative call after them cannot be displaced. Detoured with
    /// `bvh_free`, or neither is.
    pub bvh_alloc: Option<Function>,
    /// `xmem_free_bvh(memory)`: gives the memory of a ray-tracing structure back (to the
    /// structure arena when the arena's owns entry says it holds it, else to the
    /// write-combined heap); every caller delays it past the GPU's last use. Its callers are
    /// reached through a jump to it.
    pub bvh_free: Option<Function>,
    /// Offset in the image of `g_mem_bvh_arena_q`: the ray-tracing structure arena, an
    /// allocator object (null before it is made and after the device's end) whose vtable entry
    /// +0x48 takes (this, address) and returns, under a lock of the title's, the size of the
    /// range it handed out there, 0 for an address it did not hand out, and entry +0xC0 (this,
    /// address) whether the address lies in its block (`palmline_gpu::bvh`).
    pub bvh_arena: Option<usize>,
    /// Offset in the image of `g_mem_bvh_alloc_fail_count_q`: two qwords counting the title's
    /// failed allocations of structure memory (read by diagnostics builds).
    pub bvh_alloc_fail: Option<usize>,
    /// `desc_view_pool_free(slot)`: gives a slot of the view heap's pool of
    /// single views back by storing the free list's link into the first
    /// dword of the slot's 32-byte record; no device call. The only writer
    /// of the free list besides the pool's init and its alloc; its callers
    /// reach it through a jump and a tail call.
    pub view_pool_free: Option<Function>,
    /// `tex_stream_band_from_thresholds(d2, thresholds, n, scale) -> band`
    /// (xmm0, rdx, r8d, xmm3; the band in eax): the first `i` below `n`
    /// with `thresholds[i] > d2 * scale` (an unordered compare is not
    /// above), else `n`, through the byte table {3, 2, 1, 0, 0, 0, 0, 0}.
    /// A leaf, and the one place every streamed texture's band is chosen:
    /// its five callers are the entity, sized, type-2 and drawable request
    /// paths, which cap the result by the view afterwards.
    /// Replaced whole (`apps/palmline` `hooks.rs`
    /// `stream_band`).
    pub stream_band: Option<Function>,
    pub settings: Option<SettingsManager>,
    /// The title's world LOD scale and the metres global beside it, which
    /// the layer's `lod_scale` option holds (`apps/palmline` `hooks.rs`
    /// `lod_scale`).
    pub lod_scale: Option<LodScale>,
    pub copy_back: Option<CopyBack>,
    pub mip_counts: Option<MipCounts>,
    pub video_planes: Option<VideoPlanes>,
    pub heap_events: Option<HeapEvents>,
    pub rain_height_range: Option<RainHeightRange>,
    pub speech: Option<Speech>,
    pub audio_mix_unlock: Option<AudioMixUnlock>,
    pub radio_state: Option<RadioState>,
    pub radio_menu: Option<RadioMenu>,
    pub vehicle_wheels: Option<VehicleWheels>,
    pub vehicle_gears: Option<VehicleGears>,
    pub spatial_audio_init: Option<SpatialAudioInit>,
    pub first_person: Option<FirstPerson>,
    pub depth_of_field: Option<DepthOfField>,
    pub population: Option<Population>,
    pub frame_wait: Option<FrameWait>,
    pub phase_jobs: Option<PhaseJobs>,
    pub pool_bounds: Option<PoolBounds>,
    /// The load-time pool phase's worker (`fn(u32)`, run by eight workers at
    /// once), whose runs the layer serialises (see `apps/palmline`'s
    /// `hooks::title_guards`).
    pub fw_pool_worker: Option<Function>,
    /// The worker-object pools whose sizes the layer grows (`apps/palmline`
    /// `hooks::title_guards::worker_pools`).
    pub worker_pools: Option<WorkerPools>,
    /// The frame-stall watchdog's break: when three or more frames in a
    /// row were slow and none of the jobs it lists explains it, the
    /// watchdog breaks for a debugger and then jumps to its normal return
    /// (`int3; jmp short`). On a console nothing happens there; on the PC
    /// the `int3` ends the game unless it is stepped over. Cards short of
    /// memory stall that way while streaming is refused.
    pub stall_break: Option<usize>,
    /// The world teardown's destroy of one object (`apps/palmline`
    /// `hooks::title_guards::world_unload`).
    pub world_unload: Option<WorldUnload>,
    /// A character's ground check (`hooks::title_guards::ground_check`).
    pub ground_check: Option<GroundCheck>,
    /// Where the take of a frame batch context breaks on an empty pool
    /// (issue #2989, `apps/palmline` `hooks.rs` `frame_batch_take`).
    pub frame_batch_take: Option<FrameBatchTake>,
    /// Where a frame pool's allocation breaks on a pool its set-up has not
    /// written yet (`apps/palmline` `hooks.rs` `frame_pool_wait`).
    pub frame_pool_wait: Option<FramePoolWait>,
    /// The title's put of an entry into one of its queues (`fn(queue, entry)`): a
    /// thread takes a place with one counter and spins, without a pause, until a
    /// second counter opens that place. When the thread ahead loses its core the
    /// others spin at the same level and it does not run. Detoured to let the
    /// threads that put go one at a time behind a lock, where they sleep
    /// (`apps/palmline` `hooks::queue_put`, `PALMLINE_QUEUE_PUT_LOCK`).
    pub queue_put: Option<Function>,
    /// A composite entity's loops over its children
    /// (`hooks::title_guards::child_guard`).
    pub child_guard: Option<ChildGuard>,
    /// Offsets in the image of `mov r8d, 10h` (`41 B8 10 00 00 00`), the
    /// alignment each function that uploads a constant buffer passes to
    /// the transient pool's allocator for it: the deferred uploads
    /// (`gctx_upload_cbv_slot_impl`, `cctx_upload_cbv_slot_impl_q`), the
    /// immediate ones (`gctx_upload_cbv_now_impl`,
    /// `cctx_upload_cbv_now_impl`) and the ranges the caller fills
    /// (`gctx_fill_cbv_now_impl`, `cctx_fill_cbv_now_impl`). The
    /// allocator aligns from the pool's base, top down, and nothing else
    /// reads the alignment: the view's size is rounded by other code, no
    /// two allocations are taken to be adjacent, and a page that fills
    /// earlier is followed by a new one. With 100h the constants lie on
    /// 256 bytes, which a constant buffer view on the PC must.
    pub constant_alignments: &'static [usize],
}

const HOOKS: &[Hooks] = &[Hooks {
    blake3: "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93",
    // push rsi, rdi, rbx; sub rsp, 30h; mov ebx, edx; mov rsi, rcx.
    file_device: Some(Function {
        rva: 0x96_8490,
        entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x89, 0xD3, 0x48, 0x89, 0xCE],
        rip_relative: &[],
    }),
    fence_wait: Some(FenceWait {
        wait: Function {
            rva: 0x4FB_0AD0,
            entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x58],
            rip_relative: &[],
        },
        default_compare: 0x10_A330,
    }),
    constant_alignments: &[0x4D9_F530, 0x4EE_CCD0, 0x3_78DD, 0x4_C11D, 0x248_D6ED, 0x248_D79D],
    pieces: Some(Pieces {
        create: Function {
            rva: 0x006_DC20,
            // Three pushes.
            entry: &[0x41, 0x57, 0x41, 0x56, 0x56],
            rip_relative: &[],
        },
        lock: Function {
            rva: 0x512_1690,
            // Three pushes.
            entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55],
            rip_relative: &[],
        },
        graphics_root_view: Function {
            rva: 0x4F8_0240,
            // Three pushes and the frame's allocation.
            entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20],
            rip_relative: &[],
        },
        compute_root_view: Function {
            rva: 0x248_FF90,
            // The load of window A's base, RIP-relative.
            entry: &[0x4C, 0x8B, 0x0D, 0x29, 0xDB, 0x98, 0x07],
            rip_relative: &[3],
        },
        bvh_geometry: Function {
            rva: 0x4EE_0430,
            // Three pushes.
            entry: &[0x41, 0x57, 0x41, 0x56, 0x56],
            rip_relative: &[],
        },
        uav_alias: Function {
            rva: 0x06E_B570,
            // Four pushes.
            entry: &[0x41, 0x56, 0x56, 0x57, 0x53],
            rip_relative: &[],
        },
        loads: &[
            // sub_140033CC0, twice.
            Load { rva: 0x003_3EF9, old: &[0x48, 0x8B, 0x50, 0x18], new: &[0x48, 0x8B, 0x50, 0x38] },
            Load { rva: 0x003_433E, old: &[0x49, 0x8B, 0x51, 0x18], new: &[0x49, 0x8B, 0x51, 0x38] },
            // sub_1409D3540.
            Load { rva: 0x09D_3995, old: &[0x48, 0x8B, 0x50, 0x18], new: &[0x48, 0x8B, 0x50, 0x38] },
            // xmem_vglass_draw_vertex_copy_q.
            Load { rva: 0x0EF_5F6F, old: &[0x48, 0x8B, 0x50, 0x18], new: &[0x48, 0x8B, 0x50, 0x38] },
            // sub_14141F930.
            Load { rva: 0x142_01C5, old: &[0x48, 0x8B, 0x56, 0x18], new: &[0x48, 0x8B, 0x56, 0x38] },
            // sub_1439DAA00.
            Load { rva: 0x39D_B069, old: &[0x49, 0x8B, 0x57, 0x18], new: &[0x49, 0x8B, 0x57, 0x38] },
            // xmem_vglass_entry_draw_vertex_copy_q.
            Load { rva: 0x39D_B2F6, old: &[0x48, 0x8B, 0x57, 0x18], new: &[0x48, 0x8B, 0x57, 0x38] },
            // gbuf_thread_ring_draw_all_q.
            Load { rva: 0x3A0_0EFC, old: &[0x48, 0x8B, 0x50, 0x18], new: &[0x48, 0x8B, 0x50, 0x38] },
            // pass_geom_draw_vb_override_q (displacement at +4).
            Load { rva: 0x43C_5937, old: &[0x49, 0x8B, 0x54, 0x24, 0x18], new: &[0x49, 0x8B, 0x54, 0x24, 0x38] },
            // gctx_bind_vpull_vb_and_ib_q.
            Load { rva: 0x4B9_5C27, old: &[0x48, 0x8B, 0x57, 0x18], new: &[0x48, 0x8B, 0x57, 0x38] },
            // pass_vfxvbuffer_draw_geom_cb.
            Load { rva: 0x4E9_6CBB, old: &[0x48, 0x8B, 0x50, 0x18], new: &[0x48, 0x8B, 0x50, 0x38] },
            // sub_144F80120.
            Load { rva: 0x4F8_01C6, old: &[0x48, 0x8B, 0x50, 0x18], new: &[0x48, 0x8B, 0x50, 0x38] },
            // The compute setter's one caller.
            Load { rva: 0x325_A33B, old: &[0x48, 0x8B, 0x50, 0x18], new: &[0x48, 0x8B, 0x50, 0x38] },
        ],
        calls: PiecesCalls {
            alloc_gpu_memory: 0x247_4690,
            free_gpu_memory: 0x010_86B0,
            wants_d3d_resource: 0x55A_C2B0,
            check_hresult: 0x4E9_B660,
            view_pool_alloc: 0x006_DE60,
            transient_page_release: 0x4DA_9F50,
            plane_layout: 0x512_1980,
            bits_per_element: 0x4D9_F3C0,
            new_rw: 0x06E_BAA0,
            alias_make_views: 0x06E_B6B0,
            alias_views_release: 0x119_0230,
            buffer_release: 0x4FA_F600,
        },
        globals: PiecesGlobals {
            device: 0x75D_F048,
            device_main: 0x875_9D00,
            resource_iid: 0x63F_A690,
            buffer_desc: 0x615_C080,
            window_a: 0x9E1_DAC0,
            window_size: 0x9E1_DAC8,
            window_b: 0x9E1_DAD0,
            placed_vtable: 0x61E_0350,
            vertex_vtable: 0x65F_6FB0,
        },
        graphics_address_at: 0xDA40,
        graphics_size_at: 0xDA60,
        graphics_dirty_at: 0x24,
        graphics_page_at: 0x4_7A00,
        compute_address_at: 0xDAC0,
        compute_size_at: 0xDAE0,
        compute_dirty_at: 0x1_252C,
    }),
    streamed: Some(StreamedChunks {
        place: Function {
            rva: 0x50F_75C0,
            // The load of window A's base, RIP-relative (then the compare
            // with window B's, a short branch and a return).
            entry: &[0x48, 0x8B, 0x05, 0xF9, 0x64, 0xD2, 0x04],
            rip_relative: &[3],
        },
        release: Function {
            rva: 0x4F8_EB60,
            // The frame's allocation.
            entry: &[0x48, 0x81, 0xEC, 0x98, 0x00, 0x00, 0x00],
            rip_relative: &[],
        },
        release_map: Function {
            rva: 0x4F8_EA40,
            // Five pushes.
            entry: &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53],
            rip_relative: &[],
        },
        window_a: 0x9E1_DAC0,
        window_size: 0x9E1_DAC8,
        window_b: 0x9E1_DAD0,
        // Each begins with four pushes (r15, r14, r13, r12).
        vertex_copy_fills: [
            Function { rva: 0x9B_1CC0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54], rip_relative: &[] },
            Function { rva: 0xF8_33E0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54], rip_relative: &[] },
            Function { rva: 0x336_1680, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54], rip_relative: &[] },
        ],
    }),
    stream_pager: Some(StreamPager {
        // Four pushes (r15, r14, r13, r12).
        init: Function { rva: 0x1E6_C110, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54], rip_relative: &[] },
        // Four pushes (r14, rsi, rdi, rbx).
        alloc_map: Function { rva: 0x14_C640, entry: &[0x41, 0x56, 0x56, 0x57, 0x53], rip_relative: &[] },
        // Three pushes (r15, r14, r13).
        free_map: Function { rva: 0x4F8_ED40, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        // Four pushes (r14, rsi, rdi, rbx).
        span_encode: Function { rva: 0x4FF_D920, entry: &[0x41, 0x56, 0x56, 0x57, 0x53], rip_relative: &[] },
        // Six pushes (r15, r14, rsi, rdi, rbp, rbx).
        readback_dest: Function {
            rva: 0x97_99E0,
            entry: &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53],
            rip_relative: &[],
        },
        readback_calls: ReadbackCalls {
            substitute: 0x248_4B20,
            blocks: 0x515_1F10,
            bits: 0x4D9_F3C0,
            getter: 0x97_9BC0,
            set_getter: 0x19_C380,
            copy_wanted: 0x4F6_68F0,
            new16: 0x4F9_7130,
            plain_size: 0x97_9820,
        },
        lock: 0x71B_FAD8,
        lock_fn: 0x4B40,
        unlock_fn: 0x4D9_DAB0,
        used: 0x98D_26D8,
        budget: 0x9C3_E060,
        starved: 0x98D_26D0,
        peak: 0x75D_DB98,
        categories: 0x98D_26E0,
        // `sys_pause_update_q` at title+0x22264D0 (`or`/`and` of the byte at
        // +0x2226990/+0x22269A0); the kind 2 request at +0x23D5232.
        pause: 0x744_6278,
        prereserved: 0x71B_F970,
        prereserved_size: 0x71B_F980,
        window_a: 0x9E1_DAC0,
        window_size: 0x9E1_DAC8,
        window_b: 0x9E1_DAD0,
    }),
    // `push r15`, `push r14`, `push rsi`, `push rdi`; `push rbx` and
    // `sub rsp, 40h` follow.
    render_phases_create: Some(Function { rva: 0x1D8_7EF0, entry: &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57], rip_relative: &[] }),
    // `push rsi`, `sub rsp, 30h`; `mov rsi, rcx` and a call follow.
    ingame_tick: Some(Function { rva: 0x81_2620, entry: &[0x56, 0x48, 0x83, 0xEC, 0x30], rip_relative: &[] }),
    // `sub rsp, 58h`, `mov rax, cs:g_frame_index`.
    post_frame_token: Some(Function {
        rva: 0x248_44D0,
        entry: &[0x48, 0x83, 0xEC, 0x58, 0x48, 0x8B, 0x05, 0x2D, 0x9E, 0x86, 0x04],
        rip_relative: &[7],
    }),
    render_phases: Some(RenderPhases {
        // Two loads from the record (`mov edx, [rcx+18h]`, `mov rax,
        // [rcx+8]`); a third and a jump follow.
        invoke: Function { rva: 0x43C_3890, entry: &[0x8B, 0x51, 0x18, 0x48, 0x8B, 0x41, 0x08], rip_relative: &[] },
        id: 0x1C,
        names: &[
            (1, "lighting"),
            (2, "radar"),
            (6, "video"),
            (7, "script"),
            (9, "trees"),
            (10, "scene"),
            (11, "scene, water"),
            (15, "scene, post effects"),
            (17, "water surface"),
            (18, "reflection map"),
            (19, "indirect lighting"),
            (21, "paraboloid shadows"),
            (22, "cascade shadows"),
            (23, "cascade shadows 0"),
            (24, "cascade shadows 1"),
            (25, "cascade shadows 2"),
            (26, "cascade shadows 3"),
            (29, "phone"),
            (30, "hud"),
            (31, "front end"),
            (32, "preamble"),
            (33, "terrain virtual texture"),
            (34, "height map"),
            (35, "g-buffer"),
            (36, "sky and environment prepass"),
            (38, "ped damage"),
            (40, "rain update"),
            (41, "rain collision map"),
            (43, "mirror reflection"),
            (44, "trail map"),
            (45, "meshlet flush"),
            (46, "ray-traced local shadows"),
            (47, "ray-traced directional shadows"),
            (48, "hair cascade shadows"),
            (59, "lens distortion"),
            (62, "begin of the frame's draws"),
            (64, "end of the frame's draws"),
            (65, "g-buffer, depth prepass"),
            (66, "g-buffer, first"),
            (67, "g-buffer, opaque"),
            (69, "g-buffer, batch lod"),
            (70, "g-buffer, lod"),
            (73, "g-buffer, cutout"),
            (74, "g-buffer, decals"),
            (76, "g-buffer, trees"),
            (77, "g-buffer, grass"),
            (78, "g-buffer, ray-tracing structures"),
            (79, "g-buffer, hair"),
            (82, "g-buffer, last"),
        ],
    }),
    global_tables: Some(GlobalTables {
        // Each begins with four pushes (r15, r14, r13, r12).
        binds: [
            Function { rva: 0x4D_5880, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54], rip_relative: &[] },
            Function { rva: 0x10_2830, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54], rip_relative: &[] },
        ],
        written: 0x765_1190,
        blocks: 62,
    }),
    descriptor_tables: Some(DescriptorTables {
        // Each begins with eight pushes and the frame's allocation; the
        // first four pushes (r15, r14, r13, r12) are displaced.
        fills: [
            Function { rva: 0x4D9_EFD0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54], rip_relative: &[] },
            Function { rva: 0x4EE_C8E0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54], rip_relative: &[] },
        ],
        objects: 0x765_0D90,
        count: 124,
        made: 0x765_118C,
        layout_at: 8,
        table_at: 0x10,
    }),
    wcheap: Some(WcHeapWrites {
        ring_lock: Function {
            rva: 0x512_1550,
            // Three pushes and the frame's allocation.
            entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20],
            rip_relative: &[],
        },
        unlock: Function {
            rva: 0x4E8_ABE0,
            // The lock kept in r8, the load of its unmap resource.
            entry: &[0x49, 0x89, 0xC8, 0x48, 0x8B, 0x49, 0x10],
            rip_relative: &[],
        },
        release: Function {
            rva: 0x4FA_FE10,
            // A push and the frame's allocation.
            entry: &[0x56, 0x48, 0x83, 0xEC, 0x20],
            rip_relative: &[],
        },
        ring_fill: Function {
            rva: 0x249_59D0,
            // Three pushes.
            entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54],
            rip_relative: &[],
        },
        taken_rings: [
            Function {
                rva: 0x5D1_58A0,
                // Three pushes and the frame's allocation.
                entry: &[0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x80, 0x00, 0x00, 0x00],
                rip_relative: &[],
            },
            Function {
                rva: 0x22_C990,
                // Four pushes (r15, r14, r13, r12).
                entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54],
                rip_relative: &[],
            },
            Function {
                rva: 0x15E_1170,
                // Three pushes and the frame's allocation.
                entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x60],
                rip_relative: &[],
            },
            // `gbuf_ring_1498FB580_create`: ring 1498FB580's three members
            // and nothing else; one caller. Its window opens in the game
            // tick and closes before the frame that names the member is
            // recorded.
            Function {
                rva: 0xCB_C970,
                // Three pushes and the frame's allocation.
                entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x50],
                rip_relative: &[],
            },
        ],
        object_rings: [
            // `gbuf_rec64_ring_create`: the rec64 ring's two members.
            Function {
                rva: 0xCB_BFE0,
                // Two pushes and the frame's allocation.
                entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x58],
                rip_relative: &[],
            },
        ],
        buffer_release: Function {
            rva: 0x4FA_FDB0,
            // A push and the frame's allocation.
            entry: &[0x56, 0x48, 0x83, 0xEC, 0x40],
            rip_relative: &[],
        },
        watched_rings: WatchedRings {
            // ymmword_147BE0328 (per-entity slots), g_gbuf_ring_14AB56208_q
            // (fire voxel records).
            rings: &[0x7BE_0328, 0xAB5_6208],
            thread_flags: 0x12D8,
            thread_mask: 6,
            // g_frame_game_tick_count, g_frame_tick_count_render_ptr.
            live_counter: 0xABC_E29C,
            snapshot_counter: 0xABC_E2A8,
        },
    }),
    viewports: Some(Viewports {
        // g_frame_viewports_q; g_frame_render_thread +0x58 and +0x5C, as
        // pass_postfx_chain_q picks between them.
        table: 0xA94_BBB0,
        record: 0x730,
        index: [0xA21_0D10, 0xA21_0D14],
        thread_flags: 0x12D8,
        thread_mask: 0x26,
        camera: 0xC0,
        perspective: 0x6D0,
    }),
    subrender: Some(&crate::subrender::SUBRENDER),
    capacities: Some(Capacities {
        wc_heap: [(0x618_6268, 0x4FD0_0000), (0x618_62B8, 0x8970_0000)],
        wc_heap_allocator: 0x71C_2808,
        // Four pushes and the frame's allocation.
        wc_heap_alloc: Function {
            rva: 0x221_A620,
            entry: &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x28],
            rip_relative: &[],
        },
        // Three pushes and the frame's allocation.
        wc_heap_free: Function { rva: 0x53E_A000, entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20], rip_relative: &[] },
        alias_pages: [(0x1D4_88AC, 0xB8, 0x1290), (0x1D4_88B1, 0xBE, 0x2C60)],
        alias_page_table: 0x75E_AEE0,
        alias_page_table_uses: [
            (0x247_3FA1, [0x4C, 0x8D, 0x1D]),
            (0x247_4079, [0x4C, 0x8D, 0x1D]),
            (0x247_40EC, [0x4C, 0x8D, 0x1D]),
            (0x5EB_278D, [0x4C, 0x8D, 0x05]),
        ],
    }),
    // push rsi, rdi, rbp, rbx; sub rsp, 28h; mov ebp, [r8+4]; mov rdi, r8.
    range_allocator: Some(RangeAllocator {
        slot_ensure: Function {
            rva: 0xBC_0380,
            entry: &[0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x41, 0x8B, 0x68, 0x04, 0x4C, 0x89, 0xC7],
            rip_relative: &[],
        },
        lock_object: 0x76B_8E70,
        lock: 0x4B40,
        unlock: 0x4D9_DAB0,
        // cmp word [908F030h], cx; je short (the free node's head check).
        is_free_node_head: Load {
            rva: 0xAD_52DB,
            old: &[0x66, 0x39, 0x0D, 0x4E, 0x9D, 0x5B, 0x08, 0x74, 0x0A],
            new: &[0x66, 0x39, 0x0D, 0x4E, 0x9D, 0x5B, 0x08, 0x76, 0x0A],
        },
        capacity: 0x908_F01C,
        watermark: 0x908_F02E,
        head_a: 0x908_F030,
        head_b: 0x908_F032,
    }),
    record_set_guard: Some(RecordSetGuard {
        pusher: Function {
            rva: 0x04E4_E010,
            // push r14; push rsi; push rdi; push rbx; sub rsp, 0x28.
            entry: &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x28],
            rip_relative: &[],
        },
        kill: 0x04E4_E790,
        compact: 0x0529_6600,
        checks: &[
            (
                0x04E4_E010,
                &[
                    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x4D, 0x89, 0xCE, 0x4C, 0x89,
                    0xC3, 0x41, 0xB0, 0x1A, 0x41, 0xB1, 0x20, 0x48, 0x89, 0xCE, 0xE8, 0x63, 0x4D, 0xF5,
                    0xFF,
                ],
                "type-0x1a pusher",
            ),
            (
                0x04E4_E790,
                &[
                    0x56, 0x48, 0x83, 0xEC, 0x20, 0x0F, 0xB7, 0x41, 0x0C, 0xA9, 0x00, 0x10, 0x00, 0x00,
                    0x75, 0x1A, 0x25, 0xFF, 0xEF, 0x00, 0x00, 0xC7, 0x41, 0x08, 0x00, 0x00, 0x00, 0x00,
                    0xC6, 0x41, 0x0F, 0x00, 0x66, 0x89, 0x41, 0x0C,
                ],
                "record kill",
            ),
            (0x04E4_E7BA, &[0x48, 0x89, 0xCE, 0xE8, 0xDE, 0x34, 0xF8, 0xFF], "record kill release call"),
            (
                0x0529_6600,
                &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x18],
                "record-set compact",
            ),
            (0x04DA_2EAC, &[0x49, 0x89, 0x5E, 0x08, 0x66, 0x41, 0x89, 0x7E, 0x28], "grow 16-bit cap store"),
            (0x04E4_E59E, &[0x80, 0xFB, 0x1A, 0x74, 0xB8], "dedup type-0x1a exemption"),
            (0x04E4_DF49, &[0xE8, 0xC2, 0x00, 0x00, 0x00], "type-0x1a pusher call site"),
        ],
    }),
    upscaler_mode: Some(UpscalerMode {
        pick: Function {
            rva: 0x7E_93F0,
            // The frame's allocation and the compare of the caps' guard
            // byte, RIP-relative (an 8-bit immediate after it).
            entry: &[0x48, 0x83, 0xEC, 0x28, 0x80, 0x3D, 0x6D, 0xF0, 0x3A, 0x07, 0x00],
            rip_relative: &[6],
        },
        caps: 0x7B9_846C,
        render_size: Function {
            rva: 0x28E_F680,
            // push r14, rsi, rdi, rbx.
            entry: &[0x41, 0x56, 0x56, 0x57, 0x53],
            rip_relative: &[],
        },
        reset_sizes: Function {
            rva: 0x261_92A0,
            // push rsi; sub rsp, 0x210.
            entry: &[0x56, 0x48, 0x81, 0xEC, 0x10, 0x02, 0x00, 0x00],
            rip_relative: &[],
        },
        // vmovss xmm0, [rcx+0x90].
        own_render_size: Function { rva: 0x7E_9440, entry: &[0xC5, 0xFA, 0x10, 0x81, 0x90, 0x00, 0x00, 0x00], rip_relative: &[] },
        // vmovss xmm1, [rcx+0x94].
        own_resolve_size: Function { rva: 0x7E_9380, entry: &[0xC5, 0xFA, 0x10, 0x89, 0x94, 0x00, 0x00, 0x00], rip_relative: &[] },
        reset_request: 0x75D_E420,
    }),
    // sub rsp, 28h; mov dl, 1.
    bvh_alloc: Some(Function { rva: 0x56A_BF90, entry: &[0x48, 0x83, 0xEC, 0x28, 0xB2, 0x01], rip_relative: &[] }),
    // A push and the frame's allocation.
    bvh_free: Some(Function { rva: 0xBF_AFB0, entry: &[0x56, 0x48, 0x83, 0xEC, 0x20], rip_relative: &[] }),
    bvh_arena: Some(0x842_0808),
    bvh_alloc_fail: Some(0x840_DB20),
    // mov rax, rcx; sub rax, [the pool's base], RIP-relative.
    view_pool_free: Some(Function {
        rva: 0x4FB_0580,
        entry: &[0x48, 0x89, 0xC8, 0x48, 0x2B, 0x05, 0x5E, 0x6F, 0x63, 0x02],
        rip_relative: &[6],
    }),
    // test r8d, r8d; jz short (compared only: the function is replaced, not
    // run).
    stream_band: Some(Function { rva: 0x4F5_0520, entry: &[0x45, 0x85, 0xC0, 0x74, 0x2C], rip_relative: &[] }),
    settings: Some(SettingsManager {
        apply: Function {
            rva: 0x1D7_0C40,
            // push r15, r14, r13, r12, rsi, rdi, rbp, rbx.
            entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53],
            rip_relative: &[],
        },
        // push rsi; sub rsp, 20h.
        update: Function { rva: 0xCA_B420, entry: &[0x56, 0x48, 0x83, 0xEC, 0x20], rip_relative: &[] },
        // mov edx, [rcx+840h]; mov al, 1.
        needs_update: Function { rva: 0x4F_6C90, entry: &[0x8B, 0x91, 0x40, 0x08, 0x00, 0x00, 0xB0, 0x01], rip_relative: &[] },
        current_at: 0x848,
        pending_flag_at: 0x2488,
        restart_flag_at: 0x248B,
        set_slot: 0x40,
    }),
    // The world LOD scale (a f32, reset to 1.0 at +0x1df504d and zeroed at
    // +0x5c7c855) and the metres global it is made into. The latter is
    // never clobbered: the hold does not write it.
    lod_scale: Some(LodScale { scale: 0x0A15_E200, metres: 0x06B5_20B0 }),
    copy_back: Some(CopyBack {
        // push rsi, rdi, rbx; sub rsp, 20h.
        view_init: Function { rva: 0x1FE_2E30, entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20], rip_relative: &[] },
        // push r15, r14, rsi, rdi, rbp, rbx.
        views_setup: Function { rva: 0x4F4_1850, entry: &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53], rip_relative: &[] },
        // push rsi, rdi; sub rsp, 38h.
        target_create: Function { rva: 0x291_3410, entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38], rip_relative: &[] },
        // sub rsp, 28h; movsxd rax, [rip+disp] (never run again: its
        // displacement needs no fixing).
        targets_a_clear: Function {
            rva: 0x5EB_EA10,
            entry: &[0x48, 0x83, 0xEC, 0x28, 0x48, 0x63, 0x05, 0xBD, 0x57, 0x7F, 0x01],
            rip_relative: &[],
        },
        // push rsi, rdi, rbx; sub rsp, 30h.
        copy_from_texture: Function { rva: 0x97_9650, entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30], rip_relative: &[] },
        // push rsi; sub rsp, 20h.
        free_copy_dest: Function { rva: 0x1F7_9130, entry: &[0x56, 0x48, 0x83, 0xEC, 0x20], rip_relative: &[] },
        // push rsi, rdi, rbx; sub rsp, 30h.
        query_item_create: Function { rva: 0x292_60E0, entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30], rip_relative: &[] },
        query_read: CallSite { rva: 0x149_1356, bytes: [0xE8, 0xE5, 0x15, 0xB4, 0x03] },
        calls: CopyBackCalls {
            bits_per_element: 0x4D9_F3C0,
            thread_id: 0x63F0,
            uav_target_create: 0x291_34E0,
            uav_target_create_square: 0x291_34B0,
            query_item_buffer: 0x1FB_66C0,
            fill_watersystemheightmap: 0xB_4760,
            fill_heightmap_bc7: 0xB_46E0,
            fill_rgba8_256x128: 0xB_4670,
            gpu_address: 0x4EC_C8F0,
            cmdlist_begin: 0x18_8430,
            free: 0x4D9_C130,
        },
        globals: CopyBackGlobals {
            region_map_layout: 0x7EC_8940,
            views: [0x7ED_03D0, 0x7EC_8950, 0x7ED_0410],
            query_sampler: 0x7EC_8678,
            query_scale: 0xA91_D740,
            context_list: 0x1_27C8,
            context_begin: 0x1_2780,
            tls_thread_id: 0x1438,
            tls_thread_id_set: 0x1440,
        },
        // push r15, r14, r13, r12.
        region_sample: Function { rva: 0x51D_CFF0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54], rip_relative: &[] },
        // push r14, rsi, rdi, rbp, rbx.
        set_b_sample: Function { rva: 0x4_7640, entry: &[0x41, 0x56, 0x56, 0x57, 0x55, 0x53], rip_relative: &[] },
        set_b: WaterSetB {
            slot: 0x7B9_9A38,
            kinds: [(0x7B9_96B0, 0x40, 1), (0x7B9_9770, 0x78, 2), (0x7B9_98D8, 0x40, 1)],
            record: 0x38,
            pointers: [0x10, 0x28],
            written: 0x30,
        },
        // push r15, r14, r13.
        set_a_sample: Function { rva: 0x124_E100, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        set_a_pointers: &[0x20, 0x38, 0x60, 0x78, 0xA0, 0xB8],
    }),
    mip_counts: Some(MipCounts {
        // push r15, r14, r13.
        add_entry: Function { rva: 0xF_CFB0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        // push rsi; push rdi; and ecx, 0FFFh.
        eligible: Function { rva: 0xF_CF00, entry: &[0x56, 0x57, 0x81, 0xE1, 0xFF, 0x0F, 0x00, 0x00], rip_relative: &[] },
        // push r15, r14, r13.
        lower_caps: Function { rva: 0x3E4_5000, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        // push r15, r14, r13.
        expire: Function { rva: 0x4E4_63F0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        // push rsi; sub rsp, 20h.
        release: Function { rva: 0x4E3_AF50, entry: &[0x56, 0x48, 0x83, 0xEC, 0x20], rip_relative: &[] },
        // push r14, rsi, rdi, rbp.
        record_init: Function { rva: 0x51A_C1F0, entry: &[0x41, 0x56, 0x56, 0x57, 0x55], rip_relative: &[] },
        // push r15, r14, rsi, rdi.
        set_band: Function { rva: 0x4DA_C230, entry: &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57], rip_relative: &[] },
        slots: 0x9C3_E108,
        classes: 0x9C3_E1D0,
        limits: 0x9C3_E1C0,
        starved: 0x98D_26D0,
        pressure: 0x98C_C2A6,
        reserve: 0x98C_C298,
        used: 0x98D_26D8,
        budget: 0x9C3_E060,
        step: 0xAB5_D020,
        view: 0x712_8818,
        scales: 0x712_8834,
        mip_bias: 0x75B_3120,
        motion: 0x98D_7800,
    }),
    video_planes: Some(VideoPlanes {
        // push rsi, rdi, rbx; sub rsp, 20h.
        writeback: Function { rva: 0x532_F140, entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20], rip_relative: &[] },
        no_textures_at: 408,
        state_at: 452,
        playing: 9,
        set_at: 108,
        sets_at: 112,
        set_stride: 80,
        plane_stride: 16,
        sets: 3,
        planes: 5,
    }),
    heap_events: Some(HeapEvents {
        // lea rax, [rdx+rcx-1].
        writeback: Function { rva: 0x4E4_B670, entry: &[0x48, 0x8D, 0x44, 0x0A, 0xFF], rip_relative: &[] },
        // movzx eax, byte [rip+...] (a buffer index), RIP-relative.
        flip: Function { rva: 0x267_84B0, entry: &[0x0F, 0xB6, 0x05, 0x4D, 0x5E, 0x13, 0x05], rip_relative: &[3] },
        // push r15, r14, r13.
        enqueue_lists: Function { rva: 0x2A_42D0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        // push r15, r14, r13.
        enqueue_batch: Function { rva: 0x60_7530, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        // push r15, r14, r13.
        discard_batch: Function { rva: 0x1F_6130, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        // push r15, r14, rsi.
        kick: Function { rva: 0x5_7300, entry: &[0x41, 0x57, 0x41, 0x56, 0x56], rip_relative: &[] },
        // push r15, r14, rsi.
        kick_async: Function { rva: 0x9_4460, entry: &[0x41, 0x57, 0x41, 0x56, 0x56], rip_relative: &[] },
        // push rsi, rbx; sub rsp, 28h.
        end_phase_submit: Function { rva: 0x6_0780, entry: &[0x56, 0x53, 0x48, 0x83, 0xEC, 0x28], rip_relative: &[] },
        // push r15, r14, r13.
        material_create: Function { rva: 0x4F9_66A0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        // push r15, r14, r13.
        material_set_param: Function { rva: 0x4F9_6890, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        // push r15, r14, r12.
        material_copy_param: Function { rva: 0x128_08C0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54], rip_relative: &[] },
        // push r15, r14, r12.
        material_set_texture: Function { rva: 0x4F6_69B0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54], rip_relative: &[] },
        // push rbp, r15, r14.
        material_rebuild_textures: Function { rva: 0x249_A790, entry: &[0x55, 0x41, 0x57, 0x41, 0x56], rip_relative: &[] },
        // push r15, r14, r13.
        material_bind: Function { rva: 0x4DA_8BD0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        // push r15, r14, r13.
        hit_record: Function { rva: 0x4EE_0570, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        hit_table_at: 64,
        // push r14, rsi, rdi, rbx.
        record_rebuild: Function { rva: 0x4F3_F640, entry: &[0x41, 0x56, 0x56, 0x57, 0x53], rip_relative: &[] },
        // push r15, r14, r13.
        drawpacket_build: Function { rva: 0x35A_3B80, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        // push r15, r14, r13.
        view_finish: Function { rva: 0x3_1890, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        view_items: ViewItems {
            view_at: 0x184,
            lists: 0x856_3F08,
            list_stride: 16,
            count_at: 4,
            entries_at: 8,
            entry: 24,
            entry_entity_at: 8,
            skip_at: 0x33C,
            skip_bit: 4,
            item_count_at: 0x2B0,
            items_at: 0x160,
            items_most: 23,
            item_key_at: 0xA0,
            view_shift: 25,
            sub_shift: 23,
            sub_mask: 3,
            lod_lists_at: 0x28,
            lods: 4,
            list_entry: 4,
            record_count_at: 32,
            map: 0x876_FC48,
            map_group: 0x90,
            entry_object_at: 0,
            pool_at: 0x30,
            pools: 0xABB_E7C0,
            pool_stride_at: 8,
            pool_generations_at: 0x28,
        },
        frame_heaps: FrameHeapGlobals {
            base: 0x77A_E310,
            state: 0x77A_E340,
            buffers: 0x77A_E1D0,
            buffer_stride: 0x18,
            buffer_slots: 3,
            sizes: 0x77A_E260,
            counts: 0x77A_E280,
            written_back: [1, 2, 3],
            cards: [4],
            gpupool: 0x77A_E390,
            gpupool_size: 0x77A_E398,
        },
        transient: TransientPages {
            pool_base: 0x75D_F1B8,
            pool_size: 0x75D_F1D0,
            page_count: 0x75D_F1C8,
            page_size: 0x75D_F1CC,
            batch_entries_at: 0x58,
            entry_next_at: 0x70,
            entry_freed_at: 0x68,
            page_next_at: 0x38,
            page_memory_at: 0x10,
            entry_taken_at: 0x60,
            page_next_taken_at: 0x30,
            page_at: 0x88,
            cursor_at: 0x90,
            left_at: 0x98,
            trim: 0x80,
            context_cmdbuf_at: 0x1_2780,
            submit_flag_at: 0xC,
            submit_flag: 1,
        },
        materials: MaterialInstances {
            handles_at: 0x30,
            handle: 16,
            stamp_at: 8,
            block_count_at: 0,
            block_sizes_at: 24,
            params_at: 80,
            param_stride: 16,
            param_block_at: 8,
            param_kind_at: 12,
            param_constant: 3,
            table_slots_at: 3325,
            table_slot: 4,
            view_index_base: 0xA94_3AA8,
            bind_root_at: 0,
            bind_view_at: 1,
            bind_textures_at: 2,
            no_root_constant: 0xFF,
        },
        record_pool: RecordPool {
            rebuild_at: 16,
            index_mask: 0x3F_FFFF,
            pool: 0x8F2_37C8,
            records_at: 16,
            stride_at: 32,
            record: 48,
            // The allocator `sub_144F3FAD0` (+0x4F3_FAD0) tests the low 17
            // bits of Q+0x18 against 0x1FFFF and returns 0 when they match.
            free_at: 0x18,
            free_mask: 0x1_FFFF,
            free_end: 0x1_FFFF,
        },
        draw_record_at: 0x60,
        draw_record: 92,
    }),
    rain_height_range: Some(RainHeightRange {
        // push rsi, rdi; sub rsp, 38h.
        prepare: Function { rva: 0x200_E050, entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38], rip_relative: &[] },
        reads: [
            CallSite { rva: 0x359_DEFD, bytes: [0xE8, 0x2E, 0xB5, 0xC0, 0xFD] },
            CallSite { rva: 0x359_DF10, bytes: [0xE8, 0x1B, 0xB5, 0xC0, 0xFD] },
        ],
        range_at: 0xF50,
    }),
    speech: Some(Speech {
        // push r15, r14, r13 / push r15, r14, r12 / push r14, rsi, rdi, rbp, rbx.
        line_play: Function { rva: 0x1AA_9BB0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        prepare_sound: Function { rva: 0x2A9_B810, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54], rip_relative: &[] },
        prepare_with_dsp: Function { rva: 0x2A9_C100, entry: &[0x41, 0x56, 0x56, 0x57, 0x55, 0x53], rip_relative: &[] },
    }),
    audio_mix_unlock: Some(AudioMixUnlock {
        // je title+0x526_7CFB (the epilogue and ret that skip the unlock).
        rva: 0x526_7747,
        bytes: [0x0F, 0x84, 0xAE, 0x05, 0x00, 0x00],
        // mov rcx, rdi; add rsp, 468h; pop rbx, rbp, rdi, rsi, r12, r13,
        // r14, r15; vzeroupper; jmp title+0x4D9_DAB0 (the unlock).
        tail: 0x526_7C7F,
        tail_bytes: [
            0x48, 0x89, 0xF9, 0x48, 0x81, 0xC4, 0x68, 0x04, 0x00, 0x00, 0x5B, 0x5D, 0x5F, 0x5E, 0x41, 0x5C, 0x41, 0x5D,
            0x41, 0x5E, 0x41, 0x5F, 0xC5, 0xF8, 0x77, 0xE9, 0x13, 0x5E, 0xB3, 0xFF,
        ],
        // push rsi, rdi, rbx; sub rsp, 20h.
        no_output: Function { rva: 0x5A6_5430, entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20], rip_relative: &[] },
    }),
    radio_state: Some(RadioState { object: 0xAB5_CDF8, vtable: 0x61D_A110, station: 0xF60, on: 0x1000, vehicle: 0xF90 }),
    radio_menu: Some(RadioMenu {
        list: 0x40,
        count: 0x840,
        wheel: 0x964,
        changed: 0x978,
        rows: 0x8,
        row_count: 0x10,
        station_size: 0x670,
        station_asset: 0x360,
        station_sound: 0x8,
        station_links: &[(0x0, 0x0), (0x18, 0x20), (0x190, 0x198), (0x268, 0x270)],
        station_cleared: &[(0x20, 0x120), (0x350, 0x360), (0x368, 0x3A0), (0x3E7, 0x60A)],
        station_set: &[
            (0x8, 0xFFFF, 2),
            (0x14, 0, 4),
            (0x330, 0xFFFF_FFFF, 8),
            (0x338, 0, 4),
            (0x340, 0x7F, 8),
            (0x348, 0x7F, 8),
            (0x3A0, 0xBFF0_0000_0000_0000, 8),
            (0x61C, 0xFFFF_FFFF, 4),
        ],
        asset_room: 0x400,
        asset_end: &[(0, 0x10), (2, 0xA0), (3, 0xAA), (4, 0xAA)],
        asset_end_from: 12,
        asset_hash: 0x8,
        asset_cleared: &[(0x18, 0x40)],
        asset_songs: 0x40,
        asset_songs_past: 0x48,
        asset_set: &[(0x14, 0xFFFF_FFFF), (0x2C, 0xFFFF_FFFF), (0x38, 0), (0x3C, 0)],
        template: 0xA7E5_57A1,
        donor_row: 0xFD09_4486,
        donor_text: 0x6C6E_7C4A,
        // sub rsp, 28h; test rcx, rcx (called, not detoured).
        emitter: 0x64_3E10,
        emitter_station: 0x1C0,
        emitter_state: 0x38C,
        playing: 2,
        wave_vtable: 0x65F_4E20,
        generate: 0x3_4EB0,
        mix: 0xA92_3120,
        mix_buffers: 0x28,
        engine: 0xA92_4088,
        mix_tick: 0x1548,
        wave_slots: 0x8,
        wave_sound: 0x34,
        wave_channels: 0x78,
        wave_headroom: 0xEC,
        // push rsi; sub rsp, 50h (both helpers).
        title_key: Function { rva: 0x4C0_BBD0, entry: &[0x56, 0x48, 0x83, 0xEC, 0x50], rip_relative: &[] },
        artist_key: Function { rva: 0x4C0_BD00, entry: &[0x56, 0x48, 0x83, 0xEC, 0x50], rip_relative: &[] },
        // push r15; push r14; push r13.
        text_lookup: Function { rva: 0x375_80D0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        icon: Some(WheelIcon {
            // The donor station's icon as read when the method was proven: taken when the
            // donor row's own key cannot be (unknown to the registry, or shown by another row).
            key: 0x718D_C4E9_1203_7335,
            // push rsi; sub rsp, 20h; mov rax, gs:[58h] (in memory the loader's call of its TLS
            // thunk once it redirected the title's loads; compared with that too).
            lookup: Function {
                rva: 0x4F6_6960,
                entry: &[0x56, 0x48, 0x83, 0xEC, 0x20, 0x65, 0x48, 0x8B, 0x04, 0x25, 0x58, 0x00, 0x00, 0x00],
                rip_relative: &[],
            },
            slot_index: 6,
            slots: 0x9C3_E108,
            // jmp to the creation (a thunk).
            create: Function { rva: 0x520_4E60, entry: &[0xE9, 0x4B, 0x70, 0x14, 0xFB], rip_relative: &[] },
            // sub rsp, 28h; mov eax, r8d; mov [rsp+20h], r9b.
            d3d_desc: Function {
                rva: 0xC4_B010,
                entry: &[0x48, 0x83, 0xEC, 0x28, 0x44, 0x89, 0xC0, 0x44, 0x88, 0x4C, 0x24, 0x20],
                rip_relative: &[],
            },
            layout_word: 11,
            linear: 0x100,
            // xor r8d, r8d; xor ecx, ecx; lea edx, [r8+2]; jmp.
            tls_init: Function { rva: 0x55D_B994, entry: &[0x45, 0x33, 0xC0, 0x33, 0xC9, 0x41, 0x8D, 0x50, 0x02, 0xE9], rip_relative: &[] },
            tls_index: 0x6E0_8B2C,
            desc: [0x00, 0x01, 0x00, 0x01, 0x01, 0x00, 0x01, 0x1C, 0x00, 0x00, 0x01, 0x00, 0x40, 0x00, 0x00, 0x00],
            bind: 8,
            side: 256,
            view: 0x28,
            view_record: 0x18,
            memory: 0x18,
        }),
    }),
    vehicle_wheels: Some(VehicleWheels {
        // push rsi; sub rsp, 20h; call (the pool's lookup).
        resolve: Function { rva: 0xD3_5050, entry: &[0x56, 0x48, 0x83, 0xEC, 0x20, 0xE8, 0x76, 0x22, 0x70, 0xFF], rip_relative: &[] },
        kind: 0xFA,
        kind_most: 8,
        part: 0x9C,
        // mov eax, ecx; and eax, 3E0000h; cmp eax, 40000h; jne; and ecx, 1FFFFh.
        wheels: Function {
            rva: 0x515_D910,
            entry: &[0x89, 0xC8, 0x25, 0x00, 0x00, 0x3E, 0x00, 0x3D, 0x00, 0x00, 0x04, 0x00, 0x75, 0x3A, 0x81, 0xE1, 0xFF, 0xFF, 0x01, 0x00],
            rip_relative: &[],
        },
        // mov r8d, edx; lea eax, [r8-1Eh]; cmp eax, 15h; ja; mov eax, eax; movzx eax, byte [rcx+rax+0C8h].
        wheel: Function {
            rva: 0x52E_B880,
            entry: &[0x41, 0x89, 0xD0, 0x41, 0x8D, 0x40, 0xE2, 0x83, 0xF8, 0x15, 0x77, 0x21, 0x89, 0xC0, 0x0F, 0xB6, 0x84, 0x01, 0xC8, 0x00, 0x00, 0x00],
            rip_relative: &[],
        },
        ids: [0x1E, 0x1F, 0x22, 0x23, 0x20, 0x21],
        tyre: 0x12E8,
        wheel_health: 0x1310,
        wheel_full: 1000.0,
        bend: 0x12AC,
    }),
    vehicle_gears: Some(VehicleGears {
        // mov eax, ecx; and eax, 3E0000h; cmp eax, 40000h; jne; and ecx, 1FFFFh;
        // imul ecx, [rip+..]; mov rax, [rip+..]; add ecx, 10h (the gearbox's column).
        gearbox: Function {
            rva: 0x505_6860,
            entry: &[
                0x89, 0xC8, 0x25, 0x00, 0x00, 0x3E, 0x00, 0x3D, 0x00, 0x00, 0x04, 0x00, 0x75, 0x3A, 0x81, 0xE1, 0xFF, 0xFF, 0x01, 0x00, 0x0F, 0xAF, 0x0D,
                0x69, 0x77, 0xB6, 0x05, 0x48, 0x8B, 0x05, 0x6E, 0x77, 0xB6, 0x05, 0x83, 0xC1, 0x10,
            ],
            rip_relative: &[23, 30],
        },
        gear: 0xD4,
        next: 0xDC,
        count: 0xE4,
        reverse: 0xF4,
        first: 0xF8,
    }),
    spatial_audio_init: Some(SpatialAudioInit {
        // push rbp; push r15; push r14; push r13; push r12; push rsi; push rdi; push rbx.
        init: Function {
            rva: 0x1E7_F580,
            entry: &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53],
            rip_relative: &[],
        },
        force_stereo_rva: 0x9AE_A534,
    }),
    first_person: Some(FirstPerson {
        // Call to `title+0x20B9640` inside `view_state::Update`, immediately before the native 1P toggle block.
        view_state_pre_toggle_call: 0x422_42BA,
        view_state_pre_toggle_target: 0x20B_9640,
        // Call to `title+0x417E80` inside `view_state::Update` that registers the camera-cycle prompt (`0xb36375c2`).
        register_prompt_call: 0x422_426F,
        register_prompt_target: 0x41_7E80,
        // `mov eax, 0x198` refusal in `CanActivate()` of the native 1P/3P prompt (`0x5596a781`).
        native_prompt_allow_patch: 0x36C_A407,
        // Call to `title+0xB2CB00` inside `camAnimPostFXBehavior::Update` (`title+0x4238A40`).
        cam_postfx_start_call: 0x423_8A7D,
        cam_postfx_start_target: 0xB2_CB00,
        prompt_mgr: 0xA9B_3E18,
        prompt_fired: 0x14_C9A0,
        dominant_director: 0x98C_14E8,
        gameplay_director: 0x99F_ECE8,
        set_view_mode: 0x571_1080,
        get_pref_dist: 0x6D_E5D0,
        apply_dist_mode: 0x571_0FC0,
        update_presets: 0x422_4500,
        view_state_layout: ViewStateLayout {
            suppress_owner_at: 0x30,
            suppress_flag_ptr_at: 0x38,
            mode_at: 0x98,
            override_target_at: 0xA8,
            suppress_frame_at: 0xD3,
            suspended_fp_at: 0xD4,
            override_active_at: 0xD6,
            pref_tp_at: 0xD8,
            ped_forbids_fp_at: 0xDE,
            user_toggled_at: 0xDF,
            use_pref_dist_at: 0xE8,
            director_override_at: 0xE9,
        },
    }),
    depth_of_field: Some(DepthOfField {
        // push rsi, rdi, rbx; sub rsp, 20h.
        update: Function { rva: 0x98_3660, entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20], rip_relative: &[] },
        // push r15, r14, rsi, rdi, rbx.
        focus_range: Function { rva: 0x1FB_3EE0, entry: &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53], rip_relative: &[] },
        // push r14, rsi, rdi, rbx.
        focus_planes: Function { rva: 0x9D_8300, entry: &[0x41, 0x56, 0x56, 0x57, 0x53], rip_relative: &[] },
        // mov rax, [rip+disp32] (the depth of field's renderer).
        bokeh_enabled: Function { rva: 0x1FB_3DD0, entry: &[0x48, 0x8B, 0x05, 0xF1, 0x05, 0xBE, 0x05], rip_relative: &[3] },
        focus_planes_enabled: Function {
            rva: 0x9D_8420,
            entry: &[0x48, 0x8B, 0x05, 0xA1, 0xBF, 0x1B, 0x07],
            rip_relative: &[3],
        },
        heads: [
            // The entry; mov ebx, [rcx+1B8h]; mov rsi, rcx; mov rdi, rdx; mov ecx, ebx; call; test al, al; je.
            &[
                0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x8B, 0x99, 0xB8, 0x01, 0x00, 0x00, 0x48, 0x89, 0xCE, 0x48,
                0x89, 0xD7, 0x89, 0xD9, 0xE8, 0xF6, 0x2A, 0x68, 0xFF, 0x84, 0xC0, 0x74, 0x1F,
            ],
            // The entry; sub rsp, 20h; mov rax, [rip+...].
            &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0x05, 0x7E, 0x86],
            // The entry; sub rsp, 78h; vmovaps [rsp+60h], xmm7.
            &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x78, 0xC5, 0xF8, 0x29, 0x7C, 0x24, 0x60, 0xC5],
            // The entry; mov cl, [rax+179h]; jmp.
            &[0x48, 0x8B, 0x05, 0xF1, 0x05, 0xBE, 0x05, 0x8A, 0x88, 0x79, 0x01, 0x00, 0x00, 0xE9, 0x8E, 0x1B],
            // The entry; mov cl, [rax+17Ah]; jmp.
            &[0x48, 0x8B, 0x05, 0xA1, 0xBF, 0x1B, 0x07, 0x8A, 0x88, 0x7A, 0x01, 0x00, 0x00, 0xE9, 0x3E, 0xD5],
        ],
        configured_mode_at: 0xA4,
        active_mode_at: 0x1B8,
        prepared_at: 0x278,
    }),
    population: Some(Population {
        // sub rsp, 48h; vmovaps [rsp+30h], xmm7.
        people_active: Function {
            rva: 0x4_0580,
            entry: &[0x48, 0x83, 0xEC, 0x48, 0xC5, 0xF8, 0x29, 0x7C, 0x24, 0x30],
            rip_relative: &[],
        },
        // vmovss xmm0, [rip+disp32] (each of the four leaves).
        people_density: Function {
            rva: 0x4ED_4F00,
            entry: &[0xC5, 0xFA, 0x10, 0x05, 0x78, 0x09, 0xF0, 0x01],
            rip_relative: &[4],
        },
        people_scenario_density: Function {
            rva: 0xE_9F40,
            entry: &[0xC5, 0xFA, 0x10, 0x05, 0x3C, 0xB9, 0xCE, 0x06],
            rip_relative: &[4],
        },
        cars_density: Function {
            rva: 0x513_F300,
            entry: &[0xC5, 0xFA, 0x10, 0x05, 0x0C, 0x8A, 0x36, 0x05],
            rip_relative: &[4],
        },
        cars_parked_density: Function {
            rva: 0x4F5_66A0,
            entry: &[0xC5, 0xFA, 0x10, 0x05, 0x78, 0x16, 0x55, 0x05],
            rip_relative: &[4],
        },
        heads: [
            // The entry; vmovaps [rsp+20h], xmm6.
            &[0x48, 0x83, 0xEC, 0x48, 0xC5, 0xF8, 0x29, 0x7C, 0x24, 0x30, 0xC5, 0xF8, 0x29, 0x74, 0x24, 0x20],
            // The entry; vmulss xmm0, xmm0, [rip+disp32] (each of the four).
            &[0xC5, 0xFA, 0x10, 0x05, 0x78, 0x09, 0xF0, 0x01, 0xC5, 0xFA, 0x59, 0x05, 0x60, 0x09, 0xF0, 0x01],
            &[0xC5, 0xFA, 0x10, 0x05, 0x3C, 0xB9, 0xCE, 0x06, 0xC5, 0xFA, 0x59, 0x05, 0x28, 0xB9, 0xCE, 0x06],
            &[0xC5, 0xFA, 0x10, 0x05, 0x0C, 0x8A, 0x36, 0x05, 0xC5, 0xFA, 0x59, 0x05, 0x1C, 0x8A, 0x36, 0x05],
            &[0xC5, 0xFA, 0x10, 0x05, 0x78, 0x16, 0x55, 0x05, 0xC5, 0xFA, 0x59, 0x05, 0x80, 0x16, 0x55, 0x05],
        ],
    }),
    frame_wait: Some(FrameWait {
        // mov rdx, [rdi]; cmp rdx, -1; je; test r14, r14; jne; cmp r12, rbp;
        // jne; sub rdx, rsi; test rdx, r13; je; call (the Sleep(0) helper);
        // mov rcx, r15; call; jmp back.
        loop_rva: 0x4FB_0C03,
        loop_bytes: &[
            0x48, 0x8B, 0x17, 0x48, 0x83, 0xFA, 0xFF, 0x74, 0x58, 0x4D, 0x85, 0xF6, 0x75, 0x69, 0x49, 0x39, 0xEC, 0x75,
            0x76, 0x48, 0x29, 0xF2, 0x4C, 0x85, 0xEA, 0x0F, 0x84, 0x19, 0xFF, 0xFF, 0xFF, 0xE8, 0x69, 0x02, 0x00, 0x00,
            0x4C, 0x89, 0xF9, 0xE8, 0x91, 0x94, 0x15, 0xFB, 0xEB, 0x9F,
        ],
        call_rva: 0x4FB_0C22,
    }),
    phase_jobs: Some(PhaseJobs {
        lock: 0x4E9_B640,
        unlock: 0x4E9_B630,
        queued: 0x9C3_BE50,
        slots: 0x80,
        full_checks: &[
            // `frame_run_render_phases` (title+0x43C_38A0), a barrier's null
            // per thread; the lock in rbx (r14 counts the threads).
            QueueFullCheck {
                rva: 0x43C_3B46,
                old: &[0x8B, 0x05, 0x04, 0x83, 0x87, 0x05, 0x3D, 0x80, 0x00, 0x00, 0x00, 0x0F, 0x84, 0xAE, 0x00, 0x00, 0x00],
                lock_in_rdi: false,
            },
            // `frame_run_render_phases`, a parallel phase's job (r14).
            QueueFullCheck {
                rva: 0x43C_3C7C,
                old: &[0x8B, 0x05, 0xCE, 0x81, 0x87, 0x05, 0x3D, 0x80, 0x00, 0x00, 0x00, 0x0F, 0x84, 0xA5, 0x03, 0x00, 0x00],
                lock_in_rdi: false,
            },
            // The recording threads' shutdown (title+0x43C_30F0), a null per
            // thread; the lock in rdi.
            QueueFullCheck {
                rva: 0x43C_3155,
                old: &[0x8B, 0x05, 0xF5, 0x8C, 0x87, 0x05, 0x3D, 0x80, 0x00, 0x00, 0x00, 0x0F, 0x84, 0xE3, 0x00, 0x00, 0x00],
                lock_in_rdi: true,
            },
        ],
    }),
    // mov rcx, [rbx+r13+0x188]; call getter; vmovaps xmm1, [rax];
    // vmovaps xmm2, [rax+0x10]; vcmpleps xmm0, xmm1, xmm2; vmovmskps eax,
    // xmm0; not al; test al, 7; jne +0x50E_73E6 (the next slot). The
    // getter: lea rax, [rcx+0x70]; ret.
    pool_bounds: Some(PoolBounds {
        call: CallSite { rva: 0x50E_7329, bytes: [0xE8, 0xE2, 0x02, 0x00, 0x00] },
        context_rva: 0x50E_7321,
        context: &[
            0x4A, 0x8B, 0x8C, 0x2B, 0x88, 0x01, 0x00, 0x00, 0xE8, 0xE2, 0x02, 0x00, 0x00, 0xC5, 0xF8, 0x28, 0x08, 0xC5,
            0xF8, 0x28, 0x50, 0x10, 0xC5, 0xF0, 0xC2, 0xC2, 0x02, 0xC5, 0xF8, 0x50, 0xC0, 0xF6, 0xD0, 0xA8, 0x07, 0x0F,
            0x85, 0x9C, 0x00, 0x00, 0x00,
        ],
        getter_rva: 0x50E_7610,
        getter: &[0x48, 0x8D, 0x41, 0x70, 0xC3],
    }),
    // push r15; push r14; push r13; push r12; push rsi; push rdi; push rbp;
    // push rbx; sub rsp, 0x48: its whole prologue (.pdata: 0x524_7960 to
    // 0x524_8167, prologue 16 bytes).
    fw_pool_worker: Some(Function {
        rva: 0x524_7960,
        entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x48],
        rip_relative: &[],
    }),
    // Each call: `mov r8d, <hash>; mov r9d, 1; mov rcx, [rax+8]; mov edx, [rax+10h]; call
    // lookup` (the `mov r8d` 0x13 bytes before the call). The lookup starts `test edx, edx; jz;
    // mov r10d, edx`. Read from the build's image.
    worker_pools: Some(WorkerPools {
        lookup_rva: 0x50C_EF40,
        lookup_start: &[0x85, 0xD2, 0x74, 0x2A, 0x41, 0x89],
        pools: [
            WorkerPool {
                call: CallSite { rva: 0x5AB_B940, bytes: [0xE8, 0xFB, 0x35, 0x61, 0xFF] },
                names_rva: 0x5AB_B92D,
                hash: 0x1EFC_75E3,
                global_rva: 0x98F_14D0,
                bytes: 0xC0,
            },
            WorkerPool {
                call: CallSite { rva: 0x5AB_BA40, bytes: [0xE8, 0xFB, 0x34, 0x61, 0xFF] },
                names_rva: 0x5AB_BA2D,
                hash: 0xDA79_3F18,
                global_rva: 0x98F_14D8,
                bytes: 0x220,
            },
            WorkerPool {
                call: CallSite { rva: 0x5AB_BE40, bytes: [0xE8, 0xFB, 0x30, 0x61, 0xFF] },
                names_rva: 0x5AB_BE2D,
                hash: 0x89FD_A7D2,
                global_rva: 0x98F_14E0,
                bytes: 0xE0,
            },
        ],
    }),
    // test bl, 1; jz back; int3; jmp short back (eb 94), at the end of the
    // watchdog's function (.pdata: 0x227_9A30 to 0x227_9DAD).
    stall_break: Some(0x227_9DAA),
    // From sixm (traidy2222), `docs/native-crash-guards.md`: checked there
    // against the disassembly of this build. The call's target:
    // 0x81_0BBE + 0x0475_5A22 = 0x4F6_65E0.
    world_unload: Some(WorldUnload {
        rva: 0x81_0BB0,
        bytes: &[
            0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x89, 0xCE, 0xE8, 0x22, 0x5A, 0x75, 0x04, 0x84, 0xC0, 0x75, 0x01, 0xCC,
        ],
        registered_rva: 0x4F6_65E0,
    }),
    // The `je`'s target: 0x33A_E930 + 0xA3 = 0x33A_E9D3.
    ground_check: Some(GroundCheck {
        rva: 0x33A_E923,
        bytes: &[
            0x0F, 0xB7, 0x5E, 0x1E, 0x66, 0x85, 0xDB, 0x0F, 0x84, 0xA3, 0x00, 0x00, 0x00, 0x80, 0xBC, 0x24, 0xD8, 0x00, 0x00,
            0x00, 0x00,
        ],
        none_rva: 0x33A_E9D3,
        none_bytes: &[0x66, 0x85, 0xDB, 0x0F, 0x95, 0xC0],
    }),
    frame_batch_take: Some(FrameBatchTake {
        pool: 0x99A_AD38,
        free_head: 0x20,
        free_index: 0x1_FFFF,
        free_none: 0x1_FFFE,
        // mov rcx, [rip+90B472Ah] (the pool); mov rax, [rcx+20h]; cmp eax, 1FFFEh;
        // je +0x8F67E7.
        retest: Load {
            rva: 0x8F_6607,
            old: &[
                0x48, 0x8B, 0x0D, 0x2A, 0x47, 0x0B, 0x09, 0x48, 0x8B, 0x41, 0x20, 0x3D, 0xFE, 0xFF, 0x01, 0x00, 0x0F, 0x84,
                0xCA, 0x01, 0x00, 0x00,
            ],
            new: &[],
        },
        breaks: 0x8F_67E7,
        empty_rsi: 0xFFFF_FFFF_0000_0000,
    }),
    // Checked against this build's code: the allocation in `+0x31E80`'s
    // function reads its pool's word at 0x3_1EE0 and breaks at 0x3_1F50.
    frame_pool_wait: Some(FramePoolWait {
        // int3; mov rcx, rbp; call
        breaks: Load { rva: 0x3_1F50, old: &[0xCC, 0x48, 0x89, 0xE9, 0xE8], new: &[] },
        // lea rax, [rip+777C459h] (the pools' words); mov r14, [rax+r12*8]
        state_read: Load {
            rva: 0x3_1EE0,
            old: &[0x48, 0x8D, 0x05, 0x59, 0xC4, 0x77, 0x07, 0x4E, 0x8B, 0x34, 0xE0],
            new: &[],
        },
        // test bpl, bpl; je +0x31FD5
        flag_test: Load { rva: 0x3_1EEB, old: &[0x40, 0x84, 0xED, 0x0F, 0x84, 0xE1, 0x00, 0x00, 0x00], new: &[] },
        goes_on: 0x3_1EF4,
        states: 0x77A_E340,
        pools: 6,
    }),
    // push r14; push rsi; push rdi; push rbp; push rbx.
    queue_put: Some(Function { rva: 0x24_25D0, entry: &[0x41, 0x56, 0x56, 0x57, 0x55, 0x53], rip_relative: &[] }),
    // Checked against the disassembly of this build: the first loop
    // 0xDA_B0C0..0xDA_B128 (`jb` back from its test at 0xDA_B11F), the
    // second 0xDA_B153..0xDA_B19D (its next child at 0xDA_B196).
    child_guard: Some(ChildGuard {
        // mov rax, [r15]; call [rax+28h]
        pass_on: SkipSite {
            rva: 0xDA_B0EE,
            bytes: &[0x49, 0x8B, 0x07, 0xFF, 0x50, 0x28],
            // mov eax, [rsi+16Ch]
            skip_rva: 0xDA_B11F,
            skip_bytes: &[0x8B, 0x86, 0x6C, 0x01, 0x00, 0x00],
        },
        // mov edx, 1D458290h
        ask: SkipSite {
            rva: 0xDA_B157,
            bytes: &[0xBA, 0x90, 0x82, 0x45, 0x1D],
            // add r15, 8
            skip_rva: 0xDA_B196,
            skip_bytes: &[0x49, 0x83, 0xC7, 0x08],
        },
    }),
}];

/// Byte offsets of fields inside the title's view-state object.
#[derive(Debug, Clone, Copy)]
pub struct ViewStateLayout {
    /// Non-null owner pointer guarding `suppress_flag_ptr_at`.
    pub suppress_owner_at: usize,
    /// Pointer to an external byte that suppresses first-person view when non-zero.
    pub suppress_flag_ptr_at: usize,
    /// Active view mode (`0` third person, `2` first person).
    pub mode_at: usize,
    /// Persistent override target view mode (`-1` none, `0` third person, `2` first person).
    pub override_target_at: usize,
    /// Per-frame first-person suppress byte cleared during view-state update.
    pub suppress_frame_at: usize,
    /// Non-zero when first-person view was dropped to third person and will auto-restore.
    pub suspended_fp_at: usize,
    /// Non-zero while a temporary view-mode override is active this frame.
    pub override_active_at: usize,
    /// Preferred third-person byte (`0` first-person preferred, `1` third-person preferred).
    pub pref_tp_at: usize,
    /// Non-zero when the current ped or vehicle state forbids first-person view.
    pub ped_forbids_fp_at: usize,
    /// Non-zero when the user toggled view mode on the current frame.
    pub user_toggled_at: usize,
    /// Non-zero when exiting first-person view restores the per-context third-person distance.
    pub use_pref_dist_at: usize,
    /// Non-zero while a special camera director overrides view-mode preference updates.
    pub director_override_at: usize,
}

/// The title's first-person view (`palmline_hle::firstperson`), driven through the
/// title's native `view_state::Update` transition path (`title+0x42240E0`)
/// instead of overwriting `view_mode` every frame from the camera selector.
/// Earlier failed approaches on this build: forcing the camera hash at the
/// camera switch (`title+0x1DBBD50`) or holding the director's `+0xBEB..+0xBEE`
/// first-person/phone flags (`+0xBEB` 1P-allowed, `+0xBEC` 1P-active) leaves
/// the camera at the hips, and `camFirstPersonOrFreeCam` (`title+0x3236360`)
/// ships no metadata.
///
/// Its field of view is not this hook's (issue #490): `palmline_hle::fov`
/// widens it, and the third-person one, where the viewport is made from
/// the camera frame.
#[derive(Debug, Clone, Copy)]
pub struct FirstPerson {
    /// RVA of the `call` inside `view_state::Update` immediately preceding the native 1P toggle block.
    pub view_state_pre_toggle_call: usize,
    /// RVA of the callee targeted by `view_state_pre_toggle_call` (`rcx` is `view_state *this`).
    pub view_state_pre_toggle_target: usize,
    /// RVA of the `call` inside `view_state::Update` that registers the camera prompt via `register_prompt_target`.
    pub register_prompt_call: usize,
    /// RVA of the prompt registration helper `RegisterPrompt(mgr, hash, ctx)` (`title+0x417E80`).
    pub register_prompt_target: usize,
    /// RVA of `mov eax, 0x198` inside the native 1P prompt's `CanActivate()`, patched to `mov eax, 1`.
    pub native_prompt_allow_patch: usize,
    /// RVA of the `call` inside `camAnimPostFXBehavior::Update` that queues camera transition PostFX.
    pub cam_postfx_start_call: usize,
    /// RVA of `AnimPostFX::Start(hash, layer, ...)` (`title+0xB2CB00`), no-op when `hash == 0`.
    pub cam_postfx_start_target: usize,
    /// RVA of the prompt manager global (`title+0xA9B3E18`; fired count at `+0xE94`, list at `+0xE98`).
    pub prompt_mgr: usize,
    /// RVA of `PromptFired(count, list, hash) -> u8` (`title+0x14C9A0`).
    pub prompt_fired: usize,
    /// RVA of the `camInterface::ms_DominantRenderedDirector` pointer global.
    pub dominant_director: usize,
    /// RVA of the `camInterface::ms_GameplayDirector` pointer global.
    pub gameplay_director: usize,
    /// `SetViewMode(view_state *this, u32 mode)` helper (`0` third person, `2` first person).
    pub set_view_mode: usize,
    /// `GetPreferredDistance(view_state *this) -> u32` helper for restoring third-person distance.
    pub get_pref_dist: usize,
    /// `ApplyDistanceMode(view_state *this, u32 dist, u32 fallback_ac)` helper.
    pub apply_dist_mode: usize,
    /// `UpdatePresets(view_state *this)` helper that refreshes view-mode preset slots.
    pub update_presets: usize,
    pub view_state_layout: ViewStateLayout,
}

/// The title's depth of field, which the layer's `depth_of_field` option
/// switches off and on while the title runs (`palmline_hle::dof`): five of
/// its functions, all detoured or none. While the option is on, each runs as
/// it was; off, each takes the title's own way to no depth of field.
///
/// From Nesyth's ReVictory-RT (GPL-3.0), Nesyth/ReVictory-RT at 75cc47a,
/// `crates/victory-loader/src/postfx.rs`: the five functions, their first
/// bytes, the three fields of the effect's object and what each does are
/// its reading; the bytes were compared again with build 1.0.2.1's
/// executable, read only.
#[derive(Debug, Clone, Copy)]
pub struct DepthOfField {
    /// `DoF::Update(dof, ctx)`, once a frame on the effect's object. Off,
    /// the hook clears the object's active mode and its prepared flag first,
    /// which closes every gate of the bokeh, adaptive and simple forms; on
    /// again, it gives the active mode the configured one back, once.
    pub update: Function,
    /// `DoF::ComputeFocusRange(in, ctx, near, far, active)`: the thin lens's
    /// near and far focus planes, worked out whatever the active mode. Off,
    /// the three outputs are zeroed and nothing else runs.
    pub focus_range: Function,
    /// `DoF::PushFocusPlanes(in, flag, state, ctx)`: hands the focus planes
    /// on, whatever the active mode. Off, it is called with no `in`, which
    /// is its own way to reset and return.
    pub focus_planes: Function,
    /// `DoF::IsBokehEnabled()`, the render thread's gate of the bokeh form
    /// in the post-processing. Off, it answers 0.
    pub bokeh_enabled: Function,
    /// `DoF::IsFocusPlanesEnabled()`, the gate of the focus-plane form.
    /// Off, it answers 0.
    pub focus_planes_enabled: Function,
    /// The first bytes of the five, in the order above, as ReVictory-RT
    /// checks them: longer than what the detours displace, and all compared
    /// with the image before any of the five is placed.
    pub heads: [&'static [u8]; 5],
    /// In the effect's object: its configured mode (u32), its active mode
    /// (u32), and the flag that it is prepared for this frame (u8).
    pub configured_mode_at: usize,
    pub active_mode_at: usize,
    pub prepared_at: usize,
}

impl DepthOfField {
    /// The five functions, in the order of [`DepthOfField::heads`].
    pub fn functions(&self) -> [Function; 5] {
        [self.update, self.focus_range, self.focus_planes, self.bokeh_enabled, self.focus_planes_enabled]
    }
}

/// The title's population density, which the layer's `fps_mode` option
/// lowers while the title runs (`palmline_hle::population`): five functions
/// that take no arguments and return a float in `xmm0`, all detoured or
/// none. While the option is off, each runs as it was; on, what each
/// returns is multiplied by a share.
///
/// From ByBogdy's victory-bogdy (GPL-3.0-or-later), ByBogdy/victory-bogdy at
/// 154884c, `crates/bogdy-game/src/hooks.rs` (`Population`): the five
/// functions and their first bytes are its reading; the bytes, and that none
/// of the five reads an argument (the first only calls two functions of its
/// own and reads globals; the others are leaves of `vmovss`/`vmulss` on
/// globals and `ret`), were checked again with build 1.0.2.1's executable,
/// read only.
#[derive(Debug, Clone, Copy)]
pub struct Population {
    /// The share of the desired people the title keeps active, 0 to 1.
    pub people_active: Function,
    /// The density of people walking about.
    pub people_density: Function,
    /// The density of people at scenarios (benches, stalls, groups).
    pub people_scenario_density: Function,
    /// The density of cars on the roads.
    pub cars_density: Function,
    /// The density of parked cars.
    pub cars_parked_density: Function,
    /// The first bytes of the five, in the order above: longer than what
    /// the detours displace, and all compared with the image before any of
    /// the five is placed.
    pub heads: [&'static [u8]; 5],
}

impl Population {
    /// The five functions, in the order of [`Population::heads`]: the
    /// people's three, then the cars' two.
    pub fn functions(&self) -> [Function; 5] {
        [
            self.people_active,
            self.people_density,
            self.people_scenario_density,
            self.cars_density,
            self.cars_parked_density,
        ]
    }
}

/// The title's take of a frame batch context (issue #2989). Each parallel
/// batch of its job graph takes one of a fixed pool's contexts (three on
/// the Series S profile) in `+0x8F65B0`, which pops the pool's lock-free
/// free list and, when the list is empty, jumps to an `int3`: on the
/// console the pool never runs dry, under Proton it does (the pool is at
/// capacity most seconds of play, and a batch begun in a hitch finds it
/// empty while the contexts held come back within a few milliseconds). The
/// breakpoint is caught and the take sent back to test the list again once
/// a context is back (`palmline_loader::frame_batch_take`).
#[derive(Debug, Clone, Copy)]
pub struct FrameBatchTake {
    /// Offset in the image of the pointer to the pool, and in the pool of
    /// its free list's head (u64, changed with `lock cmpxchg`): the first
    /// free context's index in the `free_index` bits, `free_none` there
    /// when none is free.
    pub pool: usize,
    pub free_head: usize,
    pub free_index: u64,
    pub free_none: u64,
    /// The take's test of the head, from the load of the pool's pointer to
    /// the `je` to `breaks` (`old`, compared before the handler goes in;
    /// `new` unused): the take resumes at its first byte. Between the two
    /// only `rcx` and `rax` change.
    pub retest: Load,
    /// Offset in the image of the `int3` (padding after the take's tail
    /// jump), and `rsi` on the way from the test: `movabs rsi,
    /// 0xFFFFFFFF00000000` at `+0x8F65D6`, which `+0x8F6650` replaces with
    /// the contexts' storage. The take's other jump there (no storage, after
    /// a context was taken) has `rsi` 0, and is left alone.
    pub breaks: usize,
    pub empty_rsi: u64,
}

/// A frame pool's allocation (the title's six frame pools hand out memory
/// between a low and a high mark held in one word a pool, which the pools'
/// set-up at `+0xCC8570` writes first and each frame's start again). The
/// allocation reads its pool's word once (`r14`, by the pool's number in
/// `r12`) and, with no room, logs and breaks; a thread that allocates at the
/// start before the set-up on another thread wrote the word reads 0 and stops
/// the start there. The break is caught for exactly that case and the
/// allocation sent on behind its read once the word is written
/// (`palmline_loader::frame_pool_wait`).
#[derive(Debug, Clone, Copy)]
pub struct FramePoolWait {
    /// The `int3` and the bytes from it (compared before the handler goes
    /// in; `new` unused).
    pub breaks: Load,
    /// The read of the pool's word (RIP-relative to [`Self::states`]), then
    /// the test of the flag the path to the break went on by and its jump
    /// (compared; `new` unused): the allocation goes on at `goes_on`, right
    /// behind them, with the word in `r14`.
    pub state_read: Load,
    pub flag_test: Load,
    pub goes_on: usize,
    /// Offset in the image of the pools' words (u64 each, by pool number:
    /// the frame heaps' state, [`FrameHeapGlobals::state`]), and how many.
    pub states: usize,
    pub pools: u64,
}

/// The hooks of the build with this BLAKE3 hash, if we have any for it.
pub fn hooks(blake3_hex: &str) -> Option<&'static Hooks> {
    HOOKS.iter().find(|h| h.blake3.eq_ignore_ascii_case(blake3_hex))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pool scan's call lies in the code compared around it and names
    /// the getter compared, whose offset is the one the guard adds.
    #[test]
    fn the_pool_bounds_call_lies_in_its_context_and_names_the_getter() {
        let b = HOOKS[0].pool_bounds.expect("the retail build's pool scan");
        let at = b.call.rva - b.context_rva;
        assert_eq!(b.context[at..at + 5], b.call.bytes);
        assert_eq!(b.context[..at], [0x4A, 0x8B, 0x8C, 0x2B, 0x88, 0x01, 0x00, 0x00], "mov rcx, [rbx+r13+0x188]");
        let rel = i32::from_le_bytes(b.call.bytes[1..5].try_into().unwrap());
        assert_eq!((b.call.rva + 5).wrapping_add_signed(rel as isize), b.getter_rva);
        assert_eq!(b.getter, [0x48, 0x8D, 0x41, 0x70, 0xC3], "lea rax, [rcx+0x70]; ret");
        // The skip: jne rel32 to the next slot, the last six bytes.
        let jne = &b.context[b.context.len() - 6..];
        assert_eq!(jne[..2], [0x0F, 0x85]);
        let to = b.context_rva + b.context.len() + i32::from_le_bytes(jne[2..].try_into().unwrap()) as usize;
        assert_eq!(to, 0x50E_73E6);
    }

    /// Each worker pool's call names the lookup the table gives, and its `mov r8d` the pool's
    /// hash, 0x13 bytes before it.
    #[test]
    fn the_worker_pool_calls_name_the_lookup_and_their_hash() {
        let w = HOOKS[0].worker_pools.expect("the retail build's worker pools");
        for p in w.pools {
            assert_eq!(p.call.bytes[0], 0xE8);
            let rel = i32::from_le_bytes(p.call.bytes[1..5].try_into().unwrap());
            assert_eq!((p.call.rva + 5).wrapping_add_signed(rel as isize), w.lookup_rva);
            assert_eq!(p.call.rva - p.names_rva, 0x13);
        }
        let hashes: Vec<u32> = w.pools.iter().map(|p| p.hash).collect();
        assert_eq!(hashes, [0x1EFC_75E3, 0xDA79_3F18, 0x89FD_A7D2]);
    }

    /// The world teardown's call names the registry check the table gives,
    /// and its break follows the check's `jne +1`; the ground check's `je`
    /// lands on its own way out.
    #[test]
    fn the_null_guards_name_their_own_targets() {
        let w = HOOKS[0].world_unload.expect("the retail build's world teardown");
        assert_eq!(w.bytes[9], 0xE8, "call rel32");
        let rel = i32::from_le_bytes(w.bytes[10..14].try_into().unwrap());
        assert_eq!((w.rva + 14).wrapping_add_signed(rel as isize), w.registered_rva);
        assert_eq!(w.bytes[14..], [0x84, 0xC0, 0x75, 0x01, 0xCC]);
        let g = HOOKS[0].ground_check.expect("the retail build's ground check");
        assert_eq!(g.bytes[7..9], [0x0F, 0x84], "je rel32");
        let rel = i32::from_le_bytes(g.bytes[9..13].try_into().unwrap());
        assert_eq!((g.rva + 13).wrapping_add_signed(rel as isize), g.none_rva);
        assert_eq!(g.bytes.len(), 21);
    }

    /// The child guard's sites are whole instructions of five bytes or more
    /// (a call goes over them), and each way on lies behind its site.
    #[test]
    fn the_child_guard_sites_take_a_call() {
        let c = HOOKS[0].child_guard.expect("the retail build's child guard");
        for s in [c.pass_on, c.ask] {
            assert!(s.bytes.len() >= 5);
            assert!(s.skip_rva > s.rva + s.bytes.len());
            assert!(!s.skip_bytes.is_empty());
        }
        assert_eq!(c.pass_on.skip_rva - (c.pass_on.rva + 5), 0x2C);
        assert_eq!(c.ask.skip_rva - (c.ask.rva + 5), 0x3A);
    }

    /// Each full test of the render-phase ring is `mov eax, [queued]`,
    /// `cmp eax, <slots>`, `je rel32`, its load naming the table's count.
    #[test]
    fn the_phase_ring_full_checks_read_its_count() {
        for h in HOOKS {
            let Some(j) = h.phase_jobs else { continue };
            assert_eq!(j.full_checks.len(), 3);
            for c in j.full_checks {
                assert_eq!(c.old[..2], [0x8B, 0x05], "mov eax, [rip + disp32]");
                let disp = i32::from_le_bytes(c.old[2..6].try_into().unwrap()) as i64;
                assert_eq!(c.rva as i64 + 6 + disp, j.queued as i64, "the load reads the ring's count");
                assert_eq!(c.old[6], 0x3D, "cmp eax, imm32");
                assert_eq!(i32::from_le_bytes(c.old[7..11].try_into().unwrap()), j.slots);
                assert_eq!(c.old[11..13], [0x0F, 0x84], "je rel32");
            }
        }
    }

    /// The frame wait's call is a whole `call rel32` inside the loop's
    /// bytes.
    #[test]
    fn the_frame_wait_call_lies_in_its_loop() {
        for h in HOOKS {
            let Some(w) = h.frame_wait else { continue };
            let at = w.call_rva - w.loop_rva;
            assert!(at + 5 <= w.loop_bytes.len());
            assert_eq!(w.loop_bytes[at], 0xE8, "a call rel32");
        }
    }

    /// The early return's `je` is retargeted from the plain epilogue to the
    /// unlocking exit, and nothing else about the instruction changes.
    #[test]
    fn the_audio_mix_early_return_goes_to_the_unlocking_exit() {
        for h in HOOKS {
            let Some(p) = h.audio_mix_unlock else { continue };
            let next = p.rva as i64 + 6;
            let old = i32::from_le_bytes(p.bytes[2..].try_into().unwrap()) as i64;
            assert_eq!(p.bytes[..2], [0x0F, 0x84], "a je rel32");
            assert!(next + old > p.tail as i64, "the plain epilogue follows the unlocking exit");
            let new = p.patched().expect("in reach");
            assert_eq!(new[..2], [0x0F, 0x84]);
            let rel = i32::from_le_bytes(new[2..].try_into().unwrap()) as i64;
            assert_eq!(next + rel, p.tail as i64);
        }
        let p = hooks("b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93")
            .and_then(|h| h.audio_mix_unlock)
            .expect("the build's entry");
        assert_eq!(p.patched(), Some([0x0F, 0x84, 0x32, 0x05, 0x00, 0x00]));
    }

    #[test]
    fn spatial_audio_init_prologue_meets_detour_invariants() {
        for h in HOOKS {
            let Some(s) = h.spatial_audio_init else { continue };
            assert!(
                (5..=19).contains(&s.init.entry.len()),
                "detour prologue length must be in 5..=19, got {}",
                s.init.entry.len()
            );
            assert!(
                s.init.rip_relative.is_empty(),
                "spatial_audio_init prologue must have no RIP-relative operands"
            );
            assert_ne!(s.force_stereo_rva, 0, "force_stereo_rva must be non-zero");
        }
        let s = hooks("b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93")
            .and_then(|h| h.spatial_audio_init)
            .expect("1.0.2.1 spatial_audio_init entry");
        assert_eq!(s.init.rva, 0x1E7_F580);
        assert_eq!(
            s.init.entry,
            &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53]
        );
        assert_eq!(s.force_stereo_rva, 0x9AE_A534);
    }

    /// Each detour displaces whole instructions at the start of the bytes
    /// that are compared, and the two gates load the same pointer.
    #[test]
    fn the_depth_of_field_entries_lie_in_their_heads() {
        for h in HOOKS {
            let Some(d) = h.depth_of_field else { continue };
            for (f, head) in d.functions().iter().zip(d.heads) {
                assert!((5..=19).contains(&f.entry.len()), "title+{:#x}", f.rva);
                assert!(head.starts_with(f.entry), "title+{:#x}", f.rva);
                assert!(f.rip_relative.iter().all(|&at| at + 4 <= f.entry.len()));
            }
            let loads = [d.bokeh_enabled, d.focus_planes_enabled].map(|f| {
                let disp = i32::from_le_bytes(f.entry[3..7].try_into().unwrap());
                (f.rva + 7).wrapping_add_signed(disp as isize)
            });
            assert_eq!(loads[0], loads[1]);
        }
        let d = hooks("b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93")
            .and_then(|h| h.depth_of_field)
            .expect("the build's entry");
        // The renderer's pointer, as ReVictory-RT names it.
        let disp = i32::from_le_bytes(d.bokeh_enabled.entry[3..7].try_into().unwrap());
        assert_eq!((d.bokeh_enabled.rva + 7).wrapping_add_signed(disp as isize), 0x7B9_43C8);
        // The update reads the active mode first.
        assert_eq!(d.heads[0][7..13], [0x8B, 0x99, 0xB8, 0x01, 0x00, 0x00]);
        assert_eq!(d.active_mode_at, 0x1B8);
    }

    /// Each detour displaces whole instructions at the start of the bytes
    /// that are compared; the four leaves' loads and multiplies are
    /// RIP-relative.
    #[test]
    fn the_population_entries_lie_in_their_heads() {
        for h in HOOKS {
            let Some(p) = h.population else { continue };
            for (f, head) in p.functions().iter().zip(p.heads) {
                assert!((5..=19).contains(&f.entry.len()), "title+{:#x}", f.rva);
                assert!(head.starts_with(f.entry), "title+{:#x}", f.rva);
                assert!(f.rip_relative.iter().all(|&at| at + 4 <= f.entry.len()));
            }
            for f in &p.functions()[1..] {
                // vmovss xmm0, [rip+disp32], then vmulss xmm0, xmm0, [rip+disp32].
                assert_eq!(f.entry[..4], [0xC5, 0xFA, 0x10, 0x05], "title+{:#x}", f.rva);
                assert_eq!(f.rip_relative, &[4]);
            }
        }
        let p = hooks("b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93")
            .and_then(|h| h.population)
            .expect("the build's entry");
        // The two people's leaves read neighbouring globals.
        let target = |f: Function| (f.rva + 8).wrapping_add_signed(i32::from_le_bytes(f.entry[4..8].try_into().unwrap()) as isize);
        assert_eq!(target(p.people_density), 0x6DD_5880);
        assert_eq!(target(p.people_scenario_density), 0x6DD_5884);
    }

    /// The queue put's detour displaces five pushes, whole instructions with
    /// no displacement, and no other hook of the build starts in them.
    #[test]
    fn the_queue_puts_entry_is_its_five_pushes() {
        let h = &HOOKS[0];
        let put = h.queue_put.expect("the retail build's queue put");
        // push r14; push rsi; push rdi; push rbp; push rbx.
        assert_eq!(put.entry, &[0x41, 0x56, 0x56, 0x57, 0x55, 0x53]);
        assert!((5..=19).contains(&put.entry.len()) && put.rip_relative.is_empty());
        let others = [h.fence_wait.map(|f| f.wait), h.file_device, h.ingame_tick, h.post_frame_token, h.render_phases_create, h.bvh_alloc, h.bvh_free, h.view_pool_free, h.stream_band, h.fw_pool_worker];
        for f in others.into_iter().flatten() {
            assert!(f.rva + f.entry.len() <= put.rva || put.rva + put.entry.len() <= f.rva, "title+{:#x}", f.rva);
        }
    }

    /// The pool wait's code lies as its fields say: the read of the word is
    /// RIP-relative to the pools' words (the frame heaps' state), the flag's
    /// test follows it and the allocation goes on right behind them, a short
    /// way before its break.
    #[test]
    fn the_frame_pool_wait_reads_the_frame_heaps_state_and_goes_on_behind_its_test() {
        let h = &HOOKS[0];
        let w = h.frame_pool_wait.expect("the retail build's frame pool wait");
        let read = w.state_read.old;
        assert_eq!(&read[..3], &[0x48, 0x8D, 0x05], "lea rax, [rip+disp32]");
        let disp = i32::from_le_bytes(read[3..7].try_into().unwrap()) as isize;
        assert_eq!((w.state_read.rva + 7).wrapping_add_signed(disp), w.states);
        assert_eq!(w.states, h.heap_events.expect("the retail build's heap events").frame_heaps.state);
        assert_eq!(&read[7..], &[0x4E, 0x8B, 0x34, 0xE0], "mov r14, [rax+r12*8]");
        assert_eq!(w.flag_test.rva, w.state_read.rva + read.len());
        assert_eq!(w.goes_on, w.flag_test.rva + w.flag_test.old.len());
        assert!(w.goes_on < w.breaks.rva && w.breaks.rva - w.goes_on < 0x80);
        assert_eq!(w.breaks.old[0], 0xCC);
    }

    #[test]
    fn retail_render_phases_include_decoded_labels_in_sorted_order() {
        let phases = hooks("b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93")
            .and_then(|h| h.render_phases.as_ref())
            .expect("build 1.0.2.1 render phases");
        assert!(phases.names.contains(&(36, "sky and environment prepass")));
        assert!(phases.names.contains(&(67, "g-buffer, opaque")));
        assert!(phases.names.contains(&(78, "g-buffer, ray-tracing structures")));
        for pair in phases.names.windows(2) {
            assert!(pair[0].0 < pair[1].0, "phase IDs must stay strictly sorted and unique");
        }
    }
}
