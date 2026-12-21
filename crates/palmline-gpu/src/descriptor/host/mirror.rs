//! A host slot made from the record the title has at its handle, made
//! again, or made null; and the lock every making holds over its read.

use std::sync::Arc;

use windows::Win32::Graphics::Direct3D12::*;

use crate::descriptor::{VIEW_TAG, View, view_at};
use crate::host::host;
use crate::shadow::{BufferFailure, Shadow};

use super::{By, HostHeap, REMADE_AWAY, buffer_range};
use super::buffer_make::find_buffer;
use super::buffer_views::{BufferWatch, buffer_watch};
use super::rebind::{BufferPass, BufferPick, HAS_PENDING_REBINDS, Installed, Pending, Refreshes, Selection};
#[cfg(feature = "diagnostics")]
use super::drawstat;
use super::make::{make_with, sampler_in_views};
use super::null_views::{NULL_KIND_DEFAULT_SRV, NULL_KIND_OTHER, neutral_for, null_kind_for, null_view};
use super::texture_views::make_event_found;

/// Whether a making of a title slot takes the slot's record for changed
/// ([`HostHeap::make_from`]).
pub(crate) enum Again<'a, T = Shadow> {
    /// Only if the record is not the one the slot was last made from.
    No,
    /// Whether it is or not ([`HostHeap::remake`]).
    Yes,
    /// Mirror and check the backing even when the record did not change.
    Pick(&'a mut BufferPick),
    /// An unchanged record whose previous backing was in flight.
    Rebind(Pending, &'a mut Refreshes<T>),
    /// As `Yes`, for a slot that has to let go of a resource placed in one
    /// of these heaps of replaced layouts of the alias pool
    /// ([`HostHeap::lets_go`]); nothing is made of any other.
    Placed(&'a [usize], &'a mut Refreshes<T>),
}

impl<'a, T> Again<'a, T> {
    /// The reads a submission's drain refreshes, for a making by it.
    pub(super) fn batch(self, by: By) -> Option<&'a mut Refreshes<T>> {
        match (by, self) {
            (By::Drain, Self::Placed(_, batch) | Self::Rebind(_, batch)) => Some(batch),
            _ => None,
        }
    }
}

/// Whether `view` is of a texture the title may fill itself: a texture it
/// placed in memory, or a texture object.
pub(crate) fn is_texture_view(view: &View) -> bool {
    match view {
        View::Placed(false, resource, _) => resource[0] != 1,
        View::Shader(r, _) => crate::resource::buffer_bytes(*r as crate::object::This).is_none(),
        _ => false,
    }
}

/// Whether a slot made from a record that names `view`, and has not changed
/// since, shows what `view` names now. A view of an object does until the
/// title releases the object, which ends the view. One of an address never
/// ends, whatever comes to lie there: `copied` and `written` tell whether the
/// resource the slot shows is still the host copy of a title buffer at an
/// address, and of the texture the host writes there.
pub(crate) fn still_shows(view: &View, copied: impl FnOnce(u64) -> bool, written: impl FnOnce(u64) -> bool) -> bool {
    const BUFFER: u32 = 1;
    match view {
        View::Shader(..) | View::Unordered(..) => true,
        &View::Constant(address, _) => copied(address),
        View::Placed(_, resource, _) if resource[0] == BUFFER => {
            buffer_range(view).is_some_and(|(address, _)| copied(address))
        }
        View::Placed(_, _, desc) => written(u64::from(desc[10]) | u64::from(desc[11]) << 32),
        View::Sampler(_) | View::ConsoleSampler(_) => false,
    }
}

/// Whether the making of a slot from `view` looks at an object of the
/// title's: a view of an object, or of a texture placed in memory, which is
/// made as a view of the title texture that lies there (`placed_texture`).
/// Such a making is safe only where the title cannot release the object
/// meanwhile (its own write of the record, a draw that reads the slot).
pub(crate) fn names_title_texture(view: &View) -> bool {
    const BUFFER: u32 = 1;
    match view {
        View::Shader(..) | View::Unordered(..) => true,
        View::Placed(_, resource, _) => resource[0] != BUFFER,
        View::Constant(..) | View::Sampler(_) | View::ConsoleSampler(_) => false,
    }
}

/// Buffer views left null because the host would refuse them
/// ([`buffer_view_ok`]), since the start.
pub(crate) static REFUSED_VIEWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether the host device is gone, and why (the first time it is asked
/// after that): for passes that make many views, to name the one that did
/// it.
pub(crate) fn device_removed() -> Option<String> {
    let host = host()?;
    // SAFETY: a plain query.
    let reason = unsafe { host.device.GetDeviceRemovedReason() };
    reason.err().map(|e| e.to_string())
}

/// Writes of title view-heap slots with a placed texture view and with a
/// view of a texture object, since the start (diagnostic counts).
pub(crate) static PLACED_TEXTURE_SLOTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) static OBJECT_TEXTURE_SLOTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Diagnostics: the highest title slot a device call wrote (plus one; 0:
/// none), and the writes at or past the host's title slots.
#[cfg(feature = "diagnostics")]
pub(crate) static DEVICE_WRITES: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

impl HostHeap {
    /// Acquires `index`'s making stripe, yielding the stripe mutex if the
    /// slot-upkeep worker currently has `index` reserved for an off-lock D3D12
    /// descriptor write (`AheadSlot`). Other slots sharing the same stripe
    /// never wait.
    pub(super) fn lock_stripe(&self, index: u32) -> std::sync::MutexGuard<'_, Installed<Shadow>> {
        self.lock_stripe_for(index, false)
    }

    /// [`HostHeap::lock_stripe`]; for a draw (`for_draw`) its wait is timed
    /// in the diagnostics.
    fn lock_stripe_for(&self, index: u32, for_draw: bool) -> std::sync::MutexGuard<'_, Installed<Shadow>> {
        let stripe = &self.made_locks[self.stripes.at(index)].0;
        loop {
            #[cfg(not(feature = "diagnostics"))]
            let guard = {
                let _ = for_draw;
                stripe.lock().unwrap_or_else(|e| e.into_inner())
            };
            // For a draw, the wait is timed only when another thread holds
            // the lock.
            #[cfg(feature = "diagnostics")]
            let guard = {
                let free = if for_draw {
                    drawstat::add(drawstat::LOOKED, 1);
                    stripe.try_lock().ok()
                } else {
                    None
                };
                free.unwrap_or_else(|| {
                    let _blocked = for_draw.then(|| drawstat::span(drawstat::LOCK_WAITS, drawstat::LOCK_T));
                    stripe.lock().unwrap_or_else(|e| e.into_inner())
                })
            };
            if self.ahead_slot.is_reserved(index) {
                drop(guard);
                #[cfg(feature = "diagnostics")]
                let _blocked = for_draw.then(|| drawstat::span(drawstat::LOCK_WAITS, drawstat::LOCK_T));
                self.ahead_slot.wait_not(index);
                continue;
            }
            return guard;
        }
    }

    /// Makes host slot `index` (title slot `handle`) null again if it shows
    /// `texture` (a texture of `crate::texevents` whose memory the title
    /// released), at the end of its linger. True if it did.
    ///
    /// The linger's end is decided without this lock
    /// (`crate::texevents::lingered`), and a making on a recording thread
    /// may come between that and this: one that begins a hold of the slot
    /// on the released texture it shows, or makes the slot again of that
    /// texture. Made null after it, the slot would read null to every bind
    /// until the hold ends. Every making holds this lock from its read of
    /// the record to the end of its judgement, so the registry is asked
    /// again under it whether the linger is still over
    /// (`crate::texevents::linger_over`), and the slot is made null only
    /// then: the decision and the null are one step to every making.
    pub(crate) fn unmake_shown(&self, index: u32, handle: u64, texture: &ID3D12Resource) -> bool {
        use windows::core::Interface;
        if index >= self.count {
            return false;
        }
        let _stripe = self.lock_stripe(index);
        let shows = self.kept.get(index as usize).is_some_and(|k| {
            k.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|kept| kept.as_raw() == texture.as_raw())
        });
        if !shows {
            return false;
        }
        if !crate::texevents::linger_over(handle) {
            #[cfg(feature = "diagnostics")]
            crate::descriptor::RECORDS[crate::descriptor::LINGER_REFUSED].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return false;
        }
        #[cfg(feature = "diagnostics")]
        {
            let [tag, i, generation] = crate::descriptor::read_record::<3>(handle);
            crate::texevents::nulled_naming((tag == VIEW_TAG).then(|| view_at(i, generation)).flatten().as_ref());
        }
        self.unmake(index);
        true
    }

    /// Whether title slot `index` holds a host resource for what it shows.
    pub(crate) fn keeps(&self, index: u32) -> bool {
        self.kept.get(index as usize).is_some_and(|k| k.lock().unwrap_or_else(|e| e.into_inner()).is_some())
    }

    /// What title slot `index` keeps alive.
    #[cfg(test)]
    pub(crate) fn kept_by(&self, index: u32) -> Option<ID3D12Resource> {
        self.kept[index as usize].lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The title slots that have to let go of a resource placed in one of
    /// `heaps` ([`HostHeap::lets_go`]). Reads every slot: for a pass made
    /// after the title replaced its alias pool (`crate::poolheap`).
    pub(crate) fn slots_placed_in(&self, heaps: &[usize], handle: impl Fn(u32) -> u64) -> Vec<u32> {
        if self.sampler {
            return Vec::new();
        }
        // Many slots show the same few resources: each is asked about once.
        // (An address another resource has by the time it is met again gives
        // a wrong answer, which the next look, or the making, sets right.)
        let mut asked: std::collections::HashMap<usize, bool> = Default::default();
        let mut slots = Vec::new();
        for index in 0..self.count {
            let placed = self.kept[index as usize].lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|kept| {
                *asked
                    .entry(windows::core::Interface::as_raw(kept) as usize)
                    .or_insert_with(|| crate::poolheap::heap_of(kept).is_some_and(|heap| heaps.contains(&heap)))
            });
            if !placed {
                continue;
            }
            let _stripe = self.lock_stripe(index);
            let made = self.made[index as usize].load(std::sync::atomic::Ordering::Relaxed);
            let [tag, i, generation] = crate::descriptor::read_record::<3>(handle(index));
            let view = (tag == VIEW_TAG).then(|| view_at(i, generation)).flatten();
            if self.lets_go(index, made == u64::from(generation) << 32 | u64::from(i), view.as_ref(), heaps).is_some() {
                slots.push(index);
            }
        }
        slots
    }

    /// Whether a title slot holds a resource placed in one of `heaps`,
    /// whatever its record names now: the slot shows it, and a shader may
    /// pick the slot by an index it computes. Reads every slot, asking each
    /// resource once (`crate::poolheap`, before it gives up the residency
    /// of a replaced layout's heaps).
    pub(crate) fn keeps_placed_in(&self, heaps: &[usize]) -> bool {
        if self.sampler || heaps.is_empty() {
            return false;
        }
        let mut asked: std::collections::HashMap<usize, bool> = Default::default();
        self.kept.iter().take(self.count as usize).any(|slot| {
            slot.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|kept| {
                *asked
                    .entry(windows::core::Interface::as_raw(kept) as usize)
                    .or_insert_with(|| crate::poolheap::heap_of(kept).is_some_and(|heap| heaps.contains(&heap)))
            })
        })
    }

    /// Makes title slot `index` again from its record at `handle`, if it
    /// still has to let go of a resource placed in one of `heaps`
    /// ([`HostHeap::lets_go`]): which heap's it let go of. No submission in
    /// flight may read the slot.
    pub(crate) fn remake_placed_in(&self, index: u32, handle: u64, heaps: &[usize], fresh: &mut Refreshes) -> Option<usize> {
        let shown = || self.kept[index as usize].lock().unwrap_or_else(|e| e.into_inner()).clone();
        let before = shown()?;
        let heap = crate::poolheap::heap_of(&before)?;
        let which = heaps.iter().position(|&h| h == heap)?;
        let _ = self.make_from(index, handle, By::Drain, Again::Placed(heaps, fresh));
        (shown().as_ref() != Some(&before)).then_some(which)
    }

    /// Whether title slot `index`, whose record names `view` (none: no view,
    /// or one that has ended), has to let go of the resource it shows: one
    /// placed in one of `heaps`, those of replaced layouts of the alias pool
    /// (`crate::poolheap`), that the record no longer names. Which heap it
    /// is. `unchanged`: the slot was made from this very record. Called under
    /// the slot's stripe; of the title's objects only those are looked at
    /// that cannot end meanwhile, for the title may release one on any thread.
    fn lets_go(&self, index: u32, unchanged: bool, view: Option<&View>, heaps: &[usize]) -> Option<usize> {
        let kept = self.kept.get(index as usize)?.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
        let heap = crate::poolheap::heap_of(&kept)?;
        let which = heaps.iter().position(|&h| h == heap)?;
        let stays = unchanged
            && view.is_some_and(|view| {
                still_shows(
                    view,
                    |address| crate::shadow::copies(address, &kept),
                    |address| crate::resource::written_is(address, &kept),
                )
            });
        (!stays).then_some(which)
    }

    /// Runs `f`, a write of a slot's record, under the lock every making
    /// holds over its read of the record and its judgement
    /// (`crate::descriptor::event_record`).
    pub(crate) fn apart<R>(&self, index: u32, f: impl FnOnce() -> R) -> R {
        if index >= self.count {
            // No host slot is made there, but the title's write still runs.
            return f();
        }
        let lock = &self.made_locks[self.stripes.at(index)].0;
        let _made = loop {
            let guard = match lock.try_lock() {
                Ok(made) => made,
                Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    #[cfg(feature = "diagnostics")]
                    crate::descriptor::RECORDS[crate::descriptor::EVENT_WRITES_WAITED].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    lock.lock().unwrap_or_else(|e| e.into_inner())
                }
            };
            // The slot-upkeep worker makes this very slot with the stripe let
            // go: the write waits for that making, with the stripe free for
            // the stripe's other slots.
            if self.ahead_slot.is_reserved(index) {
                drop(guard);
                #[cfg(feature = "diagnostics")]
                crate::descriptor::RECORDS[crate::descriptor::EVENT_WRITES_WAITED].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.ahead_slot.wait_not(index);
                continue;
            }
            break guard;
        };
        f()
    }

    /// [`crate::descriptor::reclaim_pool_views`] for this heap: the slots
    /// made null.
    pub(crate) fn reclaim_pool_views(&self, before: u64, ended: Option<&[u32]>) -> usize {
        use std::sync::atomic::Ordering::Relaxed;
        // A view of a table entry (no kind bits) the title may have ended.
        let candidate = |key: u64| {
            key != 0
                && key != REMADE_AWAY
                && (key >> 32) as u32 >> crate::descriptor::KIND_SHIFT == 0
                && ended.is_none_or(|entries| entries.binary_search(&(key as u32)).is_ok())
        };
        let mut reclaimed = 0;
        for (index, made) in self.made.iter().enumerate() {
            if !candidate(made.load(Relaxed)) {
                continue;
            }
            self.apart(index as u32, || {
                let key = made.load(Relaxed);
                if candidate(key)
                    && self.kept[index]
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                        .and_then(crate::poolheap::placement_of)
                        .is_some_and(|placement| placement < before)
                    && view_at(key as u32, (key >> 32) as u32).is_none()
                {
                    self.unmake(index as u32);
                    reclaimed += 1;
                }
            });
        }
        reclaimed
    }

    /// Makes host slot `index` null again, as it is before its view is
    /// made: a null view of the kind it held.
    fn unmake(&self, index: u32) {
        let Some(slot) = self.made.get(index as usize) else {
            return;
        };
        let key = slot.swap(0, std::sync::atomic::Ordering::Relaxed);
        if key == 0 {
            return;
        }
        // A plain 2D texture's slot samples grey, not zeros: zeros read through the
        // title's YCoCg and two-channel normals are green, and a car painted
        // from them in that frame stays green (`crate::host::neutral`).
        let stand_in = match view_at(key as u32, (key >> 32) as u32) {
            Some(view) => {
                self.null_kind[index as usize]
                    .store(null_kind_for(&view), std::sync::atomic::Ordering::Relaxed);
                neutral_for(&view, self.cpu(index))
            }
            None => {
                null_view(self.cpu(index));
                self.null_kind[index as usize]
                    .store(NULL_KIND_DEFAULT_SRV, std::sync::atomic::Ordering::Relaxed);
                None
            }
        };
        match stand_in {
            Some(texture) => self.keep_shown(index, texture),
            None => self.keep(index, None),
        }
    }

    /// Why slot `index` reads nothing although made from a placed texture
    /// view or a buffer view, or that its buffer view is structured and
    /// read raw (`crate::nullviews`; 0: it does not, or holds no such view).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn null_why(&self, index: u32) -> u8 {
        self.null_why.get(index as usize).map_or(0, |w| w.load(std::sync::atomic::Ordering::Relaxed))
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn set_null_why(&self, index: u32, why: u8) {
        if let Some(w) = self.null_why.get(index as usize) {
            w.store(why, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Makes slot `index` read nothing: a null view, or a plain sampler.
    pub(crate) fn make_null(&self, index: u32) {
        if self.sampler {
            self.null_sampler(index);
        } else {
            // (No structure mark over the null: `HostHeap::unmark_structure`.)
            self.unmark_structure(index);
            null_view(self.cpu(index));
        }
        self.set_shift(index, 0);
        self.set_stride(index, 0);
        #[cfg(feature = "diagnostics")]
        self.set_null_why(index, 0);
        if !self.held_by_lists(index) {
            self.keep(index, None);
        }
    }

    /// Makes host slot `index` from the record the title has at `handle`
    /// again, changed or not (`crate::descriptor::remake`), as `by` makes it: as
    /// [`HostHeap::mirror_by`], with the record taken for changed
    /// ([`HostHeap::make_from`]'s `again`).
    pub(crate) fn remake(&self, index: u32, handle: u64, by: By) {
        #[cfg(feature = "diagnostics")]
        crate::descriptor::RECORDS[crate::descriptor::REMADE].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = self.make_from(index, handle, by, Again::Yes);
    }

    pub(crate) fn rebind_pending(&self, heap: &crate::descriptor::Heap, fresh: &mut Refreshes) {
        // Release pending_rebinds before acquiring any making stripe.
        for (index, pending) in self.buffer_users.pending() {
            if let Some(handle) = heap.handle(index) {
                self.make_from(index, handle, By::Drain, Again::Rebind(pending, fresh));
            }
        }
    }

    /// Keep the shared slots and their resources through this list's last
    /// execution, including lists that skip the once-per-frame pass.
    pub(crate) fn hold_buffers<'a>(&'a self, list: &'a crate::host::HostList) -> Option<BufferPass<'a>> {
        if !list.first(Arc::as_ptr(&self.buffer_users) as usize) {
            return None;
        }
        list.hold_buffers(self.buffer_users.read());
        list.hold(Box::new(self.kept.clone()));
        Some(BufferPass(self))
    }

    /// [`HostHeap::mirror_by`] for a draw (`for_draw`), else as at the
    /// title's write of the record.
    pub(crate) fn mirror(&self, index: u32, handle: u64, for_draw: bool) -> Option<View> {
        self.mirror_by(index, handle, if for_draw { By::Draw } else { By::Write })
    }

    /// Makes host slot `index` from the record the title has at `handle`
    /// if it changed since, and returns the view recorded there. Buffer
    /// views are made only for draws ([`By::Draw`]), which also copy their
    /// data: a host copy of a buffer is made on first use. `None` too for a
    /// slot [`By::Ahead`] leaves to the drain.
    pub(crate) fn mirror_by(&self, index: u32, handle: u64, by: By) -> Option<View> {
        self.make_from(index, handle, by, Again::No)
    }

    /// [`HostHeap::mirror_by`]; `again`: whether the record is taken for
    /// changed though it is not ([`Again`]).
    ///
    /// The record is read under the lock over `made` and judged under it
    /// to the end: a making that read it before the lock could make the
    /// slot from a record older than the one a making on another thread
    /// made it from meanwhile, and the layer's writes of a record the
    /// slot's own (`crate::descriptor::event_record`) are made under it.
    ///
    /// `made` keeps the key of the record each slot was last made from: 0
    /// for a slot null or left for later, [`REMADE_AWAY`] for one that
    /// shows a view made from its record although that record names
    /// another texture now (kept on it by a hold, `crate::texevents::hold`):
    /// any making of the record makes the slot, and a record of no view
    /// makes it null.
    pub(crate) fn make_from(&self, index: u32, handle: u64, by: By, again: Again) -> Option<View> {
        let _zone = palmline_tracy::zone_fine!("views: mirror a title slot");
        let for_draw = by == By::Draw;
        // Diagnostics: the title slots device calls write (they must lie
        // below the host's own regions).
        #[cfg(feature = "diagnostics")]
        if !for_draw {
            use std::sync::atomic::Ordering::Relaxed;
            DEVICE_WRITES[0].fetch_max(u64::from(index) + 1, Relaxed);
            if index >= self.count {
                DEVICE_WRITES[1].fetch_add(1, Relaxed);
            }
        }
        if index >= self.count {
            // Diagnostic (NVIDIA heap cap): the highest title slot past the
            // host heap seen so far.
            static HIGHEST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if HIGHEST.fetch_max(index, std::sync::atomic::Ordering::Relaxed) < index {
                tracing::warn!(
                    index,
                    count = self.count,
                    for_draw,
                    "host view heap: a title slot past its end, not made"
                );
            }
            return None;
        }
        if by == By::Ahead {
            return self.make_ahead(index, handle);
        }
        let mut installed = self.lock_stripe_for(index, for_draw);
        let prev_made = self.made[index as usize].load(std::sync::atomic::Ordering::Relaxed);
        let [tag, i, generation] = crate::descriptor::read_record::<3>(handle);
        // Generations start at 1, so a made slot's key is never 0.
        let key = u64::from(generation) << 32 | u64::from(i);
        let mut view = (tag == VIEW_TAG).then(|| view_at(i, generation)).flatten();
        let placed_pass = matches!(again, Again::Placed(..));
        if let Again::Placed(heaps, _) = again {
            // (Asked under the lock: the slot may have been made again, by
            // the title's write or a draw, since it was found.)
            self.lets_go(index, prev_made == key, view.as_ref(), heaps)?;
            // No slot is made here of a record that names a texture of the
            // title's ([`names_title_texture`]): the title may release it on
            // another thread meanwhile, which a draw that reads the slot
            // rules out and this pass does not. The slot is made null and
            // left, as one not made yet, for what reads it next.
            view = view.filter(|view| !names_title_texture(view));
        }
        // (The pass after a replaced pool: no draw or write of the title's
        // stands behind it, so what it says names no object of the title's.)
        #[cfg(feature = "diagnostics")]
        let pass = placed_pass;
        let force = matches!(again, Again::Yes | Again::Placed(..));
        let mut selected = None;
        // A submission holds no title object alive. Revalidate the key under
        // the stripe and use the captured address for object-backed views.
        // Placed views can have a different padded extent since recording.
        #[cfg(feature = "diagnostics")]
        let pending_rebind = matches!(again, Again::Rebind(..));
        if let Again::Rebind(pending, _) = again {
            if key != pending.key || prev_made != key || self.buffer_slot_held(index) {
                return None;
            }
            view = Some(pending.for_submit(view?)?);
        }
        let (mut pick, fresh) = match again {
            Again::Pick(out) => (Some(out), None),
            other => (None, other.batch(by)),
        };
        let drain_watch = if fresh.is_some() {
            view.as_ref().and_then(buffer_watch)
        } else {
            None
        };
        if let Some((base, width)) = drain_watch.and_then(|w| w.extent) {
            let wanted = crate::shadow::find(base, width);
            if !placed_pass && installed.current(index, key, wanted.as_ref()) {
                return view;
            }
            selected = Some(wanted);
        }
        let mut replacement = None;
        // A placed create forces a remake even for the same record. Its
        // normal write path would install a null until the next draw. Keep
        // the live slot instead and report the write to the next pass.
        // Lock order: making stripe, then admission or the changed set.
        if force && by == By::Write && prev_made == key && view.is_some() && self.is_buffer_bit(index) {
            replacement = self.buffer_users.try_replace(0);
            if (replacement.is_none() || installed.refused.contains_key(&index))
                && let Some(watch @ BufferWatch { extent: Some((base, width)), .. }) = view.as_ref().and_then(buffer_watch)
            {
                let wanted = crate::shadow::find(base, width);
                if installed.refused(index, key, wanted.as_ref().map(Arc::as_ptr)) {
                    return view;
                }
                if replacement.is_none() && installed.shown.get(&index).map(Arc::as_ptr) != wanted.as_ref().map(Arc::as_ptr) {
                    self.buffer_users.queue(index, Pending { key, watch }, &HAS_PENDING_REBINDS);
                }
            }
            if replacement.is_none() {
                self.changed.lock().unwrap_or_else(|e| e.into_inner()).insert(index);
                return view;
            }
        }
        if let Some(out) = pick.as_deref_mut() {
            if self.buffer_slot_held(index) {
                out.held = true;
                return None;
            }
            out.entry = crate::descriptor::entry_of([tag, i, generation]);
            out.watch = view.as_ref().and_then(buffer_watch);
            if prev_made == key && let Some(watch @ BufferWatch { extent: Some((base, width)), .. }) = out.watch {
                // A table bind may have made this slot before the very first
                // pass. Compare against what was installed, never a prior pass.
                let wanted = crate::shadow::find(base, width);
                // Lock order: making stripe, then the short admission lock.
                match self.buffer_users.pick(&mut installed, index, Pending { key, watch }, wanted, &HAS_PENDING_REBINDS) {
                    Selection::Keep { shadow, retry } => {
                        out.shadow = shadow;
                        out.retry = retry;
                        return view;
                    }
                    Selection::Replace(permit, wanted) => {
                        replacement = Some(permit);
                        selected = Some(wanted);
                    }
                }
            }
        }
        let backing = selected.is_some() && !placed_pass;
        let again = force || backing;
        // Keep admission closed through every return path, including nulls.
        let _replacement = replacement;
        // A buffer view slot the title freed keeps what it shows, and its
        // stride, until the title's pool has it back, for the lists that may
        // pick it by an index from before the free
        // ([`HostHeap::buffer_slot_freeing`]; made null after the hold ends).
        // The pass after a replaced alias pool still lets go of the pool's
        // memory. (A record that still names the view, read between the
        // hold and the clearing of its tag, is made as it is.)
        if view.is_none() && !placed_pass && self.buffer_slot_held(index) {
            return None;
        }
        // A slot the title freed while it showed a texture of
        // `crate::texevents`' registry keeps showing it until the title's
        // pool has it back, for the lists that may pick it by an index from
        // before the free (`crate::texevents::freed_held`; made null then
        // by `crate::slotfree`). Asked only of a making that would change
        // the slot.
        let current = if view.is_some() { key } else { 0 };
        if (again || prev_made != current)
            && crate::texevents::freed_held(handle, view.as_ref(), for_draw)
        {
            if let Some(out) = pick {
                out.held = true;
            }
            return view;
        }
        let Some(view) = view else {
            // Not a view of ours (never written, or of a resource the
            // title released): nothing to read.
            if prev_made != 0 {
                #[cfg(feature = "diagnostics")]
                {
                    let buffer = self.buffers.lock().unwrap_or_else(|e| e.into_inner()).contains(&index);
                    let was = prev_made;
                    let what = || match view_at(was as u32, (was >> 32) as u32) {
                        _ if was == REMADE_AWAY => "a record that named another texture since".to_string(),
                        // The title makes views of no resource (null views): nothing to describe.
                        Some(View::Shader(0, _)) | Some(View::Unordered(0, _, _)) => {
                            "a view of no resource (a null view of the title's)".to_string()
                        }
                        // (A view in the table is of a resource the title has not released;
                        // it may release it under the pass, which does not look at it.)
                        Some(View::Shader(..)) | Some(View::Unordered(..)) if pass => "a view of an object".to_string(),
                        Some(View::Shader(r, _)) | Some(View::Unordered(r, _, _)) => {
                            format!("a view of an object, {}", crate::resource::shape(r as crate::object::This))
                        }
                        Some(View::Placed(_, resource, _)) => format!(
                            "a placed view: resource dimension {} {}x{} format {}",
                            resource[0], resource[4], resource[6], resource[8]
                        ),
                        Some(_) => "a view of another kind".to_string(),
                        None => "a view that has ended".to_string(),
                    };
                    let showed = crate::slotfree::nulled(handle, buffer, what, || {
                        let kept =
                            self.kept.get(index as usize).is_some_and(|k| k.lock().unwrap_or_else(|e| e.into_inner()).is_some());
                        let from = match view_at(was as u32, (was >> 32) as u32) {
                            _ if was == REMADE_AWAY => "a record that named another texture since".to_string(),
                            Some(View::Placed(buffer, resource, desc)) => {
                                let at = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                                format!(
                                    "a placed view (buffer {buffer}, resource dimension {}, view dimension {}) at {at:#x}, \
                                     a mip handle {}",
                                    resource[0],
                                    desc[1],
                                    crate::mips::is_handle(at)
                                )
                            }
                            Some(View::Shader(_, desc)) => {
                                format!("a view of an object, view dimension {:?}", desc.map(|d| d[1]))
                            }
                            Some(_) => "a view of another kind".to_string(),
                            None => "a view that has ended".to_string(),
                        };
                        format!(
                            "by {by:?}{}, made from {from}; a host resource kept {kept}; its null reason before {}",
                            if again { " (made again)" } else { "" },
                            self.null_why(index)
                        )
                    });
                    // The texture the slot lets go of with this null
                    // (`crate::host::let_go_at_null`).
                    let kept = self
                        .kept
                        .get(index as usize)
                        .and_then(|k| k.lock().unwrap_or_else(|e| e.into_inner()).clone());
                    if let (Some(showed), Some(texture)) = (showed, kept) {
                        crate::host::let_go_at_null(&texture, index, handle, &showed, || {
                            use windows::core::Interface;
                            let mut first = Vec::new();
                            let mut n = 0;
                            for (i, k) in self.kept.iter().enumerate() {
                                if i != index as usize
                                    && k.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|k| k.as_raw() == texture.as_raw())
                                {
                                    n += 1;
                                    if first.len() < 8 {
                                        first.push(i as u32);
                                    }
                                }
                            }
                            (n, first)
                        });
                    }
                }
                self.made[index as usize].store(0, std::sync::atomic::Ordering::Relaxed);
                self.null_kind[index as usize].store(
                    if self.sampler { NULL_KIND_OTHER } else { NULL_KIND_DEFAULT_SRV },
                    std::sync::atomic::Ordering::Relaxed,
                );
                // Out of the table of strides before the null is written
                // (`HostHeap::stride_word`).
                self.note_buffer(index, None);
                self.make_null(index);
                self.buffer_users.publish(&mut installed, index, None, fresh, None);
                crate::texevents::not_shown(handle);
            } else if for_draw {
                // Left for later and stale since: out of the sets and the stride table.
                self.note_buffer(index, None);
            } else {
                // (A slot made null meanwhile whose record names no view now:
                // a hold of it is over; the title's write ends it, not a bind.)
                crate::texevents::not_held(handle);
            }
            return None;
        };
        if !again && prev_made == key {
            // The title wrote back the view the slot shows: a hold of the
            // slot for another record is over.
            if !for_draw {
                crate::texevents::record_as_made(handle);
            }
        } else {
            // A record of `crate::texevents` whose texture's copy may not
            // have run before a list that reads this slot: the slot keeps
            // showing the same texture at its old levels until it has
            // (`crate::texevents::hold`; made then by the drain).
            let event = crate::texevents::takes(&view);
            let mut making = None;
            // (What the registry had for the record when that was decided:
            // the slot is made of it.)
            let mut judged = None;
            if event {
                match crate::texevents::hold(handle, key, &view, by) {
                    crate::texevents::Hold::Leave => return None,
                    crate::texevents::Hold::Keep => {
                        // Made again and kept: the slot shows what it was
                        // made of from this record, which names another
                        // texture now; the making that ends the hold makes
                        // it ([`REMADE_AWAY`]).
                        if again && prev_made == key {
                            self.made[index as usize].store(REMADE_AWAY, std::sync::atomic::Ordering::Relaxed);
                            #[cfg(feature = "diagnostics")]
                            crate::descriptor::RECORDS[crate::descriptor::REMADE_KEPT].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        return Some(view);
                    }
                    crate::texevents::Hold::Make(m, found) => (making, judged) = (m, Some(found)),
                }
            } else {
                // A record that is not the registry's (a buffer view, a
                // structure view, another texture's): the slot shows no
                // texture of the registry from here on, and a hold of it
                // is over. (A buffer view in a slot made from nothing, as
                // buffer views written are, showed no texture: the registry
                // is not asked.)
                if view.is_buffer() && prev_made == 0 {
                    crate::texevents::not_held(handle);
                } else {
                    crate::texevents::not_shown(handle);
                }
            }
            // The table of strides says "no buffer" before a descriptor that
            // is none is written, and "buffer" only after a buffer view's
            // descriptor (or its null) is (`HostHeap::stride_word`).
            // A rebind changes neither membership nor stride. Reporting it
            // as a title write would bypass stale-slot deferral next pass.
            let stride_word = if backing {
                self.stride_word(Some(&view))
            } else {
                self.note_buffer_slot(index, Some(&view))
            };
            if stride_word == 0 {
                self.write_stride(index, 0);
            }
            // Likewise the structure mark that programs picking a structure
            // from the heap trace a slot by: gone before a descriptor that
            // is no structure view is written, set only after a structure
            // view's (`HostHeap::unmark_structure`). A structure view made
            // again keeps it throughout.
            if crate::descriptor::structure_address(&view).is_none() {
                self.unmark_structure(index);
            }
            // A view of a texture object that has no host copy yet waits
            // for it, as buffer views wait for a draw: the slot is made
            // when the texture gets its copy (`crate::descriptor::make_waiting`), or
            // here when a draw reads the slot through a table. One the
            // title fills and has stated written does not wait: the copy
            // is made here, and its making queues its fill from the
            // statement ahead of the next submission's lists
            // (`crate::texevents` `object_made`); until then the copy holds
            // the zeros a null slot reads. Not inside a submission's drain,
            // whose lists that fill would be sent behind: there the slot
            // waits and the next submission makes copy and slot
            // (`crate::descriptor::stated_late`).
            let waiting = if for_draw { None } else { view.waiting_texture() };
            let waiting = waiting.filter(|&texture| {
                let object = texture as crate::object::This;
                if !crate::resource::title_fills(object) || !crate::texevents::object_told(object) {
                    return true;
                }
                if by == By::Drain {
                    crate::descriptor::stated_late(texture);
                }
                #[cfg(feature = "diagnostics")]
                crate::descriptor::MAKINGS[if by == By::Drain { crate::descriptor::COPY_LEFT_BY_DRAIN } else { crate::descriptor::COPY_AT_WRITE }]
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                by == By::Drain
            });
            if let Some(texture) = waiting {
                crate::descriptor::wait_for(texture, handle);
                // A statement recorded between the question above and the
                // slot's waiting found no slot to make the copy for
                // (`crate::texevents` `feed`): asked again now that the
                // slot waits, and the next submission makes the copy.
                let object = texture as crate::object::This;
                if by != By::Drain && crate::resource::title_fills(object) && crate::texevents::object_told(object) {
                    crate::descriptor::stated_late(texture);
                }
            }
            let later = !for_draw && drain_watch.is_none() && (view.is_buffer() || waiting.is_some());
            self.made[index as usize].store(if later { 0 } else { key }, std::sync::atomic::Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            let _making = for_draw.then(|| {
                drawstat::add(drawstat::MADE_BUFFERS, u64::from(view.is_buffer()));
                drawstat::span(drawstat::MADE, drawstat::MADE_T)
            });
            #[cfg(feature = "diagnostics")]
            {
                use crate::nullviews as n;
                n::clear();
                n::path(if for_draw { n::PATH_DRAW } else { n::PATH_WRITTEN });
            }
            // With the bytes a raw buffer view begins early by.
            let mut shown = None;
            let mut failure = None;
            let kept = if later {
                None
            } else if let Some(title) = crate::descriptor::structure_address(&view) {
                // A structure view: the host top level at its address
                // (`crate::rt`, programs that pick it from the heap), its
                // shift the mark those programs trace only a slot with.
                crate::rt::show(handle, title, self.cpu(index))
                    .map(|k| (Some(k), palmline_shader::emit::SHIFT_STRUCTURE))
            } else if let Some(found) = judged {
                // A placed texture of the registry (every such record was
                // judged above): the texture `crate::texevents::hold` found
                // for it, under which it noted the slot in the same step,
                // so a mip handle's exchange or a release after the
                // judgement finds the slot and acts on it once this making
                // lets the lock go.
                let event = make_event_found(self.cpu(index), found.take(), true);
                match (&event, making) {
                    // No entry for it yet: the slot reads null and is not
                    // counted made, so the record's event, which writes
                    // the same words, makes it. (Or the texture could not
                    // be shown.) It shows nothing of the registry.
                    (None, _) => {
                        self.made[index as usize].store(0, std::sync::atomic::Ordering::Relaxed);
                        crate::texevents::unshown(handle);
                    }
                    (Some(_), Some(m)) => crate::texevents::slot_made(m),
                    (Some(_), None) => {}
                }
                event.map(|(kept, _)| (kept, 0))
            } else if !self.sampler && sampler_in_views(&view, "a title slot mirrored") {
                None
            } else {
                let extent = drain_watch.or_else(|| pick.as_ref()?.watch).and_then(|w| w.extent);
                make_with(&view, self.cpu(index), extent, &mut failure, |address, len| {
                    let shadow = match selected {
                        Some(wanted) => wanted.map(crate::shadow::Found::Shared),
                        None => find_buffer(address, len),
                    }?;
                    shown = Some(Arc::clone(&shadow));
                    Some(shadow)
                })
            };
            let mut skip_keep_none = false;
            let mut stand_in: Option<&'static ID3D12Resource> = None;
            if kept.is_none() && !self.sampler {
                let wanted = null_kind_for(&view);
                if crate::perf_flags::opt_view_mirror()
                    && prev_made == 0
                    && wanted != NULL_KIND_OTHER
                    && self.null_kind[index as usize].load(std::sync::atomic::Ordering::Relaxed) == wanted
                {
                    skip_keep_none = true;
                } else {
                    // A plain 2D texture waiting for its upload samples grey meanwhile,
                    // not zeros (see `unmake`).
                    stand_in = neutral_for(&view, self.cpu(index));
                    self.null_kind[index as usize].store(wanted, std::sync::atomic::Ordering::Relaxed);
                }
            } else if kept.is_some() {
                self.null_kind[index as usize].store(NULL_KIND_OTHER, std::sync::atomic::Ordering::Relaxed);
            }
            // A shader view the title placed at an object's memory, made
            // at its write.
            #[cfg(feature = "diagnostics")]
            if by == By::Write && !event && matches!(&view, View::Placed(false, resource, _) if resource[0] != 1) {
                use std::sync::atomic::Ordering::Relaxed;
                crate::descriptor::MAKINGS[crate::descriptor::PLACED_AT_WRITE].fetch_add(1, Relaxed);
                if kept.is_none() {
                    crate::descriptor::MAKINGS[crate::descriptor::PLACED_AT_WRITE_NULL].fetch_add(1, Relaxed);
                }
            }
            self.set_shift(index, kept.as_ref().map_or(0, |k| k.1));
            if stride_word != 0 {
                self.write_stride(index, stride_word);
            }
            let kept = kept.map(|k| k.0);
            // A title slot keeps why it reads nothing for the draws that
            // read it later; a texture not copied yet is copied by then.
            #[cfg(feature = "diagnostics")]
            self.set_null_why(index, Some(crate::nullviews::last()).filter(|&w| w != crate::nullviews::NOT_FILLED).unwrap_or(0));
            // A null slot shows no copy. Only a validation failure is stable
            // for this record and backing. Another slot may place the alias
            // before the next pass, without any change to the registry.
            let refused = match failure {
                Some(BufferFailure::Refused) => shown.take(),
                Some(BufferFailure::Retry) => {
                    shown = None;
                    if let Some(out) = pick.as_deref_mut() {
                        out.retry = true;
                    } else if let Some(watch) = drain_watch {
                        // A repeated submission need not record another draw.
                        // Retry under the next drain, without reporting a title write.
                        self.buffer_users.queue(index, Pending { key, watch }, &HAS_PENDING_REBINDS);
                    }
                    None
                }
                None => None,
            };
            if !skip_keep_none {
                match (kept.flatten(), stand_in) {
                    (Some(resource), _) => self.keep(index, Some(resource)),
                    (None, Some(texture)) => self.keep_shown(index, texture),
                    (None, None) => self.keep(index, None),
                }
            }
            // Publish only after the actual make (including null/refusal).
            // A change during the make is in the next pass's event interval.
            if let Some(out) = pick {
                out.shadow = shown.clone();
            }
            let read = drain_watch.and_then(|watch| {
                let shadow = shown.as_ref()?;
                watch.checked_read(|address| shadow.offset_in(address))
            });
            self.buffer_users.publish(&mut installed, index, shown, fresh, read);
            if let Some(copy) = refused {
                installed.refused.insert(index, (key, Arc::downgrade(&copy)));
                #[cfg(feature = "diagnostics")]
                if pending_rebind {
                    drawstat::add(drawstat::REBIND_REFUSED, 1);
                }
            }
        }
        Some(view)
    }
}
