//! Submitting the title's lists: ordering them on the queues, the signals between them,
//! and running the layer's own work beside them.

use crate::host::breadcrumb_progress;
use crate::host::copies::COPY_BEHIND_TILES;
use crate::host::copies::COPY_PENDING;
use crate::host::deferred::SentObjects;
use crate::host::landing::{WHY_POOL, WHY_REBIND};
use crate::host::mapped::wait_card;
use crate::host::moments::COARSE_MS;
use crate::host::present::{TEARING, present_flags};
use crate::host::release_early;
use crate::host::retiring::sweep_due;
use windows::Win32::Graphics::Dxgi::IDXGISwapChain3;
use windows::Win32::System::Threading::CreateEventW;
use std::sync::atomic::Ordering;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::Interface;

use super::{FINISHED, Host, dred_any, dred_hw, dred_on, fault_in, in_flight};
use super::{enter_submit_guard, sign_extended_fault};
use super::scopes;
use super::copies::{PRE_SENDS, PreSend, groups_from, joins_lists};
use super::landing::in_flight_changed;
use super::landing::Closed;
#[cfg(feature = "diagnostics")]
use super::timing_on;
use super::card_clock::{COPY_BACK, SUBMISSION_US, stood, working};
use super::card_order::{
    CARD_ORDER, PLANNED, Planned, blocked_by, flying, join_copy_ranges, join_ranges, late_blocked,
    plan_card_order, recheck_plan, stale_under_flights, touches,
};
use super::deferred::Step;
use super::failure::{fail, fail_after};
use super::flights::{Flight, FlightTouch, PreludeNotes, Sent, TexUse, Touch, across};
use super::host_list::HostList;
use super::send::sweep_settle;
#[cfg(feature = "diagnostics")]
use super::host_list::STAMPS;
use super::landing::{
    FILL_LATE, LATE_MOST, LATE_STATS, LINE_MOVED, Late, Line, QUEUE_ORDER, RELAY_FETCH, RELAY_MOVED,
    WHY_MOST, WHY_READ, WHY_STALE, WHY_SYNC, closed_in_line,
    declared_writes, hand_back, in_air_changed, late, late_threads, line, read_backs,
};
#[cfg(feature = "diagnostics")]
use super::landing::ReadSettle;
use super::mapped::Batch;
#[cfg(not(feature = "diagnostics"))]
use super::mapped::{WaitSlice, card_wait_check};
#[cfg(feature = "diagnostics")]
use super::mapped::wait_long;
use super::mapped::{finish_submission_wait, wait_failed};
use super::moments::{now_ms, tick};
use super::notes::submitting;
use super::relay::relay_wait;
use super::retiring::{bury, should_sweep_before_submit, sweep};
use super::reuse::{FastMap, Reuse};

impl Host {
    /// Runs closed lists and waits for them, and with [`late`] for
    /// everything sent to the card before them, which is settled first.
    pub(crate) fn execute(&self, runs: &[&HostList]) {
        let _ = self.submit(runs, false, false, crate::queues::GRAPHICS, [0; 2]);
    }

    /// Host queue `queue` runs nothing sent to it from here on before the
    /// other queue has run what is committed on its fence up to `value` (a
    /// value whose signal is already on the queue, or committed under
    /// `submitted` by an in-progress [`Host::send_frame`] that takes no lock
    /// to complete): a wait on the queue, unless it was told to wait for that
    /// much before. Counted for `why` (a `WHY_` place of `crate::queues`) if a
    /// wait was put on the queue. Taken under the lock of [`Host::waited`], so
    /// that whatever any thread sends to the queue after it returns is behind
    /// the wait.
    pub(super) fn order(&self, queue: usize, value: u64, why: usize) -> bool {
        let mut waited = self.waited.lock().unwrap_or_else(|e| e.into_inner());
        // (A removed device's fence is not reached: the wait goes on the queue.)
        if value <= waited[queue] || crate::completion::fence_reached(&self.fences[crate::queues::other(queue)], value) {
            return false;
        }
        // SAFETY: our queue and the other queue's fence, at a committed value
        // already signalled on that queue or guaranteed to be signalled (else
        // fail-closed) without reacquiring `submitted` or `waited`.
        if let Err(e) = self.with_queue(queue, |q| unsafe { q.Wait(&self.fences[crate::queues::other(queue)], value) }) {
            fail(format_args!("a host queue could not be told to wait for the other ({e})"));
        }
        waited[queue] = value;
        crate::queues::waited(queue, why);
        crate::cardzones::behind(queue, crate::cardzones::WAIT_OTHER);
        // For the card's clock: the queue stands at this wait once what
        // was sent to it so far has run, until the other reaches `value`.
        let clock = self.card_clock();
        {
            let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
            let before = state.sent[queue];
            state.waits[queue].push_back((before, value));
        }
        clock.waits[queue].notify_one();
        true
    }

    /// What host queue `queue`'s clock reads now, the clock its lists'
    /// timestamps are taken from, and its ticks a second.
    pub(crate) fn queue_clock(&self, queue: usize) -> Option<(u64, u64)> {
        let (mut card, mut ours) = (0, 0);
        // SAFETY: plain queries of our queue.
        unsafe {
            self.queues[queue].GetClockCalibration(&mut card, &mut ours).ok()?;
            Some((card, self.queues[queue].GetTimestampFrequency().ok()?))
        }
    }

    /// Records a PIX `SetMarker` onto the host command queue for `kind`.
    pub(crate) fn queue_pix_set_marker(&self, kind: u32, name: &str) {
        let queue = crate::queues::for_kind(kind);
        let _guard = self.pix_queue_events[queue]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::pix::with_utf16_nul(name, |wide| {
            // SAFETY: valid host queue; the runtime copies the UTF-16LE buffer on record.
            unsafe {
                self.queues[queue].SetMarker(
                    crate::pix::METADATA_UNICODE,
                    Some(wide.as_ptr().cast()),
                    (wide.len() * 2) as u32,
                );
            }
        });
    }

    fn queue_begin_event_raw(host_queue: &ID3D12CommandQueue, name: &str) {
        crate::pix::with_utf16_nul(name, |wide| {
            // SAFETY: valid host queue; the runtime copies the UTF-16LE buffer on record.
            unsafe {
                host_queue.BeginEvent(
                    crate::pix::METADATA_UNICODE,
                    Some(wide.as_ptr().cast()),
                    (wide.len() * 2) as u32,
                );
            }
        });
    }

    fn queue_end_event_raw(host_queue: &ID3D12CommandQueue) {
        // SAFETY: valid host queue with a matching open BeginEvent on this host queue.
        unsafe { host_queue.EndEvent() };
    }

    /// Records a PIX `BeginEvent` onto the host command queue for `kind`,
    /// tracking the scope (or rejected overflow depth) under `owner` in
    /// [`crate::pix::QueueEventStack`].
    pub(crate) fn queue_pix_begin_event(
        &self,
        kind: u32,
        owner: u64,
        name: &str,
    ) -> crate::pix::BeginOutcome {
        let queue = crate::queues::for_kind(kind);
        let host_queue = &self.queues[queue];
        let mut stack = self.pix_queue_events[queue]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        stack.begin(owner, name, |n| Self::queue_begin_event_raw(host_queue, n))
    }

    /// Closes the newest open PIX `BeginEvent` owned by `owner` on the host
    /// command queue for `kind`, consuming any rejected overflow depth before
    /// unwinding tracked host scopes.
    pub(crate) fn queue_pix_end_event(&self, kind: u32, owner: u64) {
        let queue = crate::queues::for_kind(kind);
        let host_queue = &self.queues[queue];
        let mut stack = self.pix_queue_events[queue]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        stack.end(
            owner,
            |n| Self::queue_begin_event_raw(host_queue, n),
            || Self::queue_end_event_raw(host_queue),
        );
    }

    /// Clears overflow state and closes every open PIX `BeginEvent` owned by a
    /// dropped title queue `owner` on the host command queue for `kind`,
    /// keeping other queues' scopes intact.
    pub(crate) fn queue_pix_drop_owner(&self, kind: u32, owner: u64) {
        let queue = crate::queues::for_kind(kind);
        let host_queue = &self.queues[queue];
        let mut stack = self.pix_queue_events[queue]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        stack.drop_owner(
            owner,
            |n| Self::queue_begin_event_raw(host_queue, n),
            || Self::queue_end_event_raw(host_queue),
        );
    }

    /// Signals host queue `queue`'s fence behind what was sent to it: the
    /// value (`submitted` is the submission lock's). The card's clock takes
    /// the time of the sends from it ([`Host::card_sent_at`]).
    pub(super) fn signal(&self, submitted: &mut [u64; 2], queue: usize) -> windows::core::Result<u64> {
        submitted[queue] += 1;
        let value = submitted[queue];
        // SAFETY: our queue and its fence.
        self.with_queue(queue, |q| unsafe { q.Signal(&self.fences[queue], value) })?;
        self.signalled[queue].store(value, Ordering::Release);
        self.card_sent_at(queue, value);
        Ok(value)
    }

    /// Sends closed lists in execution scopes, without a signal between cuts.
    fn execute_scoped(&self, queue: usize, lists: &[Option<ID3D12CommandList>], scopes: &scopes::Scopes, base: usize) {
        // The frame's first work: its submission starts here, behind the
        // waits for flights ahead of it (`crate::reflex`).
        crate::reflex::work_sent();
        scopes.execute(lists, base, |call| {
            // SAFETY: closed lists and our queue.
            self.with_queue(queue, |q| unsafe { q.ExecuteCommandLists(call) });
        });
    }

    /// Sends a submission's `lists` to host queue `queue` and signals its
    /// fence behind them: the value. Counted as sent beside the other
    /// queue's work where that queue has work the card may still run that
    /// this one was not told to wait for (diagnostics).
    fn send_lists(
        &self,
        submitted: &mut [u64; 2],
        queue: usize,
        lists: &[Option<ID3D12CommandList>],
        scopes: &scopes::Scopes,
        base: usize,
    ) -> windows::core::Result<u64> {
        // (None where every list of the submission was left out: then only
        // the signal is sent.)
        if !lists.is_empty() {
            crate::cardzones::sending(self, queue);
            self.execute_scoped(queue, lists, scopes, base);
        }
        #[cfg(feature = "diagnostics")]
        {
            let other = crate::queues::other(queue);
            let waited = self.waited.lock().unwrap_or_else(|e| e.into_inner())[queue];
            let done = crate::completion::fence_progress(&self.fences[other]);
            crate::queues::sent(queue, self.signalled[other].load(Ordering::Acquire) > waited.max(done));
        }
        #[cfg(not(feature = "diagnostics"))]
        crate::queues::sent(queue, false);
        self.signal(submitted, queue)
    }

    /// [`Host::send_lists`] in groups: `lists`, from place `first` on, up to
    /// each of `ends` (places in `lists`, rising, none below `first` and each
    /// below its length) go to the queue with the
    /// fence signalled behind them, then the rest as `send_lists` sends
    /// them. The fence values behind the groups that `ends` closes, in
    /// order, and the value behind the last. A group's signal is reached
    /// once the card has run everything sent to the queue up to it: the
    /// mark from which a bottom-of-pipe write at the end of its last list
    /// counts ([`late_met`]).
    fn send_groups(
        &self,
        submitted: &mut [u64; 2],
        queue: usize,
        lists: &[Option<ID3D12CommandList>],
        first: usize,
        ends: &[usize],
        scopes: &scopes::Scopes,
    ) -> windows::core::Result<(Vec<u64>, u64)> {
        groups_from(lists, first, ends, |group, base, last| {
            if last {
                return self.send_lists(submitted, queue, group, scopes, base);
            }
            crate::cardzones::sending(self, queue);
            self.execute_scoped(queue, group, scopes, base);
            let mark = self.signal(submitted, queue)?;
            crate::queues::marked(queue);
            Ok(mark)
        })
    }

    /// Whether host queue `of` still has work signalled above `floor` that
    /// the card has not completed, checked without taking the `waited` or line locks.
    fn has_flights(&self, of: usize, floor: u64) -> bool {
        let latest = self.signalled[of].load(Ordering::Acquire);
        if latest <= floor {
            return false;
        }
        // (A removed device's fence counts as nothing run: the flights stay.)
        let done = crate::completion::fence_progress(&self.fences[of]);
        latest > floor.max(done)
    }

    /// The flights of host queue `of` the card may still be running whose
    /// fence value is above `floor`, oldest first, each with what it
    /// touches (`None`: not known), given to `f` under the line's lock,
    /// with the value of `of`'s fence the other queue was told to wait for
    /// so far ([`Host::order`]). `None` if there are none.
    pub(super) fn flights<R>(&self, of: usize, floor: u64, f: impl FnOnce(&[(u64, Option<&Touch>)], u64) -> R) -> Option<R> {
        let latest = self.signalled[of].load(Ordering::Acquire);
        let waited = self.waited.lock().unwrap_or_else(|e| e.into_inner())[crate::queues::other(of)];
        // (A removed device's fence counts as nothing run: every flight stays.)
        let done = crate::completion::fence_progress(&self.fences[of]);
        let floor = floor.max(done);
        if latest <= floor {
            return None;
        }
        let line = line();
        let flights: Vec<(u64, Option<&Touch>)> = line
            .line
            .iter()
            .filter_map(|item| match item {
                Late::Run(flight) if flight.queue == of && flight.fence > floor && flight.fence <= latest => Some((flight.fence, flight.touch_ref())),
                _ => None,
            })
            .collect();
        if flights.is_empty() {
            return None;
        }
        Some(f(&flights, waited))
    }

    /// Before a send of the layer's to the graphics queue (title bytes,
    /// textures, tile mappings, copies on the card): behind every compute
    /// flight in the air, as what the title's shaders read through views
    /// picked from a heap is not tracked. Counted as a send if `touches`
    /// says a flight names what it writes, else as could not tell, by the
    /// send's `kind` (a `SEND_` place of `crate::queues`). The send is
    /// marked for the compute queue's lists ([`Host::sends_signal`]).
    pub(super) fn graphics_send(&self, kind: usize, touches: impl Fn(&Touch) -> bool) {
        self.sends_made.store(true, Ordering::Relaxed);
        let decided = self.flights(crate::queues::COMPUTE, 0, |flights, waited| {
            let live: Vec<_> = flights.iter().filter(|f| f.0 > waited).collect();
            let latest = live.last()?.0;
            Some((latest, live.iter().any(|(_, t)| t.is_none_or(&touches))))
        });
        if let Some(Some((latest, named))) = decided {
            let why = if named { crate::queues::WHY_SEND } else { crate::queues::WHY_UNTOLD };
            if self.order(crate::queues::GRAPHICS, latest, why) && !named {
                crate::queues::untold_send(kind);
            }
        }
    }

    /// After a submission's sends to the graphics queue (if it made any):
    /// the graphics queue's fence is signalled behind them, and the value is
    /// what every compute queue submission from here on goes behind
    /// ([`Host::compute_lists`]), whatever ran on the graphics queue after
    /// it.
    fn sends_signal(&self, submitted: &mut [u64; 2], late: bool) {
        if !self.sends_made.swap(false, Ordering::Relaxed) || !late {
            return;
        }
        match self.signal(submitted, crate::queues::GRAPHICS) {
            Ok(value) => self.sends_at.store(value, Ordering::Release),
            Err(e) => fail(format_args!("the sends to the graphics queue could not be followed by a signal ({e})")),
        }
    }

    /// Tile mappings of reserved buffers (`crate::sparse`) go to the
    /// graphics queue ahead of the submission's lists: `send` puts them on
    /// the queue it is given. With `unmaps` (mappings taken out) the queue
    /// goes behind every copy-queue write sent so far and every compute
    /// flight ([`Host::behind_copies`], [`Host::graphics_send`]): a list
    /// that holds nothing of the tiles may still read or write them there.
    /// On NVIDIA new mappings need no wait: nothing sent before them reaches
    /// their tiles. Either way the send is marked, so that every compute submission
    /// from here on goes behind it ([`Host::sends_signal`]).
    ///
    /// Off NVIDIA new mappings go behind the copy queue's writes sent so far
    /// too: mapping a buffer another queue is still writing is a race (the
    /// D3D12 debug layer's message 1047), and an AMD card took a page fault a
    /// minute after the start in a ray tracing program reading such a buffer.
    pub(crate) fn tiles_send(&self, unmaps: bool, send: impl FnOnce(&ID3D12CommandQueue)) {
        Self::send_tile_mappings(
            unmaps,
            !self.nvidia_driver,
            || self.behind_copies(crate::queues::GRAPHICS),
            || self.graphics_send(crate::queues::SEND_TILES, |_| false),
            || self.sends_made.store(true, Ordering::Relaxed),
            || crate::submitzones::host(|| self.with_queue(crate::queues::GRAPHICS, send)),
        );
    }

    /// Sends tile mappings of the pieces' buffers on the copy queue
    /// (`PALMLINE_GEOMETRY_TILES_ON_COPY`, [`crate::sparse::geometry_on_copy`]):
    /// `UpdateTileMappings` and the copies into the pieces then run on one
    /// queue's timeline (no cross-queue race, debug layer message 1047). An
    /// unmapping first waits there for the graphics and compute work
    /// signalled so far; the host queues' next submissions go behind the
    /// copy queue ([`super::copies::COPIES_UNSIGNALLED`], as for copies).
    pub(crate) fn geometry_tiles_send(&self, unmaps: bool, send: impl FnOnce(&ID3D12CommandQueue)) {
        if unmaps {
            for q in [crate::queues::GRAPHICS, crate::queues::COMPUTE] {
                let target = self.signalled[q].load(Ordering::Acquire);
                // A removed device's fence reached nothing: the wait is
                // still asked for, and its failure ends the run.
                if target > 0 && !crate::completion::fence_reached(&self.fences[q], target) {
                    // SAFETY: our copy queue and a fence of ours, at a value
                    // already signalled on queue `q`.
                    if let Err(e) = unsafe { self.copy_queue.Wait(&self.fences[q], target) } {
                        crate::host::fail(format_args!("the copy queue could not wait before unmapping geometry ({e})"));
                    }
                }
            }
        }
        crate::submitzones::host(|| send(&self.copy_queue));
        super::copies::COPIES_UNSIGNALLED.store(true, Ordering::Relaxed);
    }

    pub(super) fn send_tile_mappings(
        unmaps: bool,
        maps_behind_copies: bool,
        wait_for_copies: impl FnOnce(),
        order_graphics_send: impl FnOnce(),
        mark_graphics_send: impl FnOnce(),
        send: impl FnOnce(),
    ) {
        if unmaps {
            wait_for_copies();
            order_graphics_send();
        } else {
            if maps_behind_copies {
                wait_for_copies();
            }
            mark_graphics_send();
        }
        send();
    }

    /// A send mapped chunks of the pieces' buffers on the graphics queue
    /// (`crate::sparse::send`, under the submission lock): a fence of
    /// their own is signalled behind them there, for the copy queue
    /// ([`Host::copies_behind_tiles`]). The queues' own fences are left to
    /// the submissions.
    pub(crate) fn geometry_tiles_sent(&self) {
        let value = self.tiles_sent.load(Ordering::Relaxed) + 1;
        // SAFETY: our queue and a fence of ours.
        if let Err(e) = self.with_queue(crate::queues::GRAPHICS, |q| unsafe { q.Signal(&self.tiles_fence, value) }) {
            fail(format_args!("the tile mappings' fence could not be signalled on the graphics queue ({e})"));
        }
        self.tiles_sent.store(value, Ordering::Relaxed);
    }

    /// The copy queue runs nothing sent to it from here on before the
    /// graphics queue has mapped every chunk of the pieces' buffers whose
    /// mapping was sent to it so far: a wait on the copy queue for the mappings' fence,
    /// unless it waits for that much already or the fence has reached it.
    /// Under the submission lock, as the sends are. No queue waits for
    /// what is sent after its own wait: the fence's signal is on the
    /// graphics queue before this wait is on the copy queue, and a host
    /// queue's wait for the copy queue ([`Host::behind_copies`]) is for a
    /// signal the copy queue got before or gets behind this.
    pub(super) fn copies_behind_tiles(&self) {
        let value = self.tiles_sent.load(Ordering::Relaxed);
        if value <= self.tiles_waited.load(Ordering::Relaxed) {
            return;
        }
        self.tiles_waited.store(value, Ordering::Relaxed);
        if crate::completion::fence_reached(&self.tiles_fence, value) {
            return;
        }
        // SAFETY: our queue and a fence of ours, at a value whose signal is
        // on the graphics queue.
        if let Err(e) = unsafe { self.copy_queue.Wait(&self.tiles_fence, value) } {
            fail(format_args!("the copy queue could not be told to wait for the tile mappings ({e})"));
        }
        crate::pieces::copies_waited();
        if crate::cardzones::times() {
            COPY_PENDING.fetch_or(COPY_BEHIND_TILES, Ordering::Relaxed);
        }
    }

    /// `PALMLINE_COPY_BEHIND_QUEUES=1` (off by default): the copy queue
    /// runs what is sent to it from here on behind everything sent to the
    /// host queues so far, signalled or not: a fence of its own per host
    /// queue (one for both could be reached early by the other queue),
    /// signalled now on it, and a wait on the copy queue for it. Without it
    /// the copy queue may write a buffer of the pieces while lists of a host
    /// queue that write it still run (D3D12 debug layer error 1047, seen on
    /// an RX 7900 XT), a suspect of card stops on RDNA 4 after a load. Costs
    /// overlap of uploads with the frame, hence off until measured. No
    /// cycle: a host queue waits only for copy signals sent before this
    /// ([`Host::behind_copies`]). Under the submission lock, as the sends are.
    pub(super) fn copies_behind_queues(&self) {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        static STATE: std::sync::Mutex<Option<([ID3D12Fence; 2], [u64; 2])>> = std::sync::Mutex::new(None);
        let on = *ON.get_or_init(|| {
            let on = palmline_core::switch::on("PALMLINE_COPY_BEHIND_QUEUES");
            if on {
                tracing::info!("PALMLINE_COPY_BEHIND_QUEUES: copy-queue uploads wait for the host queues' work sent before them");
            }
            on
        });
        if !on {
            return;
        }
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if state.is_none() {
            // SAFETY: our device.
            let make = || unsafe { self.device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) };
            match make().and_then(|a| make().map(|b| [a, b])) {
                Ok(fences) => *state = Some((fences, [0; 2])),
                Err(e) => {
                    tracing::warn!("PALMLINE_COPY_BEHIND_QUEUES: no fence to order the uploads behind the host queues ({e})");
                    return;
                }
            }
        }
        let Some((fences, values)) = state.as_mut() else { return };
        for queue in [crate::queues::GRAPHICS, crate::queues::COMPUTE] {
            values[queue] += 1;
            let (fence, value) = (&fences[queue], values[queue]);
            // SAFETY: our queues and a fence of ours; the copy queue waits
            // for a value signalled just before on the host queue.
            unsafe {
                if let Err(e) = self.queues[queue].Signal(fence, value) {
                    fail(format_args!("a host queue could not signal the uploads' fence ({e})"));
                }
                if let Err(e) = self.copy_queue.Wait(fence, value) {
                    fail(format_args!("the copy queue could not be told to wait for a host queue ({e})"));
                }
            }
        }
    }

    /// The title's waits put a submission to host queue `queue` behind the
    /// flights `after` names (per host queue, [`Host::execute_late`]): the
    /// other queue's fence value its work is behind by the title's waits,
    /// this one's or an earlier one's on the same queue. What is above it
    /// on the other queue the title left unordered against this submission.
    fn title_ordered(&self, queue: usize, after: [u64; 2]) -> u64 {
        let other = after[crate::queues::other(queue)];
        self.ordered[queue].fetch_max(other, Ordering::AcqRel).max(other)
    }

    /// Before a graphics queue submission's lists (what they touch `g`) go
    /// to the card: behind each compute flight in the air they share
    /// something with ([`meet`]), behind every compute flight if the
    /// layer takes a texture a flight may read through a view picked from
    /// a heap to a copy layout ([`untold`]), and behind a compute flight
    /// whose copy back takes a texture to a copy layout that the lists may
    /// reach so ([`bracketed`]). `floor` is the compute queue's fence value
    /// the title's waits put them behind ([`Host::title_ordered`]).
    fn graphics_lists(&self, g: &Touch, floor: u64) {
        use crate::queues::{COMPUTE, GRAPHICS};
        let Some((shared, untold)) =
            self.flights(COMPUTE, floor, |flights, waited| across(GRAPHICS, g, flights, waited, floor))
        else {
            return;
        };
        self.order(GRAPHICS, shared, crate::queues::WHY_SHARED);
        if let Some((latest, found)) = untold {
            let waited = self.order(GRAPHICS, latest, crate::queues::WHY_UNTOLD);
            crate::queues::untold_textures(GRAPHICS, found, waited);
        }
    }

    /// Before a compute queue submission's lists (what they touch `c`) go
    /// to the card: behind what they need of the graphics queue, and no
    /// more. One wait, for the furthest of
    /// - `title`, the graphics queue's fence value behind the list that
    ///   ends at the bottom-of-pipe write that met the title's value waits
    ///   before them (the flight's own if the write did not end its list);
    /// - with `setup` (a title list with a wait for earlier work), all sent
    ///   to the graphics queue so far;
    /// - the layer's last sends ([`Host::sends_signal`]): its own, or an
    ///   earlier submission's;
    /// - each graphics flight in the air they share something with
    ///   ([`meet`]), every one if the layer takes a texture a flight may
    ///   read through a view picked from a heap to a copy layout
    ///   ([`untold`]), and one whose copy back takes a texture to a copy
    ///   layout that the lists may reach so ([`bracketed`]);
    ///
    /// counted for the reason that asked the furthest (the title's first on
    /// a tie, then a setup list's, the sends', what both touch). `floor` is
    /// the graphics queue's fence value the title's waits put them behind
    /// ([`Host::title_ordered`]).
    fn compute_lists(&self, c: &Touch, title: u64, floor: u64, setup: bool) {
        use crate::queues::{COMPUTE, GRAPHICS};
        let mut need = (title, crate::queues::WHY_TITLE);
        let mut raise = |value: u64, why: usize| {
            if value > need.0 {
                need = (value, why);
            }
        };
        if setup {
            raise(self.signalled[GRAPHICS].load(Ordering::Acquire), crate::queues::WHY_SETUP);
        }
        raise(self.sends_at.load(Ordering::Acquire), crate::queues::WHY_SEND);
        let mut found = [0; 2];
        if let Some((shared, untold)) = self.flights(GRAPHICS, floor, |flights, waited| across(COMPUTE, c, flights, waited, floor)) {
            raise(shared, crate::queues::WHY_SHARED);
            if let Some((latest, textures)) = untold {
                raise(latest, crate::queues::WHY_UNTOLD);
                found = textures;
            }
        }
        let (value, why) = need;
        let waited = self.order(COMPUTE, value, why) && why == crate::queues::WHY_UNTOLD;
        if found != [0; 2] {
            crate::queues::untold_textures(COMPUTE, found, waited);
        }
    }

    /// Fast path for [`Host::compute_lists`] when [`Host::has_flights`] saw
    /// no graphics flights above `floor`, avoiding building a [`Touch`].
    fn compute_lists_no_flights(&self, title: u64, setup: bool) {
        use crate::queues::{COMPUTE, GRAPHICS};
        let mut need = (title, crate::queues::WHY_TITLE);
        let mut raise = |value: u64, why: usize| {
            if value > need.0 {
                need = (value, why);
            }
        };
        if setup {
            raise(self.signalled[GRAPHICS].load(Ordering::Acquire), crate::queues::WHY_SETUP);
        }
        raise(self.sends_at.load(Ordering::Acquire), crate::queues::WHY_SEND);
        self.order(COMPUTE, need.0, need.1);
    }

    /// A compute queue submission's lists go behind the relay's last fetch
    /// of card copies' pieces on the graphics queue ([`RELAY_FETCH`]), if
    /// the card has not run it: a wait on the relay's own fence. Called
    /// with [`QUEUE_ORDER`] held up to the lists' `ExecuteCommandLists`, so
    /// that a fetch is either behind them (it waits for every compute flight
    /// sent before it) or ahead of them. (Not in the card's clock's waits:
    /// the compute queue counts as running while it stands there.)
    fn behind_fetch(&self) {
        let mark = {
            let mut mark = RELAY_FETCH.lock().unwrap_or_else(|e| e.into_inner());
            match mark.as_mut() {
                Some(m) if m.told < m.value => {
                    m.told = m.value;
                    Some((m.fence.clone(), m.value))
                }
                _ => None,
            }
        };
        let Some((fence, value)) = mark else { return };
        if crate::completion::fence_reached(&fence, value) {
            return;
        }
        // SAFETY: our queue and the relay's fence, at a value whose signal
        // is on the graphics queue.
        if let Err(e) = unsafe { self.queues[crate::queues::COMPUTE].Wait(&fence, value) } {
            fail(format_args!("the compute queue could not be told to wait for the relay's fetch ({e})"));
        }
        crate::queues::waited(crate::queues::COMPUTE, crate::queues::WHY_FETCH);
        crate::cardzones::behind(crate::queues::COMPUTE, crate::cardzones::WAIT_FETCH);
    }

    /// A queue's submission with [`late`]: the host lists `lists`, taken
    /// from the title's, go to the card in `order` on host queue `queue`
    /// (`crate::queues`), behind the flights whose fence values `after`
    /// names per host queue (the title's value waits before them met by
    /// those flights' bottom-of-pipe writes), and are not waited for.
    /// They join the line of flights and are settled, with the others in
    /// the air, at the next point where what they do can be observed
    /// ([`late`] lists those points); their host lists are reset and kept
    /// for reuse then, as a queue does for the lists it ran.
    pub(crate) fn execute_late(&self, lists: Vec<crate::list::Detached>, order: Vec<usize>, queue: usize, after: [u64; 2]) {
        if order.is_empty() {
            crate::list::recycle(lists, &order);
            return;
        }
        self.send_late(queue, |submitted| self.execute_late_locked(submitted, lists, order, queue, after));
    }

    /// Keep a split submission atomic. Frame generation may submit again,
    /// so report the total only once the submission lock has been released.
    /// The wait for fewer lists in the air ([`WHY_MOST`]) a send asked for
    /// comes after the submission lock is let go ([`finish_late_send`]).
    pub(super) fn send_late(&self, queue: usize, send: impl FnOnce(&mut [u64; 2]) -> LateSend) {
        // Zones of their own, each ended before the next: the stages of the
        // submissions `send` makes are not inside them.
        {
            let _zone = crate::submitzones::enter(crate::submitzones::Place::Sweep);
            let _tracy = palmline_tracy::zone_fine!("send_late: sweep");
            self.sweep(true);
        }
        let mut submitted = {
            let _zone = crate::submitzones::enter(crate::submitzones::Place::Lock);
            let _tracy = palmline_tracy::zone_fine!("send_late: the submission lock");
            self.submitted.lock().unwrap_or_else(|e| e.into_inner())
        };
        let sent = send(&mut submitted);
        finish_late_send(
            submitted,
            sent,
            || {
                let _zone = crate::submitzones::enter(crate::submitzones::Place::Most);
                // Until there are fewer, not until there are none.
                relay_wait(WHY_MOST, |line| line.lists < LATE_MOST);
            },
            |n_lists| {
                if queue == crate::queues::GRAPHICS {
                    crate::dlssfg::graphics_submitted(self, n_lists);
                }
            },
        );
    }

    /// [`Host::execute_late`] with `self.submitted` already held by the caller
    /// (used by [`sendprep::execute`] so a split submission's groups are planned
    /// and sent atomically without interleaving from other submission paths).
    pub(super) fn execute_late_locked(
        &self,
        submitted: &mut [u64; 2],
        lists: Vec<crate::list::Detached>,
        order: Vec<usize>,
        queue: usize,
        after: [u64; 2],
    ) -> LateSend {
        if order.is_empty() {
            crate::list::recycle(lists, &order);
            return LateSend::default();
        }
        // The profiler's zones of what is done here around the submission.
        let _zones = crate::submitzones::enter(crate::submitzones::Place::Join);
        late_threads();
        let sent_lists = order.len();
        let sent = {
            let runs: Vec<&HostList> = order.iter().map(|&i| lists[i].host()).collect();
            self.submit_locked(submitted, &runs, true, false, queue, after)
        };
        let Some(sent) = sent else {
            // (Not reached: a submission sent ahead always comes back.)
            crate::list::recycle(lists, &order);
            return LateSend::default();
        };
        let most = {
            let mut line = line();
            let Line { line: items, written, by_copy, lists: flying, .. } = &mut *line;
            join_ranges(
                written,
                sent.back
                    .iter()
                    .flat_map(|(_, ranges)| ranges.iter().copied())
                    .chain(sent.backs.iter().copied())
                    .chain(closed_in_line(&sent.closed).map(|(_, a, b)| (a, b))),
            );
            join_copy_ranges(
                by_copy,
                sent.back
                    .iter()
                    .flat_map(|(shadow, ranges)| {
                        let owner = std::sync::Arc::as_ptr(shadow) as usize;
                        ranges.iter().map(move |&(a, b)| (owner, a, b))
                    })
                    .chain(sent.backs.iter().map(|&(a, b)| (0, a, b)))
                    .chain(closed_in_line(&sent.closed)),
            );
            in_air_changed(written, by_copy);
            *flying += order.len();
            in_flight_changed(*flying);
            items.push(Late::Run(Flight {
                number: sent.number,
                queue: sent.queue,
                fence: sent.fence,
                lists,
                order,
                card: sent.card,
                back: sent.back,
                closed: sent.closed,
                backs: sent.backs,
                touch: sent.touch,
                layers: sent.layers,
                sent_at: sent.sent_at,
            }));
            items.extend(sent.writes.into_iter().map(|(at, what, bytes, mark)| Late::Write(at, what, bytes, mark)));
            *flying >= LATE_MOST
        };
        LATE_STATS[0].fetch_add(1, Ordering::Relaxed);
        RELAY_MOVED.notify_one();
        // With as many lists in the air as may be, the caller waits for
        // fewer once it has let go of the submission lock ([`send_late`]):
        // other submissions, early heap feeds and presents go on meanwhile.
        if !most {
            LINE_MOVED.notify_one();
        }
        // (The lists of landed flights are reset by the lander, which each
        // landing wakes: not here, on the thread the frame waits for, nor
        // on the relay, whose landings every settle waits for.)
        LateSend { lists: sent_lists, wait_most: most }
    }

    /// Runs `f` with the graphics turn reserved
    /// when `queue == crate::queues::GRAPHICS` so concurrent frame-generation
    /// `Present` / `run_own` calls on the pacer thread cannot race against
    /// graphics queue submissions or signals inside the display driver.
    #[inline]
    pub(super) fn with_queue<R>(&self, queue: usize, f: impl FnOnce(&ID3D12CommandQueue) -> R) -> R {
        with_graphics_turn(&self.graphics_turn, queue, || f(&self.queues[queue]))
    }

    /// Presents `swap_chain` during a graphics turn so the
    /// frame-generation pacer thread cannot race `IDXGISwapChain::Present`
    /// against concurrent `ExecuteCommandLists`/`Signal` on `queues[GRAPHICS]`.
    pub(crate) fn present_swap_chain(&self, swap_chain: &IDXGISwapChain3) -> windows::core::HRESULT {
        with_graphics_turn(&self.graphics_turn, crate::queues::GRAPHICS, || {
            // The flag of the swap chain made last: frame generation's
            // presenting side is drained before another one is made.
            // SAFETY: valid swap chain created on `self.queues[GRAPHICS]`.
            self.presenting(|| unsafe { swap_chain.Present(0, present_flags(TEARING.load(Ordering::Relaxed))) })
        })
    }

    /// Executes a frame-generation list. Only a failure before execution can
    /// return to the allocator pool. The caller tracks reuse with its own fence.
    pub(crate) fn run_own(&self, list: &ID3D12GraphicsCommandList, fence: &ID3D12Fence, value: u64) -> windows::core::Result<()> {
        let cmd = list.cast()?;
        let ahead = late();
        if ahead {
            late_threads();
        }
        self.send_frame(cmd, fence, value, ahead)
    }

    pub(crate) fn send_frame(&self, cmd: ID3D12CommandList, fence: &ID3D12Fence, value: u64, ahead: bool) -> windows::core::Result<()> {
        let graphics = crate::queues::GRAPHICS;
        let active = enter_submit_guard();
        // Timing mode has no relay. Keep registration through completion, using
        // a private event because the submission thread owns self.event.
        if !ahead {
            // SAFETY: private auto-reset event, closed after the wait.
            let event = unsafe { CreateEventW(None, false, false, None) }?;
            // Behind any early heap feed sent before this registration
            // ([`Host::try_feed_early`]); later ones see the registration
            // and wait until the caller's fence has completed. The turn is
            // reserved under the submission lock, as on the path ahead.
            let submitted = self.submitted.lock().unwrap_or_else(|e| e.into_inner());
            self.behind_copies(graphics);
            let turn = self.graphics_turn.reserve();
            drop(submitted);
            let queue = &self.queues[graphics];
            // SAFETY: closed list and live caller fence on this graphics
            // queue, sent during our turn.
            let signal = unsafe {
                queue.ExecuteCommandLists(&[Some(cmd)]);
                queue.Signal(fence, value)
            };
            drop(turn);
            // SAFETY: both the event and caller fence stay live through the wait.
            let completion = signal.and_then(|()| unsafe { fence.SetEventOnCompletion(value, event) });
            if completion.is_ok() {
                wait_card(event, "frame generation");
            }
            // SAFETY: no pending registration remains on the private event.
            unsafe { let _ = windows::Win32::Foundation::CloseHandle(event); }
            if let Err(error) = completion {
                fail(format_args!("frame generation: caller fence failed after execution ({error})"));
            }
            self.card_sent_own(graphics, fence, value);
            return Ok(());
        }

        // Order: submitted, graphics turn, line. Publish a real flight before
        // another submit can pass us. The relay cannot land it until the mark
        // below, even when an earlier flight or later compute finishes first.
        let mut submitted = self.submitted.lock().unwrap_or_else(|e| e.into_inner());
        let number = active.advance_started();
        // As in `execute_own`; before the turn, which `behind_copies` takes.
        self.behind_copies(graphics);
        submitted[graphics] += 1;
        let mark = submitted[graphics];
        let turn = self.graphics_turn.reserve();
        self.track_graphics(number, mark, None, Vec::new());
        // Publish `signalled[graphics]` before dropping `submitted` so concurrent
        // `COMPUTE` checks (`has_flights`/`flights`) never see the flight absent or
        // newer than `latest`; `send_frame` takes no submission/order lock below.
        self.signalled[graphics].store(mark, Ordering::Release);
        drop(submitted);

        let queue = &self.queues[graphics];
        // SAFETY: closed list, caller fence and host fence are live. Our turn
        // excludes Present and higher queue marks without holding a mutex.
        let (caller, host) = unsafe {
            queue.ExecuteCommandLists(&[Some(cmd)]);
            let caller = queue.Signal(fence, value);
            let host = queue.Signal(&self.fences[graphics], mark)
                .or_else(|_| queue.Signal(&self.fences[graphics], mark));
            (caller, host)
        };
        drop(turn);
        if let Err(error) = host {
            fail(format_args!("frame generation: graphics fence signal failed after retry ({error})"));
        }
        if let Err(error) = caller {
            fail(format_args!("frame generation: caller fence signal failed after execution ({error})"));
        }
        self.card_sent_at(graphics, mark);
        Ok(())
    }

    /// Sends `list`, a closed list of ours (the present's copy), as a
    /// flight ([`late`]): not waited for, settled with the
    /// others. `textures` are the title textures the copy or plane draws
    /// read (and bracket if needed), so any active compute flight touching
    /// them finishes before the present copy runs. The caller keeps the
    /// list and does not reset it before the submission whose number comes
    /// back has finished ([`FINISHED`]).
    pub(super) fn execute_own(&self, list: &HostList, textures: impl IntoIterator<Item = usize>) -> u64 {
        late_threads();
        self.sweep(true);
        let active = enter_submit_guard();
        let mut submitted = self.submitted.lock().unwrap_or_else(|e| e.into_inner());
        let was_working = working(true);
        submitting(1, 1);
        let number = active.advance_started();
        crate::queues::submitted(crate::queues::GRAPHICS);
        let mut pre = PreSend::default();
        self.object_send(number, &mut pre);
        self.pre_send(number, &mut pre);
        // The alias pool's textures placed since the last submission are
        // initialised ahead of it (`crate::poolheap::init_on`).
        self.pool_init_send(number);
        // An early heap feed may have stamped its staging with this number
        // (`Host::try_feed_early`), which is reused once this submission
        // finishes: the present's copy goes behind the copy queue's work.
        self.behind_copies(crate::queues::GRAPHICS);
        let from = submitted[crate::queues::GRAPHICS];
        let mut touch = Touch { from, ..Touch::default() };
        if self.signalled[crate::queues::COMPUTE].load(Ordering::Acquire) > 0 {
            for key in textures {
                touch.textures.insert(key, TexUse { write: false, bracket: true });
            }
            self.graphics_lists(&touch, 0);
        }
        let fence = crate::submitzones::host(|| {
            self.send_lists(
                &mut submitted,
                crate::queues::GRAPHICS,
                &[Some(ID3D12CommandList::clone(&list.list))],
                &scopes::Scopes::default(),
                0,
            )
        });
        let fence = match fence {
            Ok(fence) => fence,
            Err(e) => fail(format_args!("the present's copy could not be sent and followed by a signal ({e})")),
        };
        let layers = crate::cardzones::layers_sent(1, crate::queues::GRAPHICS);
        submitting(0, 0);
        working(was_working);
        self.track_graphics(number, fence, Some(FlightTouch::Ready(Box::new(touch))), layers);
        drop(submitted);
        number
    }

    /// Enqueues an externally owned list in submission order. Its owner
    /// recycles the allocator, the relay advances FINISHED and buries resources.
    fn track_graphics(&self, number: u64, fence: u64, touch: Option<FlightTouch>, layers: Vec<crate::cardzones::Layer>) {
        let sent_at = crate::cardzones::sent_at();
        {
            let mut line = line();
            line.lists += 1;
            in_flight_changed(line.lists);
            line.line.push(Late::Run(Flight {
                number,
                queue: crate::queues::GRAPHICS,
                fence,
                lists: Vec::new(),
                order: Vec::new(),
                card: None,
                back: Vec::new(),
                closed: Vec::new(),
                backs: Vec::new(),
                touch,
                layers,
                sent_at,
            }));
        }
        LATE_STATS[0].fetch_add(1, Ordering::Relaxed);
        LINE_MOVED.notify_one();
        RELAY_MOVED.notify_one();
    }

    /// Runs [`sweep`] outside the submission lock (`self.submitted`) and
    /// before the submission guard, before a submission starts: immediately
    /// when no flights are in the air, or after [`SWEEP_SETTLE_MS`] while
    /// flights stay in the air. One sweep at a time: a submission that finds
    /// another thread sweeping goes on without waiting for it.
    fn sweep(&self, late: bool) {
        release_early(self);
        tick();
        let behind = late && flying();
        // Before this submission counts as started: what the sweep lets go
        // of is named by no list, and nothing runs now (behind flights the
        // sweep waits for a submission that finds none in the air: there is
        // one at every present).
        // Behind flights the sweep runs without draining the GPU pipeline:
        // stage::sweep and shadow::let_go_idle guard in-flight resources via
        // IDLE_FRAMES, refcounts, and deferred retirement (`retire_release`).
        static SWEPT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        static SWEEPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let now = now_ms();
        let last = SWEPT.load(Ordering::Relaxed);
        if sweep_due(behind, sweep_settle(), now, last)
            && let Some(_guard) = try_enter_sweep(&SWEEPING)
        {
            sweep();
            if !behind {
                super::retiring::reclaim_pool_views();
            }
            SWEPT.store(now_ms(), Ordering::Relaxed);
        }
    }

    /// Waits until the thread that lands flights ([`relay_worker`]) has
    /// landed everything in the air ([`late`]) and nothing is being landed.
    /// Every point that settled the flights comes here, so each still sees
    /// title memory, fences and bottom-of-pipe values as after a settle.
    /// `submitted` is the submission lock's value (held by the caller; the
    /// landing thread never takes it); `why` one of the `WHY_` places.
    /// Nothing happens if nothing flies.
    pub(super) fn settle(&self, _submitted: &mut [u64; 2], why: usize) {
        if !late() {
            return;
        }
        let _zone = palmline_tracy::zone!("settle: every flight landed", "why {why}");
        let _phase = crate::vmcalls::enter(crate::vmcalls::Phase::RelayWait);
        relay_wait(why, |line| line.line.is_empty() && !line.settling);
    }

    /// Has the heaps of the alias pool's layouts the title replaced let go
    /// (`crate::poolheap` `replaced_due`): the view slots that still show a
    /// resource placed there are made again from their records. The flights
    /// are settled first, only if there is such a slot: none reads a slot
    /// while it is written. Called under the submission lock, whose value is
    /// `submitted`, at time `now` ([`now_ms`]).
    fn let_replaced_pools_go(&self, submitted: &mut [u64; 2], now: u64, fresh: &mut crate::descriptor::host::Refreshes) {
        let Some(heaps) = crate::poolheap::replaced_due(now) else { return };
        let slots = crate::descriptor::slots_placed_in(&heaps);
        let let_go = if slots.is_empty() {
            vec![0; heaps.len()]
        } else {
            self.settle(submitted, WHY_POOL);
            crate::descriptor::remake_placed_in(&slots, &heaps, fresh)
        };
        crate::poolheap::replaced_looked(now, &heaps, &let_go);
    }

    /// [`Host::let_replaced_pools_go`] at time `now`, as a submission then
    /// would.
    #[cfg(test)]
    pub(crate) fn let_replaced_pools_go_at(&self, now: u64) {
        let mut submitted = self.submitted.lock().unwrap_or_else(|e| e.into_inner());
        self.let_replaced_pools_go(&mut submitted, now, &mut Vec::new());
    }

    /// [`Host::execute`], or with `late` the first half of
    /// [`Host::execute_late`]: the lists are prepared and sent to host
    /// queue `queue` (the graphics queue without `late`), behind the flights
    /// `after` names, and what is to be done once they have run comes back
    /// with the submission lock still held.
    pub(crate) fn submit<'a>(
        &'a self,
        runs: &[&HostList],
        late: bool,
        own: bool,
        queue: usize,
        after: [u64; 2],
    ) -> Option<(std::sync::MutexGuard<'a, [u64; 2]>, Sent)> {
        let _zones = crate::submitzones::submission();
        crate::submitzones::to(crate::submitzones::Place::Sweep);
        self.sweep(late);
        crate::submitzones::to(crate::submitzones::Place::Lock);
        let mut submitted = self.submitted.lock().unwrap_or_else(|e| e.into_inner());
        let sent = self.submit_locked(&mut submitted, runs, late, own, queue, after)?;
        Some((submitted, sent))
    }

    fn submit_locked(
        &self,
        mut submitted: &mut [u64; 2],
        runs: &[&HostList],
        late: bool,
        own: bool,
        queue: usize,
        after: [u64; 2],
    ) -> Option<Sent> {
        let queue = if late { queue } else { crate::queues::GRAPHICS };
        // Diagnostics, with the fed heap's check: the lists' host queue,
        // for its lines (`crate::heapfeed::Reads::check`).
        #[cfg(feature = "diagnostics")]
        let _fed = crate::heapfeed::Submitting::to(queue);
        // The profiler's zones of the stages from here to the return.
        let _zones = crate::submitzones::submission();
        // The sweep before the submission guard and the lock, so that
        // other submissions do not wait behind it.
        crate::submitzones::to(crate::submitzones::Place::Sweep);
        self.sweep(late);
        crate::submitzones::to(crate::submitzones::Place::Lock);
        let active = enter_submit_guard();
        #[cfg(feature = "diagnostics")]
        let called = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        crate::copystat::submission_begins();
        // Diagnostics: the phases of the submission (`crate::vmcalls`).
        let _phase = crate::vmcalls::enter(crate::vmcalls::Phase::Begin);
        // One submission at a time from preparation to copy-back: snapshots
        // and the ranges shaders write are per host copy, not per submission.
        #[cfg(feature = "diagnostics")]
        let locked = std::time::Instant::now();
        crate::submitzones::to(crate::submitzones::Place::Plan);
        let was_working = working(true);
        submitting(1, runs.len());
        // Both slot remakes settle before taking a making stripe. The
        // submission lock excludes new GPU readers until this batch is sent.
        let mut fresh = Vec::new();
        self.let_replaced_pools_go(submitted, COARSE_MS.load(Ordering::Relaxed), &mut fresh);
        if !runs.is_empty() {
            crate::descriptor::host::handoff(
                || self.settle(submitted, WHY_REBIND),
                || crate::descriptor::rebind_pending(&mut fresh),
            );
            // The first run drains fresh so these reads precede the whole batch.
            // Each run also replays swaps since its BufferRead, including on
            // resubmission when the original fresh batch is long gone.
            for list in runs {
                list.refresh_rebound(&mut fresh);
            }
            // Submission threads need not record any table binds.
            #[cfg(feature = "diagnostics")]
            crate::descriptor::host::drawstat::flush();
        }
        // Flights in the air ([`late`]): a submission that is waited for
        // settles them first, one sent ahead only if preparing it reads
        // what they write.
        if late {
            plan_card_order(runs);
        } else {
            PLANNED.with(|p| p.borrow_mut().clear());
        }
        crate::submitzones::to(crate::submitzones::Place::Blocked);
        if !late {
            self.settle(&mut submitted, WHY_SYNC);
        } else if let Some(why) = late_blocked(runs) {
            if why == WHY_READ {
                #[cfg(feature = "diagnostics")]
                let read_settle = ReadSettle::begin(runs);
                // Only until the flights that may write what is read have
                // landed: their copy-back's end, not the card's other work.
                relay_wait(why, |line| blocked_by(&line.written, &line.by_copy, runs, false).is_none());
                #[cfg(feature = "diagnostics")]
                read_settle.end();
            } else {
                self.settle(&mut submitted, why);
            }
        }
        crate::submitzones::to(crate::submitzones::Place::Begin);
        let behind = late && flying();
        // The slots that waited for a texture's host copy, before the
        // lists that may read them run.
        {
            let _zone = palmline_tracy::zone_fine!("make_waiting: slots of textures made late");
            crate::descriptor::make_waiting();
        }
        // The title's freed view slots whose lists have finished go back to its pool.
        {
            let _zone = palmline_tracy::zone_fine!("make_waiting: freed view slots given back");
            crate::slotfree::send();
        }
        let this_submission = {
            let _zone = palmline_tracy::zone_fine!("make_waiting: the submission counted as started");
            active.advance_started()
        };
        // The graphics queue's work of this submission (its sends, and its
        // lists if they run there) goes behind a compute flight the title's
        // value waits before it wait for. Otherwise it waits for compute
        // flights only where a send or the lists touch what they touch
        // ([`Host::graphics_send`], [`Host::graphics_lists`]). Compute
        // lists go behind the graphics queue's work they need, and no more
        // ([`Host::compute_lists`]).
        if queue == crate::queues::GRAPHICS {
            self.order(crate::queues::GRAPHICS, after[crate::queues::COMPUTE], crate::queues::WHY_TITLE);
        }
        let floor = {
            let _zone = palmline_tracy::zone_fine!("make_waiting: the order between host queues");
            self.title_ordered(queue, after)
        };
        crate::queues::submitted(queue);
        // A title list with a wait for earlier work (its setup lists): the
        // submission goes behind everything submitted before it on both
        // host queues (on the compute queue at [`Host::compute_lists`]); on
        // its own queue the wait is the list's, recorded anew where the
        // list was submitted before with no reset ([`Host::sync_list`]).
        let setup = runs.iter().any(|r| r.repeat().syncs);
        for r in runs {
            let repeat = r.repeat();
            if repeat.again {
                crate::queues::repeated(queue, repeat.syncs, repeat.worked);
            }
        }
        if setup && queue == crate::queues::GRAPHICS {
            self.order(crate::queues::GRAPHICS, submitted[crate::queues::COMPUTE], crate::queues::WHY_SETUP);
        }
        // Uploads into title texture objects at the title's events
        // (`crate::texevents`, the video planes): on the queue ahead of
        // every list of this submission.
        let mut pre = PreSend::default();
        self.object_send(this_submission, &mut pre);
        // The alias pool's textures placed since the last submission are
        // initialised ahead of it (`crate::poolheap::init_on`).
        self.pool_init_send(this_submission);
        // The ranges shaders write are counted for it (with the relay).
        {
            let _zone = palmline_tracy::zone_fine!("make_waiting: ranges shaders write counted");
            crate::shadow::preparing(this_submission);
        }
        let started = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        let (lock, before) = ((locked - called).as_micros() as u64, (started - locked).as_micros() as u64);
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::Submissions, 1);
        // Place 0 is kept for `pre`'s list, known only once every list is
        // prepared: the places the groups and calls end at count it.
        let mut lists: Vec<Option<ID3D12CommandList>> = Vec::with_capacity(1 + 2 * runs.len());
        lists.push(None);
        // Where each run's lists start in `lists`.
        let mut firsts = Vec::with_capacity(runs.len());
        // Reuse the submitting thread's `Batch` capacity across submissions.
        thread_local! {
            static BATCH_POOL: std::cell::RefCell<Batch> = std::cell::RefCell::new(Batch::default());
        }
        let mut batch = BATCH_POOL.with(|b| std::mem::take(&mut *b.borrow_mut()));
        // The time a settle of flights takes inside this preparing: the
        // wait for the card and the copy-back have their own places on the
        // frame line (one run showed them twice, "preparing" 250 ms for 135).
        let mut settled = std::time::Duration::ZERO;
        crate::submitzones::to(crate::submitzones::Place::AskOnce);
        crate::vmcalls::set(crate::vmcalls::Phase::AskOnce);
        // One write-watch asking for everything the submission refreshes
        // (`crate::watch::ask_once`): per copy, the span of its refreshed
        // ranges.
        {
            thread_local! {
                static ASK_SCRATCH: std::cell::RefCell<(FastMap<usize, (usize, usize)>, Vec<(usize, usize)>)> =
                    std::cell::RefCell::new((FastMap::default(), Vec::new()));
            }
            ASK_SCRATCH.with(|cell| {
                let (spans, ranges) = &mut *cell.borrow_mut();
                spans.reuse();
                ranges.reuse();
                for list in runs {
                    for step in &list.deferred().copies {
                        if let Step::Refresh(shadow, address, len, _) = step
                            && !shadow.unwatched()
                        {
                            let span = spans
                                .entry(std::sync::Arc::as_ptr(shadow) as usize)
                                .or_insert((*address, *address + *len));
                            *span = (span.0.min(*address), span.1.max(*address + *len));
                        }
                    }
                }
                // The sources of steps done on the card ([`copy_late`],
                // [`refresh_late`]): whether the title wrote them under the
                // flights' writes is told by this asking.
                let mut add_span = |shadow: &std::sync::Arc<crate::shadow::Shadow>, a: usize, b: usize| {
                    if shadow.unwatched() {
                        return;
                    }
                    let span = spans.entry(std::sync::Arc::as_ptr(shadow) as usize).or_insert((a, b));
                    *span = (span.0.min(a), span.1.max(b));
                };
                PLANNED.with(|p| {
                    for planned in p.borrow().values() {
                        match planned {
                            Planned::Copy(source, _, src, len, _) => add_span(source, *src, *src + *len),
                            Planned::Refresh(pieces) => {
                                for (w, a, b) in pieces {
                                    add_span(w, *a, *b);
                                }
                            }
                            Planned::Fill(shadow, _, _, _, _, from, to) => add_span(shadow, *from, *to),
                            Planned::Wait(..) => {}
                        }
                    }
                });
                ranges.extend(spans.values().copied());
                crate::watch::ask_once(ranges);
                // Steps planned for the card whose source the title wrote under
                // the flights' writes: off the plan, and if that blocks the
                // submission now, the wait it would have had before its steps
                // (only for the flights that write what it reads), and the
                // asking again (the landing wrote title memory).
                if late && recheck_plan() && late_blocked(runs) == Some(WHY_READ) {
                    let settling = std::time::Instant::now();
                    {
                        let _phase = crate::vmcalls::enter(crate::vmcalls::Phase::RelayWait);
                        relay_wait(WHY_READ, |line| blocked_by(&line.written, &line.by_copy, runs, false).is_none());
                    }
                    let waited = settling.elapsed();
                    CARD_ORDER[7].fetch_add(waited.as_micros() as u64, Ordering::Relaxed);
                    settled += waited;
                    crate::watch::ask_once(ranges);
                }
                // Behind flights: the title wrote memory that a flight's shaders
                // may write too, and this submission refreshes it. The flights
                // are settled, and the asking made again: the copy-back wrote
                // title memory, which other copies of it must see.
                if behind && stale_under_flights(runs) {
                    let settling = std::time::Instant::now();
                    self.settle(&mut submitted, WHY_STALE);
                    settled += settling.elapsed();
                    crate::watch::ask_once(ranges);
                }
            });
        }
        crate::vmcalls::set(crate::vmcalls::Phase::Refresh);
        let mut noted = PreludeNotes::default();
        // Where groups of `lists` end ([`Host::send_groups`]), and per run
        // the group its list is in.
        let mut ends: Vec<usize> = Vec::new();
        let mut groups_of: Vec<usize> = Vec::with_capacity(runs.len());
        let mut scopes = scopes::Scopes::default();
        scopes.title_with_rr(0, pre.named.iter().copied(), false, false);
        #[cfg(feature = "diagnostics")]
        let timed = !late && timing_on();
        let any_waits = PLANNED.with(|p| p.borrow().values().any(|v| matches!(v, Planned::Wait(..))));
        for (i, list) in runs.iter().enumerate() {
            #[cfg(feature = "diagnostics")]
            if timed {
                scopes.end();
            }
            crate::submitzones::to(crate::submitzones::Place::Steps);
            // Fills of this list to be done on the CPU once the flights
            // that write their bytes have landed ([`fill_late`]): waited
            // for here, with no list's steps under way.
            if any_waits {
                let waits: Vec<(usize, usize)> = PLANNED.with(|p| {
                    p.borrow().values().filter_map(|v| match v {
                        &Planned::Wait(l, a, b) if l == i => Some((a, b)),
                        _ => None,
                    }).collect()
                });
                if !waits.is_empty() {
                    let met = |line: &Line| waits.iter().any(|&(a, b)| touches(&line.written, a, b));
                    if met(&line()) {
                        let waiting = std::time::Instant::now();
                        {
                            let _phase = crate::vmcalls::enter(crate::vmcalls::Phase::RelayWait);
                            relay_wait(WHY_READ, |line| !met(line));
                        }
                        let waited = waiting.elapsed();
                        FILL_LATE[1].fetch_add(1, Ordering::Relaxed);
                        FILL_LATE[2].fetch_add(waited.as_micros() as u64, Ordering::Relaxed);
                        settled += waited;
                    }
                }
            }
            let had_deferred = list.run_deferred(&mut batch);
            crate::submitzones::to(crate::submitzones::Place::Preludes);
            let first = lists.len();
            firsts.push(first);
            let repeat = list.repeat();
            if repeat.again
                && repeat.syncs
                && let Some(sync) = self.sync_list(this_submission)
            {
                lists.push(Some(sync));
            }
            // The conversion of the G-buffer left to this submission: behind
            // the lists ahead of this one, whose layouts are stated by now. A
            // title barrier of this list that discards one of its sources
            // cuts between the two: the cut goes behind it.
            let mut list_start = first;
            let released = list.released();
            if !released
                && let Some((conversion, sources)) =
                    list.rr_prelude(&mut noted, || runs[..i].iter().any(|earlier| std::ptr::eq(*earlier, *list)))
            {
                scopes.rr_prelude(&mut lists, Some(conversion), &sources);
                list_start = lists.len();
            }
            if let Some(prelude) = list.prelude(&mut noted) {
                lists.push(Some(prelude));
            }
            crate::cardzones::layers_before(i, queue);
            // A list given back with nothing recorded since (that of a
            // title list submitted again with no reset) is not run: its
            // allocator may have been reset since.
            if released {
                crate::allocators::skipped();
            } else if crate::perf_flags::opt_skip_untouched_lists()
                && !crate::pix::capturing()
                && !own
                && list.is_title()
                && !had_deferred
                && list.skippable_after_steps()
            {
                // Only skip empty title-owned command lists (never internal layer
                // lists such as present(), rt, capture, or passrec, which record
                // directly onto the host list without touching `deferred`). Kept
                // in `runs` for normal allocator reset.
                #[cfg(feature = "diagnostics")]
                crate::allocators::skipped_untouched();
                crate::cardzones::discard(list);
                crate::hudless::submitted(list.take_hudless());
            } else {
                // Include reads that needed no barrier. A skipped list never
                // runs, so its names cannot end an execution scope.
                {
                    let named = list.named.lock().unwrap_or_else(|e| e.into_inner());
                    scopes.title_with_rr(
                        list_start,
                        named.iter().map(|(&key, n)| (key, n.none)),
                        list.rr.has_inline_conversion(),
                        list.rr.has_conversion(),
                    );
                }
                list.layouts_submitted();
                lists.push(Some(ID3D12CommandList::clone(&list.list)));
                // Frame generation's colour without the interface: a copy this list recorded
                // before the title's interface composite is the frame's (`crate::hudless`).
                crate::hudless::submitted(list.take_hudless());
                // The G-buffer passes it drew are the latest for the lists behind it,
                // each time it is named.
                if let Some(passes) = list.rr.gbuffer_events() {
                    crate::rr::gbuffer::submitted(&passes, this_submission);
                }
            }
            // A list that ends at a bottom-of-pipe value write a queue may
            // wait for ends a group: the fence is signalled behind it, and
            // the write counts from there, not from the end of the flight.
            groups_of.push(ends.len());
            if late && list.ends_at_write() {
                ends.push(lists.len());
                scopes.end();
            }
        }
        // Copies of the textures the title reads by raw address
        // (`crate::copyback`), behind the lists that wrote them; every
        // host texture's layouts are as the lists leave them.
        if !own && let Some(behind) = crate::copyback::behind(self, runs, this_submission, &mut noted.moves) {
            scopes.copyback(&mut lists, Some(behind.list), &behind.sources);
        }
        crate::submitzones::to(crate::submitzones::Place::Flush);
        batch.flush();
        batch.refreshes.reuse();
        batch.index.reuse();
        BATCH_POOL.with(|b| *b.borrow_mut() = batch);
        crate::submitzones::to(crate::submitzones::Place::Snapshots);
        crate::watch::ask_once_end();
        crate::vmcalls::set(crate::vmcalls::Phase::Snapshot);
        // The snapshots of the ranges shaders may write, left for now
        // (`crate::shadow::take_snapshots`): the refreshes are done, the
        // lists have not gone to the card.
        {
            #[cfg(feature = "diagnostics")]
            let snapshots = std::time::Instant::now();
            crate::shadow::take_snapshots();
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::SnapshotUs, snapshots.elapsed().as_micros() as u64);
        }
        crate::vmcalls::set(crate::vmcalls::Phase::CardBefore);
        // Copies in the card's memory: what changed on their CPU side goes
        // up ahead of the lists, and a compare of what the shaders may
        // write follows them in the same submission.
        let flown = late;
        if flown && self.card_results_low() {
            let settling = std::time::Instant::now();
            self.settle(&mut submitted, WHY_MOST);
            settled += settling.elapsed();
        }
        // The pieces' uploads (`crate::pieces`): ahead of everything of
        // this submission (merged into `small_and_heap_send` when copy batching is ON).
        if !crate::perf_flags::opt_copy_batch() {
            crate::submitzones::to(crate::submitzones::Place::PiecesSend);
            self.pieces_send(this_submission);
        }
        // Textures of the title's events (`crate::texevents`): their copies
        // ahead of this submission's lists, then the slots the events wrote.
        crate::submitzones::to(crate::submitzones::Place::TextureSend);
        self.texture_send(this_submission, &mut pre);
        // Buffer objects (`crate::bufobj`, diagnostics): the lists that used
        // one while a write lock on it was open, against the lock now; and
        // the check's sweep, once a frame.
        // An object a list used under an open write lock: the title wrote
        // the bytes the list reads before it recorded the use, and the
        // close that would send them up has not come or comes later. Its
        // bytes as they are now go up ahead of this submission, as the
        // console's GPU reads them when the list runs.
        // Each object goes up once a submission however many of its lists used it: every
        // upload lands ahead of all of them and reads the same title memory.
        let mut sent_objects = SentObjects::new();
        for l in runs.iter() {
            // Diagnostics: the list's uses of textures against the title's
            // barriers, in the order of submission.
            #[cfg(feature = "diagnostics")]
            crate::barriers::submitted(l);
            let used = l.take_open_uses();
            for object in used.iter().filter(|o| o.in_class()) {
                if !sent_objects.insert(std::sync::Arc::as_ptr(object) as usize) {
                    continue;
                }
                crate::bufobj::lock_event(object);
                if matches!(crate::shadow::object_written(object), crate::bufobj::Closed::Sent) {
                    crate::bufobj::sent_at_submission(object.len as u64);
                }
            }
            #[cfg(feature = "diagnostics")]
            if !used.is_empty() {
                crate::bufobj::submitting(used);
            }
        }
        #[cfg(feature = "diagnostics")]
        crate::bufobj::check::sweep();
        // Taken buffers' and buffer objects' bytes
        // (`crate::shadow::owned_sends`): up ahead of everything.
        crate::submitzones::to(crate::submitzones::Place::SmallSend);
        if crate::perf_flags::opt_copy_batch() {
            self.small_and_heap_send(this_submission, queue, &mut pre);
        } else {
            if crate::shadow::owned_sends_waiting() {
                self.small_send(this_submission);
            }
            // The fed heap's copies (`crate::heapfeed`), whichever threads
            // queued them: to the copy queue, and this submission's lists behind
            // them where they are sent ([`Host::behind_copies`]).
            if crate::heapfeed::queued() {
                crate::heapfeed::send(self, this_submission);
            }
        }
        // Signal the copy fence immediately after all copy uploads for this
        // submission are sent so the copy queue completes and signals
        // concurrently with sparse/card_before/Touch::of prep work.
        self.signal_copies();
        // Tile mappings of reserved buffers (`crate::sparse`): the memory of
        // what the lists of this submission and later ones use, on the
        // graphics queue ahead of them.
        crate::sparse::send(self);
        crate::submitzones::to(crate::submitzones::Place::CardBefore);
        let back = declared_writes(runs);
        let card = self.card_before(runs, &back, flown);
        if let Some(check) = card.as_ref().and_then(|c| c.check.clone()) {
            lists.push(Some(check));
        }
        // What was recorded ahead of the lists: first among them in the same
        // call where nothing has to come between, else on the queue now.
        let joined = pre.list.is_some()
            && joins_lists(late, queue, card.is_some(), self.has_flights(crate::queues::COMPUTE, 0));
        if joined {
            if let Some((_, list)) = &pre.list {
                crate::cardzones::layer_joined(list);
            }
            lists[0] = pre.close();
            PRE_SENDS[0].fetch_add(1, Ordering::Relaxed);
            // The signal behind the lists is the one behind the sends.
            self.sends_made.store(false, Ordering::Relaxed);
        } else {
            self.pre_send(this_submission, &mut pre);
            self.sends_signal(submitted, late);
        }
        // The first place of `lists` that is sent.
        let first = usize::from(!joined);
        let prepared = std::time::Instant::now();
        // What the lists touch, kept with the flight for the other queue's
        // work while they may run; the lists behind the other queue's
        // flights they need. (Every signal of a host queue is made under the
        // submission lock: the next on `queue` is this submission's first.)
        let touch = if late {
            let from = submitted[queue];
            if own {
                let t = Box::new(Touch::of(runs, card.as_ref(), &noted, from));
                if queue == crate::queues::GRAPHICS {
                    self.graphics_lists(&t, floor);
                } else {
                    self.compute_lists(&t, after[crate::queues::GRAPHICS], floor, setup);
                }
                Some(FlightTouch::Ready(t))
            } else if queue == crate::queues::GRAPHICS {
                if self.has_flights(crate::queues::COMPUTE, floor) {
                    let t = Box::new(Touch::of(runs, card.as_ref(), &noted, from));
                    self.graphics_lists(&t, floor);
                    Some(FlightTouch::Ready(t))
                } else {
                    Some(FlightTouch::Pending {
                        noted,
                        from,
                        built: std::sync::OnceLock::new(),
                    })
                }
            } else if self.has_flights(crate::queues::GRAPHICS, floor) {
                let t = Box::new(Touch::of(runs, card.as_ref(), &noted, from));
                self.compute_lists(&t, after[crate::queues::GRAPHICS], floor, setup);
                Some(FlightTouch::Ready(t))
            } else {
                self.compute_lists_no_flights(after[crate::queues::GRAPHICS], setup);
                Some(FlightTouch::Pending {
                    noted,
                    from,
                    built: std::sync::OnceLock::new(),
                })
            }
        } else {
            None
        };
        if late {
            crate::submitzones::to(crate::submitzones::Place::Execute);
            let signalled = crate::submitzones::host(|| {
                // The compute queue's lists and the relay's fetch go to the
                // queues one at a time ([`Host::behind_fetch`]).
                let _order = (queue == crate::queues::COMPUTE).then(|| {
                    let order = QUEUE_ORDER.lock().unwrap_or_else(|e| e.into_inner());
                    self.behind_fetch();
                    order
                });
                // A group that would end with the submission's last list
                // is the submission itself.
                ends.retain(|&end| end < lists.len());
                // Behind every copy the copy queue was sent so far, whichever
                // thread queued it: the lists may read what any of them
                // copies.
                self.behind_copies(queue);
                self.send_groups(submitted, queue, &lists, first, &ends, &scopes)
            });
            crate::submitzones::to(crate::submitzones::Place::After);
            let (marks, fence) = match signalled {
                Ok(sent) => sent,
                Err(e) => fail(format_args!("a submission sent ahead could not be followed by a signal ({e})")),
            };
            if joined {
                // The compute queue's submissions from here on go behind the
                // first signal that has the sends behind it
                // ([`Host::sends_signal`]).
                self.sends_at.store(marks.first().copied().unwrap_or(fence), Ordering::Release);
                pre.sent(this_submission);
            }
            let mut closed: Vec<Closed> = Vec::new();
            let mut backs: Vec<(usize, usize)> = Vec::new();
            let mut writes: Vec<(usize, crate::queue::Written, usize, u64)> = Vec::new();
            for (&list, &group) in runs.iter().zip(&groups_of) {
                for (copy, address, len, from) in list.card_closed.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                    let range = (*address, *address + *len);
                    match closed
                        .iter_mut()
                        .find(|(c, _, f)| std::sync::Arc::ptr_eq(c, copy) && std::sync::Arc::ptr_eq(f, from))
                    {
                        Some((_, ranges, _)) => {
                            if !ranges.contains(&range) {
                                ranges.push(range);
                            }
                        }
                        None => closed.push((copy.clone(), vec![range], from.clone())),
                    }
                }
                // Each write counts from the signal behind its list's group.
                let mark = marks.get(group).copied().unwrap_or(fence);
                let deferred = list.deferred();
                for &(_, at, [row, rows, pitch]) in &deferred.backs {
                    if row > 0 && rows > 0 {
                        let span = rows.saturating_sub(1).saturating_mul(pitch).saturating_add(row);
                        backs.push((at, at.saturating_add(span)));
                    }
                }
                for &(at, what, bytes) in &deferred.writes {
                    writes.push((at, what, bytes, mark));
                }
            }
            SUBMISSION_US[0].fetch_add((prepared - started).saturating_sub(settled).as_micros() as u64, Ordering::Relaxed);
            submitting(0, 0);
            #[cfg(feature = "diagnostics")]
            crate::copystat::submission_ends(lock, before);
            let sent = Sent {
                number: this_submission,
                queue,
                fence,
                card,
                back,
                closed,
                backs,
                writes,
                touch,
                layers: crate::cardzones::layers_sent(runs.len(), queue),
                sent_at: crate::cardzones::sent_at(),
            };
            working(was_working);
            return Some(sent);
        }
        // Diagnostics: each list on its own, timed (`PALMLINE_GPU_TIMING`).
        #[cfg(feature = "diagnostics")]
        let groups: Vec<&[Option<ID3D12CommandList>]> = if timed {
            firsts
                .iter()
                .zip(firsts.iter().skip(1).chain([&lists.len()]))
                .map(|(&a, &b)| &lists[a..b])
                .collect()
        } else {
            vec![&lists[first..]]
        };
        #[cfg(not(feature = "diagnostics"))]
        let groups = [&lists[first..]];
        crate::submitzones::to(crate::submitzones::Place::Sync);
        submitting(2, runs.len());
        crate::vmcalls::set(crate::vmcalls::Phase::Card);
        // Behind every copy the copy queue was sent so far, as above.
        self.behind_copies(crate::queues::GRAPHICS);
        let mut base = first;
        for (i, group) in groups.iter().enumerate() {
            let _zone = palmline_tracy::zone!("synchronous submission: run and wait");
            let started = std::time::Instant::now();
            // SAFETY: closed lists; the fence and event are ours.
            unsafe {
                let waited = self.send_lists(submitted, crate::queues::GRAPHICS, group, &scopes, base)
                    .and_then(|value| self.fences[crate::queues::GRAPHICS].SetEventOnCompletion(value, self.event));
                base += group.len();
                match waited {
                    Ok(()) => {
                        working(false);
                        let _waiting = crate::submitzones::within(crate::submitzones::Kind::Landings);
                        // Both builds take one decision on the first wait:
                        // only a signaled event lets what the submission
                        // holds be retired; a failed wait ends the run, as
                        // the lists may still be on the card.
                        let status = WaitForSingleObject(self.event, 5000);
                        if let Err(code) = finish_submission_wait(status, || {
                            // A submission the card has not finished in 5 s is
                            // named with what it holds, then waited for as
                            // before: a title that waits on it gives up
                            // (the title's watchdog after about 30 s)
                            // and nothing said which lists were on the card.
                            #[cfg(feature = "diagnostics")]
                            {
                                let held = if timing_on() { &runs[i..=i] } else { &runs[..] };
                                tracing::warn!(lists = held.len(), submission = this_submission, "host submission: not finished after 5 s; its lists follow");
                                for (n, run) in held.iter().enumerate() {
                                    let pipelines = run.pipelines.lock().unwrap_or_else(|e| e.into_inner()).clone();
                                    let notes = run.notes.lock().unwrap_or_else(|e| e.into_inner());
                                    tracing::warn!("  unfinished list {n}: {} commands, pipelines {pipelines:?}", notes.len());
                                    // (all of them: the one the card stopped in may be the
                                    // list's first, as vkd3d-proton's breadcrumbs showed)
                                    for note in notes.iter().take(400) {
                                        tracing::warn!("  unfinished list {n} command: {}", note.0.chars().take(6000).collect::<String>());
                                    }
                                }
                                wait_long(self.event, "a host submission", std::time::Duration::from_secs(5));
                            }
                            // Without diagnostics: waited for in slices of 5 s,
                            // each slice the card has not finished said (a hung
                            // card was a silent freeze until the title's
                            // watchdog); a removed device or a wait past
                            // PALMLINE_CARD_WAIT_BOUND_S ends the run with a
                            // message ([`card_wait_check`]).
                            #[cfg(not(feature = "diagnostics"))]
                            {
                                let mut waited = std::time::Duration::ZERO;
                                loop {
                                    waited += std::time::Duration::from_secs(5);
                                    tracing::warn!(
                                        s = started.elapsed().as_secs(),
                                        submission = this_submission,
                                        lists = runs.len(),
                                        "host submission: not finished yet; still waiting for the card"
                                    );
                                    card_wait_check("a host submission", waited);
                                    match WaitSlice::from_win32(WaitForSingleObject(self.event, 5000)) {
                                        WaitSlice::Signaled => break,
                                        WaitSlice::TimedOut => {}
                                        WaitSlice::Failed(code) => wait_failed("a host submission", code),
                                    }
                                }
                            }
                            tracing::warn!(ms = started.elapsed().as_millis(), submission = this_submission, "host submission: finished after all");
                        }) {
                            wait_failed("a host submission", code);
                        }
                        stood(started);
                        working(true);
                    }
                    // Not sent, or sent and not waited for: what follows
                    // counts this submission finished, and what it retired
                    // is freed on that count, under lists that may run.
                    Err(e) => fail(format_args!("a synchronous submission could not be sent and waited for ({e})")),
                }
            }
            // With timing on each group is one of `runs` (and the compare
            // of copies in the card's memory, with the last): every
            // command's time on the card goes to the sums by pipeline.
            #[cfg(feature = "diagnostics")]
            if timing_on() {
                // SAFETY: a plain query.
                let frequency = unsafe { self.queues[crate::queues::GRAPHICS].GetTimestampFrequency() }.unwrap_or(1);
                let mut timed = 0.0;
                for (ms, op) in runs[i].slowest(frequency, usize::MAX) {
                    timed += ms;
                    crate::copystat::command_took(&op, ms);
                }
                // What the wait took past the timed commands.
                use crate::copystat::C;
                let outside = (started.elapsed().as_secs_f64() * 1e3 - timed).max(0.0);
                crate::copystat::add(C::TimedGroups, 1);
                crate::copystat::add(if i == 0 { C::TimedOutsideFirstUs } else { C::TimedOutsideUs }, (outside * 1e3) as u64);
                let notes = runs[i].notes.lock().unwrap_or_else(|e| e.into_inner()).len();
                crate::copystat::add(C::UntimedCommands, notes.saturating_sub(STAMPS as usize - 1) as u64);
            }
            // A submission of one list was never named here (`groups.len()
            // > 1` was the test): the two 50 ms lists of the gameplay
            // frame, each a submission of its own, printed nothing.
            #[cfg(feature = "diagnostics")]
            if timing_on() && started.elapsed() > std::time::Duration::from_millis(50) {
                // SAFETY: a plain query.
                let frequency = unsafe { self.queues[crate::queues::GRAPHICS].GetTimestampFrequency() }.unwrap_or(1);
                let commands = runs[i].notes.lock().unwrap_or_else(|e| e.into_inner()).len();
                tracing::debug!(ms = started.elapsed().as_millis(), commands, "host lists: a slow one (timing run)");
                for (ms, op) in runs[i].slowest(frequency, 6) {
                    tracing::debug!("  slow list command, {ms:.1} ms: {op}");
                }
            }
            let _ = (i, started);
        }
        let _ = &firsts;
        // A removed device ends the run here, before the submission counts
        // as finished: what it retired is freed and its results handed back
        // on that count. (Its fence reads u64::MAX then, which the event
        // wait above took as done.)
        if crate::host::removed_reason(&self.device).is_err()
            || !crate::completion::fence_reached(&self.fences[crate::queues::GRAPHICS], submitted[crate::queues::GRAPHICS])
        {
            // Flights sent ahead were settled before this submission was
            // sent: the card stood in one of these lists.
            for (n, run) in runs.iter().enumerate() {
                let pipelines = run.pipelines.lock().unwrap_or_else(|e| e.into_inner()).clone();
                tracing::error!("the submission at the removal, list {n} of {}: pipelines {pipelines:?}", runs.len());
            }
            fail_after(format!("host GPU device removed after a submission of {} lists", runs.len()), Some(runs));
        }
        crate::cardzones::layers_unread();
        FINISHED.store(this_submission, Ordering::SeqCst);
        let gpu = prepared.elapsed();
        SUBMISSION_US[0].fetch_add((prepared - started).as_micros() as u64, Ordering::Relaxed);
        SUBMISSION_US[1].fetch_add(gpu.as_micros() as u64, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        crate::copystat::card_waited(gpu.as_micros() as u64, || {
            let pipelines: std::collections::BTreeSet<String> = runs
                .iter()
                .flat_map(|l| l.pipelines.lock().unwrap_or_else(|e| e.into_inner()).clone())
                .collect();
            let text = format!("{} lists, pipelines {pipelines:?}", runs.len());
            text.chars().take(1200).collect()
        });
        // The host resets a device whose submission runs for about 2 s.
        if gpu > std::time::Duration::from_millis(250) {
            let pipelines: std::collections::BTreeSet<String> = runs
                .iter()
                .flat_map(|l| l.pipelines.lock().unwrap_or_else(|e| e.into_inner()).clone())
                .collect();
            tracing::warn!(ms = gpu.as_millis(), lists = runs.len(), ?pipelines, "host submission: slow, over 250 ms");
        }
        submitting(3, runs.len());
        crate::vmcalls::set(crate::vmcalls::Phase::Back);
        // What shaders wrote goes back before the bottom-of-pipe writes,
        // which tell the title the GPU is done; each range once per
        // submission, however many dispatches declared it (the world's
        // passes declare the same big ranges dozens of times).
        let copying = std::time::Instant::now();
        // For copies in the card's memory the compare has run there: the
        // pieces that differ are fetched and merged.
        if let Some(card) = &card {
            self.card_back(card, &mut submitted, &mut std::collections::HashSet::new());
        }
        hand_back(&back);
        if let Some(card) = card {
            self.card_done(card);
        }
        #[cfg(feature = "diagnostics")]
        if !back.is_empty() {
            crate::copystat::add(crate::copystat::C::BackSubmissions, 1);
        }
        // Nothing of this submission goes back to the title: no range of
        // shader writes, no value written when it is done. The wait for
        // such a one is only for order and for what the card still holds.
        #[cfg(feature = "diagnostics")]
        if back.is_empty() && runs.iter().all(|l| l.deferred().writes.is_empty()) {
            use crate::copystat::{C, add};
            add(C::NothingBack, 1);
            add(C::NothingBackUs, gpu.as_micros() as u64);
        }
        COPY_BACK[0].fetch_add(copying.elapsed().as_micros() as u64, Ordering::Relaxed);
        for list in runs {
            // Read backs first: a value written at the bottom of the pipe
            // may be what tells the title that they are there.
            read_backs(list);
            for &(at, what, bytes) in &list.deferred().writes {
                what.write(at as *mut u8, bytes);
            }
        }
        self.log_messages();
        submitting(0, 0);
        #[cfg(feature = "diagnostics")]
        crate::copystat::submission_ends(lock, before);
        // With the relay: nothing is in the air now, so no fetch still to
        // be merged is older than the sends to card copies so far, and
        // their notes can go.
        if crate::host::late() {
            crate::shadow::relay_fetched(*QUEUE_ORDER.lock().unwrap_or_else(|e| e.into_inner()));
        }
        // What waited for this submission goes before the caller hears that the
        // submission is done.
        bury(this_submission);
        working(was_working);
        None
    }

    /// [`Host::removal_data`] for a thread that finds the removal outside a
    /// submission (`failure::fail`): the lists are those of the flights
    /// still in the line, so that a list that stopped is matched to its
    /// markers. Without them every list read `None` and every command
    /// `no marker`. It does not wait if another thread holds the line (or
    /// this one does): no list is named then.
    pub(super) fn removal_data_in_line(&self) -> String {
        let line = match super::landing::LINE.try_lock() {
            Ok(line) => Some(line),
            Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        };
        let flights = line.as_deref().map(super::mapped::flights_of).unwrap_or_default();
        let runs: Vec<&HostList> = flights
            .iter()
            .flat_map(|f| f.order.iter().filter_map(|&i| f.lists.get(i).map(crate::list::Detached::host)))
            .collect();
        self.removal_data(&runs)
    }

    /// With `PALMLINE_D3D12_DRED`: the faulting address and the allocations
    /// it lies in (by the names we give them) or the title memory copy just
    /// below it; for each list that did not finish, the command it stopped
    /// at and what the draws and dispatches in flight there run (the whole
    /// command in a diagnostics build, the program in one without; or, in
    /// lists that never started, the pipelines they bind).
    pub(super) fn removal_data(&self, runs: &[&HostList]) -> String {
        let Ok(dred) = self.device.cast::<ID3D12DeviceRemovedExtendedData1>() else {
            // vkd3d-proton has only the settings, as stubs: no data.
            return if dred_any() { "; no device-removed data from this D3D12".to_owned() } else { String::new() };
        };
        let mut text = String::new();
        let mut fault_va = None;
        // SAFETY: the outputs are the runtime's, valid while the device
        // lives; nodes are walked as linked, histories have their counts.
        unsafe {
            // A failed operation or a fence at its maximum can come before
            // both the removal reason and the runtime's DRED outputs: an
            // empty pair is asked for once more.
            let mut fault = dred.GetPageFaultAllocationOutput1();
            let mut crumbs = dred.GetAutoBreadcrumbsOutput();
            let has_fault = fault.as_ref().is_ok_and(|f| f.PageFaultVA != 0);
            let has_lists = crumbs.as_ref().is_ok_and(|c| !c.pHeadAutoBreadcrumbNode.is_null());
            if dred_any() && !has_fault && !has_lists {
                std::thread::sleep(std::time::Duration::from_millis(25));
                fault = dred.GetPageFaultAllocationOutput1();
                crumbs = dred.GetAutoBreadcrumbsOutput();
                text.push_str("; DRED retried after empty initial results");
            }
            if let Ok(fault) = fault
                && fault.PageFaultVA != 0
            {
                let raw = fault.PageFaultVA;
                // What we name is matched against the address the GPU used:
                // Intel's runtime hands it back cut to 48 bits.
                let va = sign_extended_fault(raw).unwrap_or(raw);
                fault_va = Some(va);
                text.push_str(&format!("; page fault at {raw:#x}"));
                if va != raw {
                    text.push_str(&format!(
                        " (read as {va:#x}: the runtime gave the address without its sign-extended top 16 bits)"
                    ));
                }
                for (what, head) in [
                    ("inside", fault.pHeadExistingAllocationNode),
                    ("inside freed", fault.pHeadRecentFreedAllocationNode),
                ] {
                    let mut names = Vec::new();
                    let mut node = head;
                    while let Some(n) = node.as_ref()
                        && names.len() < 8
                    {
                        let name = if n.ObjectNameW.is_null() {
                            "unnamed".to_owned()
                        } else {
                            n.ObjectNameW.to_string().unwrap_or_default()
                        };
                        names.push(format!("{name} (type {})", n.AllocationType.0));
                        node = n.pNext;
                    }
                    if !names.is_empty() {
                        text.push_str(&format!("; {what} {names:?}"));
                    }
                }
                text.push_str(&crate::shadow::near(va));
                text.push_str(&crate::descriptor::host::near_heaps(va));
            }
            // The plain output: the extended one (with marker texts) came
            // back without stopped lists on this host.
            let crumbs = match crumbs {
                Ok(crumbs) => crumbs,
                // Without the settings the runtime answers DXGI_ERROR_UNSUPPORTED
                // (0x887A0004), which reads like the removal's reason: it is not.
                Err(_) if dred_hw() => {
                    text.push_str("; no breadcrumbs: PALMLINE_D3D12_DRED=hw records page faults only");
                    return text;
                }
                Err(_) if !dred_on() => {
                    text.push_str(
                        "; no breadcrumbs: device-removed data is off (PALMLINE_D3D12_DRED=1 records the command \
                         each list stopped at and the faulting address)",
                    );
                    return text;
                }
                Err(e) => {
                    text.push_str(&format!("; no breadcrumbs ({e})"));
                    return text;
                }
            };
            // Every list's progress (done/count), in the runtime's order.
            let mut progress = Vec::new();
            let mut node = crumbs.pHeadAutoBreadcrumbNode;
            while let Some(p) = node.as_ref() {
                let done = p.pLastBreadcrumbValue.as_ref().copied().unwrap_or(0);
                let ours = p.pCommandList.as_ref().map(|l| l.as_raw());
                let index = runs.iter().position(|r| Some(r.list.as_raw()) == ours);
                progress.push(format!("{done}/{} {index:?}", p.BreadcrumbCount));
                node = p.pNext;
            }
            text.push_str(&breadcrumb_progress(&progress, fault_va));
            let mut plain = crumbs.pHeadAutoBreadcrumbNode;
            while let Some(p) = plain.as_ref() {
                let done = p.pLastBreadcrumbValue.as_ref().copied().unwrap_or(0);
                if done < p.BreadcrumbCount && !p.pCommandHistory.is_null() {
                    let history =
                        std::slice::from_raw_parts(p.pCommandHistory, p.BreadcrumbCount as usize);
                    text.push_str(&format!(
                        "; a list stopped at command {done} of {} (op {})",
                        p.BreadcrumbCount, history[done as usize].0
                    ));
                    let list = p.pCommandList.as_ref().map(|l| l.as_raw());
                    let run = runs.iter().find(|r| Some(r.list.as_raw()) == list);
                    // The k-th marker command is the k-th note.
                    let markers: Vec<(u32, String)> = run.map_or_else(Vec::new, |r| {
                        let notes = r.notes.lock().unwrap_or_else(|e| e.into_inner());
                        history
                            .iter()
                            .enumerate()
                            .filter(|(_, op)| **op == D3D12_AUTO_BREADCRUMB_OP_SETMARKER)
                            .zip(notes.iter())
                            .map(|((at, _), (note, range))| {
                                let place = fault_va.zip(*range).map(|(va, r)| fault_in(va, r));
                                (at as u32, format!("{note}{}", place.unwrap_or_default()))
                            })
                            .collect()
                    });
                    if done > 0 {
                        text.push_str(&in_flight(history, &markers, done as usize));
                    } else if let Some(r) = run {
                        let pipelines = r.pipelines.lock().unwrap_or_else(|e| e.into_inner());
                        text.push_str(&format!(", its pipelines {pipelines:?}"));
                    }
                }
                plain = p.pNext;
            }
        }
        text
    }
}

/// The right to sweep ([`Host::sweep`]): `None` while another thread holds
/// it, so a submission goes on without waiting for that sweep.
fn try_enter_sweep(flag: &std::sync::atomic::AtomicBool) -> Option<SweepGuard<'_>> {
    if flag.swap(true, Ordering::Acquire) {
        None
    } else {
        Some(SweepGuard(flag))
    }
}

/// Holds the right to sweep; gives it back when dropped, also on a panic.
struct SweepGuard<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for SweepGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Serializes tests that touch the process-wide retirement queue and the
/// submission counts it goes by: `execute_own_retirement_tests` asserts exact
/// queue lengths, and a GPU test that replaces a slot's resource retires one.
#[cfg(test)]
pub(crate) fn test_retirement_lock() -> std::sync::MutexGuard<'static, ()> {
    execute_own_retirement_tests::LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
pub(super) mod execute_own_retirement_tests {
    use crate::host::notes::removal_context;
    use super::super::landing::SWEEP_SETTLE_MS;
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier, Mutex};
    use std::time::{Duration, Instant};

    use super::*;
    use super::super::*;

    pub(super) static LOCK: Mutex<()> = Mutex::new(());

    pub(crate) struct StateGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        started: u64,
        finished: u64,
        registering: u64,
        retired_contiguous: u64,
    }

    impl StateGuard {
        fn clear_thread_hooks() {
            ENTER_SUBMIT_GUARD_HOOK.with(|slot| {
                let _ = slot.take();
            });
            RETIRE_ENTRY_HOOK.with(|slot| {
                let _ = slot.take();
            });
            RETIRE_AFTER_ZERO_REG_HOOK.with(|slot| {
                let _ = slot.take();
            });
        }

        pub(crate) fn enter(started: u64, finished: u64) -> Self {
            let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            Self::clear_thread_hooks();
            let prev_started = STARTED.swap(started, Ordering::SeqCst);
            let prev_finished = FINISHED.swap(finished, Ordering::SeqCst);
            let prev_registering = REGISTERING.swap(0, Ordering::SeqCst);
            let retired_contiguous = {
                let mut win = SUBMIT_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
                let prev = win.retired_contiguous;
                win.retired_contiguous = 0;
                win.retired_out_of_order.clear();
                win.active.clear();
                win.pending_retired.clear();
                win.pending_release.clear();
                prev
            };
            {
                let mut retired = RETIRED.lock().unwrap_or_else(|e| e.into_inner());
                let mut release = RETIRED_RELEASE.lock().unwrap_or_else(|e| e.into_inner());
                retired.clear();
                release.clear();
                RETIRED_QUEUED.store(0, Ordering::SeqCst);
            }
            Self {
                _lock: lock,
                started: prev_started,
                finished: prev_finished,
                registering: prev_registering,
                retired_contiguous,
            }
        }
    }

    impl Drop for StateGuard {
        fn drop(&mut self) {
            Self::clear_thread_hooks();
            {
                let mut retired = RETIRED.lock().unwrap_or_else(|e| e.into_inner());
                let mut release = RETIRED_RELEASE.lock().unwrap_or_else(|e| e.into_inner());
                retired.clear();
                release.clear();
                RETIRED_QUEUED.store(0, Ordering::SeqCst);
            }
            {
                let mut win = SUBMIT_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
                win.active.clear();
                win.retired_out_of_order.clear();
                win.pending_retired.clear();
                win.pending_release.clear();
                win.retired_contiguous = self.retired_contiguous;
            }
            REGISTERING.store(self.registering, Ordering::SeqCst);
            STARTED.store(self.started, Ordering::SeqCst);
            FINISHED.store(self.finished, Ordering::SeqCst);
        }
    }

    pub(crate) struct FlagOnDrop(pub(crate) Arc<AtomicBool>);
    impl Drop for FlagOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    pub(crate) fn wait_for_flag(flag: &AtomicBool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !flag.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::yield_now();
        }
        true
    }

    #[test]
    fn execute_own_active_guard_defers_retire_until_submission_finishes() {
        let _state = StateGuard::enter(10, 10);

        // Idle: immediate drop when no submit/execute_own is active and STARTED <= FINISHED.
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
        let idle = Arc::new(AtomicBool::new(false));
        retire(FlagOnDrop(idle.clone()));
        assert!(idle.load(Ordering::SeqCst));

        // Simulate `execute_own` active before `STARTED` advances (`started == finished == 10`).
        let retired = Arc::new(AtomicBool::new(false));
        let retired_release = Arc::new(AtomicBool::new(false));
        let guard = enter_submit_guard();
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 1);

        retire(FlagOnDrop(retired.clone()));
        retire_release(64, FlagOnDrop(retired_release.clone()));
        assert!(!retired.load(Ordering::SeqCst));
        assert!(!retired_release.load(Ordering::SeqCst));
        assert!(removal_context().contains("retirement entries queued for numbered submissions now 0;"));

        // Advancing `STARTED` to 11 drains pending items and stamps them 11.
        assert_eq!(guard.advance_started(), 11);
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
        assert!(removal_context().contains("retirement entries queued for numbered submissions now 2;"));

        // `bury(10)` must keep items stamped for submission 11; `bury(11)` drops them.
        bury(10);
        assert!(!retired.load(Ordering::SeqCst));
        assert!(!retired_release.load(Ordering::SeqCst));

        FINISHED.store(11, Ordering::SeqCst);
        bury(11);
        assert!(retired.load(Ordering::SeqCst));
        assert!(wait_for_flag(&retired_release));
        assert!(removal_context().contains("retirement entries queued for numbered submissions now 0;"));

        // Unwind inside guarded scope releases pending items without stranding when idle.
        let unwound = Arc::new(AtomicBool::new(false));
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = enter_submit_guard();
            assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 1);
            retire(FlagOnDrop(unwound.clone()));
            panic!("simulated unwind before STARTED");
        }));
        assert!(panicked.is_err());
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
        assert!(unwound.load(Ordering::SeqCst));
    }

    #[test]
    fn execute_own_active_guard_concurrent_retire_in_pre_started_window() {
        let _state = StateGuard::enter(20, 20);
        let entered_window = Arc::new(Barrier::new(2));
        let retired_queued = Arc::new(Barrier::new(2));
        let retired = Arc::new(AtomicBool::new(false));
        let retired_release = Arc::new(AtomicBool::new(false));

        let submitter = {
            let entered_window = Arc::clone(&entered_window);
            let retired_queued = Arc::clone(&retired_queued);
            std::thread::spawn(move || {
                let guard = enter_submit_guard();
                entered_window.wait();
                retired_queued.wait();
                assert_eq!(guard.advance_started(), 21);
            })
        };

        entered_window.wait();
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 1);
        retire(FlagOnDrop(retired.clone()));
        retire_release(128, FlagOnDrop(retired_release.clone()));
        assert!(!retired.load(Ordering::SeqCst));
        assert!(!retired_release.load(Ordering::SeqCst));
        retired_queued.wait();
        submitter.join().unwrap();

        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
        assert_eq!(STARTED.load(Ordering::SeqCst), 21);

        bury(20);
        assert!(!retired.load(Ordering::SeqCst));
        assert!(!retired_release.load(Ordering::SeqCst));

        FINISHED.store(21, Ordering::SeqCst);
        bury(21);
        assert!(retired.load(Ordering::SeqCst));
        assert!(wait_for_flag(&retired_release));
    }

    #[test]
    fn execute_own_active_guard_covers_multiple_concurrent_submitters_and_barging() {
        let _state = StateGuard::enter(30, 30);
        let both_entered = Arc::new(Barrier::new(3));
        let release_t1 = Arc::new(Barrier::new(2));
        let release_t2 = Arc::new(Barrier::new(2));
        let retired = Arc::new(AtomicBool::new(false));
        let retired_release = Arc::new(AtomicBool::new(false));

        let t1 = {
            let both_entered = Arc::clone(&both_entered);
            let release_t1 = Arc::clone(&release_t1);
            std::thread::spawn(move || {
                let g1 = enter_submit_guard();
                both_entered.wait();
                release_t1.wait();
                assert_eq!(g1.advance_started(), 32);
            })
        };
        let t2 = {
            let both_entered = Arc::clone(&both_entered);
            let release_t2 = Arc::clone(&release_t2);
            std::thread::spawn(move || {
                let g2 = enter_submit_guard();
                both_entered.wait();
                release_t2.wait();
                assert_eq!(g2.advance_started(), 33);
            })
        };

        both_entered.wait();
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 2);
        retire(FlagOnDrop(retired.clone()));
        retire_release(128, FlagOnDrop(retired_release.clone()));
        assert!(!retired.load(Ordering::SeqCst));
        assert!(!retired_release.load(Ordering::SeqCst));

        // Third submitter enters AFTER retire and barges ahead to claim submission 31 first.
        let barger = enter_submit_guard();
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 3);
        assert_eq!(barger.advance_started(), 31);
        FINISHED.store(31, Ordering::SeqCst);
        bury(31);
        assert!(!retired.load(Ordering::SeqCst));
        assert!(!retired_release.load(Ordering::SeqCst));

        // T1 advances to 32 while T2 is still pre-STARTED; objects remain protected through 32.
        release_t1.wait();
        t1.join().unwrap();
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 1);
        FINISHED.store(32, Ordering::SeqCst);
        bury(32);
        assert!(!retired.load(Ordering::SeqCst));
        assert!(!retired_release.load(Ordering::SeqCst));

        // T2 finally claims 33; pending items stamp at 33 and survive until 33 completes.
        release_t2.wait();
        t2.join().unwrap();
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
        assert_eq!(STARTED.load(Ordering::SeqCst), 33);
        bury(32);
        assert!(!retired.load(Ordering::SeqCst));
        assert!(!retired_release.load(Ordering::SeqCst));

        FINISHED.store(33, Ordering::SeqCst);
        bury(33);
        assert!(retired.load(Ordering::SeqCst));
        assert!(wait_for_flag(&retired_release));
    }

    #[test]
    fn execute_own_retire_synchronizes_with_mid_registration_guard_entry() {
        fn check_mid_registration_window(
            base: u64,
            stage: GuardHookStage,
            do_retire: impl FnOnce(FlagOnDrop),
        ) {
            let _state = StateGuard::enter(base, base);
            let guard_paused = Arc::new(Barrier::new(2));
            let retire_entered = Arc::new(Barrier::new(2));
            let guard_ready = Arc::new(Barrier::new(2));
            let before_advance = Arc::new(Barrier::new(2));
            let dropped = Arc::new(AtomicBool::new(false));

            let submitter = {
                let guard_paused = Arc::clone(&guard_paused);
                let retire_entered = Arc::clone(&retire_entered);
                let guard_ready = Arc::clone(&guard_ready);
                let before_advance = Arc::clone(&before_advance);
                std::thread::spawn(move || {
                    ENTER_SUBMIT_GUARD_HOOK.with(|slot| {
                        slot.set(Some((
                            stage,
                            Box::new(move || {
                                assert_eq!(registering_count(), 1);
                                if stage == GuardHookStage::BeforeLock {
                                    assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
                                }
                                guard_paused.wait();
                                retire_entered.wait();
                                for _ in 0..64 {
                                    std::thread::yield_now();
                                }
                            }),
                        )));
                    });
                    let guard = enter_submit_guard();
                    guard_ready.wait();
                    before_advance.wait();
                    assert_eq!(guard.advance_started(), base + 1);
                })
            };

            guard_paused.wait();
            assert!(try_enter_idle_retire_gate().is_none());
            RETIRE_ENTRY_HOOK.with(|slot| {
                slot.set(Some(Box::new(move || {
                    assert!(try_enter_idle_retire_gate().is_none());
                    retire_entered.wait();
                })));
            });

            do_retire(FlagOnDrop(Arc::clone(&dropped)));
            assert!(!dropped.load(Ordering::SeqCst));
            guard_ready.wait();
            assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 1);
            assert_eq!(retired_waiting(), 1);

            before_advance.wait();
            submitter.join().unwrap();

            assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
            assert_eq!(STARTED.load(Ordering::SeqCst), base + 1);
            bury(base);
            assert!(!dropped.load(Ordering::SeqCst));

            FINISHED.store(base + 1, Ordering::SeqCst);
            bury(base + 1);
            assert!(wait_for_flag(&dropped));
            assert_eq!(retired_waiting(), 0);
        }

        for (i, stage) in [
            GuardHookStage::BeforeLock,
            GuardHookStage::AfterLock,
            GuardHookStage::AfterActivePush,
        ]
        .into_iter()
        .enumerate()
        {
            let base = 40 + (i as u64) * 20;
            check_mid_registration_window(base, stage, retire);
            check_mid_registration_window(base + 10, stage, |item| retire_release(128, item));
        }
    }

    #[test]
    fn idle_fast_path_is_genuinely_lock_free_when_mutexes_are_held() {
        let _state = StateGuard::enter(120, 120);
        {
            let gate = try_enter_idle_retire_gate();
            assert!(gate.is_some());
            assert_eq!(retire_gate_depth(), 1);
        }
        assert_eq!(retire_gate_depth(), 0);
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);

        let all_locked = Arc::new(Barrier::new(2));
        let release_all_locks = Arc::new(Barrier::new(2));

        let holder = {
            let all_locked = Arc::clone(&all_locked);
            let release_all_locks = Arc::clone(&release_all_locks);
            std::thread::spawn(move || {
                let win = SUBMIT_WINDOW.lock().unwrap();
                let retired = RETIRED.lock().unwrap();
                let release = RETIRED_RELEASE.lock().unwrap();
                all_locked.wait();
                release_all_locks.wait();
                drop((release, retired, win));
            })
        };

        all_locked.wait();

        // `retire`, `retire_release`, and `retired_waiting` must all complete
        // without locking `SUBMIT_WINDOW`, `RETIRED`, or `RETIRED_RELEASE` when
        // truly idle (all three mutexes are currently held by `holder`).
        let dropped_retired = Arc::new(AtomicBool::new(false));
        let dropped_release = Arc::new(AtomicBool::new(false));
        retire(FlagOnDrop(Arc::clone(&dropped_retired)));
        retire_release(64, FlagOnDrop(Arc::clone(&dropped_release)));
        assert!(dropped_retired.load(Ordering::SeqCst));
        assert!(dropped_release.load(Ordering::SeqCst));
        assert_eq!(retire_gate_depth(), 0);
        assert_eq!(retired_waiting(), 0);
        {
            // Holding an idle retire gate must not cause `retired_waiting()` to
            // fall back to locking `SUBMIT_WINDOW` / `RETIRED` / `RETIRED_RELEASE`.
            let _gate = try_enter_idle_retire_gate().expect("idle gate should enter");
            assert_eq!(retire_gate_depth(), 1);
            assert_eq!(retired_waiting(), 0);
        }
        assert_eq!(retire_gate_depth(), 0);

        release_all_locks.wait();
        holder.join().unwrap();

        // When an item IS queued in `RETIRED` (not truly idle) while no submitter
        // is registering, `retired_waiting` must NOT falsely return `0` and must
        // still avoid locking `SUBMIT_WINDOW`.
        STARTED.store(121, Ordering::SeqCst);
        let queued = Arc::new(AtomicBool::new(false));
        retire(FlagOnDrop(Arc::clone(&queued)));
        assert!(!queued.load(Ordering::SeqCst));

        let win_locked = Arc::new(Barrier::new(2));
        let release_win = Arc::new(Barrier::new(2));
        let win_holder = {
            let win_locked = Arc::clone(&win_locked);
            let release_win = Arc::clone(&release_win);
            std::thread::spawn(move || {
                let _win = SUBMIT_WINDOW.lock().unwrap();
                win_locked.wait();
                release_win.wait();
            })
        };
        win_locked.wait();
        assert_eq!(retired_waiting(), 1);
        release_win.wait();
        win_holder.join().unwrap();

        FINISHED.store(121, Ordering::SeqCst);
        bury(121);
        assert!(queued.load(Ordering::SeqCst));
        assert_eq!(retired_waiting(), 0);
    }

    #[test]
    fn concurrent_submit_registration_and_retire_stress_never_drops_early() {
        const MAX_RETIRES: usize = 6000;

        struct DropClearsAlive {
            idx: usize,
            alive: Arc<Vec<AtomicBool>>,
        }
        impl Drop for DropClearsAlive {
            fn drop(&mut self) {
                self.alive[self.idx].store(false, Ordering::SeqCst);
            }
        }

        let _state = StateGuard::enter(200, 200);
        let premature = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(
            (0..=MAX_RETIRES)
                .map(|_| AtomicBool::new(true))
                .collect::<Vec<_>>(),
        );
        let current_slot = Arc::new(AtomicUsize::new(0));
        let start = Arc::new(Barrier::new(4));
        let done = Arc::new(AtomicBool::new(false));
        let completions = Arc::new(Mutex::new((200u64, BTreeSet::<u64>::new())));

        let mut handles = Vec::new();
        for s in 0..2usize {
            let start = Arc::clone(&start);
            let alive = Arc::clone(&alive);
            let current_slot = Arc::clone(&current_slot);
            let premature = Arc::clone(&premature);
            let completions = Arc::clone(&completions);
            handles.push(std::thread::spawn(move || {
                start.wait();
                for step in 0..1200u32 {
                    let early_observed = Arc::new(AtomicUsize::new(MAX_RETIRES));
                    let mode = (step as usize + s) & 3;
                    if mode == 1 || mode == 2 {
                        let stage = if mode == 1 {
                            GuardHookStage::BeforeLock
                        } else {
                            GuardHookStage::AfterLock
                        };
                        let current_slot = Arc::clone(&current_slot);
                        let early_observed = Arc::clone(&early_observed);
                        ENTER_SUBMIT_GUARD_HOOK.with(|slot| {
                            slot.set(Some((
                                stage,
                                Box::new(move || {
                                    early_observed
                                        .store(current_slot.load(Ordering::SeqCst), Ordering::SeqCst);
                                    std::thread::yield_now();
                                }),
                            )));
                        });
                    }

                    let guard = enter_submit_guard();
                    let early_idx = early_observed.load(Ordering::SeqCst);
                    let pre_started_idx = current_slot.load(Ordering::SeqCst);
                    if !alive[early_idx].load(Ordering::SeqCst)
                        || !alive[pre_started_idx].load(Ordering::SeqCst)
                    {
                        premature.store(true, Ordering::SeqCst);
                    }
                    if step & 7 == 0 {
                        std::thread::yield_now();
                    }
                    if !alive[early_idx].load(Ordering::SeqCst)
                        || !alive[pre_started_idx].load(Ordering::SeqCst)
                    {
                        premature.store(true, Ordering::SeqCst);
                    }

                    let number = guard.advance_started();
                    if step & 3 == 0 {
                        std::thread::yield_now();
                    }

                    {
                        let mut comp = completions.lock().unwrap();
                        // `number` has not been marked completed yet, so `FINISHED < number`
                        // holds strictly here; neither `early_idx` nor `pre_started_idx`
                        // may have been dropped yet.
                        assert!(FINISHED.load(Ordering::SeqCst) < number);
                        if !alive[early_idx].load(Ordering::SeqCst)
                            || !alive[pre_started_idx].load(Ordering::SeqCst)
                        {
                            premature.store(true, Ordering::SeqCst);
                        }
                        let (settled, pending_set) = &mut *comp;
                        pending_set.insert(number);
                        loop {
                            let next = *settled + 1;
                            if !pending_set.remove(&next) {
                                break;
                            }
                            *settled = next;
                            FINISHED.store(next, Ordering::SeqCst);
                            bury(next);
                        }
                    }

                    // Periodically pause briefly when caught up so `try_enter_idle_retire_gate`
                    // and `retired_waiting` exercise the idle lock-free path under contention.
                    if step & 15 == 0 {
                        std::thread::yield_now();
                    }
                }
            }));
        }

        for r in 0..2usize {
            let start = Arc::clone(&start);
            let done = Arc::clone(&done);
            let alive = Arc::clone(&alive);
            let current_slot = Arc::clone(&current_slot);
            handles.push(std::thread::spawn(move || {
                start.wait();
                let mut iter = 0u64;
                loop {
                    let claimed =
                        current_slot.try_update(Ordering::SeqCst, Ordering::SeqCst, |cur| {
                            if cur < MAX_RETIRES && (!done.load(Ordering::Relaxed) || cur < 400) {
                                Some(cur + 1)
                            } else {
                                None
                            }
                        });
                    let Ok(idx) = claimed else {
                        if done.load(Ordering::Relaxed) || current_slot.load(Ordering::Relaxed) >= MAX_RETIRES {
                            break;
                        }
                        std::thread::yield_now();
                        continue;
                    };
                    let item = DropClearsAlive {
                        idx,
                        alive: Arc::clone(&alive),
                    };
                    if (iter + r as u64) & 1 == 0 {
                        retire(item);
                    } else {
                        retire_release(32, item);
                    }
                    if iter & 15 == 0 {
                        let _ = retired_waiting();
                    }
                    iter += 1;
                }
            }));
        }

        for h in handles.drain(..2) {
            h.join().unwrap();
        }
        done.store(true, Ordering::SeqCst);
        for h in handles {
            h.join().unwrap();
        }

        let final_started = STARTED.load(Ordering::SeqCst);
        FINISHED.store(final_started, Ordering::SeqCst);
        bury(final_started);

        let retired_total = current_slot.load(Ordering::SeqCst);
        assert!(retired_total >= 400);
        for flag in alive.iter().take(retired_total) {
            assert!(wait_for_cleared(flag), "retired object remained stranded after final bury");
        }
        assert!(alive[MAX_RETIRES].load(Ordering::SeqCst));

        assert!(
            !premature.load(Ordering::SeqCst),
            "retired object dropped before concurrent submission finished"
        );
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
        assert_eq!(registering_count(), 0);
        assert_eq!(retire_gate_depth(), 0);
        assert_eq!(retired_waiting(), 0);
    }

    #[test]
    fn retire_defers_when_submitter_enters_after_zero_registering_observation() {
        fn check_after_zero_reg_race(
            base: u64,
            do_retire: impl FnOnce(FlagOnDrop) + Send + 'static,
        ) {
            let _state = StateGuard::enter(base, base);
            let zero_reg_observed = Arc::new(Barrier::new(2));
            let submitter_registered = Arc::new(Barrier::new(2));
            let before_advance = Arc::new(Barrier::new(2));
            let dropped = Arc::new(AtomicBool::new(false));

            let retirer = {
                let zero_reg_observed = Arc::clone(&zero_reg_observed);
                let submitter_registered = Arc::clone(&submitter_registered);
                let dropped = Arc::clone(&dropped);
                std::thread::spawn(move || {
                    RETIRE_AFTER_ZERO_REG_HOOK.with(|slot| {
                        slot.set(Some(Box::new(move || {
                            assert_eq!(registering_count(), 0);
                            assert_eq!(retire_gate_depth(), 0);
                            zero_reg_observed.wait();
                            submitter_registered.wait();
                        })));
                    });
                    do_retire(FlagOnDrop(dropped));
                })
            };

            // Pause retiring thread strictly after observing `reg_count == 0` and before its CAS.
            zero_reg_observed.wait();

            let submitter = {
                let submitter_registered = Arc::clone(&submitter_registered);
                let before_advance = Arc::clone(&before_advance);
                std::thread::spawn(move || {
                    let guard = enter_submit_guard();
                    assert_eq!(registering_count(), 1);
                    assert_eq!(retire_gate_depth(), 0);
                    submitter_registered.wait();
                    before_advance.wait();
                    assert_eq!(guard.advance_started(), base + 1);
                })
            };

            // Retirer resumes, loses its gate CAS against the new submitter, and defers.
            retirer.join().unwrap();
            assert!(!dropped.load(Ordering::SeqCst));
            assert_eq!(retire_gate_depth(), 0);
            assert_eq!(registering_count(), 1);
            assert_eq!(STARTED.load(Ordering::SeqCst), base);
            assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 1);
            assert_eq!(retired_waiting(), 1);

            before_advance.wait();
            submitter.join().unwrap();

            assert_eq!(STARTED.load(Ordering::SeqCst), base + 1);
            assert_eq!(registering_count(), 0);
            assert_eq!(retire_gate_depth(), 0);
            assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);

            bury(base);
            assert!(!dropped.load(Ordering::SeqCst));
            assert_eq!(retired_waiting(), 1);

            FINISHED.store(base + 1, Ordering::SeqCst);
            bury(base + 1);
            assert!(wait_for_flag(&dropped));
            assert_eq!(retired_waiting(), 0);
        }

        check_after_zero_reg_race(300, retire);
        check_after_zero_reg_race(310, |item| retire_release(128, item));

        // Also cover the case where the racing submitter completes `advance_started()`
        // (`reg_count` returns to 0 while `STARTED > FINISHED`) before the paused
        // retirer retries its gate CAS: the post-CAS `STARTED <= FINISHED` check must
        // roll back `IdleRetireGateGuard` and defer until `FINISHED` catches up.
        fn check_after_zero_reg_completed_submit_race(
            base: u64,
            do_retire: impl FnOnce(FlagOnDrop) + Send + 'static,
        ) {
            let _state = StateGuard::enter(base, base);
            let zero_reg_observed = Arc::new(Barrier::new(2));
            let submit_started = Arc::new(Barrier::new(2));
            let dropped = Arc::new(AtomicBool::new(false));

            let retirer = {
                let zero_reg_observed = Arc::clone(&zero_reg_observed);
                let submit_started = Arc::clone(&submit_started);
                let dropped = Arc::clone(&dropped);
                std::thread::spawn(move || {
                    RETIRE_AFTER_ZERO_REG_HOOK.with(|slot| {
                        slot.set(Some(Box::new(move || {
                            assert_eq!(registering_count(), 0);
                            assert_eq!(retire_gate_depth(), 0);
                            zero_reg_observed.wait();
                            submit_started.wait();
                        })));
                    });
                    do_retire(FlagOnDrop(dropped));
                })
            };

            zero_reg_observed.wait();

            let guard = enter_submit_guard();
            assert_eq!(guard.advance_started(), base + 1);
            assert_eq!(registering_count(), 0);
            assert_eq!(FINISHED.load(Ordering::SeqCst), base);

            submit_started.wait();
            retirer.join().unwrap();

            assert!(!dropped.load(Ordering::SeqCst));
            assert_eq!(retire_gate_depth(), 0);
            assert_eq!(registering_count(), 0);
            assert_eq!(retired_waiting(), 1);

            bury(base);
            assert!(!dropped.load(Ordering::SeqCst));

            FINISHED.store(base + 1, Ordering::SeqCst);
            bury(base + 1);
            assert!(wait_for_flag(&dropped));
            assert_eq!(retired_waiting(), 0);
        }

        check_after_zero_reg_completed_submit_race(312, retire);
        check_after_zero_reg_completed_submit_race(316, |item| retire_release(128, item));
    }

    #[test]
    fn submitter_honors_retire_gate_until_idle_drop_completes() {
        struct PauseInDrop {
            in_drop: Arc<Barrier>,
            release_drop: Arc<Barrier>,
            drop_done: Arc<AtomicBool>,
        }

        impl Drop for PauseInDrop {
            fn drop(&mut self) {
                assert_eq!(retire_gate_depth(), 1);
                self.in_drop.wait();
                self.release_drop.wait();
                self.drop_done.store(true, Ordering::SeqCst);
            }
        }

        fn check_gate_blocks_submitter(
            base: u64,
            do_retire: impl FnOnce(PauseInDrop) + Send + 'static,
        ) {
            let _state = StateGuard::enter(base, base);
            let in_drop = Arc::new(Barrier::new(2));
            let release_drop = Arc::new(Barrier::new(2));
            let blocked_on_gate = Arc::new(AtomicBool::new(false));
            let drop_done = Arc::new(AtomicBool::new(false));
            let submit_entered = Arc::new(AtomicBool::new(false));

            let retirer = {
                let in_drop = Arc::clone(&in_drop);
                let release_drop = Arc::clone(&release_drop);
                let drop_done = Arc::clone(&drop_done);
                std::thread::spawn(move || {
                    do_retire(PauseInDrop {
                        in_drop,
                        release_drop,
                        drop_done,
                    });
                })
            };

            in_drop.wait();
            assert_eq!(retire_gate_depth(), 1);
            assert!(!drop_done.load(Ordering::SeqCst));

            let submitter = {
                let blocked_on_gate = Arc::clone(&blocked_on_gate);
                let drop_done = Arc::clone(&drop_done);
                let submit_entered = Arc::clone(&submit_entered);
                std::thread::spawn(move || {
                    ENTER_SUBMIT_GUARD_HOOK.with(|slot| {
                        slot.set(Some((
                            GuardHookStage::BlockedOnRetireGate,
                            Box::new(move || {
                                blocked_on_gate.store(true, Ordering::SeqCst);
                            }),
                        )));
                    });
                    let guard = enter_submit_guard();
                    let saw_drop_done = drop_done.load(Ordering::SeqCst);
                    submit_entered.store(true, Ordering::SeqCst);
                    assert!(
                        saw_drop_done,
                        "enter_submit_guard returned before idle drop completed"
                    );
                    assert_eq!(retire_gate_depth(), 0);
                    assert_eq!(guard.advance_started(), base + 1);
                })
            };

            let deadline = Instant::now() + Duration::from_secs(2);
            while !blocked_on_gate.load(Ordering::SeqCst)
                && !submit_entered.load(Ordering::SeqCst)
            {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for submitter to reach retire gate"
                );
                std::thread::yield_now();
            }
            for _ in 0..128 {
                std::thread::yield_now();
            }
            let saw_blocked = blocked_on_gate.load(Ordering::SeqCst);
            let entered_early = submit_entered.load(Ordering::SeqCst);
            let drop_finished_early = drop_done.load(Ordering::SeqCst);
            let mid_reg_count = registering_count();
            let mid_gate_depth = retire_gate_depth();

            release_drop.wait();
            retirer.join().unwrap();
            submitter.join().unwrap();

            assert!(saw_blocked, "submitter did not observe active retire gate");
            assert!(!entered_early, "submitter entered while retire gate was held");
            assert!(!drop_finished_early);
            assert_eq!(mid_reg_count, 0);
            assert_eq!(mid_gate_depth, 1);

            assert!(drop_done.load(Ordering::SeqCst));
            assert!(submit_entered.load(Ordering::SeqCst));
            assert_eq!(STARTED.load(Ordering::SeqCst), base + 1);
            assert_eq!(registering_count(), 0);
            assert_eq!(retire_gate_depth(), 0);

            FINISHED.store(base + 1, Ordering::SeqCst);
            bury(base + 1);
            assert_eq!(retired_waiting(), 0);
        }

        check_gate_blocks_submitter(320, retire);
        check_gate_blocks_submitter(330, |item| retire_release(128, item));
    }

    #[test]
    fn reentrant_idle_retire_inside_drop_does_not_deadlock() {
        struct Leaf {
            expected_depth: usize,
            dropped: Arc<AtomicBool>,
        }

        impl Drop for Leaf {
            fn drop(&mut self) {
                assert_eq!(retire_gate_depth(), self.expected_depth);
                self.dropped.store(true, Ordering::SeqCst);
            }
        }

        struct InnerRetiresLeaf {
            inner_dropped: Arc<AtomicBool>,
            leaf_dropped: Arc<AtomicBool>,
        }

        impl Drop for InnerRetiresLeaf {
            fn drop(&mut self) {
                assert_eq!(retire_gate_depth(), 2);
                retire(Leaf {
                    expected_depth: 3,
                    dropped: Arc::clone(&self.leaf_dropped),
                });
                assert!(self.leaf_dropped.load(Ordering::SeqCst));
                assert_eq!(retire_gate_depth(), 2);
                self.inner_dropped.store(true, Ordering::SeqCst);
            }
        }

        struct OuterRetiresInner {
            outer_dropped: Arc<AtomicBool>,
            inner_dropped: Arc<AtomicBool>,
            leaf_dropped: Arc<AtomicBool>,
            release_leaf_dropped: Arc<AtomicBool>,
        }

        impl Drop for OuterRetiresInner {
            fn drop(&mut self) {
                assert_eq!(retire_gate_depth(), 1);
                retire(InnerRetiresLeaf {
                    inner_dropped: Arc::clone(&self.inner_dropped),
                    leaf_dropped: Arc::clone(&self.leaf_dropped),
                });
                assert!(self.inner_dropped.load(Ordering::SeqCst));
                assert_eq!(retire_gate_depth(), 1);

                retire_release(
                    64,
                    Leaf {
                        expected_depth: 2,
                        dropped: Arc::clone(&self.release_leaf_dropped),
                    },
                );
                assert!(self.release_leaf_dropped.load(Ordering::SeqCst));
                assert_eq!(retire_gate_depth(), 1);
                self.outer_dropped.store(true, Ordering::SeqCst);
            }
        }

        let _state = StateGuard::enter(340, 340);
        let all_locked = Arc::new(Barrier::new(2));
        let release_all_locks = Arc::new(Barrier::new(2));
        let holder = {
            let all_locked = Arc::clone(&all_locked);
            let release_all_locks = Arc::clone(&release_all_locks);
            std::thread::spawn(move || {
                let win = SUBMIT_WINDOW.lock().unwrap();
                let retired = RETIRED.lock().unwrap();
                let release = RETIRED_RELEASE.lock().unwrap();
                all_locked.wait();
                release_all_locks.wait();
                drop((release, retired, win));
            })
        };
        all_locked.wait();

        let outer_dropped = Arc::new(AtomicBool::new(false));
        let inner_dropped = Arc::new(AtomicBool::new(false));
        let leaf_dropped = Arc::new(AtomicBool::new(false));
        let release_leaf_dropped = Arc::new(AtomicBool::new(false));

        retire(OuterRetiresInner {
            outer_dropped: Arc::clone(&outer_dropped),
            inner_dropped: Arc::clone(&inner_dropped),
            leaf_dropped: Arc::clone(&leaf_dropped),
            release_leaf_dropped: Arc::clone(&release_leaf_dropped),
        });

        assert!(outer_dropped.load(Ordering::SeqCst));
        assert!(inner_dropped.load(Ordering::SeqCst));
        assert!(leaf_dropped.load(Ordering::SeqCst));
        assert!(release_leaf_dropped.load(Ordering::SeqCst));
        assert_eq!(retire_gate_depth(), 0);
        assert_eq!(registering_count(), 0);
        assert_eq!(retired_waiting(), 0);

        release_all_locks.wait();
        holder.join().unwrap();

        // Panic inside an idle `Drop::drop` must still unwind `IdleRetireGateGuard`
        // so `retire_gate_depth` returns to 0 and subsequent submitters do not hang.
        struct PanicInDrop;
        impl Drop for PanicInDrop {
            fn drop(&mut self) {
                assert_eq!(retire_gate_depth(), 1);
                panic!("simulated panic in idle drop");
            }
        }
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            retire(PanicInDrop);
        }));
        assert!(unwound.is_err());
        assert_eq!(retire_gate_depth(), 0);

        let guard = enter_submit_guard();
        assert_eq!(guard.advance_started(), 341);
        FINISHED.store(341, Ordering::SeqCst);
        bury(341);
        assert_eq!(retire_gate_depth(), 0);
        assert_eq!(registering_count(), 0);
    }

    fn wait_for_cleared(flag: &AtomicBool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while flag.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::yield_now();
        }
        true
    }

    #[test]
    fn execute_own_texture_chain_and_sweep_cadence() {
        let shown_key = 0x1000usize;
        let empty_over: [usize; 0] = [];
        let single: Vec<usize> = std::iter::once(shown_key)
            .chain(empty_over.iter().copied())
            .collect();
        assert_eq!(single, vec![0x1000]);

        let multi_over = [0x2000usize, 0x3000usize];
        let chained: Vec<usize> = std::iter::once(shown_key)
            .chain(multi_over.iter().copied())
            .collect();
        assert_eq!(chained, vec![0x1000, 0x2000, 0x3000]);

        // Present-only or drained frames (`behind == false`) always sweep;
        // with the settle, frames behind active flights sweep only after
        // `SWEEP_SETTLE_MS`.
        assert!(should_sweep_before_submit(false, 100, 100));
        assert!(!should_sweep_before_submit(true, 100 + SWEEP_SETTLE_MS, 100));
        assert!(should_sweep_before_submit(true, 100 + SWEEP_SETTLE_MS + 1, 100));
    }

    /// Behind flights the sweep runs once a second; with `PALMLINE_SWEEP_SETTLE=1`
    /// after the 5 s settle; with no flights at once.
    #[test]
    fn behind_flights_the_sweep_runs_once_a_second() {
        assert!(sweep_due(false, false, 100, 100));
        assert!(sweep_due(false, true, 100, 100));
        assert!(!sweep_due(true, false, 100 + 1000, 100));
        assert!(sweep_due(true, false, 100 + 1001, 100));
        assert!(!sweep_due(true, true, 100 + 1001, 100));
        assert!(sweep_due(true, true, 100 + SWEEP_SETTLE_MS + 1, 100));
    }

    #[test]
    fn sweep_guard_rejects_concurrent_reentry_and_unwinds_cleanly() {
        let flag = AtomicBool::new(false);
        {
            let first = try_enter_sweep(&flag);
            assert!(first.is_some());
            assert!(flag.load(Ordering::Acquire));
            // A second sweep at the same time is skipped rather than waited for.
            assert!(try_enter_sweep(&flag).is_none());
        }
        assert!(!flag.load(Ordering::Acquire));

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = try_enter_sweep(&flag).expect("flag should be free");
            panic!("simulated panic in sweep");
        }));
        assert!(panicked.is_err());
        assert!(!flag.load(Ordering::Acquire));
        assert!(try_enter_sweep(&flag).is_some());
    }

    #[test]
    fn stamp_ready_retirements_drops_immediately_when_finished_already_caught_up() {
        let _state = StateGuard::enter(80, 80);
        let dropped_retired = Arc::new(AtomicBool::new(false));
        let dropped_release = Arc::new(AtomicBool::new(false));

        // Simulate `FINISHED` having already caught up to (and buried) `stamp`
        // before a preempted thread reaches `stamp_ready_retirements`.
        stamp_ready_retirements(
            80,
            vec![Retired(Box::new(FlagOnDrop(Arc::clone(&dropped_retired))))],
            vec![ReleaseEntry {
                at: 0,
                entries: 1,
                bytes: 64,
                object: Box::new([FlagOnDrop(Arc::clone(&dropped_release))]),
            }],
        );

        assert!(dropped_retired.load(Ordering::SeqCst));
        assert!(dropped_release.load(Ordering::SeqCst));
        assert_eq!(retired_waiting(), 0);
    }
}

/// What one or more flights sent late under the submission lock gave:
/// how many lists went, and whether the caller must wait for fewer lists
/// in the air than [`LATE_MOST`] once it has let go of the lock.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct LateSend {
    pub(super) lists: usize,
    pub(super) wait_most: bool,
}

impl LateSend {
    /// The sum of two sends, as one split submission's groups give it.
    pub(super) fn and(self, other: LateSend) -> LateSend {
        LateSend { lists: self.lists + other.lists, wait_most: self.wait_most || other.wait_most }
    }
}

/// Lets go of the submission lock (`submitted`) before any wait for fewer
/// lists in the air ([`WHY_MOST`]): held through that wait, it stalled
/// every other submission, the early heap feeds and the presents until a
/// flight landed. `after_wait` gets the count of lists sent, if any.
pub(super) fn finish_late_send<G>(
    submitted: G,
    sent: LateSend,
    wait_most: impl FnOnce(),
    after_wait: impl FnOnce(usize),
) {
    drop(submitted);
    if sent.wait_most {
        wait_most();
    }
    if sent.lists != 0 {
        after_wait(sent.lists);
    }
}

#[cfg(test)]
mod late_send_tests {
    use super::{LateSend, finish_late_send};
    use std::sync::Mutex;

    #[test]
    fn finish_late_send_releases_submission_lock_before_most_wait() {
        let lock = Mutex::new([0u64; 2]);
        let held = lock.lock().unwrap();
        let order = std::cell::RefCell::new(Vec::new());
        finish_late_send(
            held,
            LateSend { lists: 4, wait_most: true },
            || {
                assert!(lock.try_lock().is_ok(), "the submission lock must be let go before the wait");
                order.borrow_mut().push("wait_most");
            },
            |n_lists| {
                assert_eq!(n_lists, 4);
                assert!(lock.try_lock().is_ok(), "the submission lock must stay free for graphics_submitted");
                order.borrow_mut().push("after_wait");
            },
        );
        assert_eq!(*order.borrow(), ["wait_most", "after_wait"]);
    }

    #[test]
    fn an_empty_send_neither_waits_nor_counts() {
        let lock = Mutex::new([0u64; 2]);
        let mut called = false;
        finish_late_send(lock.lock().unwrap(), LateSend::default(), || called = true, |_| unreachable!());
        assert!(!called);
        let mut counted = 0;
        finish_late_send(lock.lock().unwrap(), LateSend { lists: 2, wait_most: false }, || unreachable!(), |n| counted = n);
        assert_eq!(counted, 2);
    }

    #[test]
    fn split_groups_wait_once_if_any_group_reached_the_most() {
        let sum = LateSend { lists: 3, wait_most: false }.and(LateSend { lists: 2, wait_most: true });
        assert_eq!(sum, LateSend { lists: 5, wait_most: true });
        assert_eq!(LateSend::default().and(LateSend::default()), LateSend::default());
    }
}

/// A queue turn covers host calls that must not overlap Present. The
/// mutex only protects transfer of the turn, never a driver call.
#[derive(Default)]
pub(super) struct GraphicsTurn {
    pub(super) busy: std::sync::Mutex<bool>,
    available: std::sync::Condvar,
    /// How many callers wait for the turn now (tests only).
    #[cfg(test)]
    waiting: std::sync::atomic::AtomicUsize,
}

pub(super) struct ReservedGraphics<'a>(&'a GraphicsTurn);

impl GraphicsTurn {
    pub(super) fn reserve(&self) -> ReservedGraphics<'_> {
        let busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(test)]
        let waiting = *busy;
        #[cfg(test)]
        if waiting {
            self.waiting.fetch_add(1, Ordering::AcqRel);
        }
        let mut busy = self.available.wait_while(busy, |b| *b).unwrap_or_else(|e| e.into_inner());
        #[cfg(test)]
        if waiting {
            self.waiting.fetch_sub(1, Ordering::AcqRel);
        }
        *busy = true;
        ReservedGraphics(self)
    }
}

/// On native NVIDIA 610.74 Present drains finished shader jobs while it
/// holds the driver's job manager, and the release of a pipeline state
/// (`CShader::FinalRelease`) takes its job first and the manager then: a
/// worker that lets go of a warm pipeline nobody asked for while the swap
/// chain presents can leave both waiting on each other. On that driver the
/// release of such a pipeline and every swap chain Present take turns; the
/// making and translation of pipelines stay parallel, and on every other
/// driver and card maker this is no lock at all.
///
/// The turn is its own, not the graphics queue's: a releasing worker never
/// needs the graphics turn, and a Present that holds that one reserves this
/// one after it.
pub(super) struct WarmPipelineRelease(pub(super) Option<GraphicsTurn>);

impl WarmPipelineRelease {
    /// The driver version as [`Host::nvidia_driver_version`] gives it.
    pub(super) fn for_driver(nvidia: Option<u32>) -> Self {
        Self((nvidia == Some(61_074)).then(GraphicsTurn::default))
    }

    /// Runs a swap chain's Present, after any pipeline release running now.
    pub(super) fn present<R>(&self, call: impl FnOnce() -> R) -> R {
        let _turn = self.0.as_ref().map(GraphicsTurn::reserve);
        call()
    }

    /// Lets go of `pipeline`, outside any Present.
    pub(super) fn release<T>(&self, pipeline: T) {
        let _turn = self.0.as_ref().map(GraphicsTurn::reserve);
        drop(pipeline);
    }
}

impl Host {
    /// Runs a swap chain's Present behind the warm pipeline releases that
    /// must not overlap it ([`WarmPipelineRelease`]).
    pub(super) fn presenting<R>(&self, call: impl FnOnce() -> R) -> R {
        self.warm_pipeline_release.present(call)
    }
}

/// A graphics pipeline made ahead that nobody asked for was never sent to
/// the card: let go of it on the worker, outside the queue's and the
/// completion's locks, after any Present running now on the driver that
/// needs it ([`WarmPipelineRelease`]).
pub(crate) fn release_warm_pipeline(pipeline: Option<crate::pipeline::host::HostPipeline>) {
    let Some(pipeline) = pipeline else { return };
    match super::host_if_initialized() {
        // The root signature and the stages' records go outside the turn.
        Some(host) => host.warm_pipeline_release.release(pipeline.pso),
        None => drop(pipeline),
    }
}

impl Drop for ReservedGraphics<'_> {
    fn drop(&mut self) {
        *self.0.busy.lock().unwrap_or_else(|e| e.into_inner()) = false;
        self.0.available.notify_one();
    }
}

#[inline]
fn with_graphics_turn<R>(turn: &GraphicsTurn, queue: usize, f: impl FnOnce() -> R) -> R {
    let _turn = (queue == crate::queues::GRAPHICS).then(|| turn.reserve());
    f()
}

#[cfg(test)]
mod graphics_queue_lock_tests {
    use super::with_graphics_turn;
    use std::sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn warm_pipeline_release_waits_for_present_on_610_74_only() {
        use super::{Host, WarmPipelineRelease};
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        struct Pipeline(mpsc::Sender<()>);
        impl Drop for Pipeline {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }

        for driver in [None, Some(61_073), Some(61_075)] {
            assert!(WarmPipelineRelease::for_driver(driver).0.is_none());
        }
        // 32.0.16.1074, as DXGI gives the UMD version of 610.74.
        let driver = Host::nvidia_driver_version_from_umd(0x0020_0000_0010_0432);
        assert_eq!(driver, 61_074);
        let gate = Arc::new(WarmPipelineRelease::for_driver(Some(driver)));
        let turn = gate.0.as_ref().unwrap();
        let (released, received) = mpsc::channel();
        let limit = Duration::from_secs(10);
        let worker = gate.present(|| {
            let other = Arc::clone(&gate);
            let worker = std::thread::spawn(move || other.release(Pipeline(released)));
            let deadline = Instant::now() + limit;
            while turn.waiting.load(Ordering::Relaxed) == 0 {
                assert!(!worker.is_finished(), "the worker released the pipeline inside Present");
                assert!(Instant::now() < deadline, "the worker never reached the release turn");
                std::thread::yield_now();
            }
            assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Empty));
            worker
        });
        received.recv_timeout(limit).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn warm_pipeline_release_is_no_lock_on_other_drivers() {
        use super::WarmPipelineRelease;
        let gate = WarmPipelineRelease::for_driver(Some(61_664));
        // A release inside a present returns at once: no turn to wait for.
        let mut dropped = false;
        struct Flag<'a>(&'a mut bool);
        impl Drop for Flag<'_> {
            fn drop(&mut self) {
                *self.0 = true;
            }
        }
        gate.present(|| gate.release(Flag(&mut dropped)));
        assert!(dropped);
    }

    #[test]
    fn graphics_queue_lock_serializes_graphics_and_present_without_blocking_compute() {
        let lock = Arc::new(super::GraphicsTurn::default());
        let in_critical = Arc::new(AtomicUsize::new(0));
        let overlap = Arc::new(AtomicUsize::new(0));
        let start = Arc::new(Barrier::new(3));

        // Thread 1 & Thread 2 contend on GRAPHICS (simulating Host::submit vs dlssfg::pacer Present/run_own).
        let mut handles = Vec::new();
        for _ in 0..2 {
            let lock = Arc::clone(&lock);
            let in_critical = Arc::clone(&in_critical);
            let overlap = Arc::clone(&overlap);
            let start = Arc::clone(&start);
            handles.push(std::thread::spawn(move || {
                start.wait();
                for _ in 0..2000 {
                    with_graphics_turn(&lock, crate::queues::GRAPHICS, || {
                        if in_critical.fetch_add(1, Ordering::AcqRel) != 0 {
                            overlap.fetch_add(1, Ordering::Relaxed);
                        }
                        std::hint::black_box(0usize);
                        in_critical.fetch_sub(1, Ordering::AcqRel);
                    });
                }
            }));
        }

        // Thread 3 runs on COMPUTE and must not contend for a graphics turn even while held.
        let compute_done = Arc::new(AtomicUsize::new(0));
        {
            let lock = Arc::clone(&lock);
            let start = Arc::clone(&start);
            let compute_done = Arc::clone(&compute_done);
            handles.push(std::thread::spawn(move || {
                start.wait();
                for _ in 0..2000 {
                    with_graphics_turn(&lock, crate::queues::COMPUTE, || {
                        compute_done.fetch_add(1, Ordering::Relaxed);
                    });
                }
            }));
        }

        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(overlap.load(Ordering::Relaxed), 0);
        assert_eq!(compute_done.load(Ordering::Relaxed), 2000);
    }
}
