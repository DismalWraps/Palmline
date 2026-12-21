//! Host ray-tracing structures, the only ones the title's structures are made as.
//!
//! The title builds its structures through `XboxBvhBuilder.dll` ([`crate::bvh`] hooks the
//! calls). The DLL's prebuild, build, rehydrate and copy are not called: the prebuild is
//! answered with the host device's, and each other call is recorded on the host list of the
//! title's list as host D3D12 work in its place:
//!
//! - **prebuild** ([`prebuild`]): the host's sizes of the same inputs, translated as the build
//!   translates them ([`header`], [`describe`]: levels, counts, formats, flags, which buffers
//!   are present; no buffer is read, as D3D12's prebuild reads none). Every size the title has
//!   for a structure and its scratch comes from this call, so its arena, budget and caps count
//!   the host's bytes. Inputs the layer does not build by their description (procedural, a
//!   format or layout it does not take) are answered 0, the title's own word for no
//!   structure: it allocates and builds nothing for them;
//! - **build**: a bottom level from the call's geometry descriptions (vertex and index
//!   buffers from their host copies, each geometry's 3x4 transform as the title's bytes at the
//!   call ([`Job::transforms`]); the console's packed index format 53, as 16-bit indices, and
//!   its quantised vertex format 16 decoded by passes of ours first), a top level from its
//!   instance descriptions with every prebuilt bottom level's title address replaced by its
//!   host structure's (a pass of ours; an instance naming no host structure gets mask 0 and no
//!   structure, and is counted). An update needs the structure it updates; without one it is
//!   a full build, counted. Its scratch is the range of the title's scratch buffer the call
//!   names ([`title_scratch`]);
//! - **rehydrate**: a full build from the call's geometry descriptions (the build does not
//!   read the dehydrated bytes; diagnostics builds count their leaves' opaque bits), with
//!   scratch of the layer's own (the title gives a rehydrate none);
//! - **copy**: a clone of the source's host structure, or a compaction of it (below).
//!
//! **The title's structure memory is the layer's buffers.** Every block of it the title asks
//! for (`xmem_alloc_wc_256_or_break`: its arena's block, each top level's, the cube's and the
//! quad's) is a host buffer in the structures' state (reserved, below), and the title is
//! given its card address ([`block`]); the title's own allocator hands out ranges of the
//! arena's block as offsets from that address. So a structure the title allocates is named
//! by its card address: a build's or a copy's destination is used as it is, inside the block
//! it lies in, and an update is in place. A build or copy is refused, and counted, when the host's size is
//! larger than the range the title gave it (the arena's size entry for a range it handed out,
//! the block's size for a block) or when the address is in no such range ([`range_at`]). The
//! title's free (`xmem_free_bvh`, [`freed`]) of an arena range ends the layer's record of the
//! structure there and lets the arena have it back; of a block, releases the buffer once the
//! submissions in flight have run, and every record in it ends. The title's order (the fills
//! it waits before a free, its barriers) keeps a range from being written while a list that
//! reads what was there may run, as on the console.
//!
//! **Prebuilt structures** (a rehydrate's: the console builder's output inside a drawable's
//! streamed resource) are the one kind named by a title address, an address of streamed
//! memory. Each lies in a range on 256 bytes of a buffer of the layer's that several share
//! ([`Slab`], [`Lease`]); a rehydrate at a mapped address builds into the same range when it
//! is large enough, else into a new one. One ends when the streamed memory its address lies
//! in is taken back ([`released`]), as on the console, where it is bytes of that memory; its
//! range is free again once no top level built while it was alive can name it ([`Lease`]).
//! No buffer of the layer's that holds structures has a card range that meets streamed
//! memory's address range ([`structure_buffer`]), so a name is one kind or the other.
//!
//! The layer's record of a structure ([`Structure`], [`MAP`], by its name) says what it built
//! there: its level and flags (an update and a compaction need them), where the card writes
//! its compacted size, its copy of positions, and the buffer it lies in (held by the lists that
//! use it). Lifetime: a buffer is released only when the title frees it (a block) or its last
//! range goes (a slab), and no top level built from it and no list that used it (until that
//! list is reset) holds it. A top level holds the buffers its bottom levels lie in ([`Holds`]):
//! the arena's block and the slabs.
//!
//! Translated programs that query a structure view (`palmline_shader::emit::sites`) are bound
//! the host top level of the view's address ([`structure`]), or an empty top level of ours
//! when none was built there.
//!
//! The title's compacted-size asks are answered from the host structure's own post-build
//! information (emitted into a layer buffer at the build, copied into the title's destination
//! on the same list, which the layer puts back into title memory after the submission), and a
//! compaction copy compacts the host structure to the size in that layer buffer. On NVIDIA under
//! Wine a structure built with `ALLOW_UPDATE` is kept whole instead ([`kept_whole`]): its
//! compacted size is its full size, written by the CPU, and its compaction copy is a clone.
//! Without host ray tracing ([`ready`]: no hooks, or a device below tier 1.1) the calls make
//! nothing, the prebuild is the console library's own and the title's memory functions run as
//! they were ([`crate::bvh`]).
//!
//! Each host bottom level also has a copy of its triangles' positions in one pool buffer
//! ([`Range`]), written by a pass of ours ([`TRIANGLES`]) from the inputs its build reads, and
//! each host top level an array of one dword an instance: the pool offset of the copy of the
//! bottom level the instance names, or [`NONE`]. A replacement shader that declares them
//! (`shader_replace`, `positions` in its `.views`) reads both through root UAVs
//! ([`SLOT_POOL`], [`SLOT_INSTANCES`]).
//!
//! **Memory where it is used.** The blocks of the title's structure memory and the positions'
//! pool are named by addresses that must not change, and are used in a small part of their
//! size: each is a reserved buffer whose memory is mapped chunk by chunk where it is used
//! (`crate::sparse`), made whole where that cannot be. What names bytes of one holds the span
//! of those bytes for as long as it does, so a chunk is not unmapped under it: a structure's
//! record ([`Structure`]), the top levels built over it ([`Holds`]), every list that builds into
//! it, copies from or into it, or binds a top level (the list's holds, until its reset), and a
//! view-heap slot that shows a top level ([`Shown`]); a range of the pool, which its holders
//! hold ([`Range`]). A list recorded before a fill's builds and run behind them traces
//! structures it holds no span of ([`structure`] binds the record of the build before): such a
//! list is of the frame of that fill, and the title gives a structure's memory back two fills
//! after its last request at the earliest,
//! so by then it has been submitted, and an unmapping goes behind everything
//! submitted. A chunk mapped again holds anything: every taker writes its bytes before anything
//! reads them (a build, a structure copy, the passes that write a copy of positions or an
//! instance array).
//!
//! This file holds what every part shares ([`Ready`], the counts); the parts:
//!
//! - the host side: [`setup`] (making it, or why there is none), [`misses`]
//!   (what tracing programs are bound with ray tracing off), [`pool`] (the
//!   positions' pool and its ranges)
//! - the layer's structures: [`structures`] (the record of each, by name),
//!   [`live`] (the bottom levels alive and what top levels hold of them),
//!   [`slabs`] (prebuilt structures), [`blocks`] (the title's structure
//!   memory), [`views`] (structure views bound and shown in heap slots)
//! - the builder's calls: [`calls`] (build, rehydrate, copy), [`inputs`]
//!   (D3D12 inputs and the prebuild), [`record`] (the builds on a host list),
//!   [`passes`] (our compute passes), [`shaders`] (their sources)
//! - diagnostics: [`leaves`] (opaque bits of rehydrated leaves), [`hits`]
//!   (the committed hits' samples checked), [`triangles`] (a triangle read
//!   again and intersected), [`report`]

use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(feature = "diagnostics")]
use std::sync::Mutex;
use std::sync::OnceLock;

#[cfg(test)]
use windows::core::{PCSTR, s};
use windows::Win32::Graphics::Direct3D12::*;
#[cfg(test)]
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
#[cfg(test)]
use windows::Win32::Graphics::Direct3D::ID3DBlob;

mod blocks;
mod calls;
mod hits;
mod hold;
mod inputs;
mod leaves;
mod live;
mod misses;
mod passes;
mod pool;
mod record;
mod report;
mod setup;
mod shaders;
mod slabs;
mod structures;
mod triangles;
mod views;

// What the rest of the crate takes from here (`crate::rt::...`).
pub(crate) use blocks::{block, freed, window_opened};
pub(crate) use calls::{built, copied, rehydrated};
pub(crate) use hold::{hold_marked, hold_record, hold_reset, take_fill};
pub(crate) use inputs::prebuild;
pub(crate) use pool::{SLOT_INSTANCES, SLOT_POOL, instances_view, is_positions_slot};
#[cfg(feature = "diagnostics")]
pub(crate) use report::report;
pub(crate) use misses::shadow_trace_dropped;
pub(crate) use setup::{inline_rt, rays};
pub(crate) use structures::{released, size_copied, structure};
pub(crate) use views::{counters, heap_structures, pool, show, walks_bound, walks_unbuilt};

// What this file uses of its parts itself.
#[cfg(test)]
use live::live_parts;
use misses::misses;
use passes::Pass;
#[cfg(test)]
use record::{ALLOW_COMPACTION, emit_post_build_query, normalize_update_flags};
use setup::make_ready;
#[cfg(test)]
use setup::{Off, builder_wanted};
#[cfg(test)]
use shaders::{COPY, TRIANGLES};
use structures::Refusal;

/// What the host side needs, made once: the device's ray-tracing interface, our passes,
/// the empty top level and the counters' buffer.
struct Ready {
    device: ID3D12Device5,
    decode: Pass,
    positions: Pass,
    /// The empty top level (built and run before anything could bind it) with the bottom
    /// level its one instance names, and the top level's cached GPU virtual address.
    empty: setup::Empty,
    empty_gpu: u64,
    /// The sites' counters (`palmline_shader::emit::sites::RT_COUNTS` dwords), then the
    /// instance misses: written by shaders, read here, plus its cached GPU address.
    counts: ID3D12Resource,
    counts_gpu: u64,
    #[cfg(feature = "diagnostics")]
    counts_data: usize,
    copies: Copies,
}

/// The positions' pool and passes.
struct Copies {
    /// The pool, held for the process's life (the passes and binds use `gpu`): a reserved
    /// buffer mapped where its ranges lie ([`Range`]), or one made whole.
    pool: ID3D12Resource,
    gpu: u64,
    /// Our pass that writes a bottom level's copy ([`TRIANGLES`]).
    triangles: Pass,
    /// Our pass that copies a range of the pool to another ([`COPY`]).
    copy: Pass,
    /// [`INSTANCES`], which also writes the instance array.
    instances: Pass,
}

// SAFETY: D3D12 objects are free-threaded; `counts_data` is a persistent mapping only read.
unsafe impl Send for Ready {}
// SAFETY: as above.
unsafe impl Sync for Ready {}

static READY: OnceLock<Option<Ready>> = OnceLock::new();

/// [`Ready`], made at the first ask (from a builder hook, the prebuild's or the structure
/// memory's detour: no lock of the layer is held there, and making it runs a list of ours);
/// `None` without the builder's hooks, with `PALMLINE_BVH_BUILDER=0` or below ray-tracing tier
/// 1.1. The answer is said in one line, with the stand-in for the indirect light that runs
/// without it (`crate::ambient`).
fn ready() -> Option<&'static Ready> {
    if !crate::bvh::hooked() {
        return None;
    }
    READY
        .get_or_init(|| match make_ready() {
            Ok(r) => {
                tracing::info!("ray tracing: on (the host's, PALMLINE_BVH_BUILDER=0 turns it off)");
                Some(r)
            }
            Err(why) => {
                let then = if !palmline_shader::emit::host_inline_rt() {
                    "the programs that trace run their own walks, where every ray misses, but the shadow traces \
                     are dropped (the shadow maps' result stays)"
                } else if misses().is_some() {
                    "the programs that trace run against an empty structure, where every ray misses, \
                     but the shadow traces are dropped (the shadow maps' result stays)"
                } else {
                    "the dispatches of the programs translated with ray queries are dropped"
                };
                tracing::warn!(
                    "ray tracing: off ({why}): the title's build, rehydrate and copy calls make no structures, and \
                     {then}; {}",
                    crate::ambient::describe()
                );
                None
            }
        })
        .as_ref()
}

/// [`Ready`] if it is made, without making it.
fn made() -> Option<&'static Ready> {
    READY.get().and_then(Option::as_ref)
}

/// Whether the host's ray tracing is on: its side is made ([`ready`] said "ray tracing: on").
/// False before the first ask and where it is off.
pub(crate) fn on() -> bool {
    made().is_some()
}

/// The first dwords of the counts buffer: the sites' counters, the instance misses, then the
/// samples of the committed hits (`palmline_shader::emit::sites::SAMPLES_AT`).
const COUNT_DWORDS: u32 = palmline_shader::emit::sites::SAMPLES_AT + palmline_shader::emit::sites::SAMPLES;

/// The counts buffer has [`POSITION_COUNTS`] dwords from here: what a
/// replacement that reads positions counts (`shaders/replace/README.md`, "Ray tracing"): per
/// block b (0 to 3) at 3b lanes at the block's position test, lanes with positions, normals of
/// length 0; at 12 lanes at the facing test, lanes passing it. The replacement writes them at
/// byte 4 x this (34000), which its sources state (`RT_COUNTS_AT`); the dwords between
/// [`COUNT_DWORDS`] and it are unused.
pub(crate) const POSITION_COUNTS_AT: u32 = 34000 / 4;
const POSITION_COUNTS: u32 = 16;
const _: () = assert!(COUNT_DWORDS <= POSITION_COUNTS_AT);

/// Dwords of the counts buffer.
const COUNTS_DWORDS: u32 = POSITION_COUNTS_AT + POSITION_COUNTS;
/// Byte size of the counts buffer (`u252`).
const COUNTS_BYTES: u64 = (COUNTS_DWORDS as u64) * 4;

/// Heap selection for `Ready::counts` (`u252`): only `diagnostics` builds read
/// the counts on the CPU (every 5 s); elsewhere the buffer is bound only as a
/// root UAV, and in the card's own memory the full-screen passes' and
/// `INSTANCES`' `InterlockedAdd`s on it do not cross the bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CountsHeap {
    DeviceLocal,
    CpuShared,
}

const fn counts_heap_for(diagnostics: bool) -> CountsHeap {
    if diagnostics { CountsHeap::CpuShared } else { CountsHeap::DeviceLocal }
}

// ---- counts ----

static TIER: AtomicU64 = AtomicU64::new(0);

const C_BUILDS: usize = 0;
const C_UPDATES: usize = 1;
const C_REHYDRATES: usize = 2;
const C_COPIES: usize = 3;
const C_UPDATE_WITHOUT: usize = 4;
const C_TOPS: usize = 5;
const C_FREED: usize = 6;
const C_FREED_OTHER: usize = 7;
const C_COPY_WITHOUT: usize = 8;
const C_NO_MEMORY: usize = 9;
const C_NO_LIST: usize = 10;
const C_IN_PLACE: usize = 11;
const C_DECODED: usize = 12;
/// Geometries of vertex format 16 decoded, and their vertices.
const C_POSITIONS: usize = 13;
const C_POSITION_VERTICES: usize = 14;
/// The title's build, rehydrate and copy calls.
const C_CALL_BUILDS: usize = 15;
const C_CALL_REHYDRATES: usize = 16;
const C_CALL_COPIES: usize = 17;
/// Copies in the compacting mode made as host compactions, and their bytes before
/// and after; such copies made as clones because the source was built without
/// ALLOW_COMPACTION, or because its compacted size was not read back yet; copies of a mode
/// other than clone and compact (made as clones).
const C_COMPACTED: usize = 18;
const C_COMPACTED_FROM: usize = 19;
const C_COMPACTED_TO: usize = 20;
const C_COMPACT_UNFLAGGED: usize = 21;
const C_COMPACT_UNREAD: usize = 22;
const C_COPY_OTHER_MODE: usize = 23;
/// The title's post-build asks for a compacted size, the ones given (copied into
/// its destination), the ones of a structure built without ALLOW_COMPACTION, the ones whose
/// destination has no copy the title reads back (none, the GPU's own memory, a buffer
/// object's upload); asks of another info type.
const C_POST_ASKED: usize = 24;
const C_POST_GIVEN: usize = 25;
const C_POST_UNFLAGGED: usize = 26;
const C_POST_NO_COPY: usize = 27;
const C_POST_OTHER_TYPE: usize = 28;
/// Compacted-size asks of a structure built with ALLOW_COMPACTION whose call's
/// post-build buffer could not be made.
const C_POST_NO_BUFFER: usize = 29;
/// Geometry transforms put in lists' upload memory at the title's call ([`place_transforms`]).
const C_TRANSFORMS: usize = 30;
/// The title's prebuilds answered with the host's sizes, of a bottom level and of a top level;
/// answered by the console library (no host ray tracing); given a stream description.
const C_PREBUILD_BOTTOM: usize = 31;
const C_PREBUILD_TOP: usize = 32;
const C_PREBUILD_CONSOLE: usize = 33;
const C_PREBUILD_STREAM: usize = 34;
/// Structures ended with the streamed memory their title address lies in ([`released`]), and
/// of them those that lay in no [`Slab`] (made by no rehydrate: none is expected there);
/// rehydrates at an address where a structure stands ([`rehydrated`]); instances of a top-level
/// build naming a structure ended with its memory (diagnostics builds, [`count_instances`]);
/// [`Slab`]s made and released.
const C_ENDED_WITH_MEMORY: usize = 35;
const C_ENDED_UNLEASED: usize = 36;
const C_REHYDRATE_OVER: usize = 37;
#[cfg(feature = "diagnostics")]
const C_NAMED_ENDED: usize = 38;
const C_SLABS_MADE: usize = 39;
const C_SLABS_RELEASED: usize = 40;
/// The title's structure memory ([`block`], [`freed`]): blocks made as host buffers,
/// released at the title's free, made by the title's own function (no buffer could be made);
/// builds and copies refused because the host's size is larger than the range the title gave
/// them, and because their address is in no range the title handed out of a block of ours;
/// frees of an address that is neither a range the arena handed out nor a block; buffers kept
/// aside for meeting streamed memory's range.
const C_BLOCKS_MADE: usize = 41;
const C_BLOCKS_RELEASED: usize = 42;
const C_BLOCKS_TITLE: usize = 43;
const C_LARGER: usize = 44;
const C_UNPLACED: usize = 45;
const C_FREED_NEITHER: usize = 46;
const C_ASIDE: usize = 47;
/// Builds refused for their scratch ([`title_scratch`]): the description names none, the
/// address is in no memory the card owns, the range is smaller than the host's need, the host
/// address is not on 256 bytes.
const C_SCRATCH_NONE: usize = 48;
const C_SCRATCH_NOT_OWNED: usize = 49;
const C_SCRATCH_SHORT: usize = 50;
const C_SCRATCH_UNALIGNED: usize = 51;
/// Updates of a structure whose update before left another compacted size than its full
/// build's ([`Structure::resized`]).
const C_UPDATE_RESIZED: usize = 52;
/// Copies in the compacting mode made as clones because the source is kept whole
/// ([`record::kept_whole`]).
const C_COMPACT_WHOLE: usize = 53;
/// Packed index buffers an update took from its structure's full build ([`Kept`]), not decoded.
const C_DECODES_KEPT: usize = 54;
/// Updates given no compacted size: their structure is not compacted again and the title asks
/// none ([`takes_size`]).
const C_UPDATE_UNSIZED: usize = 55;
/// Refusals of a build by [`Refusal`], from here; then prebuilds answered 0, by [`Refusal`],
/// from [`C_PREBUILD_ZERO`].
const C_REFUSED: usize = 56;
const C_PREBUILD_ZERO: usize = C_REFUSED + Refusal::ALL.len();
static C: [AtomicU64; C_PREBUILD_ZERO + Refusal::ALL.len()] = [const { AtomicU64::new(0) }; C_PREBUILD_ZERO + Refusal::ALL.len()];

/// Since the start, never reset ([`failure_totals`]): builds refused as larger than the range the
/// title gave them ([`C_LARGER`]), and for a scratch range smaller than the host's need
/// ([`C_SCRATCH_SHORT`]).
pub(super) static TOTAL_LARGER: AtomicU64 = AtomicU64::new(0);
pub(super) static TOTAL_SCRATCH_SHORT: AtomicU64 = AtomicU64::new(0);

/// Builds refused since the start: as larger than their range, and short of scratch.
pub(crate) fn failure_totals() -> (u64, u64) {
    (TOTAL_LARGER.load(Ordering::Relaxed), TOTAL_SCRATCH_SHORT.load(Ordering::Relaxed))
}

/// Per program of the site table (`palmline_shader::emit::sites::program`): its structure
/// views bound to a host top level, to the empty one, its dispatches dropped before the host
/// side was ready, and its dispatches bound with its walks.
const P_BOUND_HOST: usize = 0;
const P_BOUND_EMPTY: usize = 1;
const P_DROPPED: usize = 2;
const P_WALKS_BOUND: usize = 3;
static P: [[AtomicU64; 4]; palmline_shader::emit::sites::PROGRAMS] =
    [const { [const { AtomicU64::new(0) }; 4] }; palmline_shader::emit::sites::PROGRAMS];

/// The same counts (the first three) for each program outside the table whose structure
/// views its replacement declares (`shader_replace`, `<hash>.<stage>.views`), by hash, since
/// the last report.
#[cfg(feature = "diagnostics")]
static DECLARED: Mutex<Vec<(String, [u64; 3])>> = Mutex::new(Vec::new());

/// Counts `what` for the program with this hash (as logs name it): in [`P`] if it is in the
/// table, else (diagnostics builds) in [`DECLARED`]: a structure slot outside the table is
/// one a replacement declares.
fn count(hash: &str, what: usize) {
    if let Some(k) = u64::from_str_radix(hash, 16).ok().and_then(palmline_shader::emit::sites::program) {
        P[k][what].fetch_add(1, Ordering::Relaxed);
        return;
    }
    #[cfg(feature = "diagnostics")]
    if what < 3 {
        let mut d = DECLARED.lock().unwrap_or_else(|e| e.into_inner());
        match d.iter_mut().find(|e| e.0 == hash) {
            Some(e) => e.1[what] += 1,
            None => {
                let mut n = [0; 3];
                n[what] = 1;
                d.push((hash.to_owned(), n));
            }
        }
    }
}
/// Bytes of the layer's own scratch (a rehydrate call's builds) of one call, the most.
static SCRATCH_MOST: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch() {
        for on in [None, Some(""), Some("1"), Some("on"), Some("yes")] {
            assert!(builder_wanted(on), "{on:?}");
        }
        for off in [Some("0"), Some(" 0 "), Some("off"), Some("OFF"), Some("false"), Some("no")] {
            assert!(!builder_wanted(off), "{off:?}");
        }
    }

    /// On an Arc A-series card ray tracing is off while the switch is unset; set, the switch
    /// decides as anywhere else. Other cards keep it on when unset.
    #[test]
    fn the_a_series_takes_it_off_when_unset() {
        assert!(!setup::wanted_on(None, true));
        assert!(setup::wanted_on(None, false));
        for on in [Some("1"), Some("on"), Some("")] {
            assert!(setup::wanted_on(on, true), "{on:?}");
        }
        for off in [Some("0"), Some("off")] {
            assert!(!setup::wanted_on(off, true), "{off:?}");
            assert!(!setup::wanted_on(off, false), "{off:?}");
        }
    }

    #[test]
    fn why_it_is_off() {
        assert_eq!(Off::Switch.to_string(), "PALMLINE_BVH_BUILDER=0");
        assert_eq!(Off::Card(10).to_string(), "the card has ray-tracing tier 1.0; inline ray queries need 1.1");
        assert!(Off::Card(0).to_string().starts_with("the card has no ray tracing"));
    }
}

#[cfg(test)]
mod helper_shader_gpu_tests {
    #[test]
    fn decode_and_positions_shaders_compile() {
        use super::{D3DCompile, ID3DBlob, PCSTR, s};
        use crate::rt::shaders::DECODE;
        use crate::rt::shaders::POSITIONS;

        for (name, src) in [("DECODE", DECODE), ("POSITIONS", POSITIONS)] {
            let mut code: Option<ID3DBlob> = None;
            let mut errors: Option<ID3DBlob> = None;
            // SAFETY: static source string and entry/target literals live for the call.
            let res = unsafe {
                D3DCompile(
                    src.as_ptr().cast(),
                    src.len(),
                    PCSTR::null(),
                    None,
                    None,
                    s!("main"),
                    s!("cs_5_1"),
                    0,
                    0,
                    &mut code,
                    Some(&mut errors),
                )
            };
            assert!(res.is_ok(), "{name} shader failed to compile: {res:?}");
            let blob = code.expect("compiled DXBC blob");
            // SAFETY: valid COM blob returned by D3DCompile.
            assert!(unsafe { blob.GetBufferSize() } > 0);
        }
    }

    #[test]
    fn rt_helper_shaders_dispatch_and_read_back_on_gpu() {
        use super::{ COPY, TRIANGLES, Pass};
        use crate::rt::passes::COPY_ROOT;
        use crate::rt::shaders::DECODE;
        use crate::rt::passes::DECODE_ROOT;
        use crate::rt::shaders::INSTANCES;
        use crate::rt::passes::INSTANCES_ROOT;
        use crate::rt::shaders::POSITIONS;
        use crate::rt::passes::POSITIONS_ROOT;
        use crate::rt::passes::TRIANGLES_ROOT;
        use crate::rt::passes::pass;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

        // Avoid host() here: it rejects lavapipe for missing mesh-shader features,
        // while these compute-only helper kernels need only a D3D12 device.
        let mut created: Option<ID3D12Device> = None;
        let device_result = unsafe {
            D3D12CreateDevice(
                None,
                windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0,
                &mut created,
            )
        };
        if let Err(error) = device_result {
            if std::env::var_os("REQUIRE_RT_HELPER_GPU_TEST").is_some() {
                panic!("required D3D12 helper-test device unavailable: {error:?}");
            }
            eprintln!("skipped: no D3D12 device for helper shaders: {error:?}");
            return;
        }
        let device = created.expect("D3D12CreateDevice returned no device");

        let decode = pass(&device, "test decode", DECODE, &DECODE_ROOT)
            .expect("DECODE PSO");
        let positions = pass(&device, "test positions", POSITIONS, &POSITIONS_ROOT)
            .expect("POSITIONS PSO");
        let instances = pass(&device, "test instances", INSTANCES, &INSTANCES_ROOT)
            .expect("INSTANCES PSO");
        let triangles = pass(&device, "test triangles", TRIANGLES, &TRIANGLES_ROOT)
            .expect("TRIANGLES PSO");
        let copy = pass(&device, "test copy", COPY, &COPY_ROOT).expect("COPY PSO");

        let queue_desc = D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        };
        // SAFETY: standalone D3D12 objects created on the test device.
        let (queue, alloc, list, fence): (
            ID3D12CommandQueue,
            ID3D12CommandAllocator,
            ID3D12GraphicsCommandList,
            ID3D12Fence,
        ) = unsafe {
            let q = device.CreateCommandQueue(&queue_desc).unwrap();
            let a = device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let l: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &a, None)
                .unwrap();
            l.Close().unwrap();
            let f = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            (q, a, l, f)
        };

        let make_buf = |heap_type: D3D12_HEAP_TYPE,
                        size: u64,
                        flags: D3D12_RESOURCE_FLAGS,
                        state: D3D12_RESOURCE_STATES|
         -> ID3D12Resource {
            let heap = D3D12_HEAP_PROPERTIES { Type: heap_type, ..Default::default() };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: flags,
                ..Default::default()
            };
            let mut out: Option<ID3D12Resource> = None;
            // SAFETY: valid buffer creation parameters.
            unsafe {
                device
                    .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)
                    .unwrap();
            }
            out.unwrap()
        };

        let mut fence_val = 0u64;
        let mut run_pass = |p: &Pass, input: &[u8], constants: &[u32], out_len: usize| -> Vec<u8> {
            let in_size = input.len().max(256) as u64;
            let out_size = out_len.max(256) as u64;
            let upload = make_buf(
                D3D12_HEAP_TYPE_UPLOAD,
                in_size,
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_GENERIC_READ,
            );
            let poison = make_buf(
                D3D12_HEAP_TYPE_UPLOAD,
                out_size,
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_GENERIC_READ,
            );
            let output = make_buf(
                D3D12_HEAP_TYPE_DEFAULT,
                out_size,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );
            let readback = make_buf(
                D3D12_HEAP_TYPE_READBACK,
                out_size,
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );
            // SAFETY: mapped CPU pointers match buffer sizes; command list submitted and awaited before readback.
            unsafe {
                let mut ptr = std::ptr::null_mut();
                upload.Map(0, None, Some(&mut ptr)).unwrap();
                std::ptr::write_bytes(ptr.cast::<u8>(), 0, in_size as usize);
                std::ptr::copy_nonoverlapping(input.as_ptr(), ptr.cast::<u8>(), input.len());
                upload.Unmap(0, None);

                let mut pptr = std::ptr::null_mut();
                poison.Map(0, None, Some(&mut pptr)).unwrap();
                std::ptr::write_bytes(pptr.cast::<u8>(), 0xEE, out_size as usize);
                poison.Unmap(0, None);

                alloc.Reset().unwrap();
                list.Reset(&alloc, Some(&p.pso)).unwrap();
                list.CopyBufferRegion(&output, 0, &poison, 0, out_size);
                list.ResourceBarrier(&[crate::host::transition(
                    &output,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                )]);
                list.SetComputeRootSignature(&p.root);
                list.SetComputeRoot32BitConstants(
                    0,
                    constants.len() as u32,
                    constants.as_ptr().cast(),
                    0,
                );
                list.SetComputeRootShaderResourceView(1, upload.GetGPUVirtualAddress());
                list.SetComputeRootUnorderedAccessView(2, output.GetGPUVirtualAddress());
                list.Dispatch(1, 1, 1);
                list.ResourceBarrier(&[crate::host::transition(
                    &output,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
                list.CopyBufferRegion(&readback, 0, &output, 0, out_size);
                list.Close().unwrap();

                let cmd: ID3D12CommandList = windows::core::Interface::cast(&list).unwrap();
                queue.ExecuteCommandLists(&[Some(cmd)]);
                fence_val += 1;
                queue.Signal(&fence, fence_val).unwrap();
                while fence.GetCompletedValue() < fence_val {
                    std::thread::yield_now();
                }

                let mut rptr = std::ptr::null_mut();
                readback.Map(0, None, Some(&mut rptr)).unwrap();
                let mut res = vec![0u8; out_len];
                std::ptr::copy_nonoverlapping(rptr.cast::<u8>(), res.as_mut_ptr(), out_len);
                readback.Unmap(0, None);
                res
            }
        };

        let queue_desc = D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        };
        // A separate command stream keeps the single-buffer and multi-buffer helpers isolated.
        let (multi_queue, multi_alloc, multi_list, multi_fence): (
            ID3D12CommandQueue,
            ID3D12CommandAllocator,
            ID3D12GraphicsCommandList,
            ID3D12Fence,
        ) = unsafe {
            let q = device.CreateCommandQueue(&queue_desc).unwrap();
            let a = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let l: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &a, None).unwrap();
            l.Close().unwrap();
            let f = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            (q, a, l, f)
        };
        let mut multi_fence_val = 0u64;
        let mut run_multi_pass = |p: &Pass,
                                  inputs: &[&[u8]],
                                  constants: &[u32],
                                  output_initials: &[&[u8]],
                                  groups: u32|
         -> Vec<Vec<u8>> {
            let input_sizes: Vec<u64> = inputs
                .iter()
                .map(|bytes| bytes.len().max(256) as u64)
                .collect();
            let output_sizes: Vec<u64> = output_initials
                .iter()
                .map(|bytes| bytes.len().max(256) as u64)
                .collect();
            let uploads: Vec<ID3D12Resource> = inputs
                .iter()
                .zip(&input_sizes)
                .map(|(bytes, &size)| {
                    let upload = make_buf(
                        D3D12_HEAP_TYPE_UPLOAD,
                        size,
                        D3D12_RESOURCE_FLAG_NONE,
                        D3D12_RESOURCE_STATE_GENERIC_READ,
                    );
                    // SAFETY: mapped upload memory covers the committed buffer.
                    unsafe {
                        let mut ptr = std::ptr::null_mut();
                        upload.Map(0, None, Some(&mut ptr)).unwrap();
                        std::ptr::write_bytes(ptr.cast::<u8>(), 0, size as usize);
                        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
                        upload.Unmap(0, None);
                    }
                    upload
                })
                .collect();
            let seeds: Vec<ID3D12Resource> = output_initials
                .iter()
                .zip(&output_sizes)
                .map(|(bytes, &size)| {
                    let seed = make_buf(
                        D3D12_HEAP_TYPE_UPLOAD,
                        size,
                        D3D12_RESOURCE_FLAG_NONE,
                        D3D12_RESOURCE_STATE_GENERIC_READ,
                    );
                    // SAFETY: mapped upload memory covers the committed buffer.
                    unsafe {
                        let mut ptr = std::ptr::null_mut();
                        seed.Map(0, None, Some(&mut ptr)).unwrap();
                        std::ptr::write_bytes(ptr.cast::<u8>(), 0xEE, size as usize);
                        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
                        seed.Unmap(0, None);
                    }
                    seed
                })
                .collect();
            let outputs: Vec<ID3D12Resource> = output_sizes
                .iter()
                .map(|&size| {
                    make_buf(
                        D3D12_HEAP_TYPE_DEFAULT,
                        size,
                        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    )
                })
                .collect();
            let readbacks: Vec<ID3D12Resource> = output_sizes
                .iter()
                .map(|&size| {
                    make_buf(
                        D3D12_HEAP_TYPE_READBACK,
                        size,
                        D3D12_RESOURCE_FLAG_NONE,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    )
                })
                .collect();

            // SAFETY: buffers remain alive through submission; each readback is mapped only after the fence.
            unsafe {
                multi_alloc.Reset().unwrap();
                multi_list.Reset(&multi_alloc, Some(&p.pso)).unwrap();
                for ((output, seed), &size) in outputs.iter().zip(&seeds).zip(&output_sizes) {
                    multi_list.CopyBufferRegion(output, 0, seed, 0, size);
                }
                let to_uav: Vec<_> = outputs
                    .iter()
                    .map(|output| {
                        crate::host::transition(
                            output,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        )
                    })
                    .collect();
                multi_list.ResourceBarrier(&to_uav);
                multi_list.SetComputeRootSignature(&p.root);
                multi_list.SetComputeRoot32BitConstants(
                    0,
                    constants.len() as u32,
                    constants.as_ptr().cast(),
                    0,
                );
                for (i, upload) in uploads.iter().enumerate() {
                    multi_list.SetComputeRootShaderResourceView(
                        1 + i as u32,
                        upload.GetGPUVirtualAddress(),
                    );
                }
                for (i, output) in outputs.iter().enumerate() {
                    multi_list.SetComputeRootUnorderedAccessView(
                        1 + inputs.len() as u32 + i as u32,
                        output.GetGPUVirtualAddress(),
                    );
                }
                multi_list.Dispatch(groups, 1, 1);
                let to_copy: Vec<_> = outputs
                    .iter()
                    .map(|output| {
                        crate::host::transition(
                            output,
                            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                        )
                    })
                    .collect();
                multi_list.ResourceBarrier(&to_copy);
                for ((output, readback), &size) in outputs
                    .iter()
                    .zip(&readbacks)
                    .zip(&output_sizes)
                {
                    multi_list.CopyBufferRegion(readback, 0, output, 0, size);
                }
                multi_list.Close().unwrap();
                let cmd: ID3D12CommandList = windows::core::Interface::cast(&multi_list).unwrap();
                multi_queue.ExecuteCommandLists(&[Some(cmd)]);
                multi_fence_val += 1;
                multi_queue.Signal(&multi_fence, multi_fence_val).unwrap();
                while multi_fence.GetCompletedValue() < multi_fence_val {
                    std::thread::yield_now();
                }

                readbacks
                    .iter()
                    .zip(output_initials)
                    .map(|(readback, initial)| {
                        let mut ptr = std::ptr::null_mut();
                        readback.Map(0, None, Some(&mut ptr)).unwrap();
                        let mut bytes = vec![0u8; initial.len()];
                        std::ptr::copy_nonoverlapping(
                            ptr.cast::<u8>(),
                            bytes.as_mut_ptr(),
                            bytes.len(),
                        );
                        readback.Unmap(0, None);
                        bytes
                    })
                    .collect()
            }
        };

        let run_decode = |run: &mut dyn FnMut(&Pass, &[u8], &[u32], usize) -> Vec<u8>,
                          ib: &[u8],
                          ib_bytes: u32,
                          bias: u32,
                          triangles: u32,
                          swap: bool,
                          vertex_count: u32|
         -> Vec<u16> {
            let bytes = run(
                &decode,
                ib,
                &[triangles, u32::from(swap), bias, vertex_count, ib_bytes],
                12,
            );
            bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect()
        };

        let pack_tri = |block: u32, c0: u32, c1: u32, c2: u32| -> u32 {
            (block << 21) | (c2 << 14) | (c1 << 7) | c0
        };
        let build_meshlet = |bias: usize,
                             blocks: u32,
                             words: u32,
                             base: u32,
                             tris: &[u32],
                             indices: &[u16]|
         -> (Vec<u8>, u32) {
            let mut buf = vec![0u8; bias];
            buf.extend_from_slice(&blocks.to_le_bytes());
            buf.extend_from_slice(&words.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            // 16-byte block record: dword0 bit14 = base>>16, dword1 low16 = base & 0xFFFF.
            let r0 = ((base >> 16) & 1) << 14;
            let r1 = base & 0xFFFF;
            buf.extend_from_slice(&r0.to_le_bytes());
            buf.extend_from_slice(&r1.to_le_bytes());
            buf.extend_from_slice(&0u64.to_le_bytes());
            for &t in tris {
                buf.extend_from_slice(&t.to_le_bytes());
            }
            for &idx in indices {
                buf.extend_from_slice(&idx.to_le_bytes());
            }
            while buf.len() % 4 != 0 {
                buf.push(0);
            }
            let ib_bytes = (buf.len() - bias) as u32;
            // Append non-zero sentinel indices past ib_bytes so an unchecked OOB read
            // would decode non-zero values rather than zeros.
            for sentinel in 1u16..=64 {
                buf.extend_from_slice(&sentinel.to_le_bytes());
            }
            (buf, ib_bytes)
        };

        // 1. Valid 2-triangle decode with bias=4, both unswapped and swapped.
        let tris = [pack_tri(0, 0, 1, 2), pack_tri(0, 1, 2, 3)];
        let (valid_buf, valid_len) = build_meshlet(4, 1, 2, 0, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, false, 50),
            vec![10, 20, 30, 20, 30, 40]
        );
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, true, 50),
            vec![30, 20, 10, 40, 30, 20]
        );

        // 2. Hostile header: blocks exceeds ib_bytes.
        let (hostile_blocks, hb_len) = build_meshlet(0, 1000, 2, 0, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &hostile_blocks, hb_len, 0, 2, false, 50),
            vec![0; 6]
        );

        // 3. Hostile header: words = u32::MAX (overflows 4 * words without subtraction check).
        let (hostile_overflow, ho_len) =
            build_meshlet(0, 1, u32::MAX, 0, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &hostile_overflow, ho_len, 0, 2, false, 50),
            vec![0; 6]
        );

        // 4. Hostile header: words fits u32 multiply but exceeds ib_bytes.
        let (hostile_words, hw_len) = build_meshlet(0, 1, 64, 0, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &hostile_words, hw_len, 0, 2, false, 50),
            vec![0; 6]
        );

        // 5. Hostile block base pointing past ib_bytes into trailing sentinel indices.
        let (hostile_base, base_len) = build_meshlet(0, 1, 2, 16, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &hostile_base, base_len, 0, 2, false, 50),
            vec![0; 6]
        );

        // 6. Hostile triangle referencing block id >= blocks.
        let bad_id_tris = [pack_tri(1, 0, 1, 2), pack_tri(0, 1, 2, 3)];
        let (bad_id_buf, bad_id_len) = build_meshlet(0, 1, 2, 0, &bad_id_tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &bad_id_buf, bad_id_len, 0, 2, false, 50),
            vec![0, 0, 0, 20, 30, 40]
        );

        // 7. VertexCount guard: index 40 >= 35 turns tri 1 degenerate; vertex_count == 0 turns all degenerate.
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, false, 35),
            vec![10, 20, 30, 0, 0, 0]
        );
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, false, 0),
            vec![0; 6]
        );

        // 8. Truncated header (ib_bytes < 12).
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, 8, 4, 2, false, 50),
            vec![0; 6]
        );

        // 9. POSITIONS sanitization: finite passes through; NaN, Inf, and |coord| > 1e10 map to quiet NaN.
        let build_pos = |offset: [f32; 3], scale: [f32; 3]| -> Vec<u8> {
            let mut b = Vec::with_capacity(40);
            for f in offset {
                b.extend_from_slice(&f.to_le_bytes());
            }
            b.extend_from_slice(&2u32.to_le_bytes()); // mode 2: identity xyz
            for f in scale {
                b.extend_from_slice(&f.to_le_bytes());
            }
            b.extend_from_slice(&0u32.to_le_bytes());
            // Vertex 0: q = (1, 1, 1) -> d0 = (1<<8) | 1, d1 = 1<<16.
            b.extend_from_slice(&((1u32 << 8) | 1u32).to_le_bytes());
            b.extend_from_slice(&(1u32 << 16).to_le_bytes());
            b
        };
        let to_u32s = |bytes: Vec<u8>| -> Vec<u32> {
            bytes
                .chunks_exact(4)
                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect()
        };
        let ok_pos = to_u32s(run_pass(
            &positions,
            &build_pos([1.0, 2.0, 3.0], [0.5, 0.5, 0.5]),
            &[1, 8, 0, 0],
            12,
        ));
        assert_eq!(
            ok_pos,
            vec![1.5f32.to_bits(), 2.5f32.to_bits(), 3.5f32.to_bits()]
        );
        for bad_offset in [
            [f32::NAN, 0.0, 0.0],
            [0.0, f32::INFINITY, 0.0],
            [0.0, 0.0, -2.0e10],
        ] {
            let out = to_u32s(run_pass(
                &positions,
                &build_pos(bad_offset, [1.0, 1.0, 1.0]),
                &[1, 8, 0, 0],
                12,
            ));
            assert_eq!(out, vec![0x7FC0_0000; 3], "failed to sanitize {bad_offset:?}");
        }

        // Exercise the remaining structured-buffer helpers on the same D3D12 path.
        let words_bytes = |words: &[u32]| -> Vec<u8> {
            words.iter().flat_map(|word| word.to_le_bytes()).collect()
        };

        // TRIANGLES reads vertex, index, and transform streams through t0-t2.
        let tri_vertices = words_bytes(&[
            0.0f32.to_bits(), 0.0f32.to_bits(), 0.0f32.to_bits(),
            1.0f32.to_bits(), 0.0f32.to_bits(), 0.0f32.to_bits(),
            0.0f32.to_bits(), 1.0f32.to_bits(), 0.0f32.to_bits(),
        ]);
        let tri_indices = [0u16, 1, 2, 0]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let tri_transform = words_bytes(&[
            1.0f32.to_bits(), 0.0f32.to_bits(), 0.0f32.to_bits(), 0.0f32.to_bits(),
            0.0f32.to_bits(), 1.0f32.to_bits(), 0.0f32.to_bits(), 0.0f32.to_bits(),
            0.0f32.to_bits(), 0.0f32.to_bits(), 1.0f32.to_bits(), 0.0f32.to_bits(),
        ]);
        let tri_initial = vec![0xEE; 12 * 4];
        let tri_result = run_multi_pass(
            &triangles,
            &[&tri_vertices, &tri_indices, &tri_transform],
            &[1, 0, 0, 1, 6, 12, 3, 0, 2, 0, 1, 0, 1, 0, 0, 0],
            &[&tri_initial],
            1,
        );
        let tri_words = to_u32s(tri_result.into_iter().next().unwrap());
        assert_eq!(&tri_words[..3], &[1, 0, 1]);
        assert_eq!(
            &tri_words[3..12],
            &[
                0.0f32.to_bits(), 0.0f32.to_bits(), 0.0f32.to_bits(),
                1.0f32.to_bits(), 0.0f32.to_bits(), 0.0f32.to_bits(),
                0.0f32.to_bits(), 1.0f32.to_bits(), 0.0f32.to_bits(),
            ],
            "TRIANGLES must read structured vertex/index/transform buffers and write transformed vertices",
        );

        // INSTANCES resolves one BLAS title address and counts a missing one. (Transforms the
        // pass keeps: finite, within 1e10 and not flattened.)
        let transform_words = |t: [f32; 12]| t.map(f32::to_bits);
        let first_transform = transform_words([1.5, 0.0, 0.25, -4096.0, 0.0, 2.0, 0.0, 12.0, 0.0, 0.0, 0.5, 300.0]);
        let second_transform = transform_words([2.0, 0.0, 0.0, 5.0, 0.0, 3.0, 0.0, 6.0, 0.0, 0.0, 4.0, 7.0]);
        let mut first_instance = [0u32; 16];
        first_instance[..12].copy_from_slice(&first_transform);
        first_instance[12..].copy_from_slice(&[0xAB12_3456, 0xF123_4567, 0x5566_7788, 0x1122_3344]);
        let mut second_instance = [0u32; 16];
        second_instance[..12].copy_from_slice(&second_transform);
        second_instance[12..].copy_from_slice(&[0xCD65_4321, 0xA765_4321, 0xEEFF_0011, 0xAABB_CCDD]);
        let mut instance_words = first_instance.to_vec();
        instance_words.extend_from_slice(&second_instance);
        let instance_src = words_bytes(&instance_words);
        let instance_table = words_bytes(&[
            0x5566_7788,
            0x1122_3344,
            0x4433_2211,
            0x8877_6655,
        ]);
        let instance_copies = words_bytes(&[0x1234]);
        let instance_out_initial = vec![0xEE; 32 * 4];
        let misses_initial = 0u32.to_le_bytes();
        let array_initial = vec![0xEE; 2 * 4];
        let instance_result = run_multi_pass(
            &instances,
            &[&instance_src, &instance_table, &instance_copies],
            &[2, 1, 0, 0],
            &[&instance_out_initial, &misses_initial, &array_initial],
            1,
        );
        let instance_out = to_u32s(instance_result[0].clone());
        let mut expected_first = first_instance;
        expected_first[13] &= 0x0FFF_FFFF;
        expected_first[14] = 0x4433_2211;
        expected_first[15] = 0x8877_6655;
        let mut expected_second = second_instance;
        expected_second[12] &= 0x00FF_FFFF;
        expected_second[13] &= 0x0FFF_FFFF;
        expected_second[14] = 0;
        expected_second[15] = 0;
        let mut expected_instances = expected_first.to_vec();
        expected_instances.extend_from_slice(&expected_second);
        assert_eq!(instance_out, expected_instances);
        assert_eq!(to_u32s(instance_result[1].clone()), vec![1]);
        assert_eq!(to_u32s(instance_result[2].clone()), vec![0x1234, u32::MAX]);

        // INSTANCES: a transform with a value no structure can take, or one flattened to nothing,
        // becomes the identity with mask 0, its id, flags and structure kept; a thin one passes.
        let identity = transform_words([1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        let good = [1.5f32, 0.0, 0.25, -4096.0, 0.0, 2.0, 0.0, 12.0, 0.0, 0.0, 0.5, 300.0];
        let scaled = |x: f32, y: f32, z: f32| [x, 0.0, 0.0, 5.0, 0.0, y, 0.0, 6.0, 0.0, 0.0, z, 7.0];
        let mut cases: Vec<([f32; 12], [u32; 12], u32)> = vec![(good, transform_words(good), 0xFF00_1234)];
        for (at, bad) in [(0, f32::NAN), (3, f32::INFINITY), (6, f32::NEG_INFINITY), (11, -2.0e10)] {
            let mut t = good;
            t[at] = bad;
            cases.push((t, identity, 0x0000_1234));
        }
        cases.push((scaled(1.0, 0.0, 1.0), identity, 0x0000_1234));
        cases.push((scaled(0.0, 0.0, 0.0), identity, 0x0000_1234));
        cases.push((scaled(1.0, 1e-5, -1.0), transform_words(scaled(1.0, 1e-5, -1.0)), 0xFF00_1234));
        let one_instance = |t: [f32; 12]| -> Vec<u8> {
            let mut words = transform_words(t).to_vec();
            // (no bottom level named: no table entry is looked up)
            words.extend_from_slice(&[0xFF00_1234, 0x0300_0056, 0, 0]);
            words_bytes(&words)
        };
        let no_table = words_bytes(&[0, 0, 0, 0]);
        let no_copies = words_bytes(&[0]);
        let one_out = vec![0xEE; 16 * 4];
        let one_array = vec![0xEE; 4];
        for (given, wanted, word) in cases {
            let result = run_multi_pass(
                &instances,
                &[&one_instance(given), &no_table, &no_copies],
                &[1, 0, 0, 0],
                &[&one_out, &misses_initial, &one_array],
                1,
            );
            let out = to_u32s(result[0].clone());
            assert_eq!(out[..12], wanted, "transform of {given:?}");
            assert_eq!(out[12..], [word, 0x0300_0056, 0, 0], "fields of {given:?}");
            assert_eq!(to_u32s(result[1].clone()), vec![0], "no miss counted for {given:?}");
        }
        // With rays that meet nothing (`PALMLINE_RT_NO_HITS`), the mask alone goes.
        let masked = pass(&device, "test instances", &crate::rt::shaders::instances_source(true), &INSTANCES_ROOT)
            .expect("INSTANCES (no hits) PSO");
        let result = run_multi_pass(
            &masked,
            &[&one_instance(good), &no_table, &no_copies],
            &[1, 0, 0, 0],
            &[&one_out, &misses_initial, &one_array],
            1,
        );
        let out = to_u32s(result[0].clone());
        assert_eq!(out[..12], transform_words(good));
        assert_eq!(out[12..], [0x0000_1234, 0x0300_0056, 0, 0]);

        // COPY reads and writes the same structured UAV without overlapping its ranges.
        let pool_initial = words_bytes(&[
            1,
            2,
            3,
            4,
            0xDEAD_BEEF,
            0xFEED_CAFE,
            0x1234_5678,
            0x8765_4321,
        ]);
        let copy_result = run_multi_pass(&copy, &[], &[0, 16, 1, 1], &[&pool_initial], 1);
        assert_eq!(
            to_u32s(copy_result.into_iter().next().unwrap()),
            vec![1, 2, 3, 4, 1, 2, 3, 4],
        );
    }
}

#[cfg(test)]
mod live_parts_tests {
    use super::live_parts;

    #[test]
    fn live_parts_keeps_entry_arrays_aligned_and_filters_optional_holds() {
        let buffers = [1u8, 2, 3, 4];
        let leases = [10u8];
        let spans = [20u8];
        let ranges = [30u8, 40];
        let items = [
            (
                true,
                0x01,
                0x101,
                99,
                &buffers[0],
                Some(&leases[0]),
                Some(&spans[0]),
                Some(&ranges[0]),
            ),
            (false, 0x10, 0x110, 1, &buffers[1], None, None, None),
            (
                false,
                0x20,
                0x220,
                2,
                &buffers[2],
                Some(&leases[0]),
                None,
                Some(&ranges[0]),
            ),
            (
                false,
                0x30,
                0x330,
                3,
                &buffers[3],
                None,
                Some(&spans[0]),
                Some(&ranges[1]),
            ),
        ];
        let (table, offsets, buffers, leases, spans, ranges) = live_parts(items, 3, |r| usize::from(*r));
        assert_eq!(table, [0x10, 0x110, 0x20, 0x220, 0x30, 0x330]);
        assert_eq!(offsets, [1, 2, 3]);
        assert_eq!(buffers, [2, 3, 4]);
        assert_eq!(leases, [10]);
        assert_eq!(spans, [20]);
        assert_eq!(ranges, [30, 40]);
    }

    /// What four compilers said of our passes and of two broken shaders.
    #[test]
    fn compiler_hint_blames_the_compiler_and_not_our_source() {
        use crate::rt::passes::compiler_hint;

        let compiler = [
            // Microsoft's 2013 d3dcompiler_47, every shader.
            Some("error X3506: unrecognized compiler target 'cs_5_1'"),
            // Proton Experimental 11's builtin, COPY (INSTANCES has its own test below).
            Some(
                "<anonymous>:7:41: E5005: Method 'Load4' is not defined on type 'RWByteAddressBuffer'.",
            ),
            // Ubuntu Wine 9.0's builtin, every shader: E_NOTIMPL and no error blob.
            None,
            Some(""),
        ];
        let source = [
            // SDK 10.0.28000's d3dcompiler_47.
            "(2,88): error X3000: syntax error: unexpected token '}'",
            "(2,74-87): error X3004: undeclared identifier 'undefined_name'",
            // Proton Experimental 11's builtin.
            "<anonymous>:2:110: E5000: syntax error, unexpected '}', expecting ';'",
            "<anonymous>:2:91: E5005: Identifier \"undefined_name\" is not declared.",
        ];
        for errors in compiler {
            assert!(compiler_hint(errors), "{errors:?}");
        }
        for errors in source {
            assert!(!compiler_hint(Some(errors)), "{errors}");
        }
    }

    /// INSTANCES fails on `misses.InterlockedAdd` under a Wine builtin, in the same words from
    /// Proton Experimental 11, GE-Proton11-11 and GE-Proton9-25. Only the `is not defined on
    /// type` match catches it. The SDK compiler, given a real misuse (`misses` declared
    /// read-only), must not get the hint: the method's name alone does not blame the compiler.
    #[test]
    fn compiler_hint_blames_the_compiler_for_a_missing_interlocked_add() {
        use crate::rt::passes::compiler_hint;

        assert!(compiler_hint(Some(
            "<anonymous>:42:10: E5005: Method 'InterlockedAdd' is not defined on type 'RWByteAddressBuffer'."
        )));
        assert!(!compiler_hint(Some(
            "(42,13-45): error X3088: ByteAddressBuffer<uint> object does not have method 'InterlockedAdd'"
        )));
    }

    #[test]
    fn live_parts_holds_shared_slab_once_without_dropping_ranges() {
        let slab = 7u8;
        let ranges = [10u8, 20];
        let items = [
            (false, 0x10, 0x110, 1, &slab, None::<&u8>, None::<&u8>, Some(&ranges[0])),
            (false, 0x20, 0x220, 2, &slab, None, None, Some(&ranges[1])),
        ];
        let (table, offsets, buffers, _, _, ranges) = live_parts(items, 2, |r| usize::from(*r));
        assert_eq!(table, [0x10, 0x110, 0x20, 0x220]);
        assert_eq!(offsets, [1, 2]);
        assert_eq!(buffers, [7]);
        assert_eq!(ranges, [10, 20]);
    }

    fn compile_cs_5_1(name: &str, source: &str) {
        use super::{D3DCompile, ID3DBlob, PCSTR, s};

        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        // SAFETY: static source string and entry/target literals live for the call.
        let res = unsafe {
            D3DCompile(
                source.as_ptr().cast(),
                source.len(),
                PCSTR::null(),
                None,
                None,
                s!("main"),
                s!("cs_5_1"),
                0,
                0,
                &mut code,
                Some(&mut errors),
            )
        };
        if let Err(e) = res {
            let msg = errors
                .map(|b| unsafe {
                    let s = std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize());
                    String::from_utf8_lossy(s).into_owned()
                })
                .unwrap_or_default();
            panic!("{name} shader failed to compile ({e}): {msg}");
        }
        let blob = code.expect("compiled DXBC blob");
        // SAFETY: valid COM blob returned by D3DCompile.
        assert!(unsafe { blob.GetBufferSize() } > 0, "{name} produced empty bytecode");
    }

    #[test]
    fn triangles_shader_hoists_transform_loads_and_compiles() {
        use super::TRIANGLES;

        let loop_pos = TRIANGLES.find("for (uint t = id.x;").expect("triangle loop present");
        let (before_loop, in_loop) = TRIANGLES.split_at(loop_pos);
        assert!(before_loop.contains("if (transform != 0u && id.x < triangles)"));
        assert_eq!(before_loop.matches("tf[tw").count(), 12);
        assert_eq!(in_loop.matches("tf[tw").count(), 0);

        compile_cs_5_1("rt::TRIANGLES", TRIANGLES);
    }

    #[test]
    fn copy_shader_uses_structured_uav_and_compiles() {
        use super::COPY;

        assert!(COPY.contains("RWStructuredBuffer<uint>"));
        assert!(!COPY.contains("RWByteAddressBuffer"));
        assert!(!COPY.contains(".Load4("));

        compile_cs_5_1("rt::COPY", COPY);
    }

    #[test]
    fn all_rt_helper_shaders_use_structured_buffers_and_compile() {
        use super::{COPY, TRIANGLES};
        use crate::rt::shaders::DECODE;
        use crate::rt::shaders::INSTANCES;
        use crate::rt::shaders::POSITIONS;

        for (name, src) in [
            ("rt::DECODE", DECODE),
            ("rt::POSITIONS", POSITIONS),
            ("rt::INSTANCES", INSTANCES),
            ("rt::TRIANGLES", TRIANGLES),
            ("rt::COPY", COPY),
        ] {
            assert!(!src.contains("ByteAddressBuffer"), "{name} must not use ByteAddressBuffer");
            assert!(!src.contains("RWByteAddressBuffer"), "{name} must not use RWByteAddressBuffer");
            compile_cs_5_1(name, src);
        }
    }

    #[test]
    fn updates_of_compacted_structures_write_no_compacted_size() {
        use super::record::{ALLOW_COMPACTION, ALLOW_UPDATE, takes_size};
        let flags = ALLOW_UPDATE | ALLOW_COMPACTION;
        // A full build, and an update of a structure that may still be compacted: sized.
        assert!(takes_size(flags, None, false));
        assert!(takes_size(flags | 0x20, Some(true), false));
        // An update of a compacted structure: no size, unless the title asks for one.
        assert!(!takes_size(flags | 0x20, Some(false), false));
        assert!(takes_size(flags | 0x20, Some(false), true));
        // Never without ALLOW_COMPACTION.
        assert!(!takes_size(ALLOW_UPDATE, None, true));
    }

    #[test]
    fn kept_indices_serve_only_the_same_decodes() {
        use crate::rt::structures::same_decodes;
        let kept = [(0usize, 0x1000u64, 64u32, false), (2, 0x1100, 9, true)];
        let decodes = [(0usize, (0xa000u64, 12u64), 64u32, false, 384u32), (2, (0xb000, 12), 9, true, 384)];
        // The source's address may change between build and update: the same decodes.
        let moved = [(0usize, (0xc000u64, 4u64), 64u32, false, 384u32), (2, (0xd000, 4), 9, true, 384)];
        assert!(same_decodes(&kept, &decodes));
        assert!(same_decodes(&kept, &moved));
        // Another geometry, triangle count, corner swap or number of decodes: not these indices.
        assert!(!same_decodes(&kept, &[(1, (0xa000, 12), 64, false, 384), (2, (0xb000, 12), 9, true, 384)]));
        assert!(!same_decodes(&kept, &[(0, (0xa000, 12), 63, false, 384), (2, (0xb000, 12), 9, true, 384)]));
        assert!(!same_decodes(&kept, &[(0, (0xa000, 12), 64, true, 384), (2, (0xb000, 12), 9, true, 384)]));
        assert!(!same_decodes(&kept, &decodes[..1]));
    }

    fn compacted_job() -> crate::rt::calls::Job {
        let mut job = crate::rt::calls::Job { dest: 0x10000, flags: 0x21, geom_sig: 17, ..Default::default() };
        job.info.ResultDataMaxSizeInBytes = 8192;
        job
    }

    fn update_batch(range: u64, sparse: bool, order: &[u32]) -> (Vec<(usize, u64, Option<u32>)>, Option<u64>) {
        use crate::rt::calls::{recording_jobs, refuse_build};
        use crate::rt::record::{BuildSource, build_room, geom_signature, lock_for_span, post_slot, takes_size};
        use std::{cell::RefCell, collections::BTreeMap};
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16_UINT;

        let make = |triangles| {
            let mut job = compacted_job();
            job.flags = 0x23;
            job.count = 1;
            let mut geometry = super::D3D12_RAYTRACING_GEOMETRY_DESC::default();
            geometry.Anonymous.Triangles.IndexFormat = DXGI_FORMAT_R16_UINT;
            geometry.Anonymous.Triangles.IndexCount = triangles * 3;
            job.geometries.push(geometry);
            job.geom_sig = geom_signature(false, 1, &job.geometries);
            if triangles == 2 && range == 8192 {
                job.info.ResultDataMaxSizeInBytes = 12288;
            }
            if range == 4096 && triangles == 1 {
                job.posts.push(0x30000);
            }
            job
        };
        let a = make(1);
        let compacted = BuildSource { layout: (false, true, 3, a.geom_sig), bytes: 4096, gpu: a.dest };
        let entries = RefCell::new(BTreeMap::from([(a.dest, compacted)]));
        let clear = |dest| {
            entries.borrow_mut().remove(&dest);
        };
        let current = || entries.borrow().get(&a.dest).copied();
        let mut jobs = Vec::new();
        for &triangles in order {
            let mut job = make(triangles);
            let need = job.reservation(&jobs, current).bytes;
            if need > range {
                refuse_build(&mut jobs, job.dest, clear);
            } else {
                job.placed_bytes = need;
                jobs.push(job);
            }
        }

        let mut recorded = Vec::new();
        let mut slots = 0;
        for (k, job) in recording_jobs(&mut jobs, clear) {
            let mut span = sparse.then_some(job.placed_bytes);
            let mut may_grow = true;
            let (_, plan) = lock_for_span(
                || ((), job.plan(current(), job.dest)),
                span,
                Some(range),
                &mut may_grow,
                |bytes| {
                    span = Some(bytes);
                    true
                },
            )
            .unwrap();
            if plan.bytes > build_room(span, Some(range)) {
                clear(job.dest);
                continue;
            }
            let sizes = takes_size(plan.flags, plan.updating().then_some(false), !job.posts.is_empty());
            let slot = post_slot(Some(&()), sizes, &mut slots).map(|s| s.1);
            recorded.push((k, plan.source, slot));
            entries.borrow_mut().insert(job.dest, BuildSource { layout: (false, true, 3, job.geom_sig), bytes: plan.bytes, gpu: job.dest });
        }
        (recorded, current().map(|s| s.bytes))
    }

    /// A build refused after an update of the same structure in the call: the update is
    /// recorded over its source, and the structure ends after it.
    #[test]
    fn batch_refusal_preserves_update_then_clears_destination() {
        let run = |sparse| update_batch(8192, sparse, &[1, 2]);
        let expected = (vec![(0, 0x10000, None)], None);
        assert_eq!([run(false), run(true)], [expected.clone(), expected]);
    }

    #[test]
    fn batch_refusal_allows_a_later_build_to_publish() {
        let run = |sparse| update_batch(8192, sparse, &[1, 2, 1]);
        let expected = (vec![(0, 0x10000, None), (2, 0, Some(0))], Some(8192));
        assert_eq!([run(false), run(true)], [expected.clone(), expected]);
    }

    #[test]
    fn batch_refusal_preserves_compacted_update_post_slot() {
        let run = |sparse| update_batch(4096, sparse, &[1, 2]);
        let expected = (vec![(0, 0x10000, Some(0))], None);
        assert_eq!([run(false), run(true)], [expected.clone(), expected]);
    }

    #[test]
    fn batch_refusal_alone_clears_destination() {
        for sparse in [false, true] {
            assert_eq!(update_batch(8192, sparse, &[2]), (vec![], None));
            assert_eq!(update_batch(8192, sparse, &[1]), (vec![(0, 0x10000, None)], Some(4096)));
        }
    }

    fn mixed_batch(order: impl IntoIterator<Item = crate::rt::calls::Job>) -> (Vec<u64>, Vec<Vec<u64>>) {
        use crate::rt::calls::{recording_jobs, refuse_build};
        use crate::rt::record::{BuildSource, build_runs};
        use std::{cell::RefCell, collections::BTreeMap};

        let a = compacted_job();
        let compacted = BuildSource { layout: (false, true, 1, a.geom_sig), bytes: 4096, gpu: a.dest };
        let control = BuildSource { gpu: 0x90000, ..compacted };
        let entries = RefCell::new(BTreeMap::from([(a.dest, compacted), (0x20000, control)]));
        let clear = |dest| {
            entries.borrow_mut().remove(&dest);
        };
        let mut jobs = Vec::new();
        for job in order {
            if job.refused {
                refuse_build(&mut jobs, job.dest, clear);
            } else {
                jobs.push(job);
            }
        }

        let mut sources = Vec::new();
        let mut tables = Vec::new();
        // As in record_jobs, a run's instance tables are read before its builds are recorded.
        for batch in build_runs(&mut jobs) {
            for _ in batch.iter().filter(|j| j.instances.is_some()) {
                let map = entries.borrow();
                let items =
                    map.iter().map(|(&at, s)| (false, at, s.gpu, 0, &(), None::<&()>, None::<&()>, None::<&()>));
                tables.push(live_parts(items, map.len(), |_| 0).0);
            }
            for (_, job) in recording_jobs(batch, clear) {
                if job.top {
                    continue;
                }
                let plan = job.plan(entries.borrow().get(&job.dest).copied(), job.dest);
                sources.push(plan.source);
                entries.borrow_mut().insert(job.dest, BuildSource { bytes: plan.bytes, ..compacted });
            }
        }
        (sources, tables)
    }

    fn top_job() -> crate::rt::calls::Job {
        crate::rt::calls::Job { dest: 0x30000, top: true, count: 2, instances: Some((0x40000, 0)), ..Default::default() }
    }

    #[test]
    fn mixed_batch_refusal_hides_only_the_refused_bottom() {
        use crate::rt::calls::Job;
        let (sources, tables) = mixed_batch([compacted_job(), Job::refusal(0x10000), top_job()]);
        assert_eq!(sources, [0x10000]);
        assert_eq!(tables, [vec![0x20000, 0x90000]]);
    }

    #[test]
    fn mixed_batch_refusal_preserves_the_earlier_table() {
        use crate::rt::calls::Job;
        let (_, tables) = mixed_batch([top_job(), Job::refusal(0x10000), top_job()]);
        assert_eq!(tables, [vec![0x10000, 0x10000, 0x20000, 0x90000], vec![0x20000, 0x90000]]);
    }

    #[test]
    fn mixed_batch_refusal_allows_republication_before_the_top() {
        use crate::rt::calls::Job;
        let refused = || Job::refusal(0x10000);
        let (sources, tables) = mixed_batch([compacted_job(), refused(), compacted_job(), top_job()]);
        assert_eq!(sources, [0x10000, 0]);
        assert_eq!(tables, [vec![0x10000, 0x10000, 0x20000, 0x90000]]);

        // A table between the refusal and the build again tells a new entry from a stale one.
        let (sources, tables) = mixed_batch([compacted_job(), refused(), top_job(), compacted_job(), top_job()]);
        assert_eq!(sources, [0x10000, 0]);
        assert_eq!(tables, [vec![0x20000, 0x90000], vec![0x10000, 0x10000, 0x20000, 0x90000]]);
    }

    fn packed_job(counts: &[u32]) -> crate::rt::calls::Job {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16_UINT;
        let mut job = compacted_job();
        job.count = counts.len() as u32;
        for (g, &n) in counts.iter().enumerate() {
            let mut geometry = super::D3D12_RAYTRACING_GEOMETRY_DESC::default();
            geometry.Anonymous.Triangles.IndexFormat = DXGI_FORMAT_R16_UINT;
            geometry.Anonymous.Triangles.IndexCount = n * 3;
            geometry.Anonymous.Triangles.VertexCount = 3;
            geometry.Anonymous.Triangles.VertexBuffer.StartAddress = 0x8000;
            job.geometries.push(geometry);
            job.decodes.push((g, (0x9000, 0), n, false, 65536));
        }
        job.geom_sig = crate::rt::record::geom_signature(false, job.count, &job.geometries);
        job
    }

    fn check_packed_retry(counts: &[u32], expected_bytes: u64, expected_dispatches: &[(u32, u64)]) {
        use crate::rt::passes::copy_view;
        use crate::rt::record::{BuildSource, decode_indices};
        use crate::rt::structures::{Kept, same_decodes};
        use std::sync::Arc;

        // A second job's single triangle gives the shared buffer of the call another 256 bytes.
        let mut job = packed_job(counts);
        let mut other = packed_job(&[1]);
        let capacity = job.index_len() + other.index_len();
        let mut shared = (0x100000, 0);
        let snapshot = decode_indices(&mut job, &mut shared, Some(&()), |_, _, _| {}).unwrap();
        let next = decode_indices(&mut other, &mut shared, Some(&()), |_, _, _| {}).unwrap();
        assert_eq!(next.at[0].1, shared.0 + shared.1 - 256);
        assert!(shared.1 <= capacity);
        assert!(snapshot.at.iter().all(|&(_, at, ..)| (shared.0..shared.0 + capacity).contains(&at)));
        let replacement = Arc::new(Kept { resource: (), at: snapshot.at.clone() });
        assert!(same_decodes(&snapshot.at, &job.decodes));
        let source = BuildSource { layout: (false, true, 1, job.geom_sig), bytes: 4096, gpu: job.dest };
        let plan = job.plan(Some(source), job.dest);
        assert!(plan.updating());
        assert!(!plan.install_cached_indices(&snapshot, Some(&replacement), &mut job.geometries));

        let bytes = job.index_len();
        let base = 0x200000;
        let mut dispatches = Vec::new();
        let kept = decode_indices(&mut job, &mut (base, 0), Some(&()), |constants, _, to| {
            dispatches.push((constants[0], to - base));
        })
        .unwrap();
        assert_eq!(bytes, expected_bytes);
        assert_eq!(dispatches, expected_dispatches);
        assert!(same_decodes(&kept.at, &job.decodes));
        let mut reused = packed_job(counts);
        assert!(plan.install_cached_indices(&kept, Some(&kept), &mut reused.geometries));
        for &(g, address, n, _) in &kept.at {
            assert!((base..base + bytes).contains(&address));
            for build in [&job, &reused] {
                // SAFETY: the fixture made every geometry indexed triangles.
                let t = unsafe { build.geometries[g].Anonymous.Triangles };
                assert_eq!((t.IndexCount, t.IndexBuffer), (n * 3, address));
                assert_eq!(copy_view(t.IndexBuffer), (address, 0));
            }
        }
    }

    #[test]
    fn packed_retry_mixed_keeps_trailing_empty_indices_in_range() {
        check_packed_retry(&[10881, 0], 65536, &[(10881, 0)]);
        check_packed_retry(&[1, 0, 1], 512, &[(1, 0), (1, 256)]);
    }

    #[test]
    fn packed_retry_empty_has_a_live_index_binding() {
        check_packed_retry(&[0], 256, &[]);
    }

    #[test]
    fn packed_retry_all_empty_shares_one_live_index_binding() {
        check_packed_retry(&[0, 0], 256, &[]);
    }

    #[test]
    fn recording_reacquires_span_after_prior_job_clears_destination() {
        use crate::rt::record::{BuildSource, lock_for_span};
        use std::{collections::BTreeMap, sync::RwLock};

        let mut prior = compacted_job();
        let job = compacted_job();
        let compacted = BuildSource { layout: (false, true, 1, 17), bytes: 4096, gpu: job.dest };
        let entries = RwLock::new(BTreeMap::from([(job.dest, compacted)]));
        prior.placed_bytes = prior.reservation(&[], || entries.read().unwrap().get(&job.dest).copied()).bytes;
        let reserved = job
            .reservation(std::slice::from_ref(&prior), || panic!("an earlier job at the same destination comes first"))
            .bytes;
        assert_eq!(reserved, 4096);
        // The earlier job's scratch is short: its refusal ends the compacted source.
        prior.info.UpdateScratchDataSizeInBytes = 2048;
        prior.scratch = Some((0x20000, 1024));
        let short = prior.plan(Some(compacted), prior.dest).scratch_bytes(&prior.info, prior.scratch, || {
            entries.write().unwrap().remove(&job.dest);
        });
        assert!(short.is_none());
        let mut acquired = Vec::new();
        let mut may_grow = true;
        let (locked, plan) = lock_for_span(
            || {
                let m = entries.write().unwrap();
                let plan = job.plan(m.get(&job.dest).copied(), job.dest);
                (m, plan)
            },
            Some(reserved),
            Some(8192),
            &mut may_grow,
            |bytes| {
                // The build is chosen again even where a source stands there again meanwhile.
                entries.try_write().expect("map let go for the span").insert(job.dest, compacted);
                acquired.push(bytes);
                true
            },
        )
        .unwrap();
        assert_eq!(acquired, [8192]);
        assert_eq!((plan.source, plan.bytes), (job.dest, 4096));
        assert!(locked.contains_key(&job.dest));
        assert!(!may_grow);
    }

    #[test]
    fn recording_grows_for_a_full_build_only_within_the_title_range() {
        use crate::rt::record::{build_room, lock_for_span};
        for (range, expected) in [(8192, Some(8192)), (4096, None)] {
            let mut job = compacted_job();
            job.info.ScratchDataSizeInBytes = 4096;
            job.scratch = Some((0x20000, 4096));
            let mut may_grow = true;
            let mut acquired = None;
            let (_, plan) = lock_for_span(
                || ((), job.plan(None, job.dest)),
                Some(4096),
                Some(range),
                &mut may_grow,
                |bytes| {
                    acquired = Some(bytes);
                    true
                },
            )
            .unwrap();
            assert_eq!(plan.scratch_bytes(&job.info, job.scratch, || panic!("a full build's scratch fits")), Some(4096));
            assert_eq!(acquired, expected);
            assert_eq!((plan.flags, plan.source, plan.bytes), (1, 0, 8192));
            assert_eq!(plan.bytes <= build_room(acquired.or(Some(4096)), Some(range)), expected.is_some());
        }
    }

    #[test]
    fn recording_bounds_retries_and_stops_if_sparse_backing_is_unavailable() {
        use crate::rt::record::{build_room, lock_for_span};
        let job = compacted_job();
        let mut may_grow = true;
        assert!(
            lock_for_span(|| ((), job.plan(None, job.dest)), Some(4096), Some(8192), &mut may_grow, |_| false).is_none()
        );
        let (_, plan) = lock_for_span(|| ((), job.plan(None, job.dest)), Some(4096), Some(8192), &mut may_grow, |_| {
            panic!("a span is grown once a job")
        })
        .unwrap();
        assert!(plan.bytes > build_room(Some(4096), Some(8192)));
    }

    #[test]
    fn recording_selects_cached_indices_only_from_the_locked_update() {
        use super::D3D12_RAYTRACING_GEOMETRY_DESC;
        use crate::rt::record::{BuildPlan, BuildSource, standing};
        use crate::rt::structures::{Kept, same_decodes};
        use std::sync::Arc;

        let job = compacted_job();
        let current = BuildSource { layout: (false, true, 1, 17), bytes: 4096, gpu: job.dest };
        assert!(standing(&job, &[], current));
        assert!(!standing(&job, &[compacted_job()], current));
        assert!(!standing(&job, &[], BuildSource { gpu: job.dest + 4096, ..current }));
        let update = job.plan(Some(current), job.dest);
        let snapshot = Arc::new(Kept { resource: (), at: vec![(0, 0x3000, 1, false)] });
        let replacement = Arc::new(Kept { resource: (), at: vec![(0, 0x4000, 1, false)] });
        let decodes = [(0, (0x9000, 0), 1, false, 6)];
        assert!(same_decodes(&snapshot.at, &decodes));
        assert!(same_decodes(&replacement.at, &decodes));
        let select = |plan: &BuildPlan, source| {
            let mut geometry = [D3D12_RAYTRACING_GEOMETRY_DESC::default()];
            let reused = plan.install_cached_indices(&snapshot, source, &mut geometry);
            // SAFETY: the fixture describes one triangle geometry.
            (reused, unsafe { geometry[0].Anonymous.Triangles.IndexBuffer })
        };
        assert_eq!(select(&update, Some(&snapshot)), (true, 0x3000));
        assert_eq!(select(&update, Some(&replacement)), (false, 0));
        assert_eq!(select(&update, None), (false, 0));
        assert_eq!(select(&job.plan(None, job.dest), Some(&snapshot)), (false, 0));
    }

    #[test]
    fn non_update_reserves_full_bytes_with_an_earlier_compacted_job() {
        let mut prior = compacted_job();
        prior.placed_bytes = 4096;
        let mut job = compacted_job();
        job.flags &= !0x20;
        let plan = job.reservation(&[prior], || panic!("a full build looks nothing up in the map"));
        assert_eq!((plan.flags, plan.source, plan.bytes), (1, 0, 8192));
    }

    #[test]
    fn update_fallback_uses_the_source_standing_at_record_time() {
        use crate::rt::record::{BuildSource, plan_build};

        let gpu = 0x10000;
        let source = BuildSource { layout: (false, true, 3, 17), bytes: 4096, gpu };
        let plan = |current| plan_build(current, false, 0x23, 17, gpu, 8192);
        let before = plan(Some(source));
        assert_eq!((before.flags, before.source, before.bytes), (0x23, gpu, 4096));
        for current in [
            None,
            Some(BuildSource { layout: (false, true, 1, 17), ..source }),
            Some(BuildSource { layout: (false, true, 3, 18), ..source }),
            Some(BuildSource { gpu: gpu + 4096, ..source }),
        ] {
            let after = plan(current);
            assert_eq!((after.flags, after.source, after.bytes), (3, 0, 8192));
        }
        let replaced = plan(Some(BuildSource { bytes: 6144, ..source }));
        assert_eq!((replaced.flags, replaced.source, replaced.bytes), (0x23, gpu, 6144));
    }

    #[test]
    fn update_fallback_reserves_full_bytes_for_incompatible_layouts() {
        use super::D3D12_RAYTRACING_GEOMETRY_DESC;
        use crate::rt::record::{BuildSource, geom_signature, plan_build};

        let mut triangle = D3D12_RAYTRACING_GEOMETRY_DESC::default();
        let bare = geom_signature(false, 1, &[triangle]);
        triangle.Anonymous.Triangles.Transform3x4 = 0x1000;
        let transformed = geom_signature(false, 1, &[triangle]);
        let current = BuildSource { layout: (false, true, 3, transformed), bytes: 4096, gpu: 0x10000 };
        let reserve = |s, flags, sig| plan_build(Some(s), false, flags, sig, 0x10000, 8192).bytes;
        assert_eq!(reserve(current, 0x23, transformed), 4096);
        for bytes in [4096, 12288] {
            let s = BuildSource { bytes, ..current };
            assert_eq!(reserve(s, 0x21, transformed), 8192, "other build flags");
            assert_eq!(reserve(s, 0x23, bare), 8192, "a transform where there was none");
            assert_eq!(reserve(s, 0x23, geom_signature(false, 2, &[triangle, triangle])), 8192, "another geometry count");
        }
    }

    /// The size check `record_jobs` makes before a build is recorded: `plan_build` decides what
    /// the build writes, `build_room` how many bytes it may write. With no span
    /// (`PALMLINE_WINE_NO_SPARSE`, whole buffers) the title's range alone must still bound it.
    #[test]
    fn a_build_never_writes_past_the_range_the_title_gave_it() {
        use crate::rt::record::{BuildSource, build_room, geom_signature, plan_build};

        // (existing structure, flags asked, geometry signature, standing size, full build size,
        // span bytes, the title's range) -> recorded or refused, as `record_jobs` decides it.
        let decide = |existing: (bool, bool, u32, u64),
                      flags: u32,
                      sig: u64,
                      standing: u64,
                      full: u64,
                      span: Option<u64>,
                      range: Option<u64>| {
            let source = BuildSource { layout: existing, bytes: standing, gpu: 4096 };
            plan_build(Some(source), false, flags, sig, 4096, full).bytes <= build_room(span, range)
        };
        let sig = geom_signature(false, 3, &[]);
        let other = geom_signature(false, 4, &[]);
        let existing = (false, true, 0x05, sig);
        const KIB4: u64 = 4096;
        const KIB8: u64 = 8192;

        // No span, 4 KiB of range, a 4 KiB standing structure, an 8 KiB full build: an update in
        // place fits exactly.
        assert!(decide(existing, 0x25, sig, KIB4, KIB8, None, Some(KIB4)));
        // The geometry changed: the update is a full build, 8 KiB into 4 KiB of range: refused.
        assert!(!decide(existing, 0x25, other, KIB4, KIB8, None, Some(KIB4)));
        // A smaller span wins over the title's range.
        assert!(!decide(existing, 0x25, sig, KIB4, KIB8, Some(2048), Some(KIB4)));
        // No block and no span (a rehydrate's): not limited by this check.
        assert!(decide(existing, 0x05, sig, KIB4, KIB8, None, None));

        // The reported case: a 64,896-byte rebuild of a structure the title compacted into
        // 42,112 bytes. Refused with no span, and with a 65,536-byte span that would let it in.
        const COMPACTED: u64 = 42_112;
        const REBUILD: u64 = 64_896;
        assert!(!decide(existing, 0x25, other, COMPACTED, REBUILD, None, Some(COMPACTED)));
        assert!(!decide(existing, 0x25, other, COMPACTED, REBUILD, Some(65_536), Some(COMPACTED)));
        // Control: the compatible update writes the compacted size, an exact fit.
        assert!(decide(existing, 0x25, sig, COMPACTED, REBUILD, None, Some(COMPACTED)));
        assert!(decide(existing, 0x25, sig, COMPACTED, REBUILD, Some(65_536), Some(COMPACTED)));
        // An update with nothing standing there is a full build's size.
        assert_eq!(plan_build(None, false, 0x25, sig, 4096, REBUILD).bytes, REBUILD);
    }

    #[test]
    fn update_compatible_rejects_flag_and_geometry_mismatches() {
        use super::{ D3D12_RAYTRACING_GEOMETRY_DESC, D3D12_RAYTRACING_GEOMETRY_DESC_0, D3D12_RAYTRACING_GEOMETRY_FLAG_NONE, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE, D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC, D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES};
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16_UINT;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32G32B32_FLOAT;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT;
        use super::record::{geom_signature, update_compatible};

        let make_tri = |vcount, icount, ifmt, transform, flags| D3D12_RAYTRACING_GEOMETRY_DESC {
            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
            Flags: flags,
            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                    Transform3x4: transform,
                    IndexFormat: ifmt,
                    VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                    IndexCount: icount,
                    VertexCount: vcount,
                    IndexBuffer: 0,
                    VertexBuffer: Default::default(),
                },
            },
        };

        let base_geom = [make_tri(100, 300, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let sig_base = geom_signature(false, 1, &base_geom);
        let existing = (false, true, 0x05, sig_base); // ALLOW_UPDATE | PREFER_FAST_TRACE

        // Exact match with PERFORM_UPDATE (0x20) set is allowed.
        assert!(update_compatible(existing, false, 0x25, sig_base));
        // Moving vertex/index addresses (not hashed) with identical topology stays compatible.
        assert!(update_compatible(existing, false, 0x25, geom_signature(false, 1, &base_geom)));
        // Mismatched non-update build flags (e.g. PREFER_FAST_BUILD vs PREFER_FAST_TRACE) rejected.
        assert!(!update_compatible(existing, false, 0x29, sig_base));
        // Mismatched level or non-updatable structure rejected.
        assert!(!update_compatible(existing, true, 0x25, sig_base));
        assert!(!update_compatible((false, false, 0x05, sig_base), false, 0x25, sig_base));
        // Any topology/format/flag/transform-presence change invalidates the signature.
        let diff_vcount = [make_tri(101, 300, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let diff_icount = [make_tri(100, 303, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let diff_ifmt = [make_tri(100, 300, DXGI_FORMAT_R32_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let diff_xform = [make_tri(100, 300, DXGI_FORMAT_R16_UINT, 0x1000, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let diff_gflag = [make_tri(100, 300, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_NONE)];
        for alt in [&diff_vcount, &diff_icount, &diff_ifmt, &diff_xform, &diff_gflag] {
            let sig = geom_signature(false, 1, alt);
            assert!(!update_compatible(existing, false, 0x25, sig));
        }
        // TLAS instance count mismatch also rejected (VUID-vkCmdBuildAccelerationStructuresKHR-primitiveCount-03769).
        let tlas_sig_10 = geom_signature(true, 10, &[]);
        let tlas_sig_11 = geom_signature(true, 11, &[]);
        assert!(update_compatible((true, true, 0x01, tlas_sig_10), true, 0x21, tlas_sig_10));
        assert!(!update_compatible((true, true, 0x01, tlas_sig_10), true, 0x21, tlas_sig_11));
    }

    #[test]
    fn counts_buffer_uses_device_local_vram_without_diagnostics_and_covers_all_slots() {
        use super::{
            COUNT_DWORDS, COUNTS_BYTES, COUNTS_DWORDS, CountsHeap, POSITION_COUNTS, POSITION_COUNTS_AT,
            counts_heap_for,
        };

        assert_eq!(counts_heap_for(false), CountsHeap::DeviceLocal);
        assert_eq!(counts_heap_for(true), CountsHeap::CpuShared);
        #[cfg(not(feature = "diagnostics"))]
        assert_eq!(counts_heap_for(cfg!(feature = "diagnostics")), CountsHeap::DeviceLocal);
        #[cfg(feature = "diagnostics")]
        assert_eq!(counts_heap_for(cfg!(feature = "diagnostics")), CountsHeap::CpuShared);

        // Buffer must cover both translated-site + instance-miss counters and the 16 replacement
        // position counters starting at byte 34000 (RT_COUNTS_AT).
        assert_eq!(COUNTS_BYTES, u64::from(COUNTS_DWORDS) * 4);
        assert!(COUNTS_BYTES >= u64::from(COUNT_DWORDS) * 4);
        assert!(COUNTS_BYTES >= 34000 + u64::from(POSITION_COUNTS) * 4);
        assert_eq!(POSITION_COUNTS_AT * 4, 34000);
    }

    #[test]
    fn pre_copy_uav_targets_includes_dest_and_positions_pool_without_duplicates() {
        use crate::rt::passes::pre_copy_uav_targets;

        // Distinct AS buffers + positions copy: barriers all three in one batch.
        let (targets, len) = pre_copy_uav_targets(1u32, 2, Some(3));
        assert_eq!(&targets[..len], &[1, 2, 3]);

        // Distinct AS buffers without positions copy: barriers source and destination.
        let (targets, len) = pre_copy_uav_targets(1u32, 2, None);
        assert_eq!(&targets[..len], &[1, 2]);

        // Suballocated source and destination in the same buffer + positions copy: deduplicates AS buffer.
        let (targets, len) = pre_copy_uav_targets(1u32, 1, Some(3));
        assert_eq!(&targets[..len], &[1, 3]);

        // Same AS buffer and no positions copy: single barrier.
        let (targets, len) = pre_copy_uav_targets(1u32, 1, None);
        assert_eq!(&targets[..len], &[1]);
    }
}

#[cfg(test)]
mod barrier_after_copies_tests {
    use crate::rt::record::barrier_after_copies;

    #[test]
    fn calls_without_copies_put_none() {
        assert!(!barrier_after_copies(false, true, true));
        assert!(!barrier_after_copies(false, false, false));
    }

    #[test]
    fn native_windows_puts_none() {
        assert!(!barrier_after_copies(true, false, true));
        assert!(!barrier_after_copies(true, false, false));
    }

    #[test]
    fn other_vendors_under_wine_put_none() {
        assert!(!barrier_after_copies(true, true, false));
    }

    // LalondeCx/LaLarp 16b11f9 (gamingwithhomie/larp pull request 1690)
    #[test]
    fn update_preserves_allow_compaction_and_skips_only_wine_post_build_query() {
        use super::{ALLOW_COMPACTION, emit_post_build_query, normalize_update_flags};

        let source_flags = ALLOW_COMPACTION | 0x1; // ALLOW_UPDATE
        let update_req = source_flags | 0x20; // PERFORM_UPDATE

        // Valid in-place update keeps exact source flags (including ALLOW_COMPACTION).
        let (norm_flags, updating, fell_back) = normalize_update_flags(update_req, true);
        assert!(updating);
        assert!(!fell_back);
        assert_eq!(norm_flags & !0x20, source_flags);
        assert_ne!(norm_flags & ALLOW_COMPACTION, 0);

        // Missing/non-updatable target falls back to full build while keeping ALLOW_COMPACTION.
        let (fb_flags, fb_updating, fb_flag) = normalize_update_flags(update_req, false);
        assert!(!fb_updating);
        assert!(fb_flag);
        assert_eq!(fb_flags, source_flags);

        // Post-build query suppression only applies to Wine in-place updates.
        assert!(!emit_post_build_query(true, true, true));
        assert!(emit_post_build_query(true, false, true));
        assert!(emit_post_build_query(true, true, false));
        assert!(!emit_post_build_query(false, false, true));
        assert!(!emit_post_build_query(false, true, false));
    }
}

#[cfg(test)]
mod batched_read_tests {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    use super::calls::{
        POST_BUILD_ACTIVE_BYTES, RawBuildDesc, RawBuildDescPrefix, RawGeometryDesc, RawInputsHeader, RawPostBuildDesc, RawRehydrateDesc, decode_build_prefix_bytes, decode_post_build_entry, decode_rehydrate_bytes, post_asks_from, post_asks_from_with, read_build_batch_with, read_rehydrate_batch_with,
    };
    use super::inputs::{
        Described, Header, decode_geometry, decode_geometry_bytes, decode_header, decode_header_bytes, describe, describe_with, for_each_geometry_desc, for_each_geometry_desc_with, header,
    };
    use super::structures::Refusal;

    fn bounded_reader<'a>(base: u64, backing: &'a [u8]) -> impl FnMut(u64, &mut [u8]) -> bool + 'a {
        move |at, dst| {
            let Some(off) = at.checked_sub(base) else { return false };
            let Ok(off) = usize::try_from(off) else { return false };
            let Some(end) = off.checked_add(dst.len()) else { return false };
            let Some(src) = backing.get(off..end) else { return false };
            dst.copy_from_slice(src);
            true
        }
    }

    fn legacy_decode_header(bytes: &[u8]) -> Result<Header, Refusal> {
        let r32 = |off: usize| -> Option<u32> {
            let s = bytes.get(off..off + 4)?;
            Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        };
        let r64 = |off: usize| -> Option<u64> {
            let s = bytes.get(off..off + 8)?;
            Some(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
        };
        let (Some(kind), Some(flags), Some(count), Some(layout), Some(descs)) =
            (r32(0), r32(4), r32(8), r32(12), r64(16))
        else {
            return Err(Refusal::Unreadable);
        };
        if count > 0 && layout != 0 {
            return Err(Refusal::Layout);
        }
        Ok(Header { top: kind == 0, flags: flags & 0x3F, count, descs })
    }

    fn assert_described_eq(a: &Described, b: &Described) {
        assert_eq!(a.index_format, b.index_format);
        assert_eq!(a.vertex_format, b.vertex_format);
        assert_eq!(a.transform, b.transform);
        assert_eq!(a.indices, b.indices);
        assert_eq!(a.vertices, b.vertices);
        assert_eq!(a.ib, b.ib);
        assert_eq!(a.vb, b.vb);
        assert_eq!(a.stride, b.stride);
        assert_eq!(a.swap, b.swap);
        assert_eq!(a.desc.Type, b.desc.Type);
        assert_eq!(a.desc.Flags, b.desc.Flags);
        // SAFETY: `decode_geometry` always populates the `Triangles` union arm.
        let (ta, tb) = unsafe { (a.desc.Anonymous.Triangles, b.desc.Anonymous.Triangles) };
        assert_eq!(ta.Transform3x4, tb.Transform3x4);
        assert_eq!(ta.IndexFormat, tb.IndexFormat);
        assert_eq!(ta.VertexFormat, tb.VertexFormat);
        assert_eq!(ta.IndexCount, tb.IndexCount);
        assert_eq!(ta.VertexCount, tb.VertexCount);
        assert_eq!(ta.IndexBuffer, tb.IndexBuffer);
        assert_eq!(ta.VertexBuffer.StartAddress, tb.VertexBuffer.StartAddress);
        assert_eq!(ta.VertexBuffer.StrideInBytes, tb.VertexBuffer.StrideInBytes);
    }

    fn make_raw_geometry_bytes(
        kind: u32,
        flags: u32,
        transform: u64,
        index_format: u32,
        vertex_format: u32,
        indices: u32,
        vertices: u32,
        ib: u64,
        vb: u64,
        stride_word: u64,
    ) -> [u8; 56] {
        let mut buf = [0u8; 56];
        buf[0..4].copy_from_slice(&kind.to_le_bytes());
        buf[4..8].copy_from_slice(&flags.to_le_bytes());
        buf[8..16].copy_from_slice(&transform.to_le_bytes());
        buf[16..20].copy_from_slice(&index_format.to_le_bytes());
        buf[20..24].copy_from_slice(&vertex_format.to_le_bytes());
        buf[24..28].copy_from_slice(&indices.to_le_bytes());
        buf[28..32].copy_from_slice(&vertices.to_le_bytes());
        buf[32..40].copy_from_slice(&ib.to_le_bytes());
        buf[40..48].copy_from_slice(&vb.to_le_bytes());
        buf[48..56].copy_from_slice(&stride_word.to_le_bytes());
        buf
    }

    #[test]
    fn header_contiguous_read_matches_legacy_reads_across_valid_error_and_short_cases() {
        let cases = [
            // Top level with high title flag bits masked to 0x3F.
            (0u32, 0xFFFF_FF3Fu32, 128u32, 0u32, 0x0000_1234_5678_9ABCu64),
            // Bottom level with array layout.
            (1u32, 0x15u32, 17u32, 0u32, 0x0000_DEAD_BEEF_0000u64),
            // Count == 0 ignores non-zero layout.
            (1u32, 0x04u32, 0u32, 1u32, 0u64),
            // Count > 0 with non-zero layout -> Refusal::Layout.
            (0u32, 0x01u32, 4u32, 1u32, 0x1000u64),
        ];
        for (kind, flags, count, layout, descs) in cases {
            let mut raw_bytes = [0u8; 24];
            raw_bytes[0..4].copy_from_slice(&kind.to_le_bytes());
            raw_bytes[4..8].copy_from_slice(&flags.to_le_bytes());
            raw_bytes[8..12].copy_from_slice(&count.to_le_bytes());
            raw_bytes[12..16].copy_from_slice(&layout.to_le_bytes());
            raw_bytes[16..24].copy_from_slice(&descs.to_le_bytes());

            let expected = legacy_decode_header(&raw_bytes);
            assert_eq!(decode_header_bytes(&raw_bytes), expected);

            let raw_struct = RawInputsHeader { kind, flags, count, layout, descs };
            assert_eq!(decode_header(raw_struct), expected);
            assert_eq!(header(&raw_struct as *const RawInputsHeader as usize as u64), expected);
        }

        // Null pointer and every short slice 0..24 fail with Refusal::Unreadable.
        assert_eq!(header(0), Err(Refusal::Unreadable));
        let full = [0u8; 24];
        for short in 0..24 {
            assert_eq!(decode_header_bytes(&full[..short]), Err(Refusal::Unreadable));
            assert_eq!(legacy_decode_header(&full[..short]), Err(Refusal::Unreadable));
        }
    }

    #[test]
    fn geometry_contiguous_read_matches_field_offsets_and_error_precedence() {
        let stand_in = 0x0000_0000_CAFE_0000u64;

        // Quantised positions (format 16 -> R32G32B32_FLOAT, stride 12) + packed indices
        // (format 53 -> R16_UINT, count rounded down to multiple of 3) + corner swap bit 15.
        let raw_bytes = make_raw_geometry_bytes(
            0,
            0xFFFF_FF03, // masked to & 3
            0x0000_0010_0000_1000,
            53,
            16,
            101, // 101 / 3 * 3 == 99
            42,
            0x0000_0020_0000_2000,
            0x0000_0030_0000_3000,
            0xFFFF_8008, // stride = 8 (aligned to 4), swap = true
        );
        let by_bytes = decode_geometry_bytes(&raw_bytes, stand_in).expect("valid quantised+packed geometry");
        let by_mem = describe(raw_bytes.as_ptr() as usize as u64, stand_in).expect("live memory read");
        assert_described_eq(&by_bytes, &by_mem);
        assert_eq!(by_bytes.stride, 8);
        assert!(by_bytes.swap);
        assert_eq!(by_bytes.desc.Flags, D3D12_RAYTRACING_GEOMETRY_FLAGS(3));
        // SAFETY: triangles arm.
        let tri = unsafe { by_bytes.desc.Anonymous.Triangles };
        assert_eq!(tri.Transform3x4, stand_in);
        assert_eq!(tri.IndexFormat, DXGI_FORMAT_R16_UINT);
        assert_eq!(tri.VertexFormat, DXGI_FORMAT_R32G32B32_FLOAT);
        assert_eq!(tri.IndexCount, 99);
        assert_eq!(tri.VertexCount, 42);
        assert_eq!(tri.IndexBuffer, stand_in);
        assert_eq!(tri.VertexBuffer.StartAddress, stand_in);
        assert_eq!(tri.VertexBuffer.StrideInBytes, 12);

        // Non-indexed R32G32B32_FLOAT (format 6), zero transform and zero vertices.
        let plain_bytes = make_raw_geometry_bytes(0, 1, 0, 0, 6, 0, 0, 0, 0x4000, 16);
        let plain = decode_geometry_bytes(&plain_bytes, stand_in).expect("valid empty plain geometry");
        assert!(!plain.swap);
        assert_eq!(plain.stride, 16);
        // SAFETY: triangles arm.
        let ptri = unsafe { plain.desc.Anonymous.Triangles };
        assert_eq!(ptri.Transform3x4, 0);
        assert_eq!(ptri.IndexFormat, DXGI_FORMAT_UNKNOWN);
        assert_eq!(ptri.VertexFormat, DXGI_FORMAT_R32G32B32_FLOAT);
        assert_eq!(ptri.IndexBuffer, 0);
        assert_eq!(ptri.VertexBuffer.StartAddress, 0);
        assert_eq!(ptri.VertexBuffer.StrideInBytes, 16);

        // Refusal cases match legacy checks.
        let proc_bytes = make_raw_geometry_bytes(1, 0, 0, 0, 6, 0, 3, 0, 0, 12);
        assert!(matches!(decode_geometry_bytes(&proc_bytes, stand_in), Err(Refusal::Procedural)));
        // Procedural error precedence preserved even on a short slice (>= 4 bytes).
        assert!(matches!(decode_geometry_bytes(&proc_bytes[..4], stand_in), Err(Refusal::Procedural)));
        assert!(matches!(decode_geometry_bytes(&proc_bytes[..3], stand_in), Err(Refusal::Unreadable)));

        let bad_vfmt = make_raw_geometry_bytes(0, 0, 0, 0, 999, 0, 3, 0, 0, 12);
        assert!(matches!(decode_geometry_bytes(&bad_vfmt, stand_in), Err(Refusal::VertexFormat)));

        let bad_align = make_raw_geometry_bytes(0, 0, 0, 0, 6, 0, 3, 0, 0, 10); // comp=4, stride=10
        assert!(matches!(decode_geometry_bytes(&bad_align, stand_in), Err(Refusal::Alignment)));

        let bad_ifmt = make_raw_geometry_bytes(0, 0, 0, 99, 6, 3, 3, 0, 0, 12);
        assert!(matches!(decode_geometry_bytes(&bad_ifmt, stand_in), Err(Refusal::IndexFormat)));

        // Every short triangle slice 0..56 returns Refusal::Unreadable.
        for short in 0..56 {
            assert!(
                matches!(decode_geometry_bytes(&raw_bytes[..short], stand_in), Err(Refusal::Unreadable)),
                "short geometry len {short} must fail"
            );
        }
        assert!(matches!(describe(0, stand_in), Err(Refusal::Unreadable)));
    }

    #[test]
    fn for_each_geometry_desc_spans_multiple_64_entry_chunks_with_exact_parity() {
        let count = 135usize; // > 2 chunks of 64
        let raw_list: Vec<RawGeometryDesc> = (0..count)
            .map(|i| RawGeometryDesc {
                kind: 0,
                flags: (i as u32) & 3,
                transform: if i % 3 == 0 { 0x1000 + i as u64 } else { 0 },
                index_format: if i % 2 == 0 { 57 } else { 42 },
                vertex_format: 6,
                indices: (i as u32 + 1) * 3,
                vertices: (i as u32 + 1) * 3,
                ib: 0x2000 + (i as u64) * 64,
                vb: 0x3000 + (i as u64) * 128,
                stride_word: 12,
            })
            .collect();

        let stand_in = 0xABCD_0000u64;
        let mut collected = Vec::new();
        for_each_geometry_desc(raw_list.as_ptr() as usize as u64, count as u32, stand_in, |d| {
            collected.push(d);
            Ok(())
        })
        .expect("multi-chunk geometry batch succeeds");

        assert_eq!(collected.len(), count);
        for (i, d) in collected.iter().enumerate() {
            let expected = decode_geometry(raw_list[i], stand_in).unwrap();
            assert_described_eq(d, &expected);
        }
    }

    #[test]
    fn build_postbuild_and_rehydrate_layouts_match_offsets_and_reject_short_slices() {
        // 80-byte RawBuildDesc layout parity.
        let mut build_bytes = [0u8; 80];
        build_bytes[0x00..0x08].copy_from_slice(&0x1111_2222_3333_4444u64.to_le_bytes());
        build_bytes[0x08..0x0C].copy_from_slice(&1u32.to_le_bytes()); // kind = bottom
        build_bytes[0x0C..0x10].copy_from_slice(&0x05u32.to_le_bytes()); // flags
        build_bytes[0x10..0x14].copy_from_slice(&7u32.to_le_bytes()); // count
        build_bytes[0x14..0x18].copy_from_slice(&0u32.to_le_bytes()); // layout
        build_bytes[0x18..0x20].copy_from_slice(&0x5555_6666_7777_8888u64.to_le_bytes()); // descs
        build_bytes[0x20..0x28].copy_from_slice(&0x9999_AAAA_BBBB_CCCCu64.to_le_bytes()); // source
        build_bytes[0x28..0x30].copy_from_slice(&0xDDDD_EEEE_0000_1000u64.to_le_bytes()); // scratch
        build_bytes[0x30..0x34].copy_from_slice(&2u32.to_le_bytes()); // post_count
        build_bytes[0x38..0x40].copy_from_slice(&0x0000_0000_FEED_F000u64.to_le_bytes()); // post_at

        let p = decode_build_prefix_bytes(&build_bytes).expect("valid 80-byte build desc");
        assert_eq!(p.dest, 0x1111_2222_3333_4444);
        assert_eq!(p.inputs.kind, 1);
        assert_eq!(p.inputs.flags, 0x05);
        assert_eq!(p.inputs.count, 7);
        assert_eq!(p.inputs.layout, 0);
        assert_eq!(p.inputs.descs, 0x5555_6666_7777_8888);
        assert_eq!(p.source, 0x9999_AAAA_BBBB_CCCC);
        assert_eq!(p.scratch, 0xDDDD_EEEE_0000_1000);
        assert_eq!(p.post_count, 2);
        assert_eq!(p.post_at, 0x0000_0000_FEED_F000);
        assert!(decode_build_prefix_bytes(&build_bytes[..63]).is_none());
        assert_eq!(size_of::<RawBuildDesc>(), 80);
        assert_eq!(size_of::<RawBuildDescPrefix>(), 64);

        // 16-byte post-build descriptor entry decoding (12 active bytes) and live batch read.
        let compact_kind = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE.0 as u32;
        let mut pb_entry = [0u8; 16];
        pb_entry[0..8].copy_from_slice(&0x0000_0001_0000_0200u64.to_le_bytes());
        pb_entry[8..12].copy_from_slice(&compact_kind.to_le_bytes());
        assert_eq!(decode_post_build_entry(&pb_entry), Some((0x0000_0001_0000_0200, compact_kind)));
        assert_eq!(
            decode_post_build_entry(&pb_entry[..POST_BUILD_ACTIVE_BYTES]),
            Some((0x0000_0001_0000_0200, compact_kind))
        );
        for short in 0..POST_BUILD_ACTIVE_BYTES {
            assert_eq!(decode_post_build_entry(&pb_entry[..short]), None);
        }

        let pb_array = [
            RawPostBuildDesc { dest: 0x1000, kind: compact_kind, _pad: 0xDEAD_BEEF },
            RawPostBuildDesc { dest: 0, kind: compact_kind, _pad: 0 }, // zero dest skipped
            RawPostBuildDesc { dest: 0x2000, kind: compact_kind, _pad: 0xCAFE_BABE },
        ];
        let asks = post_asks_from(pb_array.len() as u32, pb_array.as_ptr() as usize as u64);
        assert_eq!(asks, vec![0x1000, 0x2000]);
        assert!(post_asks_from(0, pb_array.as_ptr() as usize as u64).is_empty());
        assert!(post_asks_from(3, 0).is_empty());

        // 48-byte RawRehydrateDesc layout parity.
        let mut reh_bytes = [0u8; 48];
        reh_bytes[0x00..0x08].copy_from_slice(&0x0000_ABCD_0000_1234u64.to_le_bytes());
        reh_bytes[0x08..0x0C].copy_from_slice(&1u32.to_le_bytes());
        reh_bytes[0x0C..0x10].copy_from_slice(&0x24u32.to_le_bytes());
        reh_bytes[0x10..0x14].copy_from_slice(&3u32.to_le_bytes());
        reh_bytes[0x14..0x18].copy_from_slice(&0u32.to_le_bytes());
        reh_bytes[0x18..0x20].copy_from_slice(&0x0000_0000_8888_0000u64.to_le_bytes());
        let r = decode_rehydrate_bytes(&reh_bytes).expect("valid 48-byte rehydrate desc");
        assert_eq!(r.dest, 0x0000_ABCD_0000_1234);
        assert_eq!(
            decode_header(r.inputs),
            Ok(Header { top: false, flags: 0x24, count: 3, descs: 0x0000_0000_8888_0000 })
        );
        assert!(decode_rehydrate_bytes(&reh_bytes[..31]).is_none());
        assert_eq!(size_of::<RawRehydrateDesc>(), 48);
    }

    #[test]
    fn production_describe_with_and_chunk_fallback_preserve_procedural_precedence_and_order() {
        const BASE: u64 = 0x10_0000;
        let stand_in = 0xABCD_0000u64;
        let valid_bytes = make_raw_geometry_bytes(0, 1, 0, 57, 6, 3, 3, 0x2000, 0x3000, 12);
        let proc_bytes = make_raw_geometry_bytes(1, 0, 0, 0, 6, 0, 3, 0, 0, 12);

        // Production describe_with at page boundary: 4 readable bytes with kind=1 -> Procedural,
        // 3 readable bytes -> Unreadable; 55-byte valid triangle -> Unreadable.
        assert!(matches!(
            describe_with(BASE, stand_in, &mut bounded_reader(BASE, &proc_bytes[..4])),
            Err(Refusal::Procedural)
        ));
        assert!(matches!(
            describe_with(BASE, stand_in, &mut bounded_reader(BASE, &proc_bytes[..3])),
            Err(Refusal::Unreadable)
        ));
        assert!(matches!(
            describe_with(BASE, stand_in, &mut bounded_reader(BASE, &valid_bytes[..55])),
            Err(Refusal::Unreadable)
        ));

        // 3-entry chunk truncated at 56 + 4 bytes (entry 0 valid, entry 1 kind=1 4 bytes, entry 2 unreadable):
        // chunk read fails and per-entry fallback must visit entry 0 then stop on entry 1 with Procedural.
        let mut backing = Vec::with_capacity(60);
        backing.extend_from_slice(&valid_bytes);
        backing.extend_from_slice(&proc_bytes[..4]);
        let mut visited = 0usize;
        let res = for_each_geometry_desc_with(
            BASE,
            3,
            stand_in,
            &mut bounded_reader(BASE, &backing),
            |d| {
                visited += 1;
                assert_eq!(d.indices, 3);
                Ok(())
            },
        );
        assert_eq!(visited, 1);
        assert!(matches!(res, Err(Refusal::Procedural)));

        // Address overflow returns Err(Refusal::Unreadable) rather than wrapping around 0.
        let mut zero_reader = |_: u64, dst: &mut [u8]| {
            dst.fill(0);
            true
        };
        assert!(matches!(
            for_each_geometry_desc_with(u64::MAX - 16, 3, stand_in, &mut zero_reader, |_| Ok(())),
            Err(Refusal::Unreadable)
        ));
        assert!(matches!(
            for_each_geometry_desc_with(u64::MAX - 2, 1, stand_in, &mut zero_reader, |_| Ok(())),
            Err(Refusal::Unreadable)
        ));
    }

    #[test]
    fn production_build_rehydrate_and_postbuild_fallbacks_handle_page_boundaries() {
        const BASE: u64 = 0x20_0000;
        const POST_BASE: u64 = 0x30_0000;
        let compact_kind = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE.0 as u32;

        let make_build_entry = |dest: u64, kind: u32, count: u32, scratch: u64, post_count: u32, post_at: u64| {
            let mut b = [0u8; 80];
            b[0x00..0x08].copy_from_slice(&dest.to_le_bytes());
            b[0x08..0x0C].copy_from_slice(&kind.to_le_bytes());
            b[0x0C..0x10].copy_from_slice(&0x05u32.to_le_bytes());
            b[0x10..0x14].copy_from_slice(&count.to_le_bytes());
            b[0x14..0x18].copy_from_slice(&0u32.to_le_bytes());
            b[0x18..0x20].copy_from_slice(&0x5555_0000u64.to_le_bytes());
            b[0x28..0x30].copy_from_slice(&scratch.to_le_bytes());
            b[0x30..0x34].copy_from_slice(&post_count.to_le_bytes());
            b[0x38..0x40].copy_from_slice(&post_at.to_le_bytes());
            b
        };

        // Post-build batch of 2 entries truncated after 16 bytes (entry 0's 12 active bytes + 4 pad,
        // entry 1 unmapped): batch fails, per-entry 12-byte fallback recovers entry 0.
        let mut pb_backing = [0u8; 16];
        pb_backing[0..8].copy_from_slice(&0x9000_1000u64.to_le_bytes());
        pb_backing[8..12].copy_from_slice(&compact_kind.to_le_bytes());
        assert_eq!(
            post_asks_from_with(2, POST_BASE, &mut bounded_reader(POST_BASE, &pb_backing)),
            vec![0x9000_1000]
        );

        // Case A: 2 build entries where entry 1 ends right after its 64-byte RawBuildDescPrefix.
        let e0 = make_build_entry(0x1111_0000, 1, 4, 0xA000, 2, POST_BASE);
        let e1 = make_build_entry(0x2222_0000, 0, 2, 0xB000, 0, 0);
        let mut build_backing = Vec::with_capacity(144);
        build_backing.extend_from_slice(&e0);
        build_backing.extend_from_slice(&e1[..64]);
        let mut combined_reader = |at: u64, dst: &mut [u8]| -> bool {
            bounded_reader(BASE, &build_backing)(at, dst)
                || bounded_reader(POST_BASE, &pb_backing)(at, dst)
        };
        let (scratches, entries) = read_build_batch_with(BASE, 2, &mut combined_reader);
        assert_eq!(scratches, vec![0xA000, 0xB000]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].0, 0);
        assert_eq!(entries[0].1, 0x1111_0000);
        assert_eq!(entries[0].2, Ok(Header { top: false, flags: 5, count: 4, descs: 0x5555_0000 }));
        assert_eq!(entries[0].3, vec![0x9000_1000]);
        assert_eq!(entries[1].0, 1);
        assert_eq!(entries[1].1, 0x2222_0000);
        assert_eq!(entries[1].2, Ok(Header { top: true, flags: 5, count: 2, descs: 0x5555_0000 }));
        assert!(entries[1].3.is_empty());

        // Case B: 32-byte partial prefix (dest + 24-byte inputs readable, post/scratch unreadable).
        let (scratches_short, entries_short) =
            read_build_batch_with(BASE, 1, &mut bounded_reader(BASE, &e0[..32]));
        assert_eq!(scratches_short, vec![0]);
        assert_eq!(entries_short.len(), 1);
        assert_eq!(entries_short[0].1, 0x1111_0000);
        assert_eq!(entries_short[0].2, Ok(Header { top: false, flags: 5, count: 4, descs: 0x5555_0000 }));
        assert!(entries_short[0].3.is_empty());

        // Rehydrate: 2 entries where entry 1 ends after 32 bytes (dest + 24-byte inputs, _tail unmapped).
        const REH_BASE: u64 = 0x40_0000;
        let make_reh_entry = |dest: u64, count: u32| {
            let mut r = [0u8; 48];
            r[0x00..0x08].copy_from_slice(&dest.to_le_bytes());
            r[0x08..0x0C].copy_from_slice(&1u32.to_le_bytes());
            r[0x0C..0x10].copy_from_slice(&0x24u32.to_le_bytes());
            r[0x10..0x14].copy_from_slice(&count.to_le_bytes());
            r[0x18..0x20].copy_from_slice(&0x8888_0000u64.to_le_bytes());
            r
        };
        let r0 = make_reh_entry(0xCAFE_0000, 3);
        let r1 = make_reh_entry(0xBEEF_0000, 9);
        let mut reh_backing = Vec::with_capacity(80);
        reh_backing.extend_from_slice(&r0);
        reh_backing.extend_from_slice(&r1[..32]);
        let reh = read_rehydrate_batch_with(REH_BASE, 2, &mut bounded_reader(REH_BASE, &reh_backing));
        assert_eq!(
            reh,
            vec![
                (0, REH_BASE, 0xCAFE_0000, Ok(Header { top: false, flags: 0x24, count: 3, descs: 0x8888_0000 })),
                (1, REH_BASE + 48, 0xBEEF_0000, Ok(Header { top: false, flags: 0x24, count: 9, descs: 0x8888_0000 })),
            ]
        );
    }
}
