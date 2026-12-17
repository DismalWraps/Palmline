//! Slots kept showing the texture they showed until every list that can
//! read them is ordered after the new texture's copy ([`hold`], [`Held`]).

use crate::texevents::hosted::Maker;
use crate::texevents::hosted::VIEW_UNNOTED;
use crate::texevents::hosted::view_age;
use crate::texevents::hosted::view_young_at;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};

use crate::descriptor::View;
use crate::descriptor::host::By;
use super::at::*;

use super::{Registry, add, address, with_registry};
use super::hosted::Hosted;
use super::lookup::{Found, Miss, find};
use super::releases::{FREED_COUNT, freed};
use super::same::{same_but_place, same_texture};

/// The title slot at `handle`, noted by [`hold`] as showing the texture it
/// judged, was not made of it (the host had no memory for it, or the view
/// does not fit it): it reads null and shows no texture of the registry.
pub(crate) fn unshown(handle: u64) {
    with_registry(|r| r.forget_slot(handle));
}

/// The title slot at `handle` shows no texture of the registry any more.
pub(crate) fn not_shown(handle: u64) {
    with_registry(|r| r.forget_slot(handle));
    not_held(handle);
}

/// The record at `handle` names a view that is not the registry's, or none:
/// a hold of the slot for a registry texture is over.
pub(crate) fn not_held(handle: u64) {
    if HOLDING.load(Relaxed) > 0
        && let Some(h) = held().remove(&handle)
    {
        HOLDING.fetch_sub(1, Relaxed);
        h.given_up(GAVE_UP_OTHER_VIEW);
    }
}

/// The view a title slot's host slot was made from, when it shows a
/// texture of the registry: the view's address, its resource description
/// key and its view description words.
pub(super) struct Shown {
    pub(super) address: u64,
    pub(super) key: [u32; 14],
    pub(super) view: [u32; 10],
}

/// What a slot showed when its host slot is to be made from a record of the
/// registry ([`hold`]): the texture it is to show (a refill, or a copy of a
/// record of the same entry); nothing of the registry (never made, made
/// null, a creation view's null, a view that is not the registry's); a
/// texture of the registry, but the record is not the slot's own (copied
/// into it) and does not name the mip handle the slot shows; another texture (another dimension, format, slices or
/// description); the same texture at the same address (at other levels: an
/// in-place swap or drop; at the same levels: dropped and loaded again, or
/// released and placed again, since the slot was made), at another address
/// (a fresh range).
const SHOWED_SAME: usize = 0;

const SHOWED_NOTHING: usize = 1;

const SHOWED_COPIED: usize = 2;

const SHOWED_OTHER: usize = 3;

const SHOWED_IN_PLACE: usize = 4;

const SHOWED_MOVED: usize = 5;

#[cfg(feature = "diagnostics")]
pub(super) const SHOWED: usize = 6;

/// Why a hold ended without its flip: the slot shows nothing of the
/// registry now (made null since; made from its record at once); its record is copied or of
/// another texture now; its record names a view that is not the registry's,
/// or none; the texture it waited for left the registry; its record names
/// again the view the slot shows (written back); the drain's making of a due
/// slot found it still held (no shader-visible heap at the handle: none of
/// the others, so 0).
pub(super) const GAVE_UP_NOTHING: usize = 0;

pub(super) const GAVE_UP_OTHER: usize = 1;

pub(super) const GAVE_UP_OTHER_VIEW: usize = 2;

pub(super) const GAVE_UP_NO_TEXTURE: usize = 3;

pub(super) const GAVE_UP_REVERTED: usize = 4;

pub(super) const GAVE_UP_NOT_MADE: usize = 5;

/// A title slot whose host slot keeps showing the texture it showed
/// ([`hold`]).
pub(super) struct Held {
    /// The record it is held from (the key `crate::descriptor::host`'s
    /// `made` has for it) and the texture that record shows.
    pub(super) key: u64,
    pub(super) hosted: Arc<Hosted>,
    /// Submissions started and the frame when the hold began.
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    pub(super) started: u64,
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    pub(super) frame: u64,
    /// The drain is making it now ([`due`]).
    due: bool,
    /// It showed nothing when the hold began: its making once the copy
    /// runs first is its flip, as the others' is.
    nothing: bool,
}

impl Held {
    /// Counted as a flip.
    fn flipped(&self) {
        add(FLIPS, 1);
        #[cfg(feature = "diagnostics")]
        {
            let subs = crate::host::started().saturating_sub(self.started);
            let frames = crate::frame::current().saturating_sub(self.frame);
            add(HELD_SUBMISSIONS, subs);
            add(HELD_FRAMES, frames);
            HELD_MOST[0].fetch_max(subs, Relaxed);
            HELD_MOST[1].fetch_max(frames, Relaxed);
        }
    }

    pub(super) fn given_up(&self, why: usize) {
        add(GIVEN_UP + why, 1);
    }
}

static HELD: Mutex<BTreeMap<u64, Held>> = Mutex::new(BTreeMap::new());

/// How many [`HELD`] has: with none, a making does not take its lock.
pub(super) static HOLDING: AtomicU64 = AtomicU64::new(0);

/// Diagnostics, since the last line: the most submissions and frames a
/// slot was held for.
#[cfg(feature = "diagnostics")]
pub(super) static HELD_MOST: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(super) fn held() -> std::sync::MutexGuard<'static, BTreeMap<u64, Held>> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

/// What [`hold`] decided for a making of a registry record.
pub(crate) enum Hold {
    /// The slot keeps showing what it shows.
    Keep,
    /// The slot is made from the record now, of what the registry had for
    /// it when that was decided ([`Found`]); with a texture of the registry
    /// to show, counted once it is made ([`slot_made`]).
    Make(Option<Making>, Found),
    /// A making ahead of the drain ([`By::Ahead`]) that may not make the slot
    /// yet ([`ready_ahead`]): the slot, its hold and the registry are as they
    /// were, and the drain decides.
    Leave,
}

/// A making [`hold`] let through: what the slot showed (`SHOWED_SAME` and
/// the others), and whether a list that may run before the new texture's
/// copy was unfinished then (`early`; `Some(true)`: the copy was not sent
/// and nothing was running on the card, so no list could read the slot
/// before it).
#[derive(Clone, Copy)]
pub(crate) struct Making {
    class: usize,
    early: Option<bool>,
    /// Diagnostics (`crate::texlevels::exposed`): the slot's handle; the
    /// first submission whose lists the new texture's copy goes ahead of;
    /// for "another texture", whether the slot's old view is the new one
    /// but for its address, and its old texture still in the registry; for
    /// "nothing", what the slot was made from before; the new view's
    /// address, first level and description, and the address the slot
    /// showed.
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    diag: MakingSeen,
}

#[cfg(not(feature = "diagnostics"))]
type MakingSeen = ();

#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy)]
struct MakingSeen {
    handle: u64,
    before_sub: u64,
    moved: Option<bool>,
    before: u8,
    pub(super) address: u64,
    pub(super) first: u32,
    pub(super) key: [u32; 14],
    old_address: Option<u64>,
}

/// Whether a write that shows `new` in a slot now comes before every list
/// that can read the slot is ordered after its copy: `None` if not; else
/// whether nothing runs on the card (the copy not sent yet, every
/// submission started has finished). `young`: its view is not known to be
/// older than every list on the card ([`view_young_at`]), which is no
/// better than a copy not run yet.
fn exposure(new: &Hosted, young: bool) -> Option<bool> {
    (young || !new.copied_before_any_reader()).then(|| crate::host::finished() >= crate::host::started())
}

/// Counts a write that came while a list could run before the copy (a
/// making or a hold begun), apart when nothing ran.
fn exposed(class: usize, early: Option<bool>) {
    match early {
        Some(false) => add(EXPOSED + class, 1),
        Some(true) => add(IDLE + class, 1),
        None => {}
    }
}

/// A making [`hold`] let through made the slot from a texture of the
/// registry (`crate::descriptor::host` `HostHeap::mirror`): counted, once.
pub(crate) fn slot_made(m: Making) {
    add(SLOT_MADE + m.class, 1);
    exposed(m.class, m.early);
    #[cfg(feature = "diagnostics")]
    if m.early == Some(false) && m.class != SHOWED_SAME {
        let d = m.diag;
        let in_flight = crate::texlevels::in_flight(d.handle, d.before_sub);
        let name = || {
            let (width, height, slices, mips, format) = crate::resource::ResourceDesc::brief_of(&d.key);
            format!(
                "{:#x} first level {} of {width}x{height}x{slices} format {format} levels {mips}; the slot showed {}",
                d.address,
                d.first,
                d.old_address.map_or("nothing of the registry".to_owned(), |a| format!("a texture at {a:#x}")),
            )
        };
        crate::texlevels::exposed(m.class, false, d.moved, d.before, in_flight, name);
    }
}

/// Diagnostics: the first submission whose lists `new`'s copy goes ahead
/// of: its drain's, or the next one if it has not been drained.
#[cfg(feature = "diagnostics")]
fn copy_before(new: &Hosted) -> u64 {
    match new.sent.load(Relaxed) {
        0 => crate::host::started() + 1,
        sent => sent,
    }
}

/// Whether the host slot of the title slot at `handle`, about to be made
/// from the record `key` naming `view` (a record of the registry's,
/// [`takes`]), keeps showing what it shows instead (`crate::descriptor::
/// host` `HostHeap::mirror`, every path that makes a slot: the drain's,
/// a bind's ([`By::Draw`]), a copy's). One made ahead of the drain
/// ([`By::Ahead`]) begins no hold: what is not ready is left
/// ([`ready_ahead`], [`Hold::Leave`]).
///
/// The host writes a slot from the CPU, and the root signatures declare
/// their tables' descriptors volatile: a list reads the slot when it runs.
/// A list of a submission sent before the copy into the new texture can run
/// after the write and before the copy: it would read the new texture
/// unfilled and in the copy state. Such a write waits while the slot shows
/// the same texture at other levels, or at the same levels at another
/// address or in a host texture made since (the title's own slot rewritten
/// by a mip swap-in or drop, a fresh range's swap-in, a drop and a load
/// back, [`same_but_place`]), which every list can read:
/// the slot is held on it
/// until the new texture's copy is on the queue and every submission sent
/// before it has finished ([`Hosted`]'s `sent`); then the drain makes it
/// ([`due`]). A slot that showed nothing is held as it is in the same way:
/// the title's lists sent before the write do not bind it, but a program
/// that picks its textures by index reads whatever slot its data names, and
/// no list's binds show which. The new texture is a piece of a heap that
/// stays (`crate::texheap`) and holds what the texture before it held, so
/// read before its copy it shows that texture's texels: seen by the user as
/// textures flashing garbage where they load in, in a driven run with
/// nothing kept and the heaps not growing (`crate::cardmem`), 1.8 such
/// makings a frame, and not with them held. A slot that showed another
/// texture, or a record copied into it, is made at once, as the console's
/// write is: a slot of another texture is the title's to reuse once no list
/// reads it, and every list sent after the write is ordered after the copy.
///
/// A record at the mip handle the slot shows (`crate::mips`) is not such a
/// write, whoever wrote it: a handle names one texture, so the slot shows
/// that texture at another residency, and it is held as the title's own
/// slot is. The layer makes every slot showing a handle again when the
/// handle's texture is exchanged (`Host::mips_send`), the copied entries of
/// the title's tables among them (`crate::descriptor` `copy_simple`), from
/// records the title did not write then: lists sent before read those slots,
/// and made at once they read the new texture before the copy of the levels
/// it keeps.
///
/// What a slot shows includes a texture whose memory the title released
/// since ([`linger`]): the console's slot names that memory until this
/// write. A record with no texture yet (a creation view's) leaves such a
/// slot as it is. A slot the title freed since shows nothing
/// ([`slot_freed`]): the record written there next is another view's, and
/// is made as from nothing. (Until the title's pool has the slot back its
/// host slot keeps what it showed at the free: [`freed_held`], asked before
/// this.)
///
/// The slot is made of the texture judged here ([`Hold::Make`]'s
/// [`Found`]), read under the same lock: a mip handle's texture is
/// exchanged by a storage worker (`crate::mips` `complete`) or made the
/// entry by a drain ([`handle_sent`]), and a second reading after the
/// decision could find the next one with no hold. A mip handle's texture
/// that no drain has sent waits behind its entry and is not found here
/// ([`handle_shows`]).
///
/// A slot made is noted under that texture in the same step (by handle and
/// by address, [`Registry`]'s `by_handle`), or as showing nothing of the
/// registry when there is none. So a change of the registry comes either
/// before the judgement, which sees it, or after the note, and finds the
/// slot: an exchange of a mip handle's texture ([`handle_shows`],
/// [`handle_sent`]) makes it again ([`slots_showing_batch`]), and a release lets
/// it linger on the texture ([`release`]), both under the lock over the
/// made keys (`crate::descriptor::host` `HostHeap::remake`,
/// `HostHeap::unmake_shown`), which the making holds until the slot is
/// written. A making that finds the texture cannot be shown takes the note
/// back ([`unshown`]).
pub(crate) fn hold(handle: u64, key: u64, view: &View, by: By) -> Hold {
    let (for_draw, ahead) = (by == By::Draw, by == By::Ahead);
    let View::Placed(false, resource, desc) = view else {
        return if ahead { Hold::Leave } else { Hold::Make(None, Found::none(Miss::Other, None)) };
    };
    if !ahead
        && HOLDING.load(Relaxed) > 0
        && let Some(h) = held().get(&handle)
        && h.key == key
        && !h.due
    {
        if for_draw {
            add(HELD_BINDS, 1);
        }
        return Hold::Keep;
    }
    let address = address(desc);
    let new_key = crate::resource::placed_desc_key(resource);
    // The view the slot would be made of exists from here on, and is judged
    // below with its age ([`view_age`]). (Not ahead: a view made now would
    // only have the slot wait, which is the drain's to begin.)
    if !ahead
        && view_age()
        && let Ok((hosted, words)) = with_registry(|r| find(r, view)).texture
    {
        crate::descriptor::host::preview(&hosted, &words, Maker::Slot);
    }
    let judged = with_registry(|r| {
        // What the slot is made of if it is made: read under the lock the
        // decision is taken under.
        let texture = find(r, view);
        // Before anything is noted or counted.
        if ahead && !ready_ahead(r, handle, key, address, &texture) {
            return None;
        }
        // What the slot shows: a texture of the registry, or one whose
        // memory the title released since (`released`), which the slot
        // shows until it is made again or its lists have finished.
        let (showing, released) = match r.by_handle.get(&handle) {
            Some(s) => (r.by_address.get(&s.address).and_then(|v| v.iter().find(|(h, _)| *h == handle)).map(|(_, old)| (s, old)), false),
            None => (r.lingering.get(&handle).map(|(s, old)| (s, old)), true),
        };
        let Some(new) = r.entries.get(&address).filter(|e| e.key == new_key).map(|e| e.hosted.clone()) else {
            let released = released && showing.is_some();
            // (Kept on the released texture; else made null.)
            if !released {
                r.show(handle, view, &texture);
            }
            return Some((texture, Err(released)));
        };
        let own = r.written.get(&handle) == Some(&key);
        // The record names the mip handle the slot shows: the same texture
        // by its name, the slot's own record or not.
        let same_mip_handle = |s: &Shown| s.address == address && crate::mips::is_handle(address);
        let class = match showing {
            None => SHOWED_NOTHING,
            Some((_, old)) if Arc::ptr_eq(old, &new) => SHOWED_SAME,
            Some((s, _)) if !own && !same_mip_handle(s) => SHOWED_COPIED,
            Some((s, _)) if same_texture(&s.key, &s.view, &new_key, desc) => {
                if s.address == address { SHOWED_IN_PLACE } else { SHOWED_MOVED }
            }
            // (At the same address too: the texture's levels dropped and
            // loaded again, or its memory released and given out again for
            // the same view, since the slot was made. The record names the
            // view the slot shows, of a host texture made since and not
            // filled yet.)
            Some((s, _)) if same_but_place(&s.key, &s.view, &new_key, desc) => {
                if s.address == address { SHOWED_IN_PLACE } else { SHOWED_MOVED }
            }
            Some(_) => SHOWED_OTHER,
        };
        if released && showing.is_some() {
            add(LINGER_MADE + usize::from(matches!(class, SHOWED_IN_PLACE | SHOWED_MOVED)), 1);
        }
        // Judged on the entry's texture while a newer one of the handle
        // waits for the drain that sends it ([`handle_shows`]).
        #[cfg(feature = "diagnostics")]
        if !r.waiting.is_empty() && r.waiting.contains_key(&address) {
            add(HANDLE_MADE_WAITING, 1);
        }
        // The same texture at two residencies, a volume's ([`same_texture`]).
        if desc[1] == 8 && matches!(class, SHOWED_IN_PLACE | SHOWED_MOVED) {
            add(VOLUME_SAME, 1);
        }
        #[cfg(feature = "diagnostics")]
        let diag = {
            let shown = showing.map(|(s, _)| s);
            let moved = matches!(class, SHOWED_OTHER | SHOWED_MOVED).then_some(shown).flatten().and_then(|s| {
                (s.address != address && same_but_place(&s.key, &s.view, &new_key, desc)).then(|| {
                    r.entries.get(&s.address).is_some_and(|e| showing.is_some_and(|(_, o)| Arc::ptr_eq(o, &e.hosted)))
                })
            });
            MakingSeen {
                handle,
                before_sub: copy_before(&new),
                moved,
                before: if own { crate::texlevels::BEFORE_OWN } else { crate::texlevels::BEFORE_COPIED },
                address,
                first: crate::resource::first_mip(desc),
                key: new_key,
                old_address: shown.map(|s| s.address),
            }
        };
        #[cfg(not(feature = "diagnostics"))]
        let diag = ();
        // Held on what it shows (below), or made of `texture` and noted so.
        // A slot of any class waits for a view younger than a running
        // submission ([`view_age`]): a list sent before the view was made
        // must not read it, whatever the slot showed. Judged on the note of
        // the very view the slot would be made of, read under this lock: a
        // view with none (the registry changed since the making ahead
        // above, or that making failed) waits too ([`view_young_at`]), and
        // the drain's making of the due slot makes it ahead again.
        let note = match &texture.texture {
            Ok((hosted, words)) if view_age() => Some(hosted.view_note(words)),
            // (Made null, or not watched: no view to wait for.)
            _ => None,
        };
        let young = note.is_some_and(|n| view_young_at(n, crate::host::finished()));
        if note == Some(None) {
            VIEW_UNNOTED.fetch_add(1, Relaxed);
        }
        let early = if class == SHOWED_SAME && !young { None } else { exposure(&new, young) };
        let keep = !ahead && early.is_some() && (young || matches!(class, SHOWED_IN_PLACE | SHOWED_MOVED | SHOWED_NOTHING));
        if !keep {
            r.show(handle, view, &texture);
        }
        Some((texture, Ok((new, class, early, keep, diag))))
    });
    let Some((texture, found)) = judged else { return Hold::Leave };
    let mut held = if HOLDING.load(Relaxed) > 0 { Some(held()) } else { None };
    let (new, class, early, keep, diag) = match found {
        Ok(found) => found,
        Err(released) => {
            // No texture to show: the making reads null (and counts why),
            // unless the slot shows a released texture: then it keeps it,
            // as the console's slot names memory with nothing loaded yet,
            // until its lists have finished ([`linger`]) or a record with
            // a texture comes.
            if let Some(h) = held.as_mut().and_then(|h| h.remove(&handle)) {
                HOLDING.fetch_sub(1, Relaxed);
                h.given_up(GAVE_UP_NO_TEXTURE);
            }
            if released {
                add(LINGER_KEPT, 1);
                return Hold::Keep;
            }
            return Hold::Make(None, texture);
        }
    };
    if keep {
        let held = held.get_or_insert_with(self::held);
        match held.get_mut(&handle) {
            Some(h) => {
                if !Arc::ptr_eq(&h.hosted, &new) {
                    add(HELD_NEWER, 1);
                }
                (h.key, h.hosted, h.due) = (key, new, false);
                h.nothing &= class == SHOWED_NOTHING;
            }
            None => {
                held.insert(
                    handle,
                    Held {
                        key,
                        hosted: new,
                        started: crate::host::started(),
                        frame: crate::frame::current(),
                        due: false,
                        nothing: class == SHOWED_NOTHING,
                    },
                );
                HOLDING.fetch_add(1, Relaxed);
                exposed(class, early);
                #[cfg(feature = "diagnostics")]
                if early == Some(false) {
                    let in_flight = crate::texlevels::in_flight(handle, diag.before_sub);
                    crate::texlevels::exposed(class, true, diag.moved, 0, in_flight, String::new);
                }
            }
        }
        if for_draw {
            add(HELD_BINDS, 1);
        }
        return Hold::Keep;
    }
    if let Some(h) = held.as_mut().and_then(|h| h.remove(&handle)) {
        HOLDING.fetch_sub(1, Relaxed);
        match class {
            SHOWED_IN_PLACE | SHOWED_MOVED => h.flipped(),
            SHOWED_NOTHING if h.nothing => h.flipped(),
            SHOWED_NOTHING => h.given_up(GAVE_UP_NOTHING),
            // (The same texture: a later record names what it waited for.)
            SHOWED_SAME => h.flipped(),
            _ => h.given_up(GAVE_UP_OTHER),
        }
    }
    Hold::Make(Some(Making { class, early, diag }), texture)
}

/// Whether the slot at `handle` may be made from its record `key` ahead of
/// the drain ([`By::Ahead`]), of the texture `found` the registry `r` has for
/// it at `address`: asked under the registry's lock the slot is then noted
/// under, inside the lock every making holds over its slot.
///
/// The making must need nothing from the title and give no list less than
/// the drain's would:
/// - The record is the slot's own still ([`slot_writing`]), or the one its
///   hold is from. The title may have written the slot again since it was
///   handed over, for a texture of its own that it can release meanwhile, or
///   have freed it ([`slot_freed`] takes the record's note away under this
///   lock).
/// - The texture is made ([`Hosted::made`]): none is placed here, and no make
///   in progress is waited for.
/// - Its copy runs before every list that can read the slot
///   ([`Hosted::copied_before_any_reader`]), so no hold is needed, and the
///   very view the slot gets is as old ([`view_age`]).
/// - No newer texture of the handle waits ([`handle_shows`]): the drain that
///   sends it makes the handle's slots, so one made now would be made twice.
///
/// Lock order: the registry's, then [`HELD`]'s or [`FREED`]'s.
fn ready_ahead(r: &Registry, handle: u64, key: u64, address: u64, found: &Found) -> bool {
    let Ok((hosted, words)) = &found.texture else { return false };
    let held_from_it = || HOLDING.load(Relaxed) > 0 && held().get(&handle).is_some_and(|h| h.key == key);
    let given_back = || FREED_COUNT.load(Relaxed) > 0 && freed().contains_key(&handle);
    !r.waiting.contains_key(&address)
        && hosted.made().is_some()
        && hosted.copied_before_any_reader()
        && !(view_age() && view_young_at(hosted.view_note(words), crate::host::finished()))
        && (r.written.get(&handle) == Some(&key) || held_from_it())
        && !given_back()
}

/// The held slots whose texture's copy now runs before every list that can
/// read them, or whose texture left the registry, marked due: the drain
/// makes each again (`Host::texture_send`, at every submission), and
/// [`hold`] decides it from its record.
///
/// The slot-upkeep worker may have made some of them since the landing that
/// let them go ([`held_copied`]); those are not held any more. One it makes
/// after this, before the drain comes to it, the drain finds made and
/// [`tried`] finds not held. The worker marks nothing due, so the mark is
/// always this drain's own.
pub(crate) fn due() -> Vec<u64> {
    let mut due = Vec::new();
    if HOLDING.load(Relaxed) > 0 {
        let mut held = held();
        due.extend(held.iter_mut().filter(|(_, h)| h.hosted.left.load(Relaxed) || h.hosted.copied_before_any_reader()).map(
            |(&handle, h)| {
                h.due = true;
                handle
            },
        ));
    }
    due
}

/// Whether any slot is held ([`hold`]), with no lock taken: a hint, which may
/// miss a hold begun just now. The next drain asks again ([`due`]).
pub(crate) fn any_held() -> bool {
    HOLDING.load(Relaxed) > 0
}

/// Puts into `slots`, emptied first, the held slots whose texture's copy now
/// runs before every list that can read them, for the slot-upkeep worker to
/// make ahead of the drain (`crate::descriptor` `upkeep`). Marks nothing and
/// ends no hold: each is judged again as it is made ([`ready_ahead`]), and
/// what that leaves, with the slots whose texture left the registry, is the
/// drain's ([`due`]).
pub(crate) fn held_copied(slots: &mut Vec<u64>) {
    slots.clear();
    if any_held() {
        let copied = |h: &Held| !h.hosted.left.load(Relaxed) && h.hosted.copied_before_any_reader();
        slots.extend(held().iter().filter(|(_, h)| copied(h)).map(|(&handle, _)| handle));
    }
}

/// Runs `f` while one slot is held. The caller holds [`HOLDS_TEST_LOCK`].
#[cfg(test)]
pub(crate) fn test_holding(f: impl FnOnce()) {
    let (slot, hosted) = (0x7e57_0000, Hosted::never_made());
    let held_from = Held { key: 1, hosted, started: 0, frame: 0, due: false, nothing: true };
    held().insert(slot, held_from);
    HOLDING.fetch_add(1, Relaxed);
    f();
    not_held(slot);
}

/// Held by every test that begins a hold or asks [`any_held`], [`held_copied`]
/// or [`due`], which read all the run's holds, and by those that have a freed
/// slot wait in `crate::slotfree`.
#[cfg(test)]
pub(crate) static HOLDS_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Forgets the slot at `handle` whole, as a test that is done with it leaves
/// it: nothing of it, and no texture it showed, is left for the next drain.
#[cfg(test)]
pub(crate) fn test_forget(handle: u64) {
    not_shown(handle);
    let left = super::uploads::with_queue(|q| q.unbind.extract_if(.., |(slot, _)| *slot == handle).collect::<Vec<_>>());
    drop(left);
}

/// Whether the slot at `handle` is held, and if so whether a drain has it due.
#[cfg(test)]
pub(crate) fn test_hold(handle: u64) -> Option<bool> {
    held().get(&handle).map(|h| h.due)
}

/// Whether the slot at `handle` is kept as the title freed it ([`freed_held`]).
#[cfg(test)]
pub(crate) fn test_freed(handle: u64) -> bool {
    freed().contains_key(&handle)
}

/// A making of the slot at `handle` off a bind found its record as the slot
/// was made (`crate::descriptor::host` `HostHeap::mirror`): the title wrote
/// back the view the slot shows, and a hold of the slot for another record
/// is over.
pub(crate) fn record_as_made(handle: u64) {
    if HOLDING.load(Relaxed) > 0
        && let Some(h) = held().remove(&handle)
    {
        HOLDING.fetch_sub(1, Relaxed);
        h.given_up(GAVE_UP_REVERTED);
    }
}

/// After the drain made the due slot at `handle` again: one still due was
/// not made (no shader-visible heap has the handle: every other making
/// ends the hold), and the hold is given up.
pub(crate) fn tried(handle: u64) {
    let mut held = held();
    if held.get(&handle).is_some_and(|h| h.due)
        && let Some(h) = held.remove(&handle)
    {
        HOLDING.fetch_sub(1, Relaxed);
        h.given_up(GAVE_UP_NOT_MADE);
    }
}

/// Diagnostics: the drain's makings of due slots took `us`.
pub(crate) fn flips_took(_us: u64) {
    add(FLIP_US, _us);
}
