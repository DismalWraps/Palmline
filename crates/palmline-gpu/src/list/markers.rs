//! PIX events and markers: open scopes replayed on a cut list, and the
//! markers set on the host list.

use crate::object::This;

use super::List;

pub(super) fn replay_open_pix_if(list: &List, host: &crate::host::HostList, forward: bool) {
    if !forward {
        return;
    }
    for name in &list
        .open_events
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .names
    {
        host.pix_begin_event(name);
    }
}

fn apply_pix_marker(this: This, marker: crate::pix::DecodedMarker) {
    apply_pix_marker_if(this, marker, crate::pix::forward_enabled());
}

pub(super) fn apply_pix_marker_if(this: This, marker: crate::pix::DecodedMarker, forward: bool) {
    crate::pix::log_marker("list", &marker);
    if !forward || this.is_null() {
        return;
    }
    // SAFETY: `this` is non-null and points to one of our live `List`s.
    let list = unsafe { &*this.cast::<List>() };
    let Some(host) = list.host.as_ref() else {
        return;
    };
    match marker.kind {
        crate::pix::EventKind::SetMarker => host.pix_set_marker(&marker.name),
        crate::pix::EventKind::BeginEvent => {
            let mut open = list.open_events.lock().unwrap_or_else(|e| e.into_inner());
            if open.names.len() >= crate::pix::MAX_LIST_EVENT_DEPTH {
                open.overflow = open.overflow.saturating_add(1);
                return;
            }
            host.pix_begin_event(&marker.name);
            open.names.push(marker.name);
        }
        crate::pix::EventKind::EndEvent => {
            let mut open = list.open_events.lock().unwrap_or_else(|e| e.into_inner());
            if open.overflow > 0 {
                open.overflow -= 1;
                return;
            }
            if open.names.pop().is_some() {
                host.pix_end_event();
            }
        }
    }
}

pub(super) extern "system" fn set_marker(
    this: This,
    metadata: u32,
    data: *const std::ffi::c_void,
    size: u32,
) {
    // SAFETY: caller passes `data` readable for `size` bytes (or null/0) while recording.
    if let Some(decoded) = unsafe {
        crate::pix::decode_marker_ptr(crate::pix::EventKind::SetMarker, metadata, data, size)
    } {
        apply_pix_marker(this, decoded);
    }
}

pub(super) extern "system" fn begin_event(
    this: This,
    metadata: u32,
    data: *const std::ffi::c_void,
    size: u32,
) {
    // SAFETY: caller passes `data` readable for `size` bytes (or null/0) while recording.
    if let Some(decoded) = unsafe {
        crate::pix::decode_marker_ptr(crate::pix::EventKind::BeginEvent, metadata, data, size)
    } {
        apply_pix_marker(this, decoded);
    }
}

pub(super) extern "system" fn end_event(this: This) {
    if crate::pix::enabled() {
        apply_pix_marker(this, crate::pix::DecodedMarker::end_event());
    }
}

pub(super) extern "system" fn insert_gpu_marker(
    this: This,
    opcode: u8,
    data: *const std::ffi::c_void,
    size: u32,
) {
    // SAFETY: caller passes `data` readable for `size` bytes (or null/0) while recording.
    if let Some(decoded) = unsafe { crate::pix::decode_gpu_marker_ptr(opcode, data, size) } {
        apply_pix_marker(this, decoded);
    }
}

pub(super) extern "system" fn insert_timing_marker(_this: This, opcode: u8) {
    if crate::pix::enabled() {
        crate::pix::log_timing_marker("list", opcode);
    }
}
