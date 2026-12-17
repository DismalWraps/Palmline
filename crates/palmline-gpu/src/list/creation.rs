//! Allocators and lists made, queried, reset and closed, and the
//! allocator's function table.

use crate::object::{self, ALLOCATOR, E_INVALIDARG, HRESULT, Iid, LIST, Object, S_OK, Table, This};

use super::{ALLOCATOR_IIDS, Allocator, LIST_IIDS, List, OpenEvents, host_list_work, with_state_uncut};
use super::table::{LIST_FUNCTIONS, NEWER_LIST_FUNCTIONS};

pub(crate) extern "system" fn create_allocator(
    _: This,
    kind: u32,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    let allocator = Box::new(Allocator {
        object: Object::new(&ALLOCATOR_FUNCTIONS),
        kind,
    });
    object::hand_out(ALLOCATOR, allocator, iid, &ALLOCATOR_IIDS, out)
}

/// Lists start open, as in D3D12.
pub(crate) extern "system" fn create_list(
    _: This,
    _nodes: u32,
    kind: u32,
    allocator: This,
    pipeline: This,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    new_list(kind, allocator, pipeline, iid, out)
}

/// The console's list creation: type, flags, node mask and barrier batch
/// size in a description.
#[repr(C)]
#[derive(Debug)]
pub(crate) struct ListDesc {
    pub(super) kind: u32,
    pub(super) flags: u32,
    nodes: u32,
    barrier_batch: u32,
}

pub(crate) extern "system" fn create_list_x(
    _: This,
    desc: *const ListDesc,
    allocator: This,
    pipeline: This,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    tracing::debug!(?desc, "command lists: console command list made");
    new_list(desc.kind, allocator, pipeline, iid, out)
}

/// `pipeline` is the list's initial pipeline (null: none), bound until the
/// title sets another, as after a reset.
pub(super) fn new_list(
    kind: u32,
    allocator: This,
    pipeline: This,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    tracing::debug!(kind, "command lists: made");
    if super::thin::on() {
        let mut list = boxed(kind, pipeline, Made::Front);
        list.thin.begin(kind, pipeline);
        return object::hand_out(LIST, list, iid, &LIST_IIDS, out);
    }
    object::hand_out(LIST, boxed(kind, pipeline, Made::Title), iid, &LIST_IIDS, out)
}

/// How a list is made ([`boxed`]).
#[derive(Clone, Copy, PartialEq)]
enum Made {
    /// A title's, recording into a host list.
    Title,
    /// A title's whose calls are written down (`super::thin`): no host list.
    Front,
    /// Ours, that a written-down recording is made on (`super::thin`): a host
    /// list closed, opened by the recording's first call (a reset).
    Back,
}

/// A list of ours for `super::thin` to make recordings on.
pub(super) fn back_list_boxed(kind: u32) -> Box<List> {
    boxed(kind, std::ptr::null(), Made::Back)
}

fn boxed(kind: u32, pipeline: This, made: Made) -> Box<List> {
    Box::new(List {
        object: match (crate::device::newer(), made == Made::Front) {
            (true, false) => Object::new(&NEWER_LIST_FUNCTIONS),
            (false, false) => Object::new(&LIST_FUNCTIONS),
            (true, true) => Object::new(&super::NEWER_THIN_FUNCTIONS),
            (false, true) => Object::new(&super::THIN_FUNCTIONS),
        },
        kind,
        put: [0; 5],
        reserved: [0; 64],
        graphics_root_headers: [0; 128],
        compute_root_headers: [0; 128],
        pipeline_shadow: [0; 8],
        newer: [0; 256],
        uploads: Default::default(),
        host: match made {
            Made::Title => crate::host::host().and_then(|h| match h.new_list() {
                Ok(mut list) => {
                    list.mark_title();
                    list.rr.records_for(kind);
                    Some(list)
                }
                Err(e) => {
                    tracing::warn!(error = %e, "command lists: no host command list");
                    None
                }
            }),
            Made::Front => None,
            Made::Back => super::recycle::spare_list(),
        },
        state: {
            let mut state = crate::draw::State::default();
            state.set_pipeline(pipeline);
            std::sync::Mutex::new(state)
        },
        earlier: Vec::new(),
        gate: Vec::new(),
        taken: std::sync::atomic::AtomicBool::new(false),
        worked: std::sync::atomic::AtomicBool::new(false),
        syncs: std::sync::atomic::AtomicU32::new(0),
        open_events: std::sync::Mutex::new(OpenEvents::default()),
        thin: super::thin::Front::default(),
    })
}

extern "system" fn allocator_query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    let found = object::is(iid, &ALLOCATOR_IIDS).then_some(this);
    object::answer(ALLOCATOR, iid, found, out)
}

extern "system" fn allocator_release(this: This) -> u32 {
    object::release_boxed::<Allocator>(this)
}

/// Nothing is recorded, so there is nothing to free.
extern "system" fn allocator_reset(_: This) -> HRESULT {
    S_OK
}

pub(super) extern "system" fn list_query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    object::answer(LIST, iid, object::is(iid, &LIST_IIDS).then_some(this), out)
}

pub(super) extern "system" fn list_release(this: This) -> u32 {
    object::release_boxed::<List>(this)
}

pub(super) extern "system" fn list_type(this: This) -> u32 {
    // SAFETY: `this` is one of our lists.
    unsafe { (*this.cast::<List>()).kind }
}

pub(super) extern "system" fn close(this: This) -> HRESULT {
    let _zone = palmline_tracy::zone!("list: close");
    if let Some(host) = host_list_work(this) {
        crate::descriptor::host::clear_list_memo(std::ptr::from_ref(host) as usize);
        host.close();
    }
    S_OK
}

pub(super) extern "system" fn reset(this: This, allocator: This, pipeline: This) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    palmline_tracy::title_thread_name("title: records lists");
    super::recording_priority();
    let _zone = palmline_tracy::zone!("list: reset");
    crate::dlssfg::discard_recording(this);
    // Every submission of the list has run (submissions are waited for).
    // SAFETY: the title passes one of our lists.
    let uploads = unsafe { &(*this.cast::<List>()).uploads };
    uploads.lock().unwrap_or_else(|e| e.into_inner()).clear();
    // The parts of a recording that was cut and never submitted go with it
    // (a submission takes the parts it runs).
    let kind = {
        // SAFETY: the title passes one of our lists, and neither records
        // into it nor submits it during its reset.
        let list = unsafe { &mut *this.cast_mut().cast::<List>() };
        list.earlier.clear();
        list.gate.clear();
        list.taken.store(false, std::sync::atomic::Ordering::Relaxed);
        list.worked.store(false, std::sync::atomic::Ordering::Relaxed);
        list.syncs.store(0, std::sync::atomic::Ordering::Relaxed);
        list.open_events
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        list.kind
    };
    // No cut before the reset: the host list is closed here (`with_state_uncut`).
    with_state_uncut(this, |host, state| {
        crate::descriptor::host::clear_list_memo(std::ptr::from_ref(host) as usize);
        host.reset();
        host.rr.records_for(kind);
        crate::cardzones::own(host, crate::cardzones::START);
        state.reset(pipeline);
    });
    S_OK
}

/// IUnknown 3, object 4, device child 1, allocator 2.
static ALLOCATOR_FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<ALLOCATOR, 24>());
    f[0] = allocator_query as *const ();
    f[2] = allocator_release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    f[8] = allocator_reset as *const (); // 0x40
    f[9] = object::ignore as *const (); // 0x48 allocation callback
    Table(f)
};
