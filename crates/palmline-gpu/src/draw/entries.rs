//! The word a table's list holds for one entry: a staged view's slot, a
//! single slot of the list's own, the null slot, or a table's constants.

use crate::draw::built::pack_table_word;
use std::sync::atomic::Ordering;

use palmline_shader::ResourceType;
use windows::Win32::Graphics::Direct3D12::*;

use crate::askwhy::{Ask, Who};
use crate::descriptor::View;
use crate::host::HostList;

use super::{HeldResource, State};
use super::built::{Entry, LASTS_SHIFT, Lasts, OWED, OWN_SHIFT, Own, Sight, count_view, lasts_of};
use super::memo::{Asker, Memo};
use super::readable::readable;

/// Single dynamic slots a list takes at a time (`State::single`).
const SINGLES_AT_ONCE: u32 = 16;

/// A table's constant view of `size` bytes at `address` inside a piece
/// (`crate::pieces`), not on 256 bytes of its buffer: where no program was
/// declared to write the piece, its bytes are its system copy's, read into
/// the list's scratch memory now, and the view reads them there. A piece's
/// system copy is final while the piece lives (a placed buffer's from its
/// place to its release; a vertex copy is not filled again after a bind).
/// Keep the copy on the card unless the same unwritten piece supplies
/// the whole view and the list has scratch memory for it.
fn piece_constants(list: &HostList, address: u64, size: u32) -> Option<Constants> {
    let (buffer, offset) = copy_piece_constants(address, size, || {
        let (buffer, offset, _, to) = list.scratch_view(u64::from(size))?;
        // SAFETY: the list owns these fresh scratch bytes until reset.
        let into = unsafe { std::slice::from_raw_parts_mut(to, size as usize) };
        Some(((buffer, offset), into))
    })?;
    Some(Constants::At(buffer.to_owned(), offset))
}

fn copy_piece_constants<'a, T>(
    address: u64,
    size: u32,
    scratch: impl FnOnce() -> Option<(T, &'a mut [u8])>,
) -> Option<T> {
    let (from, piece) = crate::pieces::readable_piece(address, u64::from(size), crate::pieces::Reader::Constants);
    let piece = piece?;
    // Scratch allocation can call D3D12. Recheck the owner after it returns.
    let Some((view, into)) = scratch() else {
        crate::host::CARD_CONSTANTS[11].fetch_add(1, Ordering::Relaxed);
        return None;
    };
    let from = usize::try_from(from).ok()?;
    let len = size as usize;
    let into = into.get_mut(..len)?;
    // Hold the mapping before STATE, as for rectangle reads. A remap in
    // progress or a fault leaves the copy to the card.
    let mapped = crate::watch::title_memory_reading_now(from, len)?;
    piece.with_source(from, len, || {
        crate::safecopy::copy_known(from as *const u8, into.as_mut_ptr(), len).then_some(())
    })?;
    drop(mapped);
    #[cfg(feature = "diagnostics")]
    crate::regions::read_any(from, len);
    Some(view)
}

/// Where a draw reads the constants of a table's constant view
/// ([`table_constants`]).
pub(super) enum Constants {
    /// In the heap view (`HostHeap::heap_view`), at this offset in units of
    /// 16 bytes: the card reads the fed heap's bytes where they are.
    InHeap(u32),
    /// At this byte of a buffer of the host's, on 256 bytes with room for
    /// the view: a raw view is made of them at a slot of the list's own.
    At(ID3D12Resource, u64),
}

/// Where a table's constant view of `size` bytes at `address` reads its
/// constants for a draw of `list`: in the heap view of `host`, the title's
/// graphics heap fed in the card's memory; the copy on the card where
/// flights write them; the host copy of memory the GPU owns (inside a
/// piece, off 256 bytes: the list's scratch memory, filled now from the
/// piece's system copy); else the list's scratch memory, filled
/// when it is submitted (none without scratch memory).
fn table_constants(
    list: &HostList,
    host: &crate::descriptor::host::HostHeap,
    memo: &mut Memo,
    address: u64,
    size: u32,
) -> Option<Constants> {
    #[cfg(feature = "diagnostics")]
    use crate::descriptor::host::drawstat;
    // Fed in the card's memory (`crate::heapfeed`): read where it is, at its
    // offset in the heap view. Its bytes are complete before the list is
    // closed (announced before, and the list's submission goes behind their
    // copies). The ask for its refresh moves no bytes: the submission reads
    // it as the list's read of that memory.
    if crate::heapfeed::holds(address, u64::from(size))
        && let Some(shadow) = memo.find(address, u64::from(size), Asker::Constants)
        && shadow.fed()
    {
        if let Some(units) = host.heap_view(address, size) {
            shadow.refresh(list, address, u64::from(size), Ask::sized(Who::TableCbv, u64::from(size)));
            crate::host::CONSTANTS_IN_PLACE.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::CONSTANTS_OFF_256, u64::from(!address.is_multiple_of(256)));
            return Some(Constants::InHeap(units));
        }
        // No heap view: on 256 bytes with the view's room, bound in the card
        // buffer where it is, as a root view is; else filled from title
        // memory below.
        if shadow.room(address) >= u64::from(size).next_multiple_of(256)
            && let Some(offset) = shadow.offset_in(address).filter(|at| at.is_multiple_of(256))
        {
            shadow.refresh(list, address, u64::from(size), Ask::sized(Who::TableCbv, u64::from(size)));
            return Some(Constants::At(shadow.buffer.clone(), offset));
        }
        #[cfg(feature = "diagnostics")]
        drawstat::add(drawstat::CONSTANTS_NOT_VIEWED, 1);
    }
    // Memory whose bytes are in a buffer on the card (what flights' shaders
    // write, or memory the GPU owns): read there. On 256 bytes with the
    // view's room they are read where they are, as the console reads them
    // and as a root view is (`root_view`): the title's barriers order the
    // read behind the write. Elsewhere the bytes are copied on the card
    // into the list's constants buffer, a copy between two transitions
    // behind a wait for every earlier store; or, inside a piece no program
    // writes, read on the CPU from its system copy.
    let on_card = |shadow: &std::sync::Arc<crate::shadow::Shadow>, which: usize| {
        shadow.refresh(list, address, u64::from(size), Ask::sized(Who::TableCbv, u64::from(size)));
        let gpu = shadow.gpu(address);
        let reason = if !gpu.is_multiple_of(256) {
            if address.is_multiple_of(256) {
                crate::host::CARD_CONSTANTS[7].fetch_add(1, Ordering::Relaxed);
            }
            // Inside a piece: its system copy's bytes, read on the CPU with
            // no copy on the card where no program writes the piece
            // ([`piece_constants`]).
            if shadow.pieces_buffer() {
                crate::host::CARD_CONSTANTS[8].fetch_add(1, Ordering::Relaxed);
                if let Some(at) = piece_constants(list, address, size) {
                    crate::host::CARD_CONSTANTS[9].fetch_add(1, Ordering::Relaxed);
                    return Some(at);
                }
            }
            crate::host::CARD_CONSTANTS[which + 1].fetch_add(1, Ordering::Relaxed);
            "not on 256 bytes of the host buffer"
        } else if shadow.room(address) < u64::from(size).next_multiple_of(256) {
            crate::host::CARD_CONSTANTS[which + 2].fetch_add(1, Ordering::Relaxed);
            "no room for the view in the host buffer"
        } else if let Some(offset) = shadow.offset_in(address).filter(|at| at.is_multiple_of(256)) {
            crate::host::CARD_CONSTANTS[which].fetch_add(1, Ordering::Relaxed);
            return Some(Constants::At(shadow.buffer.clone(), offset));
        } else {
            "not on 256 bytes of the host buffer's own bytes"
        };
        // The first copies in each 64 KiB of title memory, named: what the
        // title keeps there says what would let the view be bound.
        // Once the 32 are named, no recording thread takes the lock again.
        static NAMED: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
        static ALL_NAMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !ALL_NAMED.load(std::sync::atomic::Ordering::Relaxed) {
            let (start, len) = shadow.span();
            let mut named = NAMED.lock().unwrap_or_else(|e| e.into_inner());
            if named.len() < 32 && !named.contains(&(address >> 16)) {
                named.push(address >> 16);
                tracing::debug!(
                    "constant view: copied on the card ({reason}): title {address:#x}, {size} bytes, {:#x} bytes \
                     into the copy of {start:#x}+{len:#x}",
                    address - start,
                );
            }
            if named.len() >= 32 {
                ALL_NAMED.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        list.card_constants_at(shadow, address, u64::from(size)).map(|(buffer, at)| Constants::At(buffer, at))
    };
    if crate::host::late()
        && crate::host::flights_write(address as usize, address as usize + size as usize)
        && let Some(shadow) = memo.find(address, u64::from(size), Asker::Constants)
        && !shadow.writes_stay()
        && crate::host::flights_write_only(&shadow, address as usize, address as usize + size as usize)
        && let Some(at) = on_card(&shadow, 0)
    {
        return Some(at);
    }
    let len = u64::from(size);
    let card = if (crate::regions::owned(address as usize, size as usize) || crate::pieces::holds(address, len))
        && let Some(shadow) = memo.find(address, len, Asker::Constants)
        && shadow.owned()
    {
        on_card(&shadow, 3)
    } else {
        None
    };
    constants_or_fill(list, address, len, crate::host::StepFrom::FillTable, card, || {
        if crate::regions::touches_owned(address as usize, size as usize) {
            crate::regions::refused(crate::regions::Refused::Constants, address as usize, size as usize);
        }
        let (buffer, offset, _, to) = list.scratch_view(len)?;
        #[cfg(feature = "diagnostics")]
        drawstat::add(drawstat::CONSTANTS_FILLED, 1);
        Some((Constants::At(buffer.to_owned(), offset), to))
    })
}

/// A deferred fill remembers only the system pointer. Never queue one for
/// a piece, even if the shadow lookup or the copy on the card failed.
pub(super) fn constants_or_fill<T>(
    list: &HostList,
    address: u64,
    len: u64,
    from: crate::host::StepFrom,
    card: Option<T>,
    scratch: impl FnOnce() -> Option<(T, *mut u8)>,
) -> Option<T> {
    if card.is_some() || crate::pieces::holds(address, len) {
        return card;
    }
    let (view, to) = scratch()?;
    list.defer_fill(to, address as *const u8, len as usize, from);
    Some(view)
}

impl State {
    /// The word a table's list holds for the record at `handle`, an entry
    /// its layout names as `kind`: the host view slot of its staged view; a
    /// single slot of the list's own for a view not staged here; the null
    /// slot for no view. For a constant view, where its constants lie: their
    /// offset in the heap view, or a single slot of the list's own made a
    /// raw view of them ([`table_constants`]). `read`: the binding stage
    /// reads the entry, and the view's memory is made readable for `kind`.
    /// The entry says whether that work is owed at its next read by a
    /// stage: unless the list's bits say its staged slot is ready
    /// ([`Seen`]), or `readable` gave a steady answer for a view at a slot
    /// of the list's own; and how long the work done stands ([`Lasts`]). A
    /// constant view's place owes nothing while the list stands: its bytes
    /// were asked for when it was made. None if a single slot is needed and
    /// none is free. `title`: the index of the record's descriptor in its
    /// heap, none past the heap's end (the caller's [`entries_in`]).
    ///
    /// `kept`: at a walk again of a list, the entry's word as built when it
    /// is the list's own ([`Own`]): taken again where the record still asks
    /// for that kind of word, with its view's memory made readable again and
    /// nothing made.
    ///
    /// A staged slot the list named already whose view the list made
    /// readable with nothing left to do ([`Seen`]) is named with no more
    /// work: its record's slot is found with one load
    /// (`crate::descriptor::stage::quick`). Otherwise the view is taken
    /// (found, or made now; nothing is held for it, [`State::live`]) and
    /// made readable.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn list_entry(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        staged_here: bool,
        slot: Option<crate::descriptor::SlotKind>,
        kind: ResourceType,
        read: bool,
        kept: Option<(Own, u32)>,
    ) -> Option<Entry> {
        use crate::descriptor::SlotKind;
        use crate::descriptor::stage::{self, Found, Got};
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        let count = |_what: usize| {
            #[cfg(feature = "diagnostics")]
            drawstat::add(_what, 1);
        };
        #[cfg(feature = "diagnostics")]
        let (staged_kind, constant_kind, single_kind, null_kind, elsewhere_kind) =
            (drawstat::LIST_STAGED, drawstat::LIST_CONSTANT, drawstat::LIST_SINGLE, drawstat::LIST_NULL, drawstat::LIST_ELSEWHERE);
        #[cfg(feature = "diagnostics")]
        let constant_made_kind = drawstat::CONSTANTS_MADE;
        #[cfg(not(feature = "diagnostics"))]
        let (staged_kind, constant_kind, single_kind, null_kind, elsewhere_kind, constant_made_kind) = (0, 0, 0, 0, 0, 0);
        // The word kept for the entry, if it was of this kind.
        let kept_as = |own: Own| kept.and_then(|(was, word)| (was == own).then_some(word));
        // Diagnostics: an entry the layout names as constants whose record
        // is another view's (the stage reads that view's slot as a raw view
        // of constants).
        let as_constants = || {
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::CONSTANTS_OTHER_RECORD, u64::from(kind == ResourceType::Cbv));
        };
        let Some(slot) = slot else {
            count(null_kind);
            return Some(Entry { word: host.title_null(), owed: false, lasts: Lasts::List, own: Own::None });
        };
        // Named by the list already, with nothing left to make readable (or
        // nothing to make readable now: the stage does not read it).
        if staged_here
            && let SlotKind::Staged(ref r) = slot
            && let Some(q) = stage::quick(r)
            && let Some(n) = stage::numbered(q.index)
            && self.seen.named.test(n)
        {
            let ready = self.seen.ready(list, n, kind, q.texture);
            if ready.is_some() || !read {
                #[cfg(feature = "diagnostics")]
                self.repeat_checked(list, r, read && !q.texture);
                count_view(if q.carried { Sight::Carried } else { Sight::Table });
                count_view(Sight::Repeat);
                count(staged_kind);
                as_constants();
                let lasts = ready.unwrap_or(Lasts::Counts);
                return Some(Entry { word: pack_table_word(q.index, host), owed: ready.is_none(), lasts, own: Own::None });
            }
        }
        // What follows a view's slot: its memory made readable if the stage
        // reads the entry.
        let after = |view: &View, staged: Option<&stage::Taken>| {
            if read { readable(list, kind, view, staged) } else { None }
        };
        // A buffer view the stage reads left null: counted by why for the
        // stage's program (`crate::nullviews`).
        #[cfg(feature = "diagnostics")]
        crate::nullviews::clear();
        let null_read = |_view: &View| {
            #[cfg(feature = "diagnostics")]
            if read {
                crate::nullviews::note(crate::nullviews::buffer_why(crate::nullviews::last()), 0, 0, _view);
            }
        };
        let view = match slot {
            SlotKind::Staged(r) if staged_here => match stage::take(&r, &self.live) {
                Got::Staged(taken) => {
                    // What its making noted (a structured view read raw).
                    #[cfg(feature = "diagnostics")]
                    let why = taken.why();
                    #[cfg(not(feature = "diagnostics"))]
                    let why = 0;
                    #[cfg(feature = "diagnostics")]
                    if read {
                        crate::nullviews::note(crate::nullviews::buffer_why(why), 0, 0, taken.view());
                    }
                    let index = taken.index();
                    let n = stage::numbered(index);
                    count_view(match (taken.made, taken.found) {
                        (true, _) => Sight::Made,
                        (false, Found::Table) => Sight::Table,
                        (false, Found::Carried) => Sight::Carried,
                        (false, Found::Fallback) => Sight::Fallback,
                    });
                    match n {
                        Some(n) if self.seen.named.test(n) => count_view(Sight::Repeat),
                        _ => {
                            count_view(Sight::First);
                            if let Some(n) = n {
                                self.seen.named.set(n);
                            }
                        }
                    }
                    let texture = crate::descriptor::host::is_texture_view(taken.view());
                    // (A view whose making noted something is made
                    // readable at every use: the note is counted so.)
                    if !n.is_some_and(|n| self.seen.ready(list, n, kind, texture).is_some())
                        && let Some(steady) = after(taken.view(), Some(&taken))
                        && let Some(n) = n
                        && why == 0
                    {
                        self.seen.made_ready(list, n, steady);
                    }
                    // Owed at its next read unless the list's bits say the
                    // slot is ready for the kind.
                    let ready = n.and_then(|n| self.seen.ready(list, n, kind, texture));
                    count(staged_kind);
                    as_constants();
                    let lasts = ready.unwrap_or(Lasts::Counts);
                    return Some(Entry { word: pack_table_word(index, host), owed: ready.is_none(), lasts, own: Own::None });
                }
                Got::Direct(view) | Got::Other(view) => Some(view),
                Got::Refused(view) => {
                    null_read(&view);
                    let index = match kept_as(Own::Refused) {
                        Some(index) => index,
                        None => {
                            let index = self.single(heap_key, host)?;
                            host.make_null_for(index, &view);
                            index
                        }
                    };
                    let steady = after(&view, None);
                    count(single_kind);
                    as_constants();
                    return Some(Entry { word: pack_table_word(index, host), owed: steady.is_none(), lasts: lasts_of(steady), own: Own::Refused });
                }
                Got::Gone => None,
            },
            SlotKind::Staged(r) => {
                let view = crate::descriptor::record_view(r);
                if view.as_ref().is_some_and(|v| !matches!(v, View::Constant(..))) {
                    count(elsewhere_kind);
                }
                view
            }
            SlotKind::Constant(address, size) => Some(View::Constant(address, size)),
            SlotKind::Other => None,
        };
        let constants = |word: u32| Some(Entry { word, owed: false, lasts: Lasts::List, own: Own::Place });
        // A constant view's place, kept: its bytes were asked for when it was
        // made.
        if matches!(view, Some(View::Constant(..)))
            && let Some(word) = kept_as(Own::Place)
        {
            count(constant_kind);
            return constants(word);
        }
        match view {
            // The null constant view (no address, or no bytes): the
            // console's view of no bytes reads zeros, so does the raw view
            // the shader reads it through. (A raw view of its scratch would
            // hold no fewer than four bytes, which no fill writes.)
            Some(View::Constant(address, size)) if address == 0 || size == 0 => {
                let index = self.null_constants(heap_key, host)?;
                count(constant_kind);
                #[cfg(feature = "diagnostics")]
                drawstat::add(drawstat::CONSTANTS_NULL, 1);
                constants(index)
            }
            // A constant view: where its constants lie, for the shader's
            // raw loads (`palmline_shader::emit::SLOT_TABLES`).
            Some(View::Constant(address, size)) => match table_constants(list, host, &mut self.memo, address, size) {
                Some(Constants::InHeap(units)) => {
                    count(constant_kind);
                    // Diagnostics: the bytes kept for the compare once the
                    // list has run (`crate::constcheck`); and an entry the
                    // layout names as another kind of view, which reads the
                    // null slot for this dword.
                    #[cfg(feature = "diagnostics")]
                    {
                        list.heap_constants(address, size, self.pipeline);
                        drawstat::add(drawstat::CONSTANTS_OTHER_KIND, u64::from(kind != ResourceType::Cbv));
                    }
                    constants(palmline_shader::emit::CONSTANTS_IN_HEAP | units)
                }
                Some(Constants::At(buffer, offset)) => {
                    let index = self.single(heap_key, host)?;
                    // (With the room a constant buffer view of them had:
                    // each source holds them on 256 bytes.)
                    host.raw_at(index, &buffer, offset, u64::from(size).next_multiple_of(256));
                    count(constant_kind);
                    count(constant_made_kind);
                    constants(index)
                }
                None => {
                    count(null_kind);
                    Some(Entry { word: host.title_null(), owed: false, lasts: Lasts::List, own: Own::None })
                }
            },
            Some(view) => {
                let index = match kept_as(Own::View) {
                    Some(index) => index,
                    None => {
                        let index = self.single(heap_key, host)?;
                        if let Some(resource) = host.make_held(index, &view) {
                            self.held.push(HeldResource(resource));
                        }
                        index
                    }
                };
                null_read(&view);
                let steady = after(&view, None);
                count(single_kind);
                as_constants();
                Some(Entry { word: pack_table_word(index, host), owed: steady.is_none(), lasts: lasts_of(steady), own: Own::View })
            }
            None => {
                once!("table entry: one its layout names holds no view, it is given the null slot");
                count(null_kind);
                Some(Entry { word: host.title_null(), owed: false, lasts: Lasts::List, own: Own::None })
            }
        }
    }

    /// A list's entry for the view whose record is at `handle`, made in a
    /// single slot of the stage's own list, for a stage whose program takes
    /// as a slot alone an entry named by its bytes' place ([`bytes_word`],
    /// `slot_views`); the view's
    /// memory made readable as `kind`, the layout's class of the entry. The
    /// null slot where the record names no view; None if no single slot is
    /// free.
    pub(super) fn view_entry(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        handle: u64,
        kind: ResourceType,
    ) -> Option<u32> {
        let Some(view) = crate::descriptor::view(handle) else {
            return Some(host.title_null());
        };
        let index = self.single(heap_key, host)?;
        if let Some(resource) = host.make_held(index, &view) {
            self.held.push(HeldResource(resource));
        }
        readable(list, kind, &view, None);
        crate::tablefill::add(crate::tablefill::N::ByteViews, 1);
        Some(pack_table_word(index, host))
    }

    /// A list's entry for `view`, at a place the shader moves halves
    /// through, shown as `twin`, its unsigned twin (`crate::halves`): a
    /// single slot of the stage's own list; the view's memory made readable
    /// as `kind`, the layout's class of the entry. None if no single slot is
    /// free.
    pub(super) fn twin_entry(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        view: &View,
        twin: &View,
        kind: ResourceType,
    ) -> Option<u32> {
        let index = self.single(heap_key, host)?;
        if let Some(resource) = host.make_held(index, twin) {
            self.held.push(HeldResource(resource));
        }
        readable(list, kind, view, None);
        crate::halves::add(crate::halves::N::Twins, 1);
        Some(pack_table_word(index, host))
    }

    /// The slot of the list's own, in the view heap `heap_key`, that reads
    /// zeros as a raw view: what a table's null constant view is read
    /// through. Made at the list's first such entry, held with its other
    /// dynamic slots; kept in `list_views` under no chunk.
    fn null_constants(&mut self, heap_key: usize, host: &crate::descriptor::host::HostHeap) -> Option<u32> {
        if let Some(&index) = self.list_views.get(&(heap_key, 0)) {
            return Some(index);
        }
        let index = self.single(heap_key, host)?;
        host.null_raw_at(index);
        self.list_views.insert((heap_key, 0), index);
        Some(index)
    }

    /// A single dynamic slot of the view heap `heap_key`
    /// for this list, taken [`SINGLES_AT_ONCE`] at a time and held with the
    /// list's other dynamic slots until its submission has run.
    pub(super) fn single(&mut self, heap_key: usize, host: &crate::descriptor::host::HostHeap) -> Option<u32> {
        if self.singles.0 != heap_key {
            self.singles = (heap_key, Vec::new());
        }
        if let Some(index) = self.singles.1.pop() {
            return Some(index);
        }
        let (first, n) = match host.dynamic(SINGLES_AT_ONCE) {
            Some(first) => (first, SINGLES_AT_ONCE),
            None => (host.dynamic(1)?, 1),
        };
        self.dynamic.push((heap_key, first, n));
        #[cfg(feature = "diagnostics")]
        crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::LIST_SINGLES, u64::from(n));
        self.singles.1.extend((first + 1..first + n).rev());
        Some(first)
    }
}

/// The kind a list's entry is made readable as: its class in the table's
/// layout ([`Built::entries`]).
pub(super) fn entry_kind(entry: u32) -> ResourceType {
    match entry >> crate::tablefill::CLASS_SHIFT & 3 {
        crate::tablefill::SRV => ResourceType::Srv,
        crate::tablefill::UAV => ResourceType::Uav,
        _ => ResourceType::Cbv,
    }
}

/// The word of the table entry whose already-read record is `record` if it
/// carries bytes of the fed heap (`crate::descriptor::stage::carried_bytes`): their place in
/// the heap view (`palmline_shader::emit::BYTES_IN_HEAP`), and the list's
/// read of them noted, as for a table's constants ([`table_constants`]):
/// they are complete before the list is closed, and its submission goes
/// behind their copies. No view is made and nothing is held; the word
/// stands while the list does. None for any other record, and for bytes the
/// heap view does not show on 16 bytes (or with no heap view): that entry
/// is a view like any other.
pub(super) fn bytes_word(
    list: &HostList,
    host: &crate::descriptor::host::HostHeap,
    record: &crate::descriptor::Record,
) -> Option<u32> {
    let (at, len) = crate::descriptor::stage::carried_bytes(record)?;
    let units = host.heap_view(at, len)?;
    let copy = crate::heapfeed::copy_holding(at, u64::from(len))?;
    copy.refresh(list, at, u64::from(len), Ask::sized(Who::TableSrv, u64::from(len)));
    Some(palmline_shader::emit::BYTES_IN_HEAP | units)
}

/// A list's entry (its index and class) with what a walk found: what its
/// word is ([`Own`]), whether its work is owed again ([`OWED`]) and how long
/// the work done stands ([`Lasts`]).
pub(super) fn walked(entry: u32, found: &Entry) -> u32 {
    entry & !(3 << OWN_SHIFT | OWED | 3 << LASTS_SHIFT)
        | (found.own as u32) << OWN_SHIFT
        | if found.owed { OWED } else { 0 }
        | (found.lasts as u32) << LASTS_SHIFT
}

#[cfg(test)]
mod piece_tests {
    use super::*;

    fn check_piece_fill(from: crate::host::StepFrom) {
        use crate::host::pix_test_support::{mock_host_list, submit_deferred};
        use crate::pieces::test_support::{ADDRESS, PieceRange};

        let piece = [0x33u8; 32];
        let mut ordinary = [0x44u8; 16];
        let mut rejected = [0xaau8; 16];
        let mut filled = [0xbbu8; 16];
        let range = PieceRange::new();
        range.place(&piece);
        let (list, _log) = mock_host_list();
        let view = constants_or_fill(&list, ADDRESS + 16, 16, from, None, || {
            Some((1, rejected.as_mut_ptr()))
        });
        assert_eq!(view, None, "no card copy for a piece");
        assert_eq!(constants_or_fill(&list, ADDRESS + 16, 16, from, Some(2), || panic!("already on card")), Some(2));
        let view = constants_or_fill(&list, ordinary.as_ptr() as u64, 16, from, None, || {
            Some((3, filled.as_mut_ptr()))
        });
        assert_eq!(view, Some(3));
        ordinary.fill(0x55);
        submit_deferred(&list);
        assert_eq!(filled, [0x55; 16], "{from:?} reads ordinary memory at submission");
        assert_eq!(rejected, [0xaa; 16], "{from:?} must never read a piece at submission");
    }

    #[test]
    fn table_constants_without_card_copy_never_defer_a_piece() {
        check_piece_fill(crate::host::StepFrom::FillTable);
    }

    #[test]
    fn root_view_without_card_copy_never_defers_a_piece() {
        check_piece_fill(crate::host::StepFrom::FillRoot);
    }

    /// cargo test --release -p palmline-gpu --lib piece_constants_contention -- --ignored --nocapture
    /// Only the other piece churns: even the single-lookup baseline can
    /// safely copy. Both paths take the same mapping lease and copy bytes.
    #[test]
    #[ignore = "CPU benchmark with concurrent piece release and placement"]
    fn piece_constants_contention() {
        use crate::pieces::test_support::{ADDRESS, PieceRange};
        use std::sync::Barrier;
        use std::time::{Duration, Instant};

        const READERS: usize = 8;
        const COPIES: usize = 50_000;
        const LEN: usize = 256;
        const AT: u64 = ADDRESS + 16;
        const OTHER: u64 = ADDRESS + 4096;

        let measure = |checked: bool| {
            let src = [0x37u8; LEN + 16];
            let other = [0xabu8; LEN];
            let range = PieceRange::new();
            range.place(&src);
            range.place_at(OTHER, &other);
            let start = Barrier::new(READERS + 1);
            std::thread::scope(|scope| {
                let readers: Vec<_> = (0..READERS).map(|_| scope.spawn(|| {
                    let mut dst = [0u8; LEN];
                    start.wait();
                    for _ in 0..COPIES {
                        if checked {
                            copy_piece_constants(AT, LEN as u32, || Some(((), &mut dst))).unwrap();
                        } else {
                            let (from, piece) = crate::pieces::readable_piece(AT, LEN as u64, crate::pieces::Reader::Constants);
                            assert!(piece.is_some());
                            let _mapped = crate::watch::title_memory_reading_now(from as usize, LEN).unwrap();
                            assert!(crate::safecopy::copy_known(from as *const u8, dst.as_mut_ptr(), LEN));
                        }
                        std::hint::black_box(&dst);
                    }
                    assert_eq!(dst, [0x37; LEN]);
                })).collect();
                let mut churn = 0;
                let begin = Instant::now();
                start.wait();
                while readers.iter().any(|r| !r.is_finished()) {
                    crate::pieces::released(other.as_ptr() as usize, other.len());
                    range.place_at(OTHER, &other);
                    churn += 1;
                }
                (begin.elapsed(), churn)
            })
        };
        // Alternate order to distribute warm-up and clock changes.
        let mut elapsed = [Duration::ZERO; 2];
        let mut churn = [0usize; 2];
        for checked in [false, true, true, false, false, true, true, false] {
            // Timing out inside the scope would still join stuck readers.
            // Bound the entire sample, including the writer's lock waits.
            let (tx, rx) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                let _ = tx.send(measure(checked));
            });
            let (time, releases) = rx.recv_timeout(Duration::from_secs(30))
                .expect("piece reader/writer sample stalled or failed");
            worker.join().expect("sample finished");
            elapsed[checked as usize] += time;
            churn[checked as usize] += releases;
        }
        let ops = READERS * COPIES * 4;
        for (i, label) in ["single", "checked"].iter().enumerate() {
            let seconds = elapsed[i].as_secs_f64();
            eprintln!("{label} readers={READERS} bytes={LEN} copies={ops} ns/op={:.2} copies/s={:.2} churn/s={:.2}",
                seconds * 1e9 / ops as f64, ops as f64 / seconds, churn[i] as f64 / seconds);
        }
    }

    #[test]
    fn piece_constants_reject_reuse_during_scratch_allocation() {
        use crate::pieces::test_support::{ADDRESS, PieceRange};

        let mut src = [0x11; 32];
        let mut dst = [0xaa; 16];
        let range = PieceRange::new();
        range.place(&src);
        let result = copy_piece_constants(ADDRESS + 16, 16, || {
            crate::pieces::released(src.as_ptr() as usize, src.len());
            src.fill(0x55);
            range.place(&src);
            Some(((), &mut dst))
        });
        assert_eq!(result, None, "both addresses now belong to another generation");
        assert_eq!(dst, [0xaa; 16]);
        assert_eq!(copy_piece_constants(ADDRESS + 16, 16, || Some(((), &mut dst))), Some(()));
        assert_eq!(dst, [0x55; 16]);
        crate::pieces::released(src.as_ptr() as usize, src.len());
        assert_eq!(copy_piece_constants::<()>(ADDRESS + 16, 16, || panic!("no live piece")), None);
    }

    #[test]
    fn piece_constants_reject_a_view_ending_in_alignment_padding() {
        use crate::pieces::test_support::{ADDRESS, PieceRange};

        let mut src = [0x11; 48];
        src[16..32].fill(0x33);
        let mut dst = [0xaa; 16];
        let range = PieceRange::new();
        range.place(&src[..32]);
        assert_eq!(copy_piece_constants(ADDRESS + 17, 16, || Some(((), &mut dst))), None);
        assert_eq!(dst, [0xaa; 16]);
        assert_eq!(copy_piece_constants(ADDRESS + 16, 16, || Some(((), &mut dst))), Some(()));
        assert_eq!(dst, [0x33; 16]);
    }

    #[test]
    fn piece_constants_recheck_gpu_writes_after_scratch_allocation() {
        use crate::pieces::test_support::{ADDRESS, PieceRange};

        let src = [0x11; 32];
        let mut dst = [0xaa; 16];
        let range = PieceRange::new();
        range.place(&src);
        assert_eq!(copy_piece_constants(ADDRESS + 16, 16, || Some(((), &mut dst))), Some(()));
        assert_eq!(dst, [0x11; 16]);
        dst.fill(0xaa);
        let result = copy_piece_constants(ADDRESS + 16, 16, || {
            crate::pieces::gpu_written(ADDRESS, 32);
            Some(((), &mut dst))
        });
        assert_eq!(result, None);
        assert_eq!(dst, [0xaa; 16]);
        assert_eq!(copy_piece_constants::<()>(ADDRESS + 16, 16, || panic!("already written")), None);
    }
}
