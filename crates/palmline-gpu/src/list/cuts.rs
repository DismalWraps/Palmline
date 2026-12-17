//! A list cut at a wait for a memory value or at a write a queue may wait
//! for, and the parts of a list detached for its submission.

use crate::object::This;
use crate::queue::Written;

use super::{Detached, List, Part};
use super::markers::replay_open_pix_if;
use super::recycle::{fresh_list, spare_list, spare_state};
use super::waits::{ValueWait, defer_write_on};

/// A wait for a memory value recorded into list `this`: the list is cut
/// there (`crate::queue`). On the console the queue runs the
/// list up to the wait, stands there until the value is in memory, and
/// runs on; the list's bottom-of-pipe writes before the wait are done by
/// then, and other queues may be waiting for exactly those. So the
/// recording is cut here: the host list so far is closed and kept as a
/// part of its own ([`Part`]), the title's calls record into a new host
/// list from here on, and the wait stands before that one. A submission
/// then gives the queue the parts in order ([`detach_parts`]).
///
/// A wait before any work (the first call after a reset, or a wait right
/// after another) cuts nothing: it joins the waits before the current
/// host list.
///
/// The host list after a wait begins with no barrier: what another queue
/// wrote before the value, ordered on the console by the signal and the
/// wait alone, ran in an earlier `ExecuteCommandLists` call, whose
/// completion orders it (`crate::barriers`, the module header).
///
/// A bottom-of-pipe value write that a queue may wait for ends its host
/// list too ([`end_at_write`]), so that a waiter goes behind what was
/// recorded before the write and nothing after it.
pub(super) fn cut(this: This, wait: ValueWait) {
    cut_with(this, wait, crate::pix::forward_enabled(), fresh_list);
}

pub(super) fn cut_with(
    this: This,
    wait: ValueWait,
    forward_pix: bool,
    make_fresh: impl FnOnce() -> Option<crate::host::HostList>,
) {
    waited_at(&wait);
    if this.is_null() {
        return;
    }
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time and is not submitted while it records.
    let list = unsafe { &mut *this.cast_mut().cast::<List>() };
    let Some(current) = list.host.as_ref() else {
        return;
    };
    if current.untouched() {
        list.gate.push(wait);
        return;
    }
    let Some(fresh) = make_fresh() else {
        // shortcut: without a new host list the wait stands before the part
        // it was recorded in.
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!("command lists: no host list for the part after a wait; the wait moves to the part's start (said once)"));
        list.gate.push(wait);
        return;
    };
    // The title's queries open here go on in the next part.
    let open = crate::query::hand_over(current);
    current.close();
    static CUTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if CUTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
        tracing::debug!(parts = list.earlier.len() + 2, "command lists: a list is cut at a wait for a memory value");
    }
    if let Some(done) = list.host.replace(fresh) {
        let waits = std::mem::replace(&mut list.gate, vec![wait]);
        list.earlier.push(Part { waits, host: done });
    }
    // What the title set so far, on the new host list.
    if let Some(host) = list.host.as_ref() {
        host.rr.records_for(list.kind);
        list.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replay(host);
        crate::query::take_over(host, open);
        replay_open_pix_if(list, host, forward_pix);
    }
}

/// A title list whose host list has grown long (`crate::arc::OnList::long`,
/// `PALMLINE_LIST_CUT`) records into another from here on, as after a wait
/// ([`cut_with`]) but with no wait between: the host list so far is closed
/// and kept as a part of its own, the waits before it stay with it, and
/// what the title set so far is set on the new one. Before a title call
/// that records, never inside one. From TrustNo1's Darner build rel14b
/// (`DARNER_LIST_CUT`): on an Intel Arc card a list that runs past the first
/// 64 KiB piece of its allocator's command memory lost the device.
pub(super) fn cut_long(this: This) {
    cut_long_with(this, crate::pix::forward_enabled(), fresh_list);
}

fn cut_long_with(this: This, forward_pix: bool, make_fresh: impl FnOnce() -> Option<crate::host::HostList>) {
    if this.is_null() {
        return;
    }
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time and is not submitted while it records.
    let list = unsafe { &mut *this.cast_mut().cast::<List>() };
    let Some(current) = list.host.as_ref() else {
        return;
    };
    if !current.arc.long() {
        return;
    }
    let Some(fresh) = make_fresh() else {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!("PALMLINE_LIST_CUT: no host list for the part after a long one; it records on (said once)"));
        return;
    };
    // The title's queries open here go on in the next part.
    let open = crate::query::hand_over(current);
    current.close();
    static CUTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = CUTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if n <= 2 || n.is_multiple_of(100_000) {
        tracing::info!(
            parts = list.earlier.len() + 2,
            units = crate::arc::list_cut_units(),
            "PALMLINE_LIST_CUT: a long list is cut into host lists, since the start: {n}"
        );
    }
    if let Some(done) = list.host.replace(fresh) {
        // The part so far keeps its waits; nothing stands before the next
        // one but the part itself.
        let waits = std::mem::take(&mut list.gate);
        list.earlier.push(Part { waits, host: done });
    }
    // What the title set so far, on the new host list.
    if let Some(host) = list.host.as_ref() {
        host.rr.records_for(list.kind);
        list.state.lock().unwrap_or_else(|e| e.into_inner()).replay(host);
        crate::query::take_over(host, open);
        replay_open_pix_if(list, host, forward_pix);
    }
}

/// The memory value waits have named, as the 8-byte words they read: a
/// bottom-of-pipe value write into one of them ends its host list
/// ([`end_at_write`]). The title waits for values in slots it keeps for
/// the purpose and writes them every frame (its cross-queue fences), so a
/// slot is named by the first frame's waits; a write into a slot no wait
/// has named yet counts when its flight has run, later than its place,
/// never earlier.
static WAITED: std::sync::Mutex<Option<std::collections::HashSet<u64>>> = std::sync::Mutex::new(None);

/// Notes the memory `wait` reads ([`WAITED`]).
fn waited_at(wait: &ValueWait) {
    let (address, bytes) = wait.place();
    if address == 0 {
        return;
    }
    let mut waited = WAITED.lock().unwrap_or_else(|e| e.into_inner());
    let words = waited.get_or_insert_with(Default::default);
    for word in (address as u64 & !7..address as u64 + bytes as u64).step_by(8) {
        words.insert(word);
    }
}

/// Whether a value wait has named any of the `bytes` at `address`
/// ([`WAITED`]).
pub(super) fn waited(address: u64, bytes: usize) -> bool {
    let waited = WAITED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(words) = waited.as_ref() else {
        return false;
    };
    (address & !7..address + bytes as u64).step_by(8).any(|word| words.contains(&word))
}

/// A bottom-of-pipe value write into memory a value wait has named
/// ([`WAITED`]), recorded into list `this`: on the console it is made when
/// the work recorded before it in the queue has run, and a queue waiting
/// for it goes on from there, while the work recorded after it runs on.
/// So the host list so far takes the write as its last thing, is closed
/// and kept as a part of its own ([`Part`], with no wait before the part
/// after it), and the title's calls record into a new host list from here
/// on, which takes what the title set so far, as at a wait ([`cut`]). The
/// submission sends the lists in groups, a fence signal behind each list
/// that ends at such a write (`crate::host::Host::submit`), and a queue
/// waiting for the value goes behind that signal.
///
/// With nothing recorded since a part that ended at a write, and no wait
/// between, the write joins that part: nothing lies between the two
/// places. Without a new host list the write stays in the host list it was
/// recorded in and counts when that one has run (said once, counted).
pub(super) fn end_at_write(this: This, address: u64, what: Written, bytes: usize) {
    end_at_write_with(
        this,
        address,
        what,
        bytes,
        crate::pix::forward_enabled(),
        fresh_list,
    );
}

pub(super) fn end_at_write_with(
    this: This,
    address: u64,
    what: Written,
    bytes: usize,
    forward_pix: bool,
    make_fresh: impl FnOnce() -> Option<crate::host::HostList>,
) {
    use crate::queues::{WRITE_ENDED, WRITE_JOINED, WRITE_NO_LIST, write};
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time and is not submitted while it records.
    let list = unsafe { &mut *this.cast_mut().cast::<List>() };
    let Some(current) = list.host.as_ref() else {
        return;
    };
    if list.gate.is_empty()
        && current.untouched()
        && let Some(last) = list.earlier.last()
        && last.host.ends_at_write()
    {
        defer_write_on(&last.host, address, what, bytes);
        write(WRITE_JOINED);
        return;
    }
    defer_write_on(current, address, what, bytes);
    let Some(fresh) = make_fresh() else {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                "command lists: no host list for the part after a bottom-of-pipe write; it counts when its list has run \
                 (said once)"
            )
        });
        write(WRITE_NO_LIST);
        return;
    };
    // The title's queries open here go on in the next part.
    let open = crate::query::hand_over(current);
    current.end_at_write();
    current.close();
    static ENDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if ENDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
        tracing::debug!(
            parts = list.earlier.len() + 2,
            address = format_args!("{address:#x}"),
            "command lists: a host list ends at a bottom-of-pipe write a queue may wait for"
        );
    }
    if let Some(done) = list.host.replace(fresh) {
        let waits = std::mem::take(&mut list.gate);
        list.earlier.push(Part { waits, host: done });
    }
    // What the title set so far, on the new host list.
    if let Some(host) = list.host.as_ref() {
        host.rr.records_for(list.kind);
        list.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replay(host);
        crate::query::take_over(host, open);
        replay_open_pix_if(list, host, forward_pix);
    }
    write(WRITE_ENDED);
}

/// Whether title list `list` recorded a wait for a memory value: then a
/// submission gives it to its queue part by part ([`detach_parts`]).
pub(super) fn waits_in(list: &List) -> bool {
    !list.gate.is_empty() || list.earlier.iter().any(|p| !p.waits.is_empty())
}

/// Whether list `this` recorded a wait for a memory value (with waits cut
/// into lists).
pub(crate) fn cut_list(this: This) -> bool {
    if this.is_null() {
        return false;
    }
    // SAFETY: one of our lists, closed and submitted: nothing records
    // into it.
    waits_in(unsafe { &*this.cast::<List>() })
}

/// What a queue is given for submitted lists that were cut at their waits:
/// the waits it stands at, the host lists it runs once they are met, and
/// the order those run in.
pub(crate) type Parts = Vec<(Vec<ValueWait>, Vec<Detached>, Vec<usize>)>;

/// Takes the host sides of the submitted `lists`, part by part ([`cut`]),
/// and leaves each list a closed host list for its next reset, as
/// [`detach`] does. What comes back is in the order the queue runs it: a
/// new entry starts at every part that has waits; host lists without
/// waits join the entry before them. The list's upload memory and draw
/// state (its dynamic descriptor slots) go with its last part, which runs
/// last.
/// shortcut: a list the submission names a second time runs again only if
/// it has no wait and its host lists are in the entry being filled;
/// otherwise the second naming is dropped (logged once).
pub(crate) fn detach_parts(lists: &[This]) -> Parts {
    let mut parts: Parts = vec![(Vec::new(), Vec::new(), Vec::new())];
    // The lists taken: where its host lists are (entry, places), or none
    // for a list with a wait.
    let mut seen: Vec<(This, Option<(usize, Vec<usize>)>)> = Vec::new();
    for &this in lists {
        if this.is_null() {
            continue;
        }
        if let Some((_, at)) = seen.iter().find(|(t, _)| *t == this) {
            match at {
                Some((entry, places)) if entry + 1 == parts.len() => parts[*entry].2.extend_from_slice(places),
                _ => {
                    static ONCE: std::sync::Once = std::sync::Once::new();
                    ONCE.call_once(|| {
                        tracing::warn!(
                            "command lists: a list named twice by a submission that waits for memory values runs once \
                             (said once)"
                        )
                    });
                }
            }
            continue;
        }
        let Some(fresh) = spare_list() else {
            continue;
        };
        // SAFETY: one of our lists, closed and submitted: nothing records
        // into it until the title resets it.
        let list = unsafe { &mut *this.cast_mut().cast::<List>() };
        let Some(host) = list.host.replace(fresh) else {
            continue;
        };
        taking(list, list.earlier.first().map_or(&host, |part| &part.host));
        let earlier = std::mem::take(&mut list.earlier);
        let gate = std::mem::take(&mut list.gate);
        let uploads = std::mem::take(&mut *list.uploads.lock().unwrap_or_else(|e| e.into_inner()));
        let spare = spare_state();
        let state = std::mem::replace(&mut *list.state.lock().unwrap_or_else(|e| e.into_inner()), spare);
        let single = gate.is_empty() && earlier.iter().all(|part| part.waits.is_empty());
        let mut pieces: Vec<(Vec<ValueWait>, Detached)> = earlier
            .into_iter()
            .map(|part| {
                (
                    part.waits,
                    Detached {
                        host: part.host,
                        _uploads: Vec::new(),
                        _state: None,
                    },
                )
            })
            .collect();
        pieces.push((
            gate,
            Detached {
                host,
                _uploads: uploads,
                _state: Some(state),
            },
        ));
        let mut places = Vec::new();
        for (waits, detached) in pieces {
            if !waits.is_empty() {
                parts.push((waits, Vec::new(), Vec::new()));
            }
            let entry = parts.len() - 1;
            let (_, taken, order) = &mut parts[entry];
            let place = taken.len();
            order.push(place);
            taken.push(detached);
            places.push(place);
        }
        seen.push((this, single.then(|| (parts.len() - 1, places))));
    }
    // (The first entry is empty if the first list begins with a wait.)
    parts.retain(|(_, taken, _)| !taken.is_empty());
    parts
}

/// A submission takes `host`, the first host list of title list `list`:
/// it is told what the title's list holds that the host lists do not show
/// ([`crate::host::Repeat`]). A list submitted again with no reset since
/// (the title's setup lists, recorded once) has a host side given back by
/// then, holding nothing (it is not run): what its first submission ran is
/// not run again, but its pipeline syncs are ([`crate::host::Host`]'s
/// submission).
fn taking(list: &List, host: &crate::host::HostList) {
    use std::sync::atomic::Ordering::Relaxed;
    let again = list.taken.swap(true, Relaxed);
    if !again {
        list.worked.store(!host.untouched(), Relaxed);
    }
    host.mark(crate::host::Repeat {
        syncs: list.syncs.load(Relaxed) > 0,
        again,
        worked: again && list.worked.load(Relaxed),
    });
}

/// Takes the host sides of submitted lists without waits for memory values
/// (each once, however often the submission names it) and leaves each list
/// a closed host list for its next reset ([`spare_list`]): what was taken,
/// and which of them run in what order. A list cut at its bottom-of-pipe
/// writes ([`end_at_write`]) gives its parts in order, its upload memory and
/// draw state going with the last.
pub(crate) fn detach(lists: &[This]) -> (Vec<Detached>, Vec<usize>) {
    take_in_order(lists, |this, taken| {
        let Some(fresh) = spare_list() else {
            return;
        };
        // SAFETY: one of our lists, closed and submitted: nothing records
        // into it until the title resets it.
        let list = unsafe { &mut *this.cast_mut().cast::<List>() };
        let Some(host) = list.host.replace(fresh) else {
            return;
        };
        taking(list, list.earlier.first().map_or(&host, |part| &part.host));
        let earlier = std::mem::take(&mut list.earlier);
        let uploads = std::mem::take(&mut *list.uploads.lock().unwrap_or_else(|e| e.into_inner()));
        let spare = spare_state();
        let state = std::mem::replace(&mut *list.state.lock().unwrap_or_else(|e| e.into_inner()), spare);
        taken.extend(earlier.into_iter().map(|part| Detached {
            host: part.host,
            _uploads: Vec::new(),
            _state: None,
        }));
        taken.push(Detached {
            host,
            _uploads: uploads,
            _state: Some(state),
        });
    })
}

/// What `take` adds for each of `lists`, and the order it runs in: `take`
/// is asked once per list, however often the list is named, and adds the
/// list's parts one after another; each naming runs all of them. Null lists
/// are left out, and one `take` added nothing for is asked again where it is
/// named again.
fn take_in_order<T>(lists: &[This], mut take: impl FnMut(This, &mut Vec<T>)) -> (Vec<T>, Vec<usize>) {
    let mut taken: Vec<T> = Vec::with_capacity(lists.len());
    let mut order = Vec::with_capacity(lists.len());
    // The lists taken: where in `taken` their parts begin, and how many.
    let mut seen: Vec<(This, usize, usize)> = Vec::with_capacity(lists.len());
    for &this in lists {
        if this.is_null() {
            continue;
        }
        if let Some(&(_, start, len)) = seen.iter().find(|(t, ..)| *t == this) {
            order.extend(start..start + len);
            continue;
        }
        let start = taken.len();
        take(this, &mut taken);
        let len = taken.len() - start;
        if len > 0 {
            order.extend(start..start + len);
            seen.push((this, start, len));
        }
    }
    (taken, order)
}

#[cfg(test)]
mod take_in_order_tests {
    use super::{This, take_in_order};

    /// A title list's address (never read).
    fn list(n: usize) -> This {
        (n * 0x1000) as This
    }

    /// The parts of list `n` as `n * 10 + part`, `parts[n]` of them.
    fn run(named: &[usize], parts: &[usize]) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
        let lists: Vec<This> = named.iter().map(|&n| list(n)).collect();
        let mut asked = Vec::new();
        let (taken, order) = take_in_order(&lists, |this, taken: &mut Vec<usize>| {
            let n = this as usize / 0x1000;
            asked.push(n);
            taken.extend((0..parts[n]).map(|part| n * 10 + part));
        });
        (taken, order, asked)
    }

    #[test]
    fn a_list_named_twice_is_taken_once_and_runs_twice() {
        let (taken, order, asked) = run(&[1, 2, 1], &[0, 1, 1]);
        assert_eq!(asked, [1, 2]);
        assert_eq!(taken, [10, 20]);
        assert_eq!(order, [0, 1, 0]);
    }

    #[test]
    fn a_cut_list_named_twice_runs_all_its_parts_in_order_each_time() {
        // List 2 is three parts, between and behind lists of one and two.
        let (taken, order, asked) = run(&[1, 2, 3, 2, 3], &[0, 1, 3, 2]);
        assert_eq!(asked, [1, 2, 3]);
        assert_eq!(taken, [10, 20, 21, 22, 30, 31]);
        assert_eq!(order, [0, 1, 2, 3, 4, 5, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn null_lists_are_left_out() {
        let (taken, order, asked) = run(&[0, 2, 0, 1], &[9, 1, 1]);
        assert_eq!(asked, [2, 1], "a null list is never asked for");
        assert_eq!(taken, [20, 10]);
        assert_eq!(order, [0, 1]);
        assert_eq!(run(&[0, 0], &[9]), (vec![], vec![], vec![]));
        assert_eq!(run(&[], &[]), (vec![], vec![], vec![]));
    }

    #[test]
    fn a_list_with_no_spare_for_it_is_left_out_and_asked_again() {
        // No spare host list at the first ask of list 1; there is one later.
        let mut spares = [false, true, true].into_iter();
        let (taken, order) = take_in_order(&[list(1), list(2), list(1), list(1)], |this, taken: &mut Vec<usize>| {
            if spares.next().expect("asked once more than there are lists to take") {
                taken.push(this as usize / 0x1000);
            }
        });
        assert_eq!(taken, [2, 1]);
        assert_eq!(order, [0, 1, 1]);
    }
}
