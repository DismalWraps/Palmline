//! What a submission puts ahead of its lists ([`take`]): the registry's
//! copies and the uploads into texture objects' host copies.

use std::sync::Arc;
#[cfg(feature = "diagnostics")]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;

use windows::Win32::Graphics::Direct3D12::*;

use super::at::*;

use super::{SHADER_READ, add};
#[cfg(feature = "diagnostics")]
use super::mips;
#[cfg(feature = "diagnostics")]
use super::doubts::{check, settle};
use super::hosted::Hosted;
#[cfg(feature = "diagnostics")]
use super::lookup::waited;
use super::objects::ObjectUpload;
use super::shapes::Shape;
use super::uploads::{Bytes, Late, Pending, read_late, with_queue};

/// The uploads into title texture objects' host copies that wait (`Host::
/// object_send`, ahead of the submission's lists: their copy takes each
/// texture from the layouts the lists submitted so far left it in and
/// back).
pub(crate) fn take_objects() -> Vec<ObjectUpload> {
    with_queue(|q| std::mem::take(&mut q.objects))
}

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

/// What waits for the submission about to start (`Host::texture_send`):
/// the uploads in event order, those that waited without bytes read and
/// detiled now. None if nothing waits.
pub(crate) fn take() -> Option<Drained> {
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
    // the texture thread has not reached, and waits for the one it is in.
    // One pass over the queue under its lock: with nothing unread (the
    // common case) all of it is taken there; else those unread are read
    // with the lock let go, and the queue is looked at again.
    let (pending, mirrors, unbind) = loop {
        let taken = with_queue(|q| {
            let unread = |p: &&Pending| matches!(*p.late.state(), Bytes::Waiting | Bytes::Reading);
            let unread: Vec<Arc<Late>> = q.uploads.iter().filter(unread).map(|p| p.late.clone()).collect();
            if !unread.is_empty() {
                return Err(unread);
            }
            if q.uploads.is_empty() && q.mirrors.is_empty() && q.unbind.is_empty() {
                return Ok(None);
            }
            q.bytes = 0;
            Ok(Some((std::mem::take(&mut q.uploads), std::mem::take(&mut q.mirrors), std::mem::take(&mut q.unbind))))
        });
        match taken {
            Ok(taken) => break taken?,
            Err(unread) => {
                for late in &unread {
                    read_late(late, true);
                }
            }
        }
    };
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
    add(DRAIN_US, began.elapsed().as_micros() as u64);
    Some(Drained { unbind, uploads, mirrors })
}

/// The host state of the registry's textures after a drain.
pub(crate) fn shader_read() -> D3D12_RESOURCE_STATES {
    SHADER_READ
}
