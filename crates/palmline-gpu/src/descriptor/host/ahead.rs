//! The slot-upkeep worker's makings of host slots (`crate::descriptor`
//! `upkeep`, [`By::Ahead`]): a slot of a streamed texture made ahead of the
//! submission's drain, and a freed slot made null before it goes back to the
//! title's pool. Each is judged under the slot's making stripe, the slot is
//! reserved ([`AheadSlot`]), and its host descriptor is written with neither
//! the stripe nor `SHADER_HEAPS` held; the stripe is taken again only to
//! publish what was made.

use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;

use crate::descriptor::{VIEW_TAG, View, view_at};

use super::{By, HostHeap};
#[cfg(feature = "diagnostics")]
use super::REMADE_AWAY;
use super::null_views::{NULL_KIND_DEFAULT_SRV, NULL_KIND_OTHER, null_for, null_kind_for, null_view};
use super::texture_views::make_event_texture;

/// Single-slot reservation used by the slot-upkeep worker (`By::Ahead` and
/// `clear_returning_ahead`) so its host D3D12 descriptor writes run with
/// neither `SHADER_HEAPS` nor the slot's `made_locks` stripe held.
///
/// Only a caller targeting the exact reserved `index` waits for it (after
/// dropping its stripe mutex); every other slot on the same stripe proceeds
/// without blocking.
///
/// Lock order: `made_locks[stripe]` -> `AheadSlot::state` (leaf mutex, never
/// blocks in `try_reserve` or `Drop`). `wait_not` / `wait_idle` are called only
/// after `made_locks[stripe]` has been dropped.
pub(super) struct AheadSlot {
    /// Reserved slot index, or `u32::MAX` when idle.
    /// Release on reserve/clear pairs with Acquire in `is_reserved`.
    slot: std::sync::atomic::AtomicU32,
    state: Mutex<u32>,
    done: std::sync::Condvar,
    #[cfg(test)]
    pub(super) waiters: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(super) hook: Mutex<Option<Arc<dyn Fn(u32) + Send + Sync>>>,
}

pub(super) struct AheadGuard<'a> {
    ahead: &'a AheadSlot,
    index: u32,
}

/// Owned reservation guard pinning `Arc<HostHeap>` across off-lock Phase 2/3
/// worker execution after `SHADER_HEAPS` has been dropped.
struct ArcAheadGuard {
    host: Arc<HostHeap>,
    index: u32,
}

pub(in crate::descriptor) enum WaitAhead {
    Slot(u32),
    Idle,
}

pub(in crate::descriptor) struct AheadMake {
    guard: ArcAheadGuard,
    handle: u64,
    prev_made: u64,
    key: u64,
    view: View,
    making: Option<crate::texevents::Making>,
    hosted: Arc<crate::texevents::Hosted>,
    texture: ID3D12Resource,
    words: [u32; 10],
}

#[allow(clippy::large_enum_variant)] // one a call, on the stack, never kept
pub(in crate::descriptor) enum BeginAhead {
    Skip,
    Wait(Arc<HostHeap>, WaitAhead),
    Ready(AheadMake),
}

pub(in crate::descriptor) struct AheadClear {
    guard: ArcAheadGuard,
    handle: u64,
    prev_made: u64,
}

#[allow(clippy::large_enum_variant)] // one a call, on the stack, never kept
pub(in crate::descriptor) enum BeginReturning {
    Done,
    Wait(Arc<HostHeap>, WaitAhead),
    Clear(AheadClear),
    MakeAhead(AheadMake),
}

impl AheadSlot {
    pub(super) fn new() -> Self {
        Self {
            slot: std::sync::atomic::AtomicU32::new(u32::MAX),
            state: Mutex::new(u32::MAX),
            done: std::sync::Condvar::new(),
            #[cfg(test)]
            waiters: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            hook: Mutex::new(None),
        }
    }

    /// Whether `index` is reserved. `u32::MAX`, the idle value, never is.
    #[inline]
    pub(super) fn is_reserved(&self, index: u32) -> bool {
        // Acquire: pairs with Release in `try_reserve_raw` and `release`.
        index != u32::MAX && self.slot.load(std::sync::atomic::Ordering::Acquire) == index
    }

    /// Reserves `index` if nothing is reserved. `u32::MAX`, the idle value,
    /// cannot be reserved.
    pub(super) fn try_reserve_raw(&self, index: u32) -> bool {
        if index == u32::MAX {
            return false;
        }
        let mut cur = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if *cur != u32::MAX {
            return false;
        }
        *cur = index;
        // Release: pairs with Acquire in `is_reserved`.
        self.slot.store(index, std::sync::atomic::Ordering::Release);
        true
    }

    pub(super) fn try_reserve(&self, index: u32) -> Option<AheadGuard<'_>> {
        // Lazily: a guard made and dropped on a failed reservation would
        // release the owner's.
        self.try_reserve_raw(index).then(|| AheadGuard { ahead: self, index })
    }

    fn release(&self, index: u32) {
        let mut cur = self.state.lock().unwrap_or_else(|e| e.into_inner());
        debug_assert_eq!(*cur, index);
        *cur = u32::MAX;
        // Release: pairs with Acquire in `is_reserved`.
        self.slot.store(u32::MAX, std::sync::atomic::Ordering::Release);
        drop(cur);
        self.done.notify_all();
    }

    /// Waits until `index` is not reserved. `u32::MAX`, the idle value,
    /// never is, so it does not wait.
    pub(super) fn wait_not(&self, index: u32) {
        if index == u32::MAX {
            return;
        }
        let mut cur = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while *cur == index {
            #[cfg(test)]
            self.waiters.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            cur = self.done.wait(cur).unwrap_or_else(|e| e.into_inner());
            #[cfg(test)]
            self.waiters.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        }
    }

    pub(super) fn wait_idle(&self) {
        let mut cur = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while *cur != u32::MAX {
            cur = self.done.wait(cur).unwrap_or_else(|e| e.into_inner());
        }
    }

    #[cfg(test)]
    fn fire_hook(&self, index: u32) {
        let hook = self.hook.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(hook) = hook {
            hook(index);
        }
    }
}

impl Drop for AheadGuard<'_> {
    fn drop(&mut self) {
        self.ahead.release(self.index);
    }
}

impl Drop for ArcAheadGuard {
    fn drop(&mut self) {
        self.host.ahead_slot.release(self.index);
    }
}

impl AheadMake {
    /// Runs Phase 2 (off-lock D3D12 `GetDesc` + `CreateShaderResourceView` /
    /// `null_for`) and Phase 3 (brief stripe publish) without touching the
    /// source descriptor memory or holding `SHADER_HEAPS`.
    pub(in crate::descriptor) fn finish(self) -> Option<View> {
        let host = Arc::clone(&self.guard.host);
        let index = self.guard.index;
        let view = host.finish_make_ahead(
            index,
            self.handle,
            self.prev_made,
            self.key,
            self.view,
            self.making,
            self.hosted,
            self.texture,
            self.words,
        );
        drop(self.guard);
        view
    }
}

impl AheadClear {
    /// Runs Phase 2 (off-lock D3D12 `null_view` / `null_sampler`) and Phase 3
    /// (brief stripe publish) without touching the source descriptor memory or
    /// holding `SHADER_HEAPS`.
    pub(in crate::descriptor) fn finish(self) {
        let host = Arc::clone(&self.guard.host);
        let index = self.guard.index;
        host.finish_clear_returning_ahead(index, self.handle, self.prev_made);
        drop(self.guard);
    }
}


impl HostHeap {
    pub(in crate::descriptor) fn wait_ahead(&self, wait: WaitAhead) {
        match wait {
            WaitAhead::Slot(index) => self.ahead_slot.wait_not(index),
            WaitAhead::Idle => self.ahead_slot.wait_idle(),
        }
    }

    /// Phase 1 of `By::Ahead` for the slot-upkeep worker: called while
    /// `SHADER_HEAPS` (read) pins the source descriptor memory. Acquires the
    /// slot's stripe, reads the record, reserves [`AheadSlot`], judges under
    /// `texevents::hold`, and releases the stripe before returning so the
    /// caller can drop `SHADER_HEAPS` prior to Phase 2 D3D12 work (or any wait).
    pub(in crate::descriptor) fn begin_make_ahead(self: &Arc<Self>, index: u32, handle: u64) -> BeginAhead {
        if self.sampler || index >= self.count {
            return BeginAhead::Skip;
        }
        let installed = self.made_locks[self.stripes.at(index)]
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.ahead_slot.is_reserved(index) {
            drop(installed);
            return BeginAhead::Wait(Arc::clone(self), WaitAhead::Slot(index));
        }
        let prev_made = self.made[index as usize].load(std::sync::atomic::Ordering::Relaxed);
        let [tag, i, generation] = crate::descriptor::read_record::<3>(handle);
        let key = u64::from(generation) << 32 | u64::from(i);
        let Some(view) = (tag == VIEW_TAG).then(|| view_at(i, generation)).flatten() else {
            return BeginAhead::Skip;
        };
        if prev_made == key || self.buffer_slot_held(index) || !crate::texevents::takes(&view) {
            return BeginAhead::Skip;
        }
        if !self.ahead_slot.try_reserve_raw(index) {
            drop(installed);
            return BeginAhead::Wait(Arc::clone(self), WaitAhead::Idle);
        }
        let guard = ArcAheadGuard { host: Arc::clone(self), index };
        let (making, found) = match crate::texevents::hold(handle, key, &view, By::Ahead) {
            crate::texevents::Hold::Leave | crate::texevents::Hold::Keep => return BeginAhead::Skip,
            crate::texevents::Hold::Make(m, found) => (m, found),
        };
        let Ok((hosted, words)) = found.take() else {
            crate::texevents::unshown(handle);
            return BeginAhead::Skip;
        };
        // `ready_ahead` already verified `hosted.made().is_some()`, so no
        // resource creation runs here.
        let Some(texture) = hosted.made().cloned() else {
            crate::texevents::unshown(handle);
            return BeginAhead::Skip;
        };
        // Before the descriptor is written with the stripe let go, as a
        // making on the stripe has it (`HostHeap::make_from`).
        self.marks_before_texture(index, &view);
        drop(installed);
        BeginAhead::Ready(AheadMake {
            guard,
            handle,
            prev_made,
            key,
            view,
            making,
            hosted,
            texture,
            words,
        })
    }

    /// Off-lock `By::Ahead` path for direct `HostHeap` callers (e.g. tests whose
    /// source memory is pinned by the caller): shares Phase 2/3 with
    /// [`HostHeap::begin_make_ahead`].
    pub(super) fn make_ahead(&self, index: u32, handle: u64) -> Option<View> {
        if self.sampler || index >= self.count {
            return None;
        }
        let (prev_made, key, view, making, hosted, texture, words, guard) = loop {
            let installed = self.lock_stripe(index);
            let prev_made = self.made[index as usize].load(std::sync::atomic::Ordering::Relaxed);
            let [tag, i, generation] = crate::descriptor::read_record::<3>(handle);
            let key = u64::from(generation) << 32 | u64::from(i);
            let view = (tag == VIEW_TAG).then(|| view_at(i, generation)).flatten()?;
            if prev_made == key || self.buffer_slot_held(index) || !crate::texevents::takes(&view) {
                return None;
            }
            let Some(guard) = self.ahead_slot.try_reserve(index) else {
                drop(installed);
                self.ahead_slot.wait_idle();
                continue;
            };
            let (making, found) = match crate::texevents::hold(handle, key, &view, By::Ahead) {
                crate::texevents::Hold::Leave | crate::texevents::Hold::Keep => return None,
                crate::texevents::Hold::Make(m, found) => (m, found),
            };
            let Ok((hosted, words)) = found.take() else {
                crate::texevents::unshown(handle);
                return None;
            };
            // `ready_ahead` already verified `hosted.made().is_some()`, so no
            // resource creation runs here.
            let Some(texture) = hosted.made().cloned() else {
                crate::texevents::unshown(handle);
                return None;
            };
            // Before the descriptor is written with the stripe let go, as a
            // making on the stripe has it (`HostHeap::make_from`).
            self.marks_before_texture(index, &view);
            drop(installed);
            break (prev_made, key, view, making, hosted, texture, words, guard);
        };

        let result = self.finish_make_ahead(index, handle, prev_made, key, view, making, hosted, texture, words);
        drop(guard);
        result
    }

    /// What a slot that is to show the texture view `view` stops being
    /// before its descriptor is written: a buffer slot of the table of
    /// strides (a stride over a texture's descriptor has it read as a buffer,
    /// which faults on some cards), and a structure the heap's programs trace.
    /// Under the slot's making stripe.
    fn marks_before_texture(&self, index: u32, view: &View) {
        if self.note_buffer_slot(index, Some(view)) == 0 {
            self.write_stride(index, 0);
        }
        if crate::descriptor::structure_address(view).is_none() {
            self.unmark_structure(index);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_make_ahead(
        &self,
        index: u32,
        handle: u64,
        prev_made: u64,
        key: u64,
        view: View,
        making: Option<crate::texevents::Making>,
        hosted: Arc<crate::texevents::Hosted>,
        texture: ID3D12Resource,
        words: [u32; 10],
    ) -> Option<View> {
        // No `SHADER_HEAPS` or `made_locks` lock is held across the D3D12 calls,
        // and `handle` is never dereferenced past Phase 1.
        #[cfg(test)]
        self.ahead_slot.fire_hook(index);
        #[cfg(feature = "diagnostics")]
        {
            use crate::nullviews as n;
            n::clear();
            n::path(n::PATH_WRITTEN);
        }
        let kept = make_event_texture(self.cpu(index), &hosted, &texture, &words, true);
        let wanted_null = null_kind_for(&view);
        let skip_keep_none = kept.is_none()
            && crate::perf_flags::opt_view_mirror()
            && prev_made == 0
            && wanted_null != NULL_KIND_OTHER
            && self.null_kind[index as usize].load(std::sync::atomic::Ordering::Relaxed) == wanted_null;
        if kept.is_none() && !skip_keep_none {
            null_for(&view, self.cpu(index));
        }

        // Re-acquire only the stripe briefly to publish; `AheadSlot` still
        // excludes any concurrent operation on `index`.
        {
            let mut installed = self.made_locks[self.stripes.at(index)]
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            debug_assert_eq!(self.made[index as usize].load(std::sync::atomic::Ordering::Relaxed), prev_made);
            match (&kept, making) {
                (None, _) => {
                    self.made[index as usize].store(0, std::sync::atomic::Ordering::Relaxed);
                    if !skip_keep_none {
                        self.null_kind[index as usize].store(wanted_null, std::sync::atomic::Ordering::Relaxed);
                    }
                    crate::texevents::unshown(handle);
                }
                (Some(_), Some(m)) => {
                    self.made[index as usize].store(key, std::sync::atomic::Ordering::Relaxed);
                    self.null_kind[index as usize].store(NULL_KIND_OTHER, std::sync::atomic::Ordering::Relaxed);
                    crate::texevents::slot_made(m);
                }
                (Some(_), None) => {
                    self.made[index as usize].store(key, std::sync::atomic::Ordering::Relaxed);
                    self.null_kind[index as usize].store(NULL_KIND_OTHER, std::sync::atomic::Ordering::Relaxed);
                }
            }
            // An event texture's view has no raw view shift (as made on the
            // stripe).
            self.set_shift(index, 0);
            #[cfg(feature = "diagnostics")]
            self.set_null_why(index, Some(crate::nullviews::last()).filter(|&w| w != crate::nullviews::NOT_FILLED).unwrap_or(0));
            if !skip_keep_none {
                self.keep(index, kept.flatten());
            }
            self.buffer_users.publish(&mut installed, index, None, None, None);
        }
        Some(view)
    }

    /// Phase 1 of the off-lock worker path for a freed slot about to return to
    /// the title's pool (`crate::slotfree::send_landed`): called while
    /// `SHADER_HEAPS` (read) pins the source descriptor memory.
    pub(in crate::descriptor) fn begin_clear_returning_ahead(self: &Arc<Self>, index: u32, handle: u64) -> BeginReturning {
        if index >= self.count {
            return BeginReturning::Done;
        }
        let installed = self.made_locks[self.stripes.at(index)]
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.ahead_slot.is_reserved(index) {
            drop(installed);
            return BeginReturning::Wait(Arc::clone(self), WaitAhead::Slot(index));
        }
        let prev_made = self.made[index as usize].load(std::sync::atomic::Ordering::Relaxed);
        let [tag, i, generation] = crate::descriptor::read_record::<3>(handle);
        let view = (tag == VIEW_TAG).then(|| view_at(i, generation)).flatten();
        if view.is_some() {
            drop(installed);
            return match self.begin_make_ahead(index, handle) {
                BeginAhead::Skip => BeginReturning::Done,
                BeginAhead::Wait(host, wait) => BeginReturning::Wait(host, wait),
                BeginAhead::Ready(work) => BeginReturning::MakeAhead(work),
            };
        }
        if self.buffer_slot_held(index) {
            return BeginReturning::Done;
        }
        if prev_made == 0 {
            crate::texevents::not_held(handle);
            return BeginReturning::Done;
        }
        if !self.ahead_slot.try_reserve_raw(index) {
            drop(installed);
            return BeginReturning::Wait(Arc::clone(self), WaitAhead::Idle);
        }
        let guard = ArcAheadGuard { host: Arc::clone(self), index };
        #[cfg(feature = "diagnostics")]
        {
            let buffer = self.buffers.lock().unwrap_or_else(|e| e.into_inner()).contains(&index);
            let was = prev_made;
            let what = || match view_at(was as u32, (was >> 32) as u32) {
                _ if was == REMADE_AWAY => "a record that named another texture since".to_string(),
                Some(View::Shader(0, _)) | Some(View::Unordered(0, _, _)) => {
                    "a view of no resource (a null view of the title's)".to_string()
                }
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
                    "by Ahead (returning), made from {from}; a host resource kept {kept}; its null reason before {}",
                    self.null_why(index)
                )
            });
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
        // Out of the table of strides, and no structure mark, before the null
        // is written with the stripe let go (`HostHeap::make_null`).
        self.note_buffer(index, None);
        if !self.sampler {
            self.unmark_structure(index);
        }
        drop(installed);
        BeginReturning::Clear(AheadClear { guard, handle, prev_made })
    }

    fn finish_clear_returning_ahead(&self, index: u32, handle: u64, prev_made: u64) {
        // No `SHADER_HEAPS` or `made_locks` lock is held across the D3D12 null
        // write, and `handle` is never dereferenced past Phase 1.
        #[cfg(test)]
        self.ahead_slot.fire_hook(index);
        if self.sampler {
            self.null_sampler(index);
        } else {
            null_view(self.cpu(index));
        }

        {
            let mut installed = self.made_locks[self.stripes.at(index)]
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            debug_assert_eq!(self.made[index as usize].load(std::sync::atomic::Ordering::Relaxed), prev_made);
            self.made[index as usize].store(0, std::sync::atomic::Ordering::Relaxed);
            self.null_kind[index as usize].store(
                if self.sampler { NULL_KIND_OTHER } else { NULL_KIND_DEFAULT_SRV },
                std::sync::atomic::Ordering::Relaxed,
            );
            self.set_shift(index, 0);
            self.set_stride(index, 0);
            #[cfg(feature = "diagnostics")]
            self.set_null_why(index, 0);
            if !self.held_by_lists(index) {
                self.keep(index, None);
            }
            self.buffer_users.publish(&mut installed, index, None, None, None);
            crate::texevents::not_shown(handle);
        }
    }
}
