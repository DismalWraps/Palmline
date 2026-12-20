//! Buffers whose card memory follows their use: ray tracing's structure memory and positions'
//! pool (`crate::rt`) and the buffers of streamed geometry's pieces (`crate::pieces`), named by
//! addresses that must not change but used in a part of their size.
//!
//! A [`Sparse`] is a D3D12 reserved buffer (`CreateReservedResource`): its address range is its
//! whole size, and card memory is mapped into it chunk by chunk, a chunk a whole number of
//! 64 KiB tiles (`ID3D12CommandQueue::UpdateTileMappings`, whose ranges count "in tiles (not
//! bytes)"; a reserved resource may "have tiles from multiple heaps"). The memory of a chunk is
//! a piece of a heap of `crate::heaps` (kind `Card`, [`crate::heaps::Tiles`]), counted in the
//! memory account (`crate::hostmem`, the pool of the buffer's [`Class`]) while the chunk holds
//! it and back in the heaps when it does not. A buffer's layout is row-major, reserved or not, so its bytes
//! are where a whole buffer's are.
//!
//! Reserved resources need tiled resources tier 1 (`D3D12_FEATURE_D3D12_OPTIONS`); below it
//! they "cannot be used, not even for buffers". There, or where the creation fails,
//! [`Sparse::new`] makes nothing and the caller makes the buffer whole.
//!
//! "Mappings start off all NULL when a resource is initially created", and on tier 1 "GPU
//! reads or writes to NULL mappings are undefined": nothing may touch a chunk that is not
//! mapped. So what uses bytes of a buffer holds a [`Span`] of them ([`Sparse::span`]): each
//! chunk it touches counts one more user, and a chunk with no memory takes its piece then, at
//! the call, so that a want of heap memory is known where the work can still be refused. The
//! span's drop counts the users down. A chunk is unmapped (no memory), taken (its piece, the
//! mapping not yet on a queue) or mapped. A taken chunk whose users go to none gives its piece
//! back at once: nothing on a queue maps it. A mapped chunk with no user for [`IDLE_US`] is
//! unmapped: a structure freed and another built in its place a frame later costs no queue
//! operation.
//!
//! Acceleration structures (the ray-tracing specification, "Acceleration structure memory
//! restrictions"): "if a tile is ever mapped into an ASB and a non-ASB simultaneously ... this
//! is an error", so a piece is in one buffer at a time: it goes back to the heaps only after
//! its mapping to NULL has run ([`send`]), and a buffer that ends maps its chunks to NULL
//! before its pieces go. "Mapping a tile into or out of an acceleration structure invalidates
//! that tile's contents": a chunk is mapped before the first build into it, and unmapped only
//! with no user, so with no structure that lies in it.
//!
//! The queue operations ([`send`], from `Host::submit` beside the layer's other sends, ahead of
//! the submission's lists and under the submission lock): every taken chunk is mapped, on the
//! graphics queue, the send marked so that every compute submission from here on goes behind
//! it; every chunk to be unmapped is mapped to NULL there, behind every compute flight in the
//! air, and its piece goes back once the submission has finished (`crate::host::retire`). All
//! of a buffer's mappings go to the one queue, so they run in the order they were decided. A
//! span taken while a list is recorded has its chunks mapped at the start of the next
//! submission, whichever it is, ahead of that submission's lists; the list is submitted then or
//! later, behind the mapping in the graphics queue's order or by the compute queue's wait for
//! the sends.
//!
//! The pieces' buffers ([`Class::Geometry`]) are written from the copy queue (a piece's bytes
//! going up, `Host::pieces_send`), which nothing above orders against the graphics queue. So
//! every send that maps a chunk of theirs is followed by a signal of a fence of its own on the
//! graphics queue (`Host::geometry_tiles_sent`), and the copy queue waits for it before the
//! copies of that submission or any later one (`Host::copies_behind_tiles`): a copy into a
//! piece runs with the piece's chunks mapped. An idle chunk's unmapping, of a buffer still
//! alive, is followed by the same signal: the copy queue goes on writing the buffer's other
//! chunks, and D3D12 calls a change of a resource's tile mappings while another queue writes
//! the resource a race (message 1047), as for a mapping. No piece's bytes need that wait: a
//! chunk is unmapped only when no piece holds it, and one a piece takes after that is mapped
//! anew, behind the unmapping on the same queue. A copy queued for a piece released since
//! may run with its chunk unmapped, and is dropped there: such a buffer is reserved only from
//! tier 2, where "writes to NULL mappings are discarded" and reads of them give zeros (a read
//! rounded up past a piece's end may reach a chunk with no memory).
//!
//! `PALMLINE_RT_DEFER_UNMAP` ([`Defer`], default [`DEFER_DEFAULT`]: `never`): when the chunks
//! of ray tracing's buffers (the structure memory and the positions' pool) are mapped to NULL.
//! With `never`, an idle chunk of theirs stays mapped while its buffer lives, and a buffer that
//! ended maps its chunks to NULL only once every submission started when it ended has finished
//! and [`DEFER_FRAMES`] frames have begun since: no tile is taken out of a structure while the
//! title plays. Tiles of ray tracing's buffers mapped to NULL while the card still read them
//! lost the device in about one start in two (a capture: 20 chunks of the structure memory
//! mapped to NULL 25 ms before the device was found removed); unmapping them later, after the
//! fence and some frames, still lost it at the first batch of unmappings, so it is the
//! unmapping itself and not its moment; with no unmapping in play, ten starts of ten and
//! half-hour sessions ran clean. With `1` (or a number of frames from 2) an idle chunk is
//! unmapped after [`IDLE_US`] as before, but also only after that fence and those frames, and
//! an ended buffer waits the same; `0` is the behaviour above. The pieces' buffers are not
//! concerned.
//!
//! Lock order: [`SPARSE`] is taken under any of `crate::rt`'s locks (a span dropped with a
//! structure's record, a range of the positions' pool, what a top level holds or what a heap
//! slot shows, under the lock of what held it) and under `crate::pieces`' state (a piece's
//! span taken and dropped), never before one; under it only the heaps'
//! lock is taken (a chunk's piece taken or given back), and under that the list of what was
//! made (`crate::made`, a new heap). The submission lock is held around
//! [`send`] and never taken under [`SPARSE`]; nothing is retired under it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

/// D3D12's tile.
const TILE: u64 = D3D12_TILED_RESOURCE_TILE_SIZE_IN_BYTES as u64;

/// How long a mapped chunk stands with no user before it is unmapped, in microseconds.
const IDLE_US: u64 = 2_000_000;

/// What a buffer is for, for the counts.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Class {
    /// The positions' pool.
    Positions = 0,
    /// The title's structure memory.
    Structures = 1,
    /// The buffers of streamed geometry's pieces.
    Geometry = 2,
}

/// How many [`Class`]es there are.
const CLASSES: usize = 3;

impl Class {
    /// The pool of the memory account its chunks' memory is counted in.
    fn pool(self) -> crate::hostmem::Pool {
        match self {
            Class::Positions | Class::Structures => crate::hostmem::Pool::RayTracing,
            Class::Geometry => crate::hostmem::Pool::Geometry,
        }
    }

    /// The least tiled resources tier a buffer of it is reserved at: where nothing touches a
    /// chunk that is not mapped, the first; where a read or a late write may (module comment,
    /// the pieces' buffers), the second.
    fn tier(self) -> i32 {
        match self {
            Class::Positions | Class::Structures => D3D12_TILED_RESOURCES_TIER_1.0,
            Class::Geometry => D3D12_TILED_RESOURCES_TIER_2.0,
        }
    }

    /// Ray tracing's: what `PALMLINE_RT_DEFER_UNMAP` holds ([`Defer`]).
    fn rt(self) -> bool {
        matches!(self, Class::Positions | Class::Structures)
    }
}

/// [`Sparse::heap_kind`] of a buffer of `class` mapped in chunks of `chunk` bytes: streamed
/// geometry's small card chunks (`crate::pieces::SMALL_CARD_CHUNK`, which only a small card's
/// buffers are made with) lie in heaps of their own (`crate::heaps::Kind::Geometry`), so the few
/// a piece holds for a while keep none of the card's buffer heaps from emptying.
fn heap_kind_of(class: Class, chunk: u64) -> crate::heaps::Kind {
    if class == Class::Geometry && chunk == crate::pieces::SMALL_CARD_CHUNK {
        crate::heaps::Kind::Geometry
    } else {
        crate::heaps::Kind::Card
    }
}

/// `PALMLINE_RT_DEFER_UNMAP` (module comment): when a chunk of ray tracing's buffers is mapped
/// to NULL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Defer {
    /// `0` (or another off word): idle for [`IDLE_US`]; an ended buffer's at the next [`send`].
    Off,
    /// `1` (or a number of frames from 2): besides that, once every submission started when the
    /// chunk's last user went (or its buffer ended) has finished, and `frames` frames later.
    After { frames: u64 },
    /// `never`: an idle chunk stays mapped while its buffer lives; an ended buffer's chunks go
    /// as with `1`.
    Never,
}

/// The frames a chunk of ray tracing's buffers waits besides the fence ([`Defer::After`] with
/// `1`, and an ended buffer with [`Defer::Never`]).
const DEFER_FRAMES: u64 = 4;

/// `PALMLINE_RT_DEFER_UNMAP` unset or empty.
const DEFER_DEFAULT: Defer = Defer::Never;

/// [`Defer`] of the switch's value; `None` where it chooses nothing (unset or empty, or only
/// whitespace): [`DEFER_DEFAULT`] then.
fn defer_of(value: Option<&str>) -> Option<Defer> {
    let value = value.map(|v| v.trim().trim_matches('"').trim().to_ascii_lowercase());
    match value.as_deref() {
        None | Some("") => None,
        Some("0" | "off" | "false" | "no") => Some(Defer::Off),
        Some("never") => Some(Defer::Never),
        Some(v) => Some(match v.parse::<u64>() {
            Ok(frames) if frames >= 2 => Defer::After { frames },
            _ => Defer::After { frames: DEFER_FRAMES },
        }),
    }
}

/// `PALMLINE_RT_DEFER_UNMAP`, read once: the mode, and whether the variable chose it.
fn defer_read() -> (Defer, bool) {
    static MODE: std::sync::OnceLock<(Defer, bool)> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match defer_of(std::env::var("PALMLINE_RT_DEFER_UNMAP").ok().as_deref()) {
        Some(mode) => (mode, true),
        None => (DEFER_DEFAULT, false),
    })
}

/// [`defer_read`]'s mode.
fn defer() -> Defer {
    defer_read().0
}

/// Says `PALMLINE_RT_DEFER_UNMAP`'s mode once, at ray tracing's first buffer; `tier` is the
/// device's tiled resources tier as [`tier`] gives it (0 where the buffers are made whole).
fn say_defer(tier: i32) {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        let (mode, set) = defer_read();
        let what = match mode {
            Defer::Off => format!("unmapped after {} ms with no user", IDLE_US / 1000),
            Defer::After { frames } => format!(
                "unmapped after {} ms with no user, once the submissions started then have finished and {frames} frames later",
                IDLE_US / 1000
            ),
            Defer::Never => format!(
                "kept mapped while their buffer lives; an ended buffer's unmapped once its submissions have finished and \
                 {DEFER_FRAMES} frames later"
            ),
        };
        tracing::info!(
            mode = ?mode,
            from = if set { "PALMLINE_RT_DEFER_UNMAP" } else { "default" },
            whole = tier < D3D12_TILED_RESOURCES_TIER_1.0,
            "ray tracing: idle chunks of the structure memory and the positions' pool are {what}"
        );
    });
}

impl Defer {
    /// Whether a ray-tracing chunk whose last user went (or whose buffer ended) when `started`
    /// submissions had started, at frame `frame`, may be mapped to NULL now that `finished`
    /// have finished, at frame `now`.
    fn ready(self, (started, frame): (u64, u64), finished: u64, now: u64) -> bool {
        let frames = match self {
            Defer::Off => return true,
            Defer::After { frames } => frames,
            Defer::Never => DEFER_FRAMES,
        };
        finished >= started && now >= frame.saturating_add(frames)
    }
}

/// Unmappings of ray tracing's chunks `PALMLINE_RT_DEFER_UNMAP` held back at a [`send`], since
/// the start.
static DEFERRED: AtomicU64 = AtomicU64::new(0);

/// A reserved buffer, mapped where it is used. Its memory is let go when the last holder drops
/// it: the owner and every [`Span`] of it.
pub(crate) struct Sparse {
    id: u64,
    resource: ID3D12Resource,
    width: u64,
    /// A chunk's bytes: whole tiles.
    chunk: u64,
    class: Class,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Sparse {}
// SAFETY: as above.
unsafe impl Sync for Sparse {}

/// Chunks `first` to `last` of a [`Sparse`] in use: mapped from the next submission on, and not
/// unmapped while the span is held.
pub(crate) struct Span {
    sparse: Arc<Sparse>,
    first: u32,
    last: u32,
}

/// A chunk with memory: its users, its piece, whether its mapping was sent, and since when it
/// has had no user (the time its last user went, in [`crate::host::now_us`]'s microseconds).
struct Chunk {
    users: u32,
    tiles: crate::heaps::Tiles,
    mapped: bool,
    idle_at: Option<u64>,
    /// (`PALMLINE_RT_DEFER_UNMAP`) When its last user went: the submissions started then
    /// ([`crate::host::started`]) and the frame ([`crate::frame::current`]).
    released: (u64, u64),
}

/// A buffer alive, by its id: its chunks with memory, by index. `dead`: its owner and spans are
/// gone; its mapped chunks are mapped to NULL at the next [`send`], then it goes.
struct Entry {
    resource: ID3D12Resource,
    chunk: u64,
    width: u64,
    class: Class,
    chunks: BTreeMap<u32, Chunk>,
    dead: bool,
    /// (`PALMLINE_RT_DEFER_UNMAP`) When it ended, as [`Chunk::released`].
    dead_at: (u64, u64),
}

/// The buffers alive and the work for the next [`send`]: chunks taken (to be mapped), chunks
/// whose last user went (by that time, oldest first; one used again since is passed over), and
/// buffers ended with chunks mapped.
struct Registry {
    buffers: BTreeMap<u64, Entry>,
    next: u64,
    to_map: BTreeSet<(u64, u32)>,
    idle: VecDeque<(u64, u64, u32)>,
    dead: Vec<u64>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Registry {}

static SPARSE: Mutex<Registry> =
    Mutex::new(Registry { buffers: BTreeMap::new(), next: 0, to_map: BTreeSet::new(), idle: VecDeque::new(), dead: Vec::new() });

fn registry() -> std::sync::MutexGuard<'static, Registry> {
    SPARSE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether [`send`] has work: set under [`SPARSE`]'s lock, read without it.
static PENDING: AtomicBool = AtomicBool::new(false);

/// The device's tiled resources tier, asked once (-1: not yet).
static TIER: AtomicI32 = AtomicI32::new(-1);

/// Per [`Class`]: reserved buffers alive, their bytes, bytes of chunks with memory, chunks
/// mapped; buffers made whole in place of reserved ones and spans refused for want of heap
/// memory, since the start; chunks mapped and unmapped since the last report.
static BUFFERS: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static RESERVED: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static HELD: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static MAPPED: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static WHOLE: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static REFUSED: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static MAPS: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static UNMAPS: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];

/// Whether `PALMLINE_WINE_NO_SPARSE`'s value `value` asks for no reserved
/// buffers: any value other than `0` (the only off word this variable
/// documents) once its surrounding whitespace is gone -- which cmd keeps,
/// so `set PALMLINE_WINE_NO_SPARSE=0 && ...` stores `"0 "` and must still undo
/// the workaround. `None` -- unset, or not text, which `env::var` reports
/// as `Err` too and the caller folds into `None` -- is the caller's
/// `default` (on Wine, except on an AMD card), as before: trimming touches
/// only the readable value.
fn wine_no_sparse(value: Option<&str>, default: bool) -> bool {
    match value {
        Some(v) => v.trim() != "0",
        None => default,
    }
}

/// The device's tiled resources tier (0 where it is not known).
fn tier(device: &ID3D12Device) -> i32 {
    let known = TIER.load(Ordering::Relaxed);
    if known >= 0 {
        return known;
    }
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut options).cast(), size_of_val(&options) as u32)
    };
    let mut tier = if asked.is_ok() { options.TiledResourcesTier.0 } else { 0 };
    // `PALMLINE_RT_WHOLE`: the buffers are made whole whatever the device has, for a frame
    // capture: a replay builds the structures again in buffers it maps itself, and one of a
    // capture with reserved buffers stopped the card in a structure build (NVIDIA Nsight
    // Graphics 2026.4 under Proton; whether the mappings are why is not shown).
    // `PALMLINE_WINE_NO_SPARSE` (on by default under Wine; `=0` turns it off): no reserved
    // buffers. A session on an RTX 5070 Ti (driver 620.73, Proton + vkd3d) ended with the
    // whole PC down, the kernel saying `intermapRegisterDmaMapping: Failed to insert new
    // mapping node` and `gpu_vaspace.c:1846/4155` asserts: the GPU virtual address space
    // map/unmap paths that vkd3d's sparse binding (UpdateTileMappings -> vkQueueBindSparse)
    // drives at every chunk map/unmap. Whole buffers take no such path.
    let no_sparse = wine_no_sparse(
        std::env::var("PALMLINE_WINE_NO_SPARSE").ok().as_deref(),
        crate::host::on_wine() && !crate::host::host().is_some_and(|h| h.is_amd()),
    );
    // Read `PALMLINE_RT_WHOLE` before either early return below: behind them
    // it was never read (and never warned on an unknown word) when the
    // tier was below 1.0 or `no_sparse` already made the buffers whole.
    let rt_whole = palmline_core::switch::on("PALMLINE_RT_WHOLE");
    if tier >= D3D12_TILED_RESOURCES_TIER_1.0 && no_sparse {
        tracing::warn!(
            tier,
            "PALMLINE_WINE_NO_SPARSE: no reserved buffers (NVIDIA GPU VA mapping crash under Wine); ray tracing's \
             structure memory, positions' pool and streamed geometry's buffers are made whole (PALMLINE_WINE_NO_SPARSE=0 to undo)"
        );
        tier = 0;
        TIER.store(tier, Ordering::Relaxed);
        return tier;
    }
    if tier >= D3D12_TILED_RESOURCES_TIER_1.0 && rt_whole {
        tracing::info!(
            tier,
            "PALMLINE_RT_WHOLE: ray tracing's structure memory and positions' pool are made whole although the host \
             device has tiled resources"
        );
        tier = 0;
        TIER.store(tier, Ordering::Relaxed);
        return tier;
    }
    TIER.store(tier, Ordering::Relaxed);
    if tier < D3D12_TILED_RESOURCES_TIER_1.0 {
        tracing::warn!(
            tier,
            "no tiled resources on the host device: ray tracing's structure memory and positions' pool and the buffers of \
             streamed geometry are made whole"
        );
    } else {
        tracing::info!(
            tier,
            "tiled resources on the host device: ray tracing's structure memory and positions' pool are reserved buffers, \
             mapped where they are used; the buffers of streamed geometry too from tier 2"
        );
    }
    tier
}

/// A buffer of `class` was made whole where a reserved one was asked for (counted).
pub(crate) fn whole(class: Class) {
    WHOLE[class as usize].fetch_add(1, Ordering::Relaxed);
}

/// Round a non-empty byte width up to whole chunks without overflowing.
fn round_up_to_chunk(size: u64, chunk: u64) -> Option<u64> {
    if chunk == 0 {
        return None;
    }
    let size = size.max(1);
    let remainder = size % chunk;
    if remainder == 0 {
        Some(size)
    } else {
        size.checked_add(chunk - remainder)
    }
}

/// The inclusive chunk range touched by a byte span, clamped to the buffer.
fn span_chunks(width: u64, chunk: u64, at: u64, len: u64) -> Option<(u32, u32)> {
    if chunk == 0 || at >= width {
        return None;
    }
    // A zero-length use still holds the byte at `at`. Saturation makes an
    // oversized range cover the remaining buffer instead of wrapping back
    // to an earlier chunk.
    let end = at.saturating_add(len.max(1)).min(width);
    Some(((at / chunk) as u32, ((end - 1) / chunk) as u32))
}

/// Dedicated VRAM threshold for committing streamed geometry buffers whole:
/// 14 GiB.
///
/// Using 14 GiB instead of an exact `16 << 30` includes 16 GB GPUs whose
/// driver/OS reserves a few dozen MiB (for example, cards reporting ~16,064 to
/// 16,338 MiB instead of 16,384 MiB), while keeping 8–12 GB GPUs on sparse
/// tile-mapped buffers.
const GEOMETRY_WHOLE_VRAM: u64 = 14 << 30;

/// Whether an adapter with `dedicated_vram` bytes has enough dedicated VRAM to
/// commit streamed geometry buffers whole instead of tile-mapping them.
#[inline]
fn geometry_whole_fits(dedicated_vram: u64) -> bool {
    dedicated_vram >= GEOMETRY_WHOLE_VRAM
}

impl Sparse {
    /// A reserved buffer of `size` bytes (on `chunk`, whole tiles) starting in `state`, with
    /// unordered access, nothing mapped. `None` below the tiled resources tier its class needs
    /// ([`Class::tier`]), for streamed geometry on GPUs with at least 14 GiB dedicated VRAM, or
    /// where it cannot be made (said once): the caller makes the buffer whole.
    pub(crate) fn new(size: u64, chunk: u64, state: D3D12_RESOURCE_STATES, class: Class) -> Option<Arc<Sparse>> {
        let host = crate::host::host()?;
        // Streamed geometry on a card with >= 14 GiB dedicated VRAM: commit
        // whole in VRAM instead of tile-mapping. Each `UpdateTileMappings` on
        // the graphics queue stalls the copy queue (`Host::copies_behind_tiles`),
        // causing streaming hitches; `pieces` commits a DEFAULT VRAM buffer
        // whole when `None` is returned (zero system RAM commit).
        if class == Class::Geometry {
            let vram = host.adapter_memory();
            if geometry_whole_fits(vram) {
                static SAID: std::sync::Once = std::sync::Once::new();
                SAID.call_once(|| {
                    tracing::info!(
                        vram_mb = vram >> 20,
                        "streamed geometry: buffers committed whole in VRAM, not tile-mapped \
                         (dedicated VRAM >= 14 GiB)"
                    );
                });
                return None;
            }
        }
        let tier = tier(&host.device);
        if class.rt() {
            say_defer(tier);
        }
        if tier < class.tier() || chunk == 0 || !chunk.is_multiple_of(TILE) {
            return None;
        }
        let width = round_up_to_chunk(size, chunk)?;
        if width / chunk > u64::from(u32::MAX) {
            return None;
        }
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: width,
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
        let r = unsafe { host.device.CreateReservedResource(&desc, state, None, &mut made) };
        let Some(resource) = r.as_ref().ok().and(made) else {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(error = ?r.err(), size, "a reserved buffer could not be made: made whole instead (said once)");
            });
            return None;
        };
        let id = {
            let mut r = registry();
            let id = r.next;
            r.next += 1;
            r.buffers.insert(
                id,
                Entry {
                    resource: resource.clone(),
                    chunk,
                    width,
                    class,
                    chunks: BTreeMap::new(),
                    dead: false,
                    dead_at: (0, 0),
                },
            );
            id
        };
        BUFFERS[class as usize].fetch_add(1, Ordering::Relaxed);
        RESERVED[class as usize].fetch_add(width, Ordering::Relaxed);
        Some(Arc::new(Sparse { id, resource, width, chunk, class }))
    }

    /// The buffer (its width the size asked for, on its chunk).
    pub(crate) fn resource(&self) -> &ID3D12Resource {
        &self.resource
    }

    /// The heaps its chunks' memory is taken from: streamed geometry's chunks of a small card
    /// (`crate::pieces::SMALL_CARD_CHUNK`) from heaps of their own, the rest from the card's
    /// buffer heaps.
    fn heap_kind(&self) -> crate::heaps::Kind {
        heap_kind_of(self.class, self.chunk)
    }

    /// A span of the `len` bytes at `at` (from its start): every chunk they touch counts a user
    /// more, and one with no memory takes a piece of a heap now. `None` (counted, said once)
    /// where a piece cannot be had: nothing is taken. `None` too for bytes past its end (not
    /// reached: its users' ranges lie in it).
    pub(crate) fn span(self: &Arc<Self>, at: u64, len: u64) -> Option<Span> {
        let (first, last) = span_chunks(self.width, self.chunk, at, len)?;
        let host = crate::host::host()?;
        let mut r = registry();
        let Registry { buffers, to_map, .. } = &mut *r;
        let entry = buffers.get_mut(&self.id)?;
        for c in first..=last {
            if let Some(k) = entry.chunks.get_mut(&c) {
                k.users += 1;
                k.idle_at = None;
                continue;
            }
            match crate::heaps::tiles(&host.device, self.heap_kind(), self.class.pool(), self.chunk) {
                Some(tiles) => {
                    entry.chunks.insert(c, Chunk { users: 1, tiles, mapped: false, idle_at: None, released: (0, 0) });
                    to_map.insert((self.id, c));
                    HELD[self.class as usize].fetch_add(self.chunk, Ordering::Relaxed);
                }
                None => {
                    if c > first {
                        release(&mut r, self.id, first, c - 1);
                    }
                    REFUSED[self.class as usize].fetch_add(1, Ordering::Relaxed);
                    static SAID: std::sync::Once = std::sync::Once::new();
                    SAID.call_once(|| {
                        tracing::warn!(
                            bytes = self.chunk,
                            "no heap memory for a chunk of a reserved buffer: what would use it is refused (said once, \
                             counted)"
                        );
                    });
                    return None;
                }
            }
        }
        if !r.to_map.is_empty() {
            PENDING.store(true, Ordering::Release);
        }
        Some(Span { sparse: self.clone(), first, last })
    }
}

impl Drop for Sparse {
    /// Its chunks that are not mapped give their pieces back now; those mapped are mapped to
    /// NULL at the next [`send`], and the buffer goes then. (No span of it is left: each holds
    /// it.)
    fn drop(&mut self) {
        let ended = {
            let mut r = registry();
            let Some(entry) = r.buffers.get_mut(&self.id) else { return };
            let before = entry.chunks.len() as u64;
            entry.chunks.retain(|_, k| k.mapped);
            let freed = before - entry.chunks.len() as u64;
            HELD[self.class as usize].fetch_sub(freed * self.chunk, Ordering::Relaxed);
            if entry.chunks.is_empty() {
                RESERVED[self.class as usize].fetch_sub(self.width, Ordering::Relaxed);
                BUFFERS[self.class as usize].fetch_sub(1, Ordering::Relaxed);
                r.buffers.remove(&self.id).map(|e| e.resource)
            } else {
                entry.dead = true;
                entry.dead_at = (crate::host::started(), crate::frame::current());
                r.dead.push(self.id);
                PENDING.store(true, Ordering::Release);
                None
            }
        };
        // (a submission running now may have used it)
        if let Some(resource) = ended {
            crate::host::retire(resource);
        }
    }
}

impl Span {
    /// Its chunks: the buffer's id, the first and the last.
    pub(crate) fn chunks(&self) -> (u64, u32, u32) {
        (self.sparse.id, self.first, self.last)
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        release(&mut registry(), self.sparse.id, self.first, self.last);
    }
}

/// Chunks `first` to `last` of buffer `id` count a user less (under [`SPARSE`]'s lock). One
/// left with none gives its piece back if it is not mapped (nothing on a queue maps it), else
/// stands idle from now.
fn release(r: &mut Registry, id: u64, first: u32, last: u32) {
    let Registry { buffers, to_map, idle, .. } = r;
    let Some(entry) = buffers.get_mut(&id) else { return };
    let now = crate::host::now_us();
    // (`PALMLINE_RT_DEFER_UNMAP=never`: a ray-tracing chunk with no user stays mapped)
    let keep_mapped = entry.class.rt() && defer() == Defer::Never;
    for c in first..=last {
        let Some(k) = entry.chunks.get_mut(&c) else { continue };
        k.users = k.users.saturating_sub(1);
        if k.users > 0 {
            continue;
        }
        if k.mapped {
            k.idle_at = Some(now);
            if keep_mapped {
                continue;
            }
            k.released = (crate::host::started(), crate::frame::current());
            idle.push_back((now, id, c));
            PENDING.store(true, Ordering::Release);
        } else {
            entry.chunks.remove(&c);
            to_map.remove(&(id, c));
            HELD[entry.class as usize].fetch_sub(entry.chunk, Ordering::Relaxed);
        }
    }
}

/// A mapping to send: tiles of `resource` from `tile`, `tiles` of them, to a heap's tiles from
/// the second of `heap`, or to NULL.
struct Op {
    resource: ID3D12Resource,
    tile: u32,
    tiles: u32,
    heap: Option<(ID3D12Heap, u32)>,
}

/// The buffers' queue operations, ahead of the lists of the submission being prepared
/// (`Host::submit`, under the submission lock): every taken chunk mapped; every chunk idle for
/// [`IDLE_US`], and every mapped chunk of a buffer that ended, mapped to NULL, its piece going
/// back once this submission has finished (and an ended buffer with it).
pub(crate) fn send(host: &crate::host::Host) {
    if !PENDING.load(Ordering::Acquire) {
        return;
    }
    let now = crate::host::now_us();
    let (mut maps, mut unmaps) = (Vec::new(), Vec::new());
    // (`PALMLINE_GEOMETRY_TILES_ON_COPY`) The pieces' buffers' mappings and unmappings, sent on
    // the copy queue that writes them ([`geometry_on_copy`]).
    let on_copy = geometry_on_copy();
    let (mut copy_maps, mut copy_unmaps) = (Vec::new(), Vec::new());
    // Whether a chunk of the pieces' buffers is among those mapped (module comment), or among
    // the idle ones unmapped from a buffer still alive: the copy queue goes on writing that
    // buffer's other chunks, and its writes after this are to wait for the unmapping as for a
    // mapping (an ended buffer gets no more writes).
    let mut geometry = false;
    let mut back: Vec<crate::heaps::Tiles> = Vec::new();
    let mut ended: Vec<ID3D12Resource> = Vec::new();
    // (`PALMLINE_RT_DEFER_UNMAP`) The mode, the submissions finished and the frame now, and the
    // unmappings of ray tracing's chunks held back here.
    let mode = defer();
    let (finished, frame) = (crate::host::finished(), crate::frame::current());
    let mut held_back = 0u64;
    {
        let mut r = registry();
        let Registry { buffers, to_map, idle, dead, .. } = &mut *r;
        for (id, c) in std::mem::take(to_map) {
            let Some(e) = buffers.get_mut(&id) else { continue };
            let Some(k) = e.chunks.get_mut(&c) else { continue };
            if k.mapped {
                continue;
            }
            k.mapped = true;
            let to_copy = on_copy && e.class == Class::Geometry;
            geometry |= e.class == Class::Geometry && !to_copy;
            let tiles = (e.chunk / TILE) as u32;
            let op = Op {
                resource: e.resource.clone(),
                tile: c * tiles,
                tiles,
                heap: Some((k.tiles.heap().clone(), (k.tiles.at() / TILE) as u32)),
            };
            if to_copy { copy_maps.push(op) } else { maps.push(op) }
            MAPPED[e.class as usize].fetch_add(1, Ordering::Relaxed);
            MAPS[e.class as usize].fetch_add(1, Ordering::Relaxed);
        }
        // (ray tracing's chunks not due yet, `PALMLINE_RT_DEFER_UNMAP`: back at the queue's
        // front, in their order, so that the pieces' chunks behind them are not held)
        let mut later: Vec<(u64, u64, u32)> = Vec::new();
        while let Some(&(at, id, c)) = idle.front() {
            if at + IDLE_US > now {
                break;
            }
            idle.pop_front();
            let Some(e) = buffers.get_mut(&id).filter(|e| !e.dead) else { continue };
            if !e.chunks.get(&c).is_some_and(|k| k.mapped && k.users == 0 && k.idle_at == Some(at)) {
                continue;
            }
            if e.class.rt() && e.chunks.get(&c).is_some_and(|k| !mode.ready(k.released, finished, frame)) {
                later.push((at, id, c));
                held_back += 1;
                continue;
            }
            let Some(k) = e.chunks.remove(&c) else { continue };
            let to_copy = on_copy && e.class == Class::Geometry;
            geometry |= e.class == Class::Geometry && !to_copy;
            let tiles = (e.chunk / TILE) as u32;
            let op = Op { resource: e.resource.clone(), tile: c * tiles, tiles, heap: None };
            if to_copy { copy_unmaps.push(op) } else { unmaps.push(op) }
            back.push(k.tiles);
            let class = e.class as usize;
            MAPPED[class].fetch_sub(1, Ordering::Relaxed);
            UNMAPS[class].fetch_add(1, Ordering::Relaxed);
            HELD[class].fetch_sub(e.chunk, Ordering::Relaxed);
        }
        for entry in later.into_iter().rev() {
            idle.push_front(entry);
        }
        // (`PALMLINE_RT_DEFER_UNMAP`: an ended ray-tracing buffer waits as an idle chunk does)
        let mut later_dead: Vec<u64> = Vec::new();
        for id in std::mem::take(dead) {
            if buffers.get(&id).is_some_and(|e| e.class.rt() && !mode.ready(e.dead_at, finished, frame)) {
                later_dead.push(id);
                held_back += 1;
                continue;
            }
            let Some(e) = buffers.remove(&id) else { continue };
            let (tiles, class) = ((e.chunk / TILE) as u32, e.class as usize);
            let to_copy = on_copy && e.class == Class::Geometry;
            for (c, k) in e.chunks {
                let op = Op { resource: e.resource.clone(), tile: c * tiles, tiles, heap: None };
                if to_copy { copy_unmaps.push(op) } else { unmaps.push(op) }
                back.push(k.tiles);
                MAPPED[class].fetch_sub(1, Ordering::Relaxed);
                UNMAPS[class].fetch_add(1, Ordering::Relaxed);
                HELD[class].fetch_sub(e.chunk, Ordering::Relaxed);
            }
            RESERVED[class].fetch_sub(e.width, Ordering::Relaxed);
            BUFFERS[class].fetch_sub(1, Ordering::Relaxed);
            ended.push(e.resource);
        }
        dead.extend(later_dead);
        PENDING.store(!to_map.is_empty() || !idle.is_empty() || !dead.is_empty(), Ordering::Release);
    }
    if held_back > 0 && DEFERRED.fetch_add(held_back, Ordering::Relaxed) == 0 {
        tracing::info!(
            mode = ?mode,
            held_back,
            finished,
            started = crate::host::started(),
            frame,
            "ray tracing: unmappings of idle or ended chunks held back until their submissions have finished and \
             frames have passed (PALMLINE_RT_DEFER_UNMAP; the first time)"
        );
    }
    if !unmaps.is_empty() {
        host.tiles_send(true, |queue| update(queue, &mut unmaps));
    }
    // The copy queue writes other chunks of the pieces' buffers while the graphics queue maps
    // theirs. D3D12's debug layer calls a mapping of a resource while another queue has writes
    // to it in the air a race (message 1047; larp-amd issue 698 saw 41 of them before a page
    // fault on an RX 9070 XT): the graphics queue goes behind the copies sent so far first, as
    // it already does for unmappings ([`crate::host::Host::tiles_send`]). The copy queue only
    // waits for mappings signalled before this, so neither waits for the other.
    // `PALMLINE_TILES_AFTER_COPIES=0` leaves it out. iceboerg00/larp-amd be97eb5 (GPL-3.0).
    if geometry && !maps.is_empty() && tiles_after_copies() {
        host.tiles_behind_copies();
    }
    if !maps.is_empty() {
        host.tiles_send(false, |queue| update(queue, &mut maps));
    }
    if geometry {
        host.geometry_tiles_sent();
    }
    if !copy_unmaps.is_empty() {
        host.geometry_tiles_send(true, |queue| update(queue, &mut copy_unmaps));
    }
    if !copy_maps.is_empty() {
        host.geometry_tiles_send(false, |queue| update(queue, &mut copy_maps));
    }
    // The buffers before their pieces: no buffer left maps a piece given back.
    if !back.is_empty() || !ended.is_empty() {
        crate::host::retire((ended, back));
    }
}

/// Whether new mappings of the pieces' buffers go behind the copy queue's writes ([`send`]):
/// on unless `PALMLINE_TILES_AFTER_COPIES=0`.
/// Whether the pieces' buffers ([`Class::Geometry`]) are mapped and unmapped on the copy queue
/// that writes them instead of on the graphics queue (`PALMLINE_GEOMETRY_TILES_ON_COPY=1`; off
/// by default). `UpdateTileMappings` and the copies into the pieces then run on one queue's
/// timeline, so the copy queue no longer waits for the graphics queue's mappings; an unmapping
/// goes behind the graphics and compute work in flight, and the host queues go behind the copy
/// queue's mappings as behind its copies (`Host::geometry_tiles_send`). Batches with pieces are
/// then never copied inline on the graphics queue.
pub(crate) fn geometry_on_copy() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("PALMLINE_GEOMETRY_TILES_ON_COPY").is_ok_and(|v| v.trim() == "1");
        if on {
            tracing::info!("streamed geometry: its tile mappings are sent on the copy queue (PALMLINE_GEOMETRY_TILES_ON_COPY=1)");
        }
        on
    })
}

fn tiles_after_copies() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PALMLINE_TILES_AFTER_COPIES").map_or(true, |v| v.trim() != "0"))
}

/// `ops` on `queue`: one `UpdateTileMappings` a buffer and heap (to NULL: a buffer).
fn update(queue: &ID3D12CommandQueue, ops: &mut [Op]) {
    let key = |o: &Op| (o.resource.as_raw() as usize, o.heap.as_ref().map_or(0, |h| h.0.as_raw() as usize));
    ops.sort_by_key(key);
    for group in ops.chunk_by(|a, b| key(a) == key(b)) {
        let coords: Vec<D3D12_TILED_RESOURCE_COORDINATE> =
            group.iter().map(|o| D3D12_TILED_RESOURCE_COORDINATE { X: o.tile, Y: 0, Z: 0, Subresource: 0 }).collect();
        let sizes: Vec<D3D12_TILE_REGION_SIZE> =
            group.iter().map(|o| D3D12_TILE_REGION_SIZE { NumTiles: o.tiles, UseBox: false.into(), ..Default::default() }).collect();
        let flags: Vec<D3D12_TILE_RANGE_FLAGS> = group
            .iter()
            .map(|o| if o.heap.is_some() { D3D12_TILE_RANGE_FLAG_NONE } else { D3D12_TILE_RANGE_FLAG_NULL })
            .collect();
        let offsets: Vec<u32> = group.iter().map(|o| o.heap.as_ref().map_or(0, |h| h.1)).collect();
        let counts: Vec<u32> = group.iter().map(|o| o.tiles).collect();
        let n = group.len() as u32;
        // SAFETY: our queue, a live reserved buffer and heap; arrays of `n` each; the regions lie
        // in the buffer and the heap ranges in the heap (pieces of it).
        unsafe {
            queue.UpdateTileMappings(
                &group[0].resource,
                n,
                Some(coords.as_ptr()),
                Some(sizes.as_ptr()),
                group[0].heap.as_ref().map(|h| &h.0),
                n,
                Some(flags.as_ptr()),
                Some(offsets.as_ptr()),
                Some(counts.as_ptr()),
                D3D12_TILE_MAPPING_FLAG_NONE,
            );
        }
    }
}

/// A class's counts for the ray-tracing report.
#[cfg(feature = "diagnostics")]
pub(crate) struct Counts {
    /// The device's tiled resources tier (0: none, or not asked yet).
    pub(crate) tier: i32,
    /// Reserved buffers alive, their bytes, bytes with memory (chunks taken or mapped), chunks
    /// mapped.
    pub(crate) buffers: u64,
    pub(crate) reserved: u64,
    pub(crate) held: u64,
    pub(crate) mapped: u64,
    /// Since the start: buffers made whole in place of reserved ones, spans refused for want
    /// of heap memory.
    pub(crate) whole: u64,
    pub(crate) refused: u64,
    /// Since the last report: chunks mapped, unmapped.
    pub(crate) maps: u64,
    pub(crate) unmaps: u64,
}

/// [`Counts`] of `class` (the report takes those since the last).
#[cfg(feature = "diagnostics")]
pub(crate) fn counts(class: Class) -> Counts {
    let i = class as usize;
    let get = |a: &[AtomicU64; CLASSES]| a[i].load(Ordering::Relaxed);
    Counts {
        tier: TIER.load(Ordering::Relaxed).max(0),
        buffers: get(&BUFFERS),
        reserved: get(&RESERVED),
        held: get(&HELD),
        mapped: get(&MAPPED),
        whole: get(&WHOLE),
        refused: get(&REFUSED),
        maps: MAPS[i].swap(0, Ordering::Relaxed),
        unmaps: UNMAPS[i].swap(0, Ordering::Relaxed),
    }
}

#[cfg(test)]
mod span_tests {
    use super::{DEFER_DEFAULT, DEFER_FRAMES, Defer, defer_of, geometry_whole_fits, round_up_to_chunk, span_chunks, wine_no_sparse};

    #[test]
    fn only_small_card_geometry_chunks_take_heaps_of_their_own() {
        use super::{Class, heap_kind_of};
        use crate::heaps::Kind;
        let small = crate::pieces::SMALL_CARD_CHUNK;
        assert_eq!(heap_kind_of(Class::Geometry, small), Kind::Geometry);
        assert_eq!(heap_kind_of(Class::Geometry, 4 << 20), Kind::Card);
        for class in [Class::Positions, Class::Structures] {
            assert_eq!(heap_kind_of(class, small), Kind::Card);
            assert_eq!(heap_kind_of(class, 4 << 20), Kind::Card);
        }
    }

    #[test]
    fn rt_defer_unmap_reads_its_words() {
        assert_eq!(defer_of(None), None);
        assert_eq!(defer_of(Some("")), None);
        assert_eq!(defer_of(Some("  ")), None);
        assert_eq!(DEFER_DEFAULT, Defer::Never);
        for off in ["0", "off", " OFF ", "false", "no", "0 ", "\"0\""] {
            assert_eq!(defer_of(Some(off)), Some(Defer::Off), "{off:?}");
        }
        assert_eq!(defer_of(Some("never")), Some(Defer::Never));
        assert_eq!(defer_of(Some(" Never ")), Some(Defer::Never));
        assert_eq!(defer_of(Some("1")), Some(Defer::After { frames: DEFER_FRAMES }));
        assert_eq!(defer_of(Some("on")), Some(Defer::After { frames: DEFER_FRAMES }));
        assert_eq!(defer_of(Some("8")), Some(Defer::After { frames: 8 }));
    }

    #[test]
    fn a_ray_tracing_chunk_waits_for_its_submissions_and_frames() {
        // Off: at once, whatever the card has finished.
        assert!(Defer::Off.ready((10, 100), 0, 100));
        // After 4 frames: not before the submissions started at the release have finished...
        let after = Defer::After { frames: 4 };
        assert!(!after.ready((10, 100), 9, 200));
        // ...nor before 4 frames have begun since.
        assert!(!after.ready((10, 100), 10, 103));
        assert!(after.ready((10, 100), 10, 104));
        assert!(after.ready((10, 100), 11, 500));
        // Never (an ended buffer): as `1`.
        assert!(!Defer::Never.ready((10, 100), 10, 103));
        assert!(Defer::Never.ready((10, 100), 10, 100 + DEFER_FRAMES));
        // No overflow at the end of the frame count.
        assert!(!after.ready((0, u64::MAX), 0, u64::MAX - 1));
        assert!(after.ready((0, u64::MAX), 0, u64::MAX));
    }

    #[test]
    fn geometry_whole_threshold_includes_16gb_cards_with_os_reserve_and_excludes_12gb() {
        // Unknown (0), 8 GB, and 12 GB cards stay sparse/tiled.
        assert!(!geometry_whole_fits(0));
        assert!(!geometry_whole_fits(8 << 30));
        assert!(!geometry_whole_fits(12 << 30));
        assert!(!geometry_whole_fits((14 << 30) - 1));
        // 14 GiB boundary and 16 GB cards with slightly < 16,384 MiB reported VRAM.
        assert!(geometry_whole_fits(14 << 30));
        assert!(geometry_whole_fits(16_064 << 20));
        assert!(geometry_whole_fits(16_338 << 20));
        assert!(geometry_whole_fits(24 << 30));
    }

    #[test]
    fn rounds_nonempty_width_without_overflow() {
        assert_eq!(round_up_to_chunk(0, 4), Some(4));
        assert_eq!(round_up_to_chunk(4, 4), Some(4));
        assert_eq!(round_up_to_chunk(5, 4), Some(8));
        assert_eq!(round_up_to_chunk(u64::MAX, 4), None);
        assert_eq!(round_up_to_chunk(1, 0), None);
    }

    #[test]
    fn span_uses_one_byte_for_zero_length_and_clamps_to_width() {
        assert_eq!(span_chunks(16, 4, 3, 0), Some((0, 0)));
        assert_eq!(span_chunks(16, 4, 3, 2), Some((0, 1)));
        assert_eq!(span_chunks(16, 4, 12, 100), Some((3, 3)));
        assert_eq!(span_chunks(16, 4, 16, 1), None);
    }

    #[test]
    fn overflowing_span_end_saturates_at_buffer_end() {
        assert_eq!(span_chunks(16, 4, 15, u64::MAX), Some((3, 3)));
        assert_eq!(span_chunks(16, 4, 8, u64::MAX), Some((2, 3)));
    }

    #[test]
    fn wine_no_sparse_is_off_only_for_trimmed_zero() {
        // Unset (or not text: `env::var` errors there too, folded into
        // `None` by the caller) keeps the Wine default, whatever it is.
        assert!(wine_no_sparse(None, true), "unset on Wine");
        assert!(!wine_no_sparse(None, false), "unset off Wine");
        // The literal `0` -- with the trailing space cmd keeps
        // (`set PALMLINE_WINE_NO_SPARSE=0 && ...` stores `"0 "`) gone --
        // undoes the workaround on either default.
        for value in ["0", "0 ", " 0", " 0\r"] {
            assert!(!wine_no_sparse(Some(value), true), "{value:?} on Wine");
            assert!(!wine_no_sparse(Some(value), false), "{value:?} off Wine");
        }
        // `0` is the only off word here (see the variable's docs): any
        // other set value asks for no reserved buffers, `off` included --
        // the switch words are not widened to this variable.
        for value in ["1", "", "00", "off"] {
            assert!(wine_no_sparse(Some(value), false), "{value:?}");
        }
    }
}
