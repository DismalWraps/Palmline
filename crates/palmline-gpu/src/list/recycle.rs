//! Host lists kept idle with their draw states, and taken again for a
//! title list's next recording.

use super::Detached;

/// A host list that has run and waits to be used again, and the bytes of
/// upload memory it keeps.
struct Idle(crate::host::HostList, u64);

// SAFETY: D3D12 objects are free-threaded, and an idle list is touched by
// nobody until it is taken out again.
unsafe impl Send for Idle {}

/// Host lists that have run, given back (`crate::host::HostList::release`:
/// closed, holding no allocator): the host side of a list a queue held, or
/// of a part of a list cut at a wait, is taken from the title's list at its
/// submission, and the title's list needs another. Each was made new and
/// thrown away after its run: a hundred a frame in gameplay, each two
/// command allocators and two lists, and for four in ten a budget and an
/// argument buffer (one run: "104 host lists made 21.2 ms" a frame, and the
/// graphics kernel's time to free them).
static IDLE: std::sync::Mutex<(Vec<Idle>, u64)> = std::sync::Mutex::new((Vec::new(), 0));

/// The most host lists kept idle, and the most upload memory they may keep
/// between them (a list keeps no scratch chunks over a reset). The count is
/// above what a frame's flights hold at once, not a budget: a list dropped
/// here is made again at the next need, with its prelude's list and its
/// budget and argument buffers, and on Microsoft's runtime each
/// of those is an allocation of the graphics kernel's own, mapped into the
/// card's address space and unmapped again (one run, native Windows, at
/// 128: 45 host lists made a frame, 250 allocations a second, the card
/// running packets 8% of the time; under vkd3d-proton they are pieces of
/// larger allocations and 7 lists a frame were made).
pub(super) const IDLE_MOST: (usize, u64) = (1024, 256 << 20);

/// Whether a host list keeping `bytes` of upload memory may join the idle
/// ones, `idle` of them keeping `kept` bytes: within [`IDLE_MOST`]; always
/// with `PALMLINE_COMMAND_MEMORY` (`crate::arc::command_memory_kept`), as a
/// list not kept here would be kept unreleased all the same, never to work
/// again.
fn idle_room(idle: usize, kept: u64, bytes: u64) -> bool {
    idle < IDLE_MOST.0 && kept + bytes <= IDLE_MOST.1 || crate::arc::command_memory_kept()
}

/// Keep enough cleared draw states for the observed ~100-list gameplay load,
/// without inheriting the much larger host-list retention ceiling
/// (vanya890, larpcity/larp fd78119).
pub(super) const SPARE_STATES_MOST: usize = 128;

/// Draw states of lists that have run, cleared (`State::clear`), for the
/// title's lists whose state goes with their submission ([`detach`]): a
/// state taken new there grew its vectors and maps again in every
/// recording. At most [`SPARE_STATES_MOST`] of them.
static SPARE_STATES: std::sync::Mutex<Vec<crate::draw::State>> = std::sync::Mutex::new(Vec::new());

/// Keeps `state` in the spare pool if it has room ([`SPARE_STATES_MOST`]);
/// `false` (the state dropped) if not.
pub(super) fn keep_spare_state(spare: &mut Vec<crate::draw::State>, state: crate::draw::State) -> bool {
    if spare.len() >= SPARE_STATES_MOST {
        return false;
    }
    spare.push(state);
    true
}

/// A cleared draw state ([`SPARE_STATES`]), or a new one.
pub(super) fn spare_state() -> crate::draw::State {
    SPARE_STATES.lock().unwrap_or_else(|e| e.into_inner()).pop().unwrap_or_default()
}

/// A host list that has run and was given back ([`IDLE`]), if one is kept.
fn idle_list() -> Option<crate::host::HostList> {
    let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
    let Idle(list, bytes) = idle.0.pop()?;
    idle.1 -= bytes;
    Some(list)
}

/// A host list open for recording on one of this thread's allocators (for
/// the part after a cut): one that has run, or a new one.
pub(super) fn fresh_list() -> Option<crate::host::HostList> {
    match idle_list() {
        Some(list) => {
            list.open();
            Some(list)
        }
        None => crate::host::host().and_then(|h| {
            let mut list = h.new_list().ok()?;
            list.mark_title();
            Some(list)
        }),
    }
}

/// A closed host list on no allocator, for a title list whose host side a
/// submission takes: the title's next call on its list is a reset, which
/// opens it on the thread that records ([`reset`]). One that has run, or a
/// new one.
pub(super) fn spare_list() -> Option<crate::host::HostList> {
    idle_list().or_else(|| {
        crate::host::host().and_then(|h| {
            let mut list = h.new_closed_list().ok()?;
            list.mark_title();
            Some(list)
        })
    })
}

/// The host sides of lists whose submission has run (submissions are
/// waited for; `ran` names the ones it ran, by their place in `lists`):
/// what they held is let go, as before, and the host lists are given back
/// (their allocators with them) and kept for [`fresh_list`] and
/// [`spare_list`].
pub(crate) fn recycle(lists: Vec<Detached>, ran: &[usize]) {
    // (with `PALMLINE_COMMAND_MEMORY` kept, as the host lists' own drop keeps them)
    let keep_all = crate::arc::command_memory_kept();
    if crate::perf_flags::opt_list_reuse() {
        let mut states = Vec::with_capacity(lists.len());
        let mut to_idle = Vec::with_capacity(lists.len());
        let idle_len = IDLE.lock().unwrap_or_else(|e| e.into_inner()).0.len();
        let mut projected = idle_len;
        for (i, Detached { host, _uploads, _state }) in lists.into_iter().enumerate() {
            if let Some(mut state) = _state {
                state.clear_for_recycle();
                states.push(state);
            }
            drop(_uploads);
            if !keep_all && !ran.contains(&i) {
                #[cfg(feature = "diagnostics")]
                crate::copystat::add(crate::copystat::C::HostListsNotRun, 1);
                continue;
            }
            if !idle_room(projected, 0, 0) {
                #[cfg(feature = "diagnostics")]
                crate::copystat::add(crate::copystat::C::HostListsOver, 1);
                continue;
            }
            host.release();
            let bytes = host.scratch_kept();
            to_idle.push((host, bytes));
            projected += 1;
        }
        if !states.is_empty() {
            let mut spare = SPARE_STATES.lock().unwrap_or_else(|e| e.into_inner());
            for state in states {
                if !keep_spare_state(&mut spare, state) {
                    break;
                }
            }
        }
        if !to_idle.is_empty() {
            let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
            for (host, bytes) in to_idle {
                if idle_room(idle.0.len(), idle.1, bytes) {
                    idle.0.push(Idle(host, bytes));
                    idle.1 += bytes;
                } else {
                    #[cfg(feature = "diagnostics")]
                    crate::copystat::add(crate::copystat::C::HostListsOver, 1);
                }
            }
        }
        return;
    }
    for (i, Detached { host, _uploads, _state }) in lists.into_iter().enumerate() {
        // The descriptor slots and the upload memory its commands named
        // (the state cleared as dropping it did, and kept for another).
        if let Some(mut state) = _state {
            state.clear_for_recycle();
            let mut spare = SPARE_STATES.lock().unwrap_or_else(|e| e.into_inner());
            let _ = keep_spare_state(&mut spare, state);
        }
        drop(_uploads);
        if !keep_all && !ran.contains(&i) {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::HostListsNotRun, 1);
            continue;
        }
        if !idle_room(IDLE.lock().unwrap_or_else(|e| e.into_inner()).0.len(), 0, 0) {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::HostListsOver, 1);
            continue;
        }
        // As the title's reset does: what the list kept for its commands
        // goes; and its allocators' leases.
        host.release();
        let bytes = host.scratch_kept();
        let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
        if idle_room(idle.0.len(), idle.1, bytes) {
            idle.0.push(Idle(host, bytes));
            idle.1 += bytes;
        } else {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::HostListsOver, 1);
        }
    }
}
