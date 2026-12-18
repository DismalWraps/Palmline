//! Textures driven by the title's events: placed views, and texture
//! objects the title fills. Textures the host writes hold what the host
//! wrote (`crate::texture`), but for a lock of the title's that writes one
//! ([`lock_written`]).
//!
//! A texture the title places in memory and views with device method 0x230
//! changes only at an event of the title's: the view's creation
//! (`tex_init_loaded_q`, `tex_create`), its rewrite with another first
//! level, and the release of its memory (a placed chunk's release, the
//! pager's unmap). Here:
//!
//! - At a 0x230 call with a texture view ([`placed`]) the host texture
//!   holding exactly the levels the view shows is described (a registry
//!   entry by start address), or the entry's own is to be filled again for
//!   the same description and first level, and its upload is queued in
//!   event order. After the call the texture is made by the first that
//!   needs it ([`Hosted`]), and the levels' bytes are read from the address
//!   the view names and detiled into upload memory, by the layer's texture
//!   workers or by the drain that reaches the upload first ([`Late`]): the
//!   title keeps the memory a view names as it is until it releases it.
//! - A submission puts the queued copies on the host queue ahead of its
//!   lists (`Host::texture_send`, [`take`]), then makes the slots the events
//!   wrote. A slot that shows the same texture at other levels keeps
//!   showing it until every list that can read the slot is ordered after
//!   the new texture's copy ([`hold`], on every path that makes a slot).
//! - Every host view of such a record ([`lookup`]) is the entry's texture,
//!   found by address and description; no title memory is read for it.
//! - A release takes the entries starting in the range out, and the slots
//!   showing their textures are made null at the next drain. Releases: a
//!   placed chunk's, the pager's unmap, and a mip handle's release.
//!
//! A view of memory where a texture object lies (one the title created at
//! that address, or one the host writes) is not the registry's ([`takes`]):
//! its texture is the one `crate::resource::texture_at` makes for it, filled
//! at that object's events (below), or brought from the texture the host
//! writes there (`crate::texture::alias`).
//!
//! Streamed mip levels are held under handles (`crate::mips`), not in title
//! memory. A handle's shown texture is an entry of the registry keyed by
//! the handle (no address is a handle): [`lookup`], [`hold`] and [`linger`]
//! serve its views as any entry's; a texture given to a handle
//! before any drain sent its copies waits behind the entry until one does
//! ([`handle_shows`]). Its uploads and card copies
//! are `crate::mips`' own; no title memory is read for it. One host texture
//! may be the entry of several handles at once, or leave the registry and
//! come back under another handle (`crate::mips`, the kept textures): its
//! drain state (`ready`, `sent`) is the texture's and stays true, as nothing
//! writes it once a handle has shown it; `left` is the registry's, true
//! when the last entry holding it has left.
//!
//! Texture objects the title fills (resource objects: created at an
//! address, committed or in a heap, with no target, depth or unordered
//! flag) take their contents from the title's events too
//! (`crate::resource` `evented`), and so do the textures made for views
//! the title places at the memory of its own object there. A host copy of
//! such a texture is filled whole from its memory when it is made
//! ([`object_made`]: at its first use; when it has both a statement and a
//! slot of the view heap waiting for it, whichever comes second, [`feed`]
//! and `crate::descriptor` `WAITING`; the memory holds what the texture's
//! last event left, the initial data its creation tiled in for the first),
//! and again at each event:
//! the last Unmap of the Maps open on it after a lock that may have
//! written ([`object_unmapped`], the lock's mode left by the detour on
//! `tex_unlock`), and the video write-back. Video planes are texture
//! objects the decoder writes through pointers it keeps, with no lock: at
//! the player's write-back of a decoded set ([`video_written`], a detour on
//! `tex_bink_writeback_frame_planes`) each present plane is read whole at
//! its window-B address. Every such upload goes into the host copies of
//! the textures the title fills at the address (the title's own object and
//! the textures placed views of its memory show), ahead of the next
//! submission's lists (`Host::object_send`,
//! [`take_objects`]); from it a host copy is fed ([`serves`]). Until its
//! first event a host copy holds zeros.
//!
//! A texture whose contents are the host's (a target or unordered access
//! flag, or written by a host copy or resolve) is not filled from title
//! memory, with one exception: the title's lock that writes it. The last
//! Unmap of a lock whose mode may write (as `tex_unlock` states it) says the
//! texture's memory holds its contents then, whoever wrote it before; the
//! memory goes up whole into the texture's own host copy as for a texture
//! the title fills, and a host copy made after it is filled from it
//! ([`lock_written`]). The texture stays the host's otherwise.
//!
//! The registry's host textures are made in the copy state and leave each
//! drain in their resting state ([`Hosted::rest`]: shader read; for a
//! loaded handle's, shader read and copy source). No barrier of the title's
//! is passed to them and no list moves them, but for a loaded handle's
//! texture under a resource object of the title's (`crate::resource`
//! `at_handle`): a list moves that one for a use its resting state does
//! not hold, and back before it closes (`HostList::own_use`).
//!
//! The queue's lock protects the queue: upload memory is made with no lock
//! held and installed under the lock afterwards, what was decided before
//! decided again there ([`upload_then`]).
//!
//! This file holds the registry ([`Registry`]) and what every part shares;
//! the parts:
//!
//! - the registry's textures: [`shapes`] (how a texture's levels are laid
//!   out), [`hosted`] (host textures, and those of mip handles), [`uploads`]
//!   (queued uploads read late, and their upload memory)
//! - the title's events: [`placed`] (a placed view's 0x230 call),
//!   [`releases`] (memory and slots given back, and slots that linger),
//!   [`objects`] (texture objects the title fills), [`feed`] (texture memory
//!   going up whole at an event)
//! - slots and views: [`lookup`] (host views of the registry's records),
//!   [`holds`] (slots kept on what they showed until a copy is ordered
//!   before their readers), [`same`] (whether two views show the same)
//! - submissions and reports: [`drain`] (what a submission puts ahead of
//!   its lists), [`doubts`] (the check of entries' bytes), [`report`]; the
//!   per-frame counts are in [`at`], mip streaming followed in [`mips`]

use std::collections::BTreeMap;
use std::sync::atomic::AtomicU64;
#[cfg(feature = "diagnostics")]
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;

use at::*;
use crate::descriptor::View;

mod doubts;
mod drain;
mod feed;
mod holds;
mod hosted;
mod lookup;
mod objects;
mod placed;
mod releases;
mod report;
mod same;
mod shapes;
mod uploads;
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
mod at;
#[cfg(test)]
mod landing_tests;
#[cfg(feature = "diagnostics")]
pub mod mips;

// What the rest of the crate takes from here (`crate::texevents::...`).
pub(crate) use hosted::{VIEWS_BY_LISTS, VIEW_AGES, ViewNote, view_age_line, view_age_watched};
pub(crate) use drain::{Drained, shader_read, take, take_objects};
pub use feed::video_written;
pub(crate) use feed::object_told;
#[cfg(feature = "diagnostics")]
pub(crate) use feed::serves;
pub(crate) use holds::{
    Hold, Making, any_held, due, flips_took, held_copied, hold, not_held, not_shown, record_as_made, slot_made,
    tried, unshown,
};
#[cfg(test)]
pub(crate) use holds::{HOLDS_TEST_LOCK, test_forget, test_freed, test_hold, test_holding};
pub(crate) use hosted::{Hosted, Maker, handle_released, handle_sent_batch, handle_shows};
#[cfg(test)]
pub(crate) use hosted::{handle_sent, view_age};
pub(crate) use lookup::{Miss, lookup};
#[cfg(feature = "diagnostics")]
pub(crate) use lookup::{drawn_object, peek_ready, picked};
pub use objects::{VideoSkip, unlocking, video_skipped};
pub(crate) use objects::{
    object_created, object_made, object_mapped, object_released, object_unmapped,
};
#[cfg(feature = "diagnostics")]
pub(crate) use objects::seen;
pub(crate) use placed::{left, placed, slot_writing, slot_written};
pub use releases::unmapped;
#[cfg(test)]
pub(crate) use releases::{test_drain_pending, test_pending_count, test_register_entry};
pub(crate) use releases::{
    freed_held, linger, linger_over, lingered, ours, released, slot_freed, slot_returning,
    slots_showing_batch, take_freed_hold,
};
pub(crate) use report::nulled;
#[cfg(feature = "diagnostics")]
pub(crate) use report::{nulled_naming, report};
pub(crate) use shapes::{Shape, handle_shape, placed_in};
pub(crate) use uploads::upload_memory;

// What this file uses of its parts itself.
use holds::Shown;
use lookup::Found;

const BUFFER: u32 = 1;
/// The most upload bytes that wait for a submission; past it an event's
/// bytes are read and detiled at the drain instead.
const BOUND: u64 = 256 << 20;
/// Upload memory is cut from buffers of this size; a request over
/// [`OWN_UPLOAD`] gets a buffer of its own.
const ARENA: u64 = 32 << 20;
const OWN_UPLOAD: u64 = 8 << 20;
/// `D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT`.
const PLACEMENT: u64 = 512;
/// The host's shader-read state for textures.
const SHADER_READ: D3D12_RESOURCE_STATES =
    D3D12_RESOURCE_STATES(D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0);

/// The address a placed view's description names (words 10 and 11).
fn address(desc: &[u32; 16]) -> u64 {
    u64::from(desc[10]) | u64::from(desc[11]) << 32
}

/// Whether `view` is the registry's: a shader view of a texture placed in
/// memory where no texture object lies, or of a mip handle
/// (`crate::mips`).
pub(crate) fn takes(view: &View) -> bool {
    matches!(view, View::Placed(false, r, d) if r[0] != BUFFER
        && (crate::mips::is_handle(address(d)) || crate::resource::object_at(address(d)).is_none()))
}

/// Events numbered in their order: an entry carries its last event's
/// number, so a doubt about an entry is settled by a later event at its
/// address (a new number there), whatever texture that event made.
static SERIAL: AtomicU64 = AtomicU64::new(1);

/// A texture the title placed, by its start address.
struct Entry {
    key: [u32; 14],
    /// The first level its last event showed.
    first: u32,
    /// Its last event's number ([`SERIAL`]) and kind ([`NEW`] and the others).
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    serial: u64,
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    kind: usize,
    shape: Arc<Shape>,
    hosted: Arc<Hosted>,
    /// For the check: the hash of the bytes read for its last upload, and
    /// the frame of its last event.
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    hash: Option<blake3::Hash>,
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    frame: u64,
    /// With the check: the title's return chain of its last event.
    #[cfg(feature = "diagnostics")]
    chain: [u64; crate::writers::DEPTH],
}

#[derive(Default)]
struct Registry {
    entries: BTreeMap<u64, Entry>,
    /// Largest span among live entries; bounds the earlier-entry lookup.
    max_span: u64,
    /// Number of entries with `max_span`; only the last owner's removal
    /// requires a scan to find the next maximum.
    max_span_owners: usize,
    /// Title slots whose host slot shows a texture of the registry: by
    /// handle the view it was made from, and by address the handles and
    /// textures.
    by_handle: BTreeMap<u64, Shown>,
    /// Title slots whose record a texture event wrote (device 0x230 through
    /// [`placed`]: the title's own view slot of the texture), with that
    /// record's key (`descriptor::record_key`). A record copied into a slot
    /// is not the slot's own ([`hold`]).
    written: BTreeMap<u64, u64>,
    by_address: BTreeMap<u64, Vec<(u64, Arc<Hosted>)>>,
    /// Title slots whose host slot still shows a texture whose memory the
    /// title released ([`release`]): the view it was made from and the
    /// texture, until the slot is made again or made null ([`linger`]). The
    /// console's slot names the released memory until the title writes it.
    lingering: BTreeMap<u64, (Shown, Arc<Hosted>)>,
    /// By mip handle, in the order exchanged: the entries that wait behind
    /// the handle's entry until a drain has sent their texture's copies
    /// ([`handle_shows`], [`handle_sent`]).
    waiting: BTreeMap<u64, Vec<Entry>>,
    /// Where the check goes on.
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    cursor: u64,
}

impl Registry {
    /// The title slot at `handle` is made from `view` of the texture
    /// `found` has, or (none) shows no texture of the registry.
    fn show(&mut self, handle: u64, view: &View, found: &Found) {
        self.forget_slot(handle);
        let (Ok((hosted, _)), View::Placed(_, resource, desc)) = (&found.texture, view) else { return };
        let at = address(desc);
        let mut words = [0; 10];
        words.copy_from_slice(&desc[..10]);
        self.by_handle.insert(handle, Shown { address: at, key: crate::resource::placed_desc_key(resource), view: words });
        self.by_address.entry(at).or_default().push((handle, hosted.clone()));
    }

    fn forget_slot(&mut self, handle: u64) {
        self.lingering.remove(&handle);
        let Some(Shown { address: at, .. }) = self.by_handle.remove(&handle) else { return };
        if let Some(slots) = self.by_address.get_mut(&at) {
            slots.retain(|(h, _)| *h != handle);
            if slots.is_empty() {
                self.by_address.remove(&at);
            }
        }
    }

    /// No entry at `address` after an event that makes none; the event is
    /// the address's last view write. The staged views' entries of the
    /// views written there before it end (`crate::descriptor::stage::left`).
    fn unplace(&mut self, address: u64) {
        self.remove_entry(address);
        crate::descriptor::stage::left(address, address + 1);
    }

    fn add_span(&mut self, span: u64) {
        if span > self.max_span {
            self.max_span = span;
            self.max_span_owners = 1;
        } else if span == self.max_span {
            self.max_span_owners += 1;
        }
    }

    /// Removes one owner. Returns true if the last maximum was removed and
    /// `entries` was rescanned (which already accounts for a replacement).
    fn remove_span(&mut self, span: u64) -> bool {
        if span != self.max_span {
            return false;
        }
        debug_assert!(self.max_span_owners > 0);
        if self.max_span_owners > 1 {
            self.max_span_owners -= 1;
            return false;
        }

        self.max_span = 0;
        self.max_span_owners = 0;
        for entry in self.entries.values() {
            let span = entry.shape.span();
            if span > self.max_span {
                self.max_span = span;
                self.max_span_owners = 1;
            } else if span == self.max_span {
                self.max_span_owners += 1;
            }
        }
        true
    }

    fn replace_span(&mut self, old: u64, new: u64) {
        if old != new && !self.remove_span(old) {
            self.add_span(new);
        }
    }

    /// The entry at `address` leaves the registry, and those waiting
    /// behind it (a mip handle's, [`handle_shows`]).
    fn remove_entry(&mut self, address: u64) {
        if let Some(e) = self.entries.remove(&address) {
            self.remove_span(e.shape.span());
            e.hosted.leave();
        }
        if !self.waiting.is_empty()
            && let Some(waiting) = self.waiting.remove(&address)
        {
            for e in waiting {
                e.hosted.leave();
            }
        }
    }

    fn insert_entry(&mut self, address: u64, entry: Entry) -> Option<Entry> {
        let span = entry.shape.span();
        let replaced = self.entries.insert(address, entry);
        if let Some(old) = &replaced {
            self.replace_span(old.shape.span(), span);
        } else {
            self.add_span(span);
        }
        replaced
    }

    fn replace_existing_entry(&mut self, address: u64, entry: Entry) -> Option<Entry> {
        let span = entry.shape.span();
        let (old_span, old) = {
            let Some(shown) = self.entries.get_mut(&address) else {
                entry.hosted.leave();
                return None;
            };
            let old_span = shown.shape.span();
            let old = std::mem::replace(shown, entry);
            (old_span, old)
        };
        self.replace_span(old_span, span);
        Some(old)
    }

    /// Entries starting before the write can overlap even when a closer
    /// entry ends before it. Test all starts that can reach the write.
    fn meeting_before(&self, start: u64, end: u64) -> impl Iterator<Item = u64> + '_ {
        let earliest = start.saturating_sub(self.max_span);
        self.entries.range(earliest..start).filter(move |(a, e)| e.shape.meets(**a, start, end)).map(|(&a, _)| a)
    }

    /// The starts of the entries whose range meets `[start, end)`.
    fn meeting(&self, start: u64, end: u64) -> Vec<u64> {
        if start >= end {
            return Vec::new();
        }
        if !every_overlap() {
            let before = self.entries.range(..start).next_back().filter(|(a, e)| e.shape.meets(**a, start, end)).map(|(a, _)| *a);
            return before.into_iter().chain(self.entries.range(start..end).map(|(a, _)| *a)).collect();
        }
        self.meeting_before(start, end).chain(self.entries.range(start..end).map(|(&a, _)| a)).collect()
    }
}

/// Whether a write meets every texture starting before it that reaches
/// it, not only the nearest one (`PALMLINE_EVERY_OVERLAP`, on unless `0`
/// or `off`): a texture whose range spans a smaller one placed inside it
/// was left stale after a write past the smaller one.
fn every_overlap() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::perf_flags::env_bool(&ON, "PALMLINE_EVERY_OVERLAP", "a write refreshes every texture it overlaps")
}

static REGISTRY: Mutex<Option<Registry>> = Mutex::new(None);

fn with_registry<R>(f: impl FnOnce(&mut Registry) -> R) -> R {
    let mut g = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Registry::default))
}

/// One event at a time: its registry decision, host texture and upload.
static EVENT: Mutex<()> = Mutex::new(());

static FRAME: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

#[inline]
fn add(i: usize, n: u64) {
    #[cfg(feature = "diagnostics")]
    FRAME[i].fetch_add(n, Relaxed);
    #[cfg(not(feature = "diagnostics"))]
    let _ = (i, n, &FRAME);
}

#[cfg(test)]
mod registry_tests {
    use super::*;
    use super::hosted::NEW;
    use palmline_formats::texture::{Desc, Dimension, Layout, Swizzle};
    use std::sync::OnceLock;

    fn entry(len: u64, runs: Vec<(u64, u64)>) -> Entry {
        let layout = Layout::new(&Desc {
            dimension: Dimension::Tex2d,
            width: 4,
            height: 4,
            depth: 1,
            mips: 1,
            element_bytes: 4,
            block: 1,
            samples: 1,
            swizzle: Swizzle::LINEAR,
        }).unwrap();
        Entry {
            key: [0; 14],
            first: 0,
            serial: 0,
            kind: NEW,
            shape: Arc::new(Shape {
                layout,
                base: 0,
                held: 0,
                levels: 1,
                size: len as usize,
                runs,
                len,
                desc: [0; 14],
                footprints: OnceLock::new(),
            }),
            hosted: Hosted::never_made(),
            hash: None,
            frame: 0,
            #[cfg(feature = "diagnostics")]
            chain: Default::default(),
        }
    }

    #[test]
    fn meeting_finds_earlier_textures_even_if_the_nearest_entry_misses() {
        let mut registry = Registry::default();
        registry.insert_entry(0x1000, entry(0x3000, Vec::new()));
        registry.insert_entry(0x2000, entry(0x100, Vec::new()));
        assert_eq!(registry.meeting(0x2800, 0x2900), [0x1000]);

        registry.insert_entry(0x2400, entry(0x500, Vec::new()));
        registry.insert_entry(0x2840, entry(0x80, Vec::new()));
        assert_eq!(registry.meeting(0x2800, 0x2900), [0x1000, 0x2400, 0x2840]);
        registry.insert_entry(0x1000, entry(0x200, Vec::new()));
        registry.remove_entry(0x2400);
        assert_eq!(registry.meeting(0x2800, 0x2900), [0x2840]);
        assert!(registry.meeting(0x28c0, 0x2900).is_empty());
        assert!(registry.meeting(0x2800, 0x2800).is_empty());
    }

    #[test]
    fn max_span_shrinks_when_last_owner_is_removed() {
        let mut registry = Registry::default();
        registry.insert_entry(0x1000, entry(0x3000, Vec::new()));
        registry.insert_entry(0x2000, entry(0x100, Vec::new()));

        registry.remove_entry(0x1000);

        assert_eq!(registry.max_span, 0x100);
    }

    #[test]
    fn max_span_tracks_equal_owners_replacements_and_removals() {
        let mut registry = Registry::default();
        registry.insert_entry(0x1000, entry(0x3000, Vec::new()));
        registry.insert_entry(0x2000, entry(0x3000, Vec::new()));
        registry.insert_entry(0x4000, entry(0x100, Vec::new()));
        assert_eq!(registry.max_span, 0x3000);

        let old = registry
            .insert_entry(0x1000, entry(0x2000, Vec::new()))
            .expect("entry inserted above");
        old.hosted.leave();
        assert_eq!(registry.max_span, 0x3000);
        registry.remove_entry(0x2000);
        assert_eq!(registry.max_span, 0x2000);

        let old = registry
            .insert_entry(0x1000, entry(0x80, Vec::new()))
            .expect("entry inserted above");
        old.hosted.leave();
        assert_eq!(registry.max_span, 0x100);
        let old = registry
            .replace_existing_entry(0x4000, entry(0x40, Vec::new()))
            .expect("entry inserted above");
        old.hosted.leave();
        assert_eq!(registry.max_span, 0x80);
        registry.insert_entry(0x5000, entry(0x200, Vec::new()));
        assert_eq!(registry.max_span, 0x200);
        registry.remove_entry(0x5000);
        assert_eq!(registry.max_span, 0x80);
        registry.remove_entry(0x1000);
        assert_eq!(registry.max_span, 0x40);
    }

    #[test]
    fn meeting_before_respects_gaps_and_finds_the_last_run() {
        let mut registry = Registry::default();
        registry.insert_entry(0x1000, entry(0x200, vec![(0, 0x100), (0x3000, 0x100)]));
        registry.insert_entry(0x1800, entry(0x100, Vec::new()));
        assert!(registry.meeting(0x1a00, 0x1b00).is_empty());
        assert_eq!(registry.meeting(0x4000, 0x4100), [0x1000]);
        assert!(registry.meeting(0x4100, 0x4200).is_empty());
    }
}
