//! The title's resource barriers on the host list, and the uses they note.

use crate::object::This;

use super::host_list_work;

/// A resource barrier as titles pass it: type, flags, then a resource and
/// either a subresource and two states (transition) or a second resource
/// (aliasing). The same layout as the host's.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Barrier {
    pub(super) kind: u32,
    flags: u32,
    pub(super) first: This,
    pub(super) second: u64,
    pub(super) last: u64,
}

/// The barrier on host resources, or `None` if it names a resource the host
/// GPU does not have (buffers so far), or is a transition of a texture:
/// recorded here as the texture barrier it stands for
/// (`crate::barriers::title_transitions`, after the call's barriers are
/// read: gathered in `transitions`).
fn host_barrier(
    list: &crate::host::HostList,
    b: &Barrier,
    transitions: &mut Vec<crate::barriers::Transition>,
) -> Option<Barrier> {
    use windows::core::Interface;
    // A title texture's host texture is named by enhanced barriers alone
    // (`crate::barriers`): a legacy barrier that names one names no
    // resource on the host, which is every resource. A texture of the
    // layer's own (an object at a loaded handle) is named as it is, and the
    // list keeps it until its reset: the barrier names it by its address
    // only, and the title may release the object before the list runs (an
    // aliasing barrier's resources most of all), which would leave the card
    // a barrier on a resource that is gone.
    let host = |r: This| -> Option<This> {
        let (copy, _) = crate::resource::host_side(r)?;
        if copy.rest().is_none() {
            return Some(std::ptr::null());
        }
        list.keep(&copy.texture);
        Some(copy.texture.as_raw().cast_const().cast())
    };
    match b.kind {
        0 => {
            // A split barrier's first half: its second half transitions.
            const BEGIN_ONLY: u32 = 1;
            if b.flags & BEGIN_ONLY != 0 {
                return None;
            }
            if crate::resource::host_side(b.first).is_some() {
                let (subresource, before) = (b.second as u32, (b.second >> 32) as u32);
                transitions.push(crate::barriers::Transition {
                    resource: b.first as usize,
                    subresource,
                    before,
                    after: b.last as u32,
                });
            }
            None
        }
        1 => Some(Barrier {
            first: if b.first.is_null() {
                b.first
            } else {
                host(b.first)?
            },
            second: if b.second == 0 {
                0
            } else {
                host(b.second as This)? as u64
            },
            ..*b
        }),
        2 => Some(Barrier {
            first: if b.first.is_null() {
                b.first
            } else {
                // A depth texture's unordered access is its colour twin's
                // (the host gives the depth texture none): the barrier is
                // on the texture shaders write, one of the layer's own.
                match crate::resource::twin_resource(b.first) {
                    Some(twin) => {
                        // Kept until the list's reset, as the texture
                        // is above.
                        list.keep(twin);
                        twin.as_raw().cast_const().cast()
                    }
                    None => host(b.first)?,
                }
            },
            ..*b
        }),
        _ => None,
    }
}

/// An unordered access barrier on every resource: earlier shader writes
/// finish before later work reads or writes.
const UAV_BARRIER: Barrier = Barrier {
    kind: 2,
    flags: 0,
    first: std::ptr::null(),
    second: 0,
    last: 0,
};

/// Returns the console's barrier "actions" (none).
pub(super) extern "system" fn barrier(this: This, count: u32, barriers: *const Barrier) -> u32 {
    let _zone = palmline_tracy::zone_fine!("list: barrier");
    if let Some(list) = host_list_work(this)
        && !barriers.is_null()
    {
        crate::mesh_rest::leave(list);
        // SAFETY: the title passes `count` barriers.
        let barriers = unsafe { std::slice::from_raw_parts(barriers, count as usize) };
        thread_local! {
            static TRANSITIONS: std::cell::RefCell<Vec<crate::barriers::Transition>> = Default::default();
        }
        // The textures' transitions are recorded before the call's other
        // barriers, as they were one by one while reading them.
        let mut host: Vec<Barrier> = TRANSITIONS.with_borrow_mut(|transitions| {
            transitions.clear();
            let host = barriers
                .iter()
                .filter_map(|b| host_barrier(list, b, transitions))
                .collect();
            crate::barriers::title_transitions(list, transitions);
            host
        });
        // Buffers have host copies, not resources the barrier can name:
        // a barrier on one waits for every shader write before it.
        if barriers.iter().any(|b| {
            b.kind != 1 && !b.first.is_null() && crate::resource::buffer_bytes(b.first).is_some()
        }) {
            host.push(UAV_BARRIER);
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::WaitsForBuffers, 1);
        }
        if !host.is_empty() {
            list.noted_barrier();
            #[cfg(feature = "diagnostics")]
            crate::barriers::other_barrier(list);
            use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_BARRIER;
            const _: () = assert!(size_of::<Barrier>() == size_of::<D3D12_RESOURCE_BARRIER>());
            // SAFETY: the same layout; borrowed resource pointers, never
            // released through this slice.
            let host = unsafe {
                std::slice::from_raw_parts(
                    host.as_ptr().cast::<D3D12_RESOURCE_BARRIER>(),
                    host.len(),
                )
            };
            // SAFETY: an open list and live resources.
            unsafe { list.list.ResourceBarrier(host) };
        }
    }
    0
}

/// A command of the title's about to be recorded into the list uses
/// title texture `resource` in a way that needs legacy state `state`
/// (`crate::host::HostList::uses`): nothing for a resource with no host
/// texture.
#[cfg_attr(feature = "diagnostics", track_caller)]
pub(crate) fn uses(list: &crate::host::HostList, resource: This, state: u32) {
    if let Some((copy, _)) = crate::resource::host_side(resource) {
        list.uses(resource, &copy, state);
    }
}

/// The enhanced barriers `(group count, groups)`: the title's barrier
/// groups, PC `D3D12_BARRIER_GROUP`s of buffer and texture barriers,
/// passed to the host: the buffer barriers as global barriers with their
/// syncs and accesses, the texture barriers on the textures' host copies,
/// which are in the layouts the title states (`crate::barriers`).
pub(super) extern "system" fn barrier_groups(this: This, count: u32, groups: *const u8) {
    let _zone = palmline_tracy::zone_fine!("list: barrier groups");
    // Diagnostics: counted.
    #[cfg(feature = "diagnostics")]
    if count > 0 {
        crate::copystat::add(crate::copystat::C::WaitsForGroups, 1);
    }
    if count > 0
        && let Some(list) = host_list_work(this)
    {
        crate::mesh_rest::leave(list);
        let _orders = crate::barriers::title_groups(list, count, groups);
        #[cfg(feature = "diagnostics")]
        if _orders {
            crate::barriers::title_ordered_indirect(list);
        }
    }
}
