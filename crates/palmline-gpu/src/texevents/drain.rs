//! What a submission puts ahead of its lists ([`take`]): the registry's
//! copies and the uploads into texture objects' host copies.

use std::sync::Arc;
#[cfg(feature = "diagnostics")]
use std::sync::atomic::AtomicU64;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering::{Relaxed, Release};

use windows::Win32::Graphics::Direct3D12::*;

use super::at::*;

use super::{SHADER_READ, add, with_registry};
#[cfg(feature = "diagnostics")]
use super::mips;
#[cfg(feature = "diagnostics")]
use super::doubts::{check, settle};
use super::hosted::Hosted;
#[cfg(feature = "diagnostics")]
use super::lookup::waited;
use super::objects::ObjectUpload;
use super::shapes::Shape;
use super::uploads::{Bytes, Ready, Taken, read_late, with_queue};

/// The uploads into title texture objects' host copies that wait (`Host::
/// object_send`, ahead of the submission's lists: their copy takes each
/// texture from the layouts the lists submitted so far left it in and
/// back). With none waiting, as for most submissions, the queue's lock is
/// not taken.
pub(crate) fn take_objects() -> Vec<ObjectUpload> {
    if !HAS_OBJECTS.load(std::sync::atomic::Ordering::Acquire) {
        return Vec::new();
    }
    with_queue(|q| {
        HAS_OBJECTS.store(false, std::sync::atomic::Ordering::Relaxed);
        std::mem::take(&mut q.objects)
    })
}

/// Whether an upload into a texture object's host copy waits in the queue:
/// written under the queue's lock, read without it by [`take_objects`]. A
/// list that finds the host copy fed was told after the upload was queued,
/// so its submission finds this set.
pub(super) static HAS_OBJECTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// An upload a drain records.
pub(crate) struct Upload {
    pub(crate) hosted: Arc<Hosted>,
    /// The upload memory and the offset of its bytes, with the shape that
    /// lays them out; none: no copy.
    pub(super) from: Option<(ID3D12Resource, u64, Arc<Shape>)>,
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Upload {}

impl Upload {
    /// The upload memory it copies from, to hold until its submission
    /// finished.
    pub(crate) fn buffer(&self) -> Option<ID3D12Resource> {
        self.from.as_ref().map(|(buffer, _, _)| buffer.clone())
    }

    /// The upload buffer, and per subresource of the host texture the
    /// footprint of its bytes in it.
    pub(crate) fn copies(&self) -> Option<(&ID3D12Resource, Vec<(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)>)> {
        let (buffer, offset, shape) = self.from.as_ref()?;
        let f = shape.footprints.get()?.as_ref()?;
        let copies = f
            .parts
            .iter()
            .zip(&f.subresources)
            .map(|(p, &sub)| {
                let mut footprint = p.footprint;
                footprint.Offset += offset;
                (sub, footprint)
            })
            .collect();
        Some((buffer, copies))
    }
}

/// What a submission puts ahead of its lists ([`take`]).
pub(crate) struct Drained {
    /// Slots showing that texture, whose memory the title released: made
    /// null, if they still show it, once the lists sent by then have
    /// finished ([`linger`]).
    pub(crate) unbind: Vec<(u64, Arc<Hosted>)>,
    pub(crate) uploads: Vec<Upload>,
    pub(crate) mirrors: Vec<u64>,
}

/// Takes from `mirrors` the slots whose own record (`written`, the registry's)
/// views a texture placed at one of the sorted `addresses`.
fn take_written(written: &BTreeMap<u64, u64>, mirrors: &mut Vec<u64>, addresses: &[u64]) -> Vec<u64> {
    mirrors
        .extract_if(.., |handle| {
            written
                .get(handle)
                .and_then(|&key| crate::descriptor::placed_address(key as u32, (key >> 32) as u32))
                .is_some_and(|address| addresses.binary_search(&address).is_ok())
        })
        .collect()
}

/// What waits for the submission `number` about to start
/// (`Host::texture_send`): the uploads in event order, those that waited
/// without bytes read and detiled now. None if nothing waits.
pub(crate) fn take(number: u64) -> Option<Drained> {
    let _zone = palmline_tracy::zone!("texture events: take for a submission");
    #[cfg(feature = "diagnostics")]
    {
        static FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
        let frame = crate::frame::current();
        if FRAME.swap(frame, Relaxed) != frame {
            settle(frame);
            check(frame);
            mips::frame();
        }
    }
    #[cfg(feature = "diagnostics")]
    let began = std::time::Instant::now();
    // Every upload that waits has its bytes before it leaves the queue,
    // where a release of its memory still finds it: the drain reads those
    // the texture workers have not reached, and waits for any they are in.
    // One pass over the queue under its lock: with nothing unread (the
    // common case) all of it is taken there; else those unread are read
    // with the lock let go, and the queue is looked at again.
    // One whose host texture cannot be made yet is left for a later drain: to
    // wait for it here would hold the submission for as long as that takes.
    let Ready { pending, mut mirrors, unbind, mut later } = loop {
        match with_queue(|q| q.take_read(number)) {
            Taken::Unread => {}
            Taken::Nothing => return None,
            Taken::Drain(ready) => break ready,
        }
        for late in &with_queue(|q| q.unread(number)) {
            if read_late(late, true) {
                late.left_by.store(number, Release);
            }
        }
    };
    if !later.is_empty() {
        later.sort_unstable();
        later.dedup();
        // Their slots wait with them. Made now, a slot would read null with
        // nothing to make it again, or show the texture, should it be made in
        // this very moment, to lists sent ahead of its copy.
        let wait = with_registry(|r| take_written(&r.written, &mut mirrors, &later));
        with_queue(|q| q.mirrors.extend(wait));
    }
    add(DRAINS, 1);
    let mut uploads = Vec::with_capacity(pending.len());
    #[cfg(feature = "diagnostics")]
    let now = crate::frame::current();
    for p in pending {
        let late = p.late;
        late.hosted.queued.fetch_sub(1, Relaxed);
        #[cfg(feature = "diagnostics")]
        waited(now.saturating_sub(p.frame), late.hosted.ready());
        let from = match std::mem::replace(&mut *late.state(), Bytes::Dropped) {
            Bytes::Read(Some((buffer, offset)), _) => Some((buffer, offset, late.shape.clone())),
            _ => None,
        };
        if let Some((_, _, shape)) = &from
            && let Some(Some(f)) = shape.footprints.get()
        {
            add(COPIES, f.parts.len() as u64);
        }
        uploads.push(Upload { hosted: late.hosted.clone(), from });
    }
    #[cfg(feature = "diagnostics")]
    {
        let drain_ns = elapsed_ns(began);
        add(DRAIN_US, drain_ns / 1_000);
        record_drain_ns(drain_ns);
    }
    Some(Drained { unbind, uploads, mirrors })
}

/// The nanoseconds since `began`, for the drains' totals ([`DrainStats`]):
/// whole microseconds would count a sub-microsecond drain as nothing.
#[cfg(feature = "diagnostics")]
pub(crate) fn elapsed_ns(began: std::time::Instant) -> u64 {
    u64::try_from(began.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// Adds `ns` nanoseconds of drain work ahead of a submission
/// (`Host::mips_send`, [`take`], `Host::texture_drain`) to the totals.
#[cfg(feature = "diagnostics")]
pub(crate) fn record_drain_ns(ns: u64) {
    DRAIN.drain_ns.fetch_add(ns, Relaxed);
}

/// Counts one submission that had drain work ahead of its lists
/// (`Host::mips_send`, [`take`] or both), in diagnostics builds.
#[cfg(feature = "diagnostics")]
pub(crate) fn record_drain_submission() {
    DRAIN.drains.fetch_add(1, Relaxed);
}

/// What the drains (`Host::mips_send`, [`take`], `Host::texture_drain`) did
/// ahead of submissions since the start: the thread that submits waits for
/// all of it. A reader keeps the totals it last printed and prints
/// [`DrainStats::since`] them. Drain totals are collected only in diagnostics builds
/// (`MADE_BY`); the submissions and their time only in diagnostics builds,
/// Non-diagnostics builds compile these counters and reports out.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DrainStats {
    /// Submissions that had drain work ahead of them (diagnostics builds).
    pub(crate) drains: u64,
    /// Nanoseconds in `mips_send`, [`take`] (with the uploads it read and
    /// detiled itself) and `texture_drain` (diagnostics builds).
    pub(crate) drain_ns: u64,
    /// Host textures a texture-event drain ([`take`], `texture_drain`) was
    /// the first to need, and so made ([`Maker::Drain`]).
    pub(crate) made: u64,
    /// Host textures the mip handles' copies were the first to need
    /// ([`Maker::Handles`]): those not made ahead.
    pub(crate) made_handles: u64,
    /// Host textures the mip handles' worker pool made ahead of the drain that
    /// sends their copies ([`Maker::Ahead`]).
    pub(crate) made_ahead: u64,
    /// Textures left to the drain because the ahead pool's queue had no place
    /// for them (`crate::mips::ahead_no_place`), and because the host had
    /// no memory for the make ahead.
    pub(crate) ahead_no_place: u64,
    pub(crate) ahead_no_memory: u64,
}

#[cfg(feature = "diagnostics")]
impl DrainStats {
    /// What was done after `earlier`, a snapshot of the same totals: a
    /// total read lower than the snapshot (none goes down) counts as 0.
    pub(crate) fn since(self, earlier: DrainStats) -> DrainStats {
        DrainStats {
            drains: self.drains.saturating_sub(earlier.drains),
            drain_ns: self.drain_ns.saturating_sub(earlier.drain_ns),
            made: self.made.saturating_sub(earlier.made),
            made_handles: self.made_handles.saturating_sub(earlier.made_handles),
            made_ahead: self.made_ahead.saturating_sub(earlier.made_ahead),
            ahead_no_place: self.ahead_no_place.saturating_sub(earlier.ahead_no_place),
            ahead_no_memory: self.ahead_no_memory.saturating_sub(earlier.ahead_no_memory),
        }
    }
}

/// [`DrainStats`]' counts, on a cache line of their own: written by the
/// thread that submits, once a drain, in diagnostics builds.
#[repr(align(64))]
#[cfg(feature = "diagnostics")]
struct DrainCounts {
    drains: AtomicU64,
    drain_ns: AtomicU64,
}

#[cfg(feature = "diagnostics")]
static DRAIN: DrainCounts = DrainCounts { drains: AtomicU64::new(0), drain_ns: AtomicU64::new(0) };

/// The drains' totals since the start ([`DrainStats`]).
#[cfg(feature = "diagnostics")]
pub(crate) fn drain_totals() -> DrainStats {
    DrainStats {
        drains: DRAIN.drains.load(Relaxed),
        drain_ns: DRAIN.drain_ns.load(Relaxed),
        made: MADE_BY[Maker::Drain as usize].load(Relaxed),
        made_handles: MADE_BY[Maker::Handles as usize].load(Relaxed),
        made_ahead: MADE_BY[Maker::Ahead as usize].load(Relaxed),
        ahead_no_place: crate::mips::ahead_no_place(),
        ahead_no_memory: AHEAD_FAILED.load(Relaxed),
    }
}

/// The host state of the registry's textures after a drain.
pub(crate) fn shader_read() -> D3D12_RESOURCE_STATES {
    SHADER_READ
}

#[cfg(test)]
mod left_tests {
    use std::collections::BTreeMap;

    use super::take_written;

    /// The slots that wait with an upload are those whose own record views the
    /// texture at its address.
    #[test]
    fn only_the_slots_of_a_left_upload_wait_with_it() {
        // The record words of a view of placed memory: its kind in the two bits
        // on top, its address in the low 40.
        let placed = |address: u64| {
            (1..4u64)
                .map(|kind| kind << 62 | address)
                .find(|&key| crate::descriptor::placed_address(key as u32, (key >> 32) as u32) == Some(address))
                .expect("one kind of record names placed memory")
        };
        // (Slot 3's record is of another kind, with the same low bits.)
        let written = BTreeMap::from([(1, placed(0x2000)), (2, placed(0x3000)), (3, 0x2000)]);
        let mut mirrors = vec![1, 2, 3, 4];
        assert_eq!(take_written(&written, &mut mirrors, &[0x2000, 0x9000]), [1]);
        assert_eq!(mirrors, [2, 3, 4]);
    }
}
