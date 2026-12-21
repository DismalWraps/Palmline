//! Command allocators and command lists.
//!
//! The title's inlined code writes packets into a list only while its put
//! pointer is below a limit, and calls the list's method otherwise. Our
//! lists keep the pointer and every limit at zero, so every command reaches
//! the table as a call.
//!
//! Each list records onto a host command list as its methods are called
//! (decision 0007); draw state lives in `crate::draw`. Methods not
//! written yet log once with their caller, so a run lists what to do next.
//!
//! This file holds the list and allocator objects and what every part
//! shares; the parts:
//!
//! - lifetimes: [`creation`] (allocators and lists made, reset, closed),
//!   [`recycle`] (host lists kept idle and taken again), [`cuts`] (a list
//!   cut at a wait or a write, and its parts detached)
//! - commands: [`state`] (what the title sets, onto the draw state),
//!   [`commands`] (dispatches, queries, indirect executions, the rest),
//!   [`barriers`], [`copies`] (buffers), [`texture_copies`] (textures,
//!   read-backs, resolves), [`clears`], [`waits`] (memory values waited
//!   for and written), [`markers`] (PIX events and markers)
//! - [`table`]: the list's function table, old and newer slots

#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::mem::offset_of;

#[cfg(test)]
use crate::object::S_OK;
use crate::object::{Iid, Object, This, guid};
#[cfg(test)]
use crate::queue::Written;
use crate::resource::PAGEABLE_IIDS;

mod barriers;
mod clears;
mod commands;
mod copies;
mod creation;
mod cuts;
mod markers;
mod recycle;
mod state;
mod table;
mod texture_copies;
mod waits;

// What the rest of the crate takes from here (`crate::list::...`).
pub(crate) use barriers::uses;
pub(crate) use commands::{take_counts, take_indirect};
#[cfg(feature = "diagnostics")]
pub(crate) use commands::{dispatch_x_line, note_dispatch_x};
pub(crate) use creation::{create_allocator, create_list, create_list_x};
pub(crate) use cuts::{cut_list, detach, detach_parts};
pub(crate) use recycle::recycle;
pub(crate) use texture_copies::copy_into_block;
pub(crate) use waits::ValueWait;

// What this file uses of its parts itself.
#[cfg(test)]
use barriers::barrier_groups;
use commands::{count_dispatch, count_draw, mesh_dispatch};
#[cfg(test)]
use commands::{allocate_upload, execute_indirect};
#[cfg(test)]
use copies::copy_memory;
#[cfg(test)]
use creation::{close, new_list};
use cuts::{cut_long, waits_in};
#[cfg(test)]
use cuts::{cut_with, end_at_write_with};
#[cfg(test)]
use markers::{
    apply_pix_marker_if, begin_event, end_event, insert_gpu_marker, insert_timing_marker,
    set_marker,
};
#[cfg(test)]
use recycle::{IDLE_MOST, SPARE_STATES_MOST, keep_spare_state};
use table::{LIST_FUNCTIONS, NEWER_LIST_FUNCTIONS};
#[cfg(test)]
use table::list_table;
#[cfg(test)]
use waits::defer_write;

const ALLOCATOR_IIDS: [Iid; 4] = [
    guid(
        0x6102dee4,
        0xaf59,
        0x4b09,
        [0xb9, 0x99, 0xb4, 0x4d, 0x73, 0xf0, 0x9b, 0x24],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

/// The list interfaces up to `ID3D12GraphicsCommandList6` (the table has
/// all their slots): those whose ids are the same as on PC, the console's
/// own List5 and List6 (the title asks for List6), then the
/// device child's.
const LIST_IIDS: [Iid; 10] = [
    guid(
        0x7116d91c,
        0xe7e4,
        0x47ce,
        [0xb8, 0xc6, 0xec, 0x81, 0x68, 0xf4, 0x37, 0xe5],
    ),
    guid(
        0x5b160d0f,
        0xac1b,
        0x4185,
        [0x8b, 0xa8, 0xb3, 0xae, 0x42, 0xa5, 0xa4, 0x55],
    ),
    guid(
        0x553103fb,
        0x1fe7,
        0x4557,
        [0xbb, 0x38, 0x94, 0x6d, 0x7d, 0x0e, 0x7c, 0xa7],
    ),
    guid(
        0x38c3e585,
        0xff17,
        0x412c,
        [0x91, 0x50, 0x4f, 0xc6, 0xf9, 0xd7, 0x2a, 0x28],
    ),
    guid(
        0x6fda83a7,
        0xb84c,
        0x4e38,
        [0x9a, 0xc8, 0xc7, 0xbd, 0x22, 0x01, 0x6b, 0x3d],
    ),
    guid(
        0x8754318e,
        0xd3a9,
        0x4541,
        [0x98, 0xcf, 0x64, 0x5b, 0x50, 0xdc, 0x48, 0x74],
    ),
    guid(
        0x55050859,
        0x4024,
        0x474c,
        [0x98, 0xcf, 0x64, 0x5b, 0x51, 0xdc, 0x48, 0x74],
    ),
    guid(
        0xc3827890,
        0x4024,
        0x474c,
        [0x98, 0xcf, 0x64, 0x5b, 0x51, 0xdc, 0x48, 0x74],
    ),
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
struct Allocator {
    object: Object,
    kind: u32,
}

/// The layout the title's inlined code reads.
#[repr(C)]
struct List {
    object: Object,
    kind: u32,
    /// The put pointer, then the plain, draw, API and unbiased API limits:
    /// all zero, so every inline check fails.
    put: [u64; 5],
    reserved: [u32; 64],
    /// State the inline code keeps for building packets; unused by us.
    graphics_root_headers: [u32; 128],
    compute_root_headers: [u32; 128],
    pipeline_shadow: [u32; 8],
    /// Newer titles' lists are larger: the title's state flush
    /// (title+0x32786) copies a pipeline's 32 bytes to +0x544..+0x564 and
    /// tests +0x548, so its layout runs past 0x560. Its size is unknown;
    /// this keeps our fields clear of whatever the title writes there.
    newer: [u32; 256],
    /// Ours, after the console layout: memory handed out by
    /// [`allocate_upload`], kept until the list is reset; the host list the
    /// calls record into (decision 0007), and the draw state the title set.
    uploads: std::sync::Mutex<Vec<Vec<u8>>>,
    host: Option<crate::host::HostList>,
    state: std::sync::Mutex<crate::draw::State>,
    /// The parts of the recording before `host`, in order, each closed: the
    /// list is cut at its waits for memory values ([`cut`]).
    earlier: Vec<Part>,
    /// The waits recorded before the first work of `host`: the queue stands
    /// at them before it runs `host`.
    gate: Vec<ValueWait>,
    /// A submission took the host side since the title last reset the
    /// list; then whether what it took did work besides the title's
    /// pipeline syncs (`crate::host::HostList::untouched`).
    taken: std::sync::atomic::AtomicBool,
    worked: std::sync::atomic::AtomicBool,
    /// The title's waits for earlier work (pipeline sync 0x420) recorded
    /// since its last reset ([`sync_wait`]).
    syncs: std::sync::atomic::AtomicU32,
    /// Open PIX `BeginEvent` names and overflow count currently active on this
    /// title list, kept when `pix::forward_enabled()` so host list splits
    /// (`cut` / `end_at_write`) preserve the event stack on the replacement host
    /// list and excess `EndEvent`s consume overflowed `BeginEvent`s first.
    open_events: std::sync::Mutex<OpenEvents>,
    /// With `PALMLINE_DEFER_LISTS`, of a title's list: its calls written
    /// down ([`thin`]); it has no host list then.
    thin: thin::Front,
}

#[derive(Default)]
struct OpenEvents {
    names: Vec<String>,
    overflow: u32,
}

impl OpenEvents {
    fn clear(&mut self) {
        self.names.clear();
        self.overflow = 0;
    }
}

impl Drop for List {
    fn drop(&mut self) {
        crate::dlssfg::discard_recording(std::ptr::from_ref(self).cast());
    }
}

/// One part of a title list cut at its waits: the waits the queue stands
/// at, then the host list that runs once they are met.
struct Part {
    waits: Vec<ValueWait>,
    host: crate::host::HostList,
}
const _: () = assert!(offset_of!(List, put) == 0x18);
const _: () = assert!(offset_of!(List, pipeline_shadow) + 32 == 0x560);

/// Runs `f` with the host list and draw state of a title list, if there
/// is a host GPU. A long recording is cut first ([`cut_long`]), a mesh
/// pipeline left bound is rested (`crate::mesh_rest`), and the call counts
/// one unit toward the list cut (`crate::arc::list_cut_units`).
pub(crate) fn with_state(this: This, f: impl FnOnce(&crate::host::HostList, &mut crate::draw::State)) {
    // A title list written down: the list of ours, its stream translated so far.
    let this = thin::for_external(this);
    cut_long(this);
    with_state_marked(this, true, f);
}

/// [`with_state`] without the cut, for the title's reset: its host list is closed then, and
/// a cut would close it a second time. Close on a closed list fails (D3D12 and vkd3d-proton
/// alike), and the run ends: so it did on Intel Arc cards at the first title list recorded past
/// `PALMLINE_LIST_CUT`'s units, once its host list came back from the idle ones (the brightness
/// page of the title's first start).
pub(super) fn with_state_uncut(this: This, f: impl FnOnce(&crate::host::HostList, &mut crate::draw::State)) {
    with_state_marked(this, false, f);
}

/// [`with_state_uncut`], marking the draw state used (`mark_used`) unless it is the reset's,
/// which may skip a clear a recycled spare state already had
/// ([`crate::draw::State::clear_for_recycle`]).
fn with_state_marked(
    this: This,
    mark_used: bool,
    f: impl FnOnce(&crate::host::HostList, &mut crate::draw::State),
) {
    let this = thin::for_external(this);
    let Some(list) = host_list_work(this) else { return };
    #[cfg(feature = "diagnostics")]
    let started = std::time::Instant::now();
    // SAFETY: the title passes one of our lists.
    let state = unsafe { &(*this.cast::<List>()).state };
    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
    if mark_used {
        state.mark_used();
    }
    if list.arc.take_rested() {
        state.host_graphics_lost();
    }
    list.arc.count(1);
    f(list, &mut state);
    #[cfg(feature = "diagnostics")]
    crate::copystat::recorded(started);
}

/// The submission of `lists` has run: each gives its descriptor tables'
/// slots back ([`crate::draw::State::tables_done`]). A list cut at waits
/// keeps them: its state goes with its last part.
pub(crate) fn tables_done(lists: &[This]) {
    for &this in lists {
        if this.is_null() {
            continue;
        }
        // SAFETY: the title passes our lists.
        let list = unsafe { &*this.cast::<List>() };
        if !waits_in(list) {
            list.state.lock().unwrap_or_else(|e| e.into_inner()).tables_done();
        }
    }
}

/// The host lists a title list was recorded into, as the addresses the
/// host knows them by: its earlier parts, then the one it records in.
#[cfg(feature = "diagnostics")]
pub(crate) fn host_parts(this: This) -> Vec<usize> {
    use windows::core::Interface;
    if this.is_null() {
        return Vec::new();
    }
    // SAFETY: the title passes one of our lists, closed: nothing records
    // into it.
    let list = unsafe { &*this.cast::<List>() };
    (list.earlier.iter().map(|p| &p.host).chain(list.host.as_ref()))
        .map(|h| h.list.as_raw() as usize)
        .collect()
}

/// The host list behind a title list, if there is a host GPU.
pub(crate) fn host_list<'a>(this: This) -> Option<&'a crate::host::HostList> {
    let this = thin::for_external(this);
    if this.is_null() {
        return None;
    }
    // SAFETY: the title passes one of our lists.
    unsafe { (*this.cast::<List>()).host.as_ref() }
}

/// [`host_list`] for a title call that records into it: a mesh pipeline
/// left bound there is rested first (`crate::mesh_rest`; the draw state
/// learns of it at the next [`with_state`]).
fn host_list_work<'a>(this: This) -> Option<&'a crate::host::HostList> {
    let list = host_list(this)?;
    crate::mesh_rest::leave(list);
    Some(list)
}

/// All the host lists a closed title list was recorded into, in order: its
/// earlier parts (cut at its value writes and waits), then its current
/// one. For a submission that runs them at once, which takes only lists
/// without waits.
pub(crate) fn host_lists_of<'a>(this: This) -> Vec<&'a crate::host::HostList> {
    if this.is_null() {
        return Vec::new();
    }
    // SAFETY: the title passes one of our lists, closed: nothing records
    // into it.
    let list = unsafe { &*this.cast::<List>() };
    list.earlier.iter().map(|p| &p.host).chain(list.host.as_ref()).collect()
}

/// Runs `f` on the host list and draw state of the title's list `this`, if it is one of
/// ours (its function table is ours) and has a host list: for work of the layer's that a
/// hooked call of the title records in the middle of the list (`crate::rt`).
pub(crate) fn with_recording<R>(
    this: This,
    f: impl FnOnce(&crate::host::HostList, &mut crate::draw::State) -> R,
) -> Option<R> {
    // A title list written down (its table is not one of the two below): the list of ours.
    let this = if this.is_null() { this } else { thin::for_external(this) };
    if this.is_null() {
        return None;
    }
    // SAFETY: the title passes a command list, ours or not: an object whose first field is
    // its function table.
    let table = unsafe { this.cast::<*const ()>().read() };
    if table != LIST_FUNCTIONS.0.as_ptr().cast() && table != NEWER_LIST_FUNCTIONS.0.as_ptr().cast() {
        return None;
    }
    // SAFETY: one of our lists, by its table.
    let list = unsafe { &*this.cast::<List>() };
    let host = list.host.as_ref()?;
    let mut state = list.state.lock().unwrap_or_else(|e| e.into_inner());
    state.mark_used();
    crate::mesh_rest::leave(host);
    if host.arc.take_rested() {
        state.host_graphics_lost();
    }
    Some(f(host, &mut state))
}

/// The type the title made its list `this` with (a D3D12 command list type;
/// 0: the graphics queue's), if it is one of ours (its function table is
/// ours). The host's lists are all of one type, so only this tells which of
/// the title's queues runs it. A list whose calls are written down
/// (`PALMLINE_DEFER_LISTS`, `thin`) has the type it was made with too: without
/// it, every upscaler dispatch in such a list was taken for one on another
/// queue, and Ray Reconstruction never ran.
pub(crate) fn kind_of(this: This) -> Option<u32> {
    if this.is_null() {
        return None;
    }
    // SAFETY: the title passes a command list, ours or not: an object whose first field is
    // its function table.
    let table = unsafe { this.cast::<*const ()>().read() };
    if !is_list_table(table) {
        return None;
    }
    // SAFETY: one of our lists, by its table; its type is fixed when it is made.
    Some(unsafe { (*this.cast::<List>()).kind })
}

/// The host side of a submitted list, taken from it: a queue that waits
/// for a fence runs it later, and the title may reset the list meanwhile.
/// With it go the upload memory and the dynamic descriptor slots its
/// commands name, kept until it has run.
pub(crate) struct Detached {
    host: crate::host::HostList,
    _uploads: Vec<Vec<u8>>,
    /// The recording's draw state; none with an earlier part of a list cut
    /// at waits (the state goes with the list's last part).
    _state: Option<crate::draw::State>,
}

impl Detached {
    #[cfg(test)]
    pub(crate) fn for_test(host: crate::host::HostList) -> Self {
        Self { host, _uploads: Vec::new(), _state: None }
    }

    pub(crate) fn host(&self) -> &crate::host::HostList {
        &self.host
    }
}

/// Of lists whose calls are written down ([`thin`]).
static THIN_FUNCTIONS: crate::object::Table<160> = crate::object::Table(thin::table(false));
static NEWER_THIN_FUNCTIONS: crate::object::Table<160> = crate::object::Table(thin::table(true));

/// Whether `table` is the function table of a list of ours: one translated as it is
/// recorded, or one whose calls are written down, of either device version.
fn is_list_table(table: *const ()) -> bool {
    [LIST_FUNCTIONS.0.as_ptr(), NEWER_LIST_FUNCTIONS.0.as_ptr(), THIN_FUNCTIONS.0.as_ptr(), NEWER_THIN_FUNCTIONS.0.as_ptr()]
        .iter()
        .any(|&t| std::ptr::eq(t.cast(), table))
}

mod thin;

/// Whether list calls are only written down (`PALMLINE_DEFER_LISTS`).
pub fn thin_on() -> bool {
    thin::on()
}

/// A frame the title presented: with `PALMLINE_DEFER_LISTS=auto`, who translates may switch.
pub(crate) fn thin_frame(now: std::time::Instant) {
    thin::frame(now);
}

/// The lists of ours to run in place of the title's of a submission, each translated to its
/// end (lists not written down as they are).
pub(crate) fn thin_submitted(lists: &[This]) -> Vec<This> {
    thin::submitted(lists)
}

/// Before the title rewrites a global block's table: while the returned guard lives, the tables
/// it writes are kept from the draws being translated (none without the deferral).
pub fn thin_drain() -> Option<impl Sized> {
    thin::drain()
}

/// Around a draw's reading of persistent table `i`, with calls written down (`thin`).
pub(crate) fn table_reading(i: u32) -> Option<std::sync::RwLockReadGuard<'static, ()>> {
    thin::reading(i)
}

/// Whether this thread rewrites a global table ([`thin_drain`]).
pub(crate) fn tables_rewriting() -> bool {
    thin::rewriting()
}

/// Persistent table `i` is about to be written in a rewrite on this thread.
pub(crate) fn table_writing(i: u32) {
    thin::table_writing(i);
}

/// The list a submission of `this` will name in its place (`thin`): itself, unless its calls
/// are written down.
pub(crate) fn submitted_as(this: This) -> This {
    if thin::on() { thin::submitted_as(this) } else { this }
}

/// Draw state the host has no use for (root signatures: ours come with
/// the pipeline; depth order and shading rate hints): any arguments,
/// nothing returned.
extern "system" fn ignored_state(_: This) {}

#[cfg(test)]
mod wait_tests;

#[cfg(test)]
mod pix_table_tests {
    use super::*;
    use crate::host::pix_test_support::{MockListPixOp, mock_host_list};
    use crate::pix::{DecodedMarker, EventKind, MAX_LIST_EVENT_DEPTH, MarkerColor};

    fn test_list(host: crate::host::HostList) -> Box<List> {
        Box::new(List {
            object: Object::new(&NEWER_LIST_FUNCTIONS),
            kind: 0,
            put: [0; 5],
            reserved: [0; 64],
            graphics_root_headers: [0; 128],
            compute_root_headers: [0; 128],
            pipeline_shadow: [0; 8],
            newer: [0; 256],
            uploads: Default::default(),
            host: Some(host),
            state: Default::default(),
            earlier: Vec::new(),
            gate: Vec::new(),
            taken: std::sync::atomic::AtomicBool::new(false),
            worked: std::sync::atomic::AtomicBool::new(false),
            syncs: std::sync::atomic::AtomicU32::new(0),
            open_events: std::sync::Mutex::new(OpenEvents::default()),
            thin: thin::Front::default(),
        })
    }

    fn marker(kind: EventKind, name: &str) -> DecodedMarker {
        DecodedMarker {
            kind,
            name: name.to_owned(),
            color: MarkerColor::None,
            timestamp: 0,
        }
    }

    #[test]
    fn old_and_newer_list_marker_slots_match_title_layout() {
        let older = list_table(false);
        assert_eq!(older[56], set_marker as *const ());
        assert_eq!(older[57], begin_event as *const ());
        assert_eq!(older[58], end_event as *const ());
        assert_eq!(older[59], execute_indirect as *const ());
        assert_eq!(older[60], copy_memory as *const ());

        let newer = list_table(true);
        assert_eq!(newer[56], set_marker as *const ());
        assert_eq!(newer[57], begin_event as *const ());
        assert_eq!(newer[58], end_event as *const ());
        assert_eq!(newer[59], insert_gpu_marker as *const ());
        assert_eq!(newer[60], insert_timing_marker as *const ());
        assert_eq!(newer[61], execute_indirect as *const ());
        assert_eq!(newer[62], copy_memory as *const ());
        assert_eq!(newer[142], state::quad_mask as *const ());
        assert_eq!(newer[146], barrier_groups as *const ());
        assert_eq!(newer[148], allocate_upload as *const ());
    }

    #[test]
    fn replay_open_pix_restores_scopes_across_cut_and_end_at_write() {
        let (part0, log0) = mock_host_list();
        let mut list = test_list(part0);
        let this: This = std::ptr::from_mut::<List>(&mut *list).cast();

        apply_pix_marker_if(this, marker(EventKind::BeginEvent, "Frame"), true);
        apply_pix_marker_if(this, marker(EventKind::BeginEvent, "Shadows"), true);
        apply_pix_marker_if(this, marker(EventKind::SetMarker, "Cascade0"), true);

        // Touch part0 so `cut` splits the recording instead of merging into `gate`.
        let mut scratch_word: u64 = 0;
        let scratch_addr = (&raw mut scratch_word) as u64;
        list.host
            .as_ref()
            .unwrap()
            .defer_write(scratch_addr as *mut u8, Written::Value(1), 4);

        let (part1, log1) = mock_host_list();
        let zero_wait = ValueWait {
            address: 0,
            comparison: 0,
            reference: 0,
            mask: None,
        };
        cut_with(this, zero_wait, true, || Some(part1));

        // Part 0 closed with 2 balanced EndEvents; Part 1 immediately replayed
        // both open BeginEvent scopes in stack order.
        log0.assert_no_failures();
        assert_eq!(
            *log0.ops.lock().unwrap(),
            vec![
                MockListPixOp::BeginEvent("Frame".to_owned()),
                MockListPixOp::BeginEvent("Shadows".to_owned()),
                MockListPixOp::SetMarker("Cascade0".to_owned()),
                MockListPixOp::EndEvent,
                MockListPixOp::EndEvent,
                MockListPixOp::Close,
            ]
        );
        assert_eq!(list.host.as_ref().unwrap().pix_depth(), 2);
        log1.assert_no_failures();
        assert_eq!(
            *log1.ops.lock().unwrap(),
            vec![
                MockListPixOp::BeginEvent("Frame".to_owned()),
                MockListPixOp::BeginEvent("Shadows".to_owned()),
            ]
        );

        // Close "Shadows" and open "Lighting" on Part 1, then split via `end_at_write`.
        apply_pix_marker_if(this, DecodedMarker::end_event(), true);
        apply_pix_marker_if(this, marker(EventKind::BeginEvent, "Lighting"), true);
        let (part2, log2) = mock_host_list();
        end_at_write_with(this, scratch_addr, Written::Value(2), 4, true, || {
            Some(part2)
        });

        log1.assert_no_failures();
        assert_eq!(
            *log1.ops.lock().unwrap(),
            vec![
                MockListPixOp::BeginEvent("Frame".to_owned()),
                MockListPixOp::BeginEvent("Shadows".to_owned()),
                MockListPixOp::EndEvent,
                MockListPixOp::BeginEvent("Lighting".to_owned()),
                MockListPixOp::EndEvent,
                MockListPixOp::EndEvent,
                MockListPixOp::Close,
            ]
        );
        assert_eq!(list.host.as_ref().unwrap().pix_depth(), 2);
        log2.assert_no_failures();
        assert_eq!(
            *log2.ops.lock().unwrap(),
            vec![
                MockListPixOp::BeginEvent("Frame".to_owned()),
                MockListPixOp::BeginEvent("Lighting".to_owned()),
            ]
        );

        // Final close balances the 2 open scopes on Part 2.
        assert_eq!(close(this), S_OK);
        assert_eq!(list.host.as_ref().unwrap().pix_depth(), 0);
        log2.assert_no_failures();
        assert_eq!(
            *log2.ops.lock().unwrap(),
            vec![
                MockListPixOp::BeginEvent("Frame".to_owned()),
                MockListPixOp::BeginEvent("Lighting".to_owned()),
                MockListPixOp::EndEvent,
                MockListPixOp::EndEvent,
                MockListPixOp::Close,
            ]
        );
    }

    #[test]
    fn list_event_cap_keeps_open_events_and_host_pix_depth_in_sync() {
        let (host, log) = mock_host_list();
        let mut list = test_list(host);
        let this: This = std::ptr::from_mut::<List>(&mut *list).cast();

        // Stray EndEvent on an empty list must never reach the host.
        apply_pix_marker_if(this, DecodedMarker::end_event(), true);
        assert!(log.ops.lock().unwrap().is_empty());

        for i in 0..(MAX_LIST_EVENT_DEPTH + 8) {
            apply_pix_marker_if(this, marker(EventKind::BeginEvent, &format!("s-{i}")), true);
        }

        {
            let open = list.open_events.lock().unwrap();
            assert_eq!(open.names.len(), MAX_LIST_EVENT_DEPTH);
            assert_eq!(open.overflow, 8);
        }
        assert_eq!(
            list.host.as_ref().unwrap().pix_depth() as usize,
            MAX_LIST_EVENT_DEPTH
        );
        assert_eq!(log.ops.lock().unwrap().len(), MAX_LIST_EVENT_DEPTH);

        // First 8 EndEvents consume the overflowed BeginEvents with zero host EndEvents.
        for _ in 0..8 {
            apply_pix_marker_if(this, DecodedMarker::end_event(), true);
        }
        {
            let open = list.open_events.lock().unwrap();
            assert_eq!(open.names.len(), MAX_LIST_EVENT_DEPTH);
            assert_eq!(open.overflow, 0);
        }
        assert_eq!(
            list.host.as_ref().unwrap().pix_depth() as usize,
            MAX_LIST_EVENT_DEPTH
        );
        assert_eq!(log.ops.lock().unwrap().len(), MAX_LIST_EVENT_DEPTH);

        // One more EndEvent now closes exactly one real scope.
        apply_pix_marker_if(this, DecodedMarker::end_event(), true);
        assert_eq!(
            list.open_events.lock().unwrap().names.len(),
            MAX_LIST_EVENT_DEPTH - 1
        );
        assert_eq!(
            list.host.as_ref().unwrap().pix_depth() as usize,
            MAX_LIST_EVENT_DEPTH - 1
        );
        assert_eq!(
            log.ops.lock().unwrap().last(),
            Some(&MockListPixOp::EndEvent)
        );

        // Reopen 1 to reach cap, then overflow by 2, then close those 2 overflowed scopes.
        for i in 0..3 {
            apply_pix_marker_if(
                this,
                marker(EventKind::BeginEvent, &format!("reopen-{i}")),
                true,
            );
        }
        {
            let open = list.open_events.lock().unwrap();
            assert_eq!(open.names.len(), MAX_LIST_EVENT_DEPTH);
            assert_eq!(open.overflow, 2);
        }
        assert_eq!(
            list.host.as_ref().unwrap().pix_depth() as usize,
            MAX_LIST_EVENT_DEPTH
        );

        for _ in 0..2 {
            apply_pix_marker_if(this, DecodedMarker::end_event(), true);
        }
        {
            let open = list.open_events.lock().unwrap();
            assert_eq!(open.names.len(), MAX_LIST_EVENT_DEPTH);
            assert_eq!(open.overflow, 0);
        }
        assert_eq!(
            list.host.as_ref().unwrap().pix_depth() as usize,
            MAX_LIST_EVENT_DEPTH
        );

        assert_eq!(close(this), S_OK);
        assert_eq!(list.host.as_ref().unwrap().pix_depth(), 0);
        log.assert_no_failures();
        let recorded = log.ops.lock().unwrap();
        let begins = recorded
            .iter()
            .filter(|op| matches!(op, MockListPixOp::BeginEvent(_)))
            .count();
        let ends = recorded
            .iter()
            .filter(|op| matches!(op, MockListPixOp::EndEvent))
            .count();
        assert_eq!(begins, MAX_LIST_EVENT_DEPTH + 1);
        assert_eq!(begins, ends);
    }
}

// vanya890, larpcity/larp fd78119
#[cfg(test)]
mod spare_state_tests {
    use super::*;

    #[test]
    fn spare_state_pool_is_bounded() {
        let mut spare = Vec::with_capacity(SPARE_STATES_MOST + 1);
        for _ in 0..=SPARE_STATES_MOST {
            let _ = keep_spare_state(&mut spare, crate::draw::State::default());
        }
        assert_eq!(spare.len(), SPARE_STATES_MOST);
    }

    #[test]
    #[ignore = "synthetic A/B: inline State storage only; nested capacities are not included"]
    fn benchmark_spare_state_pool_retention_ab() {
        let mut baseline = Vec::with_capacity(IDLE_MOST.0);
        for _ in 0..IDLE_MOST.0 {
            baseline.push(crate::draw::State::default());
        }

        let mut bounded = Vec::with_capacity(SPARE_STATES_MOST);
        for _ in 0..IDLE_MOST.0 {
            let _ = keep_spare_state(&mut bounded, crate::draw::State::default());
        }

        let baseline_bytes = baseline.capacity() * std::mem::size_of::<crate::draw::State>();
        let bounded_bytes = bounded.capacity() * std::mem::size_of::<crate::draw::State>();
        println!(
            "legacy pool: {} states / {} inline bytes; bounded pool: {} states / {} inline bytes",
            baseline.len(),
            baseline_bytes,
            bounded.len(),
            bounded_bytes
        );
        assert_eq!(baseline.len(), IDLE_MOST.0);
        assert_eq!(bounded.len(), SPARE_STATES_MOST);
        assert_eq!(bounded_bytes * 8, baseline_bytes);
    }
}

/// The title's recording threads (`PALMLINE_OPT_RECORD_PRIORITY`, opt-in): a
/// thread that resets one of the title's lists, below
/// `THREAD_PRIORITY_HIGHEST`, is raised to it for as long as the setting
/// asks, and put back to the priority it had when it no longer does.
///
/// The title runs its fourteen job threads at `HIGHEST` and the threads
/// that record its lists at `NORMAL`. On the console each has a processor
/// of its own; on a host with fewer cores than the title keeps busy (an
/// 8-core Ryzen 7 3700X: the process held ~92% of all 16 hardware threads
/// in the city) the scheduler lets any ready job thread go first, and the
/// long recording tasks at the end of a frame wait. Measured there
/// (RTX 3080), two distinct runs: an A/B/A/B run reading frame time
/// against draws gave 2.3 ms less a frame (+-0.45), and the later city
/// `ab`-mode run gave -3.6 ms (+-0.5) on 8 cores and -6.1 ms (+-0.5) on
/// 6 cores. Different scenes and protocols, same direction: the gain is
/// in the holes between submissions, with GPU busy unchanged. Only the recording threads are touched: a thread already at
/// `HIGHEST` or above (the render thread) is left as it is, and nothing is
/// ever lowered below where it was.
///
/// `1` (or `on`) raises them for the run; `ab` switches the setting at
/// every frame-rate line of the log, which then says which way the frames
/// above it ran, for an A/B measurement in one run; unset, `0` or anything
/// else leaves every thread as the title made it.
///
/// The `ab` switch is lazy per thread, like the raise itself: a thread
/// follows at its next list reset, so one that stops recording while
/// raised stays at `HIGHEST` into the next (`off`) segment until it next
/// resets a list. The segments are therefore not perfectly clean — a
/// thread that went quiet mid-segment carries its raised priority over
/// the boundary — and an `ab` table should be read with that in mind
/// (the same caveat #3751 documented for its off windows).
///
/// Off Windows this is a silent no-op: the setting is never read there
/// ([`crate::perf_flags::opt_record_priority`] reports 0), so no thread is
/// raised, named or logged.
pub(super) fn recording_priority() {
    let mode = crate::perf_flags::opt_record_priority();
    if mode == 0 {
        return;
    }
    let want = record_priority_wanted(mode, RECORD_PRIORITY_PHASE.load(std::sync::atomic::Ordering::Relaxed));
    #[cfg(not(windows))]
    let _ = want;
    #[cfg(windows)]
    {
        use std::cell::Cell;
        use windows::Win32::System::Threading::{
            GetCurrentThread, GetCurrentThreadId, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY,
            THREAD_PRIORITY_HIGHEST,
        };
        /// Not looked at yet.
        const UNSEEN: i32 = i32::MIN;
        /// At `HIGHEST` or above already, or its priority unreadable: left
        /// as it is for the run.
        const LEFT: i32 = i32::MAX;
        thread_local! {
            /// `UNSEEN`, `LEFT`, or the priority the thread had when it was
            /// raised.
            static RAISED_FROM: Cell<i32> = const { Cell::new(UNSEEN) };
            /// Whether this thread was named in the log yet.
            static NAMED: Cell<bool> = const { Cell::new(false) };
        }
        RAISED_FROM.with(|from| {
            let was = from.get();
            if was == LEFT || (!want && was == UNSEEN) {
                return;
            }
            // SAFETY: the pseudo-handle of this thread.
            unsafe {
                let thread = GetCurrentThread();
                if want && was == UNSEEN {
                    // `THREAD_PRIORITY_ERROR_RETURN` is i32::MAX: left alone.
                    let now = GetThreadPriority(thread);
                    let raised = now < THREAD_PRIORITY_HIGHEST.0
                        && SetThreadPriority(thread, THREAD_PRIORITY_HIGHEST).is_ok();
                    from.set(if raised { now } else { LEFT });
                    // Once a thread (eight at most): which threads these
                    // are, for a trace of the scheduler beside the log.
                    if !NAMED.with(|n| n.replace(true)) {
                        tracing::info!(
                            thread = GetCurrentThreadId(),
                            priority = now,
                            "recording threads: a thread that records the title's lists {}",
                            if raised { "raised to HIGHEST" } else { "left as it is" },
                        );
                    }
                } else if !want && was != UNSEEN && SetThreadPriority(thread, THREAD_PRIORITY(was)).is_ok() {
                    from.set(UNSEEN);
                }
            }
        });
    }
}

/// `PALMLINE_OPT_RECORD_PRIORITY=ab`: whether the recording threads run raised
/// until the next frame-rate line.
static RECORD_PRIORITY_PHASE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Whether the recording threads are to run raised now ([`recording_priority`]),
/// for a setting `mode` ([`crate::perf_flags::opt_record_priority`]) at `ab`
/// phase `phase`. Pure — the caller loads the phase from
/// `RECORD_PRIORITY_PHASE` — so the tests below pass a phase instead of
/// mutating shared state and cannot race each other under the parallel
/// test runner.
fn record_priority_wanted(mode: u8, phase: bool) -> bool {
    match mode {
        0 => false,
        1 => true,
        _ => phase,
    }
}

#[cfg(test)]
mod record_priority_tests {
    use super::record_priority_wanted;

    #[test]
    fn unset_never_raises() {
        // The `ab` phase must not leak into a setting that does not ask for it.
        assert!(!record_priority_wanted(0, false));
        assert!(!record_priority_wanted(0, true));
    }

    #[test]
    fn on_always_raises() {
        assert!(record_priority_wanted(1, false));
        assert!(record_priority_wanted(1, true));
    }

    #[test]
    fn ab_follows_the_frame_rate_lines() {
        assert!(!record_priority_wanted(2, false));
        assert!(record_priority_wanted(2, true));
    }

    /// Off Windows the setting is inert end to end: the read seams report 0
    /// without reading it, `record_priority_wanted` is false at both `ab`
    /// phases, and `record_priority_line()` returns before it can flip
    /// `RECORD_PRIORITY_PHASE`. With the setting unset the inert and the
    /// live paths would look alike anyway (mode 0 either way); this pins the
    /// gate so a later change cannot make the mode nonzero off Windows, or
    /// let the line flip the phase unconditionally.
    #[cfg(not(windows))]
    #[test]
    fn inert_off_windows() {
        assert_eq!(crate::perf_flags::opt_record_priority(), 0);
        assert_eq!(crate::perf_flags::record_priority_if_read(), 0);
        assert!(!record_priority_wanted(0, false));
        assert!(!record_priority_wanted(0, true));
        super::record_priority_line();
        assert!(
            super::RECORD_PRIORITY_PHASE.load(std::sync::atomic::Ordering::Relaxed),
            "the `ab` phase starts raised; an inert line must leave it"
        );
    }
}

/// At each frame-rate line of the log: with `PALMLINE_OPT_RECORD_PRIORITY=ab`,
/// says how the recording threads ran over its frames and switches for the
/// next ones (each thread follows at its next list reset). Off Windows the
/// mode is always 0, so this never switches and never says anything.
pub(crate) fn record_priority_line() {
    if crate::perf_flags::record_priority_if_read() != 2 {
        return;
    }
    let was = RECORD_PRIORITY_PHASE.fetch_xor(true, std::sync::atomic::Ordering::Relaxed);
    tracing::info!(
        "recording threads (PALMLINE_OPT_RECORD_PRIORITY=ab): {} over the frames of the line above, {} from now",
        if was { "raised" } else { "as the title made them" },
        if was { "as the title made them" } else { "raised" },
    );
}


#[cfg(test)]
mod kind_tests {
    #[test]
    fn lists_translated_at_once_and_written_down_alike_are_ours() {
        for table in [&super::LIST_FUNCTIONS, &super::NEWER_LIST_FUNCTIONS, &super::THIN_FUNCTIONS, &super::NEWER_THIN_FUNCTIONS] {
            assert!(super::is_list_table(table.0.as_ptr().cast()));
        }
        assert!(!super::is_list_table(std::ptr::null()));
        assert!(super::kind_of(std::ptr::null_mut()).is_none());
    }
}
