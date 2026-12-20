//! A table's list kept across binds: made where it does not stand, walked
//! again where it does, and the diagnostics checks of what it carries.

use crate::draw::built::table_word_slot;
#[cfg(feature = "diagnostics")]
use std::sync::atomic::{AtomicU64, Ordering};

use palmline_shader::ResourceType;

use crate::descriptor::View;
use crate::host::HostList;
use crate::tablefill::Described;

use super::State;
use super::built::{
    Built, Counts, Entry, LASTS_SHIFT, Lasts, OWED, Own, Reads, Sight, Steady, TableSlot,
    count_view,
};
use super::entries::{bytes_word, entry_kind, walked};
use super::readable::readable;

/// Whether a list can be built from the list before it ([`State::stand`]):
/// the layout, read now, names the same entries in the same order (each
/// its index and class), and the list before holds a record for each. The
/// last is the list's own invariant, and a list that breaks it is built
/// whole: a build from it would read and write records it does not have
/// (larp #3844).
fn names_the_same(entries: &[u32], before: &[u32], records: usize) -> bool {
    const SHAPE: u32 = crate::tablefill::INDEX | 3 << crate::tablefill::CLASS_SHIFT;
    entries.len() == before.len()
        && records == entries.len()
        && entries.iter().zip(before).all(|(e, old)| (e ^ old) & SHAPE == 0)
}

/// Whether the words of the list before, and the places of their entries,
/// are sized as a whole build sizes them for a table of `count` slots (a
/// word and a place for each slot, one of each for an empty table). A build
/// from the list before reads and writes both by an entry's index, so a
/// list whose sizes are others is built whole, as one short of records is.
fn sized_for(count: u32, words: usize, at: usize) -> bool {
    words == count.max(1) as usize && at == words
}

/// The repeat check found a skipped push of `what` (at `at`, under the
/// note `note`) missing: counted, the first 16 said.
#[cfg(feature = "diagnostics")]
pub(super) fn repeat_differs(what: &str, at: u64, note: u64) {
    use crate::descriptor::host::drawstat;
    drawstat::add(drawstat::REPEAT_DIFFERENT, 1);
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Ordering::Relaxed) < 16 {
        tracing::warn!(
            at = format_args!("{at:#x}"),
            note,
            "bind path check: {what} was skipped as a repeat but its list does not have it (the first 16 are said)"
        );
    }
}

/// How many of the entries of `table`, a handle that lies in `heap`
/// ([`crate::descriptor::Heap::index`]), lie in the heap: the first so
/// many. Entry k, at `table` + 32·k, is at or past the heap's start as
/// `table` is, so it lies in the heap exactly when it is below the heap's
/// end ([`crate::descriptor::Heap::end`]): when k < ceil((end − table) / 32).
/// Found once for a table, so that no entry's test divides; past these, an
/// entry has no record (`State::list_entry` names the null slot).
fn entries_in(heap: &crate::descriptor::Heap, table: u64) -> u32 {
    u32::try_from(heap.end().saturating_sub(table).div_ceil(32)).unwrap_or(u32::MAX)
}

/// Whether a build asks for the kept views of its table's entries ahead of
/// their lookups (`crate::descriptor::load_ahead`; `PALMLINE_TABLE_PREFETCH`,
/// off unless an on word).
fn load_ahead() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| palmline_core::switch::asked("PALMLINE_TABLE_PREFETCH").unwrap_or(false))
}

impl State {
    /// Makes `built` the list of the view table at `table`, descriptor
    /// `first` of `heap`, as `described` lays it out, for a bind by a stage
    /// that reads the entries `reads`, under the counts `now` ([`Built`]).
    /// Where the list does not stand it is built: every entry's slot taken,
    /// the memory of those the stage reads made readable, but for the
    /// entries carried from the list of the fill before ([`Built`]), whose
    /// owed work is then done as a standing list's (and theirs alone: the
    /// build did the work of the entries it found). Where it
    /// stands, a staged slot that may have moved has every entry taken
    /// again, and a count moved leaves owed the work of the entries whose
    /// work lasted until it ([`Lasts`]); then, if any entry is owed, the
    /// work owed by the entries the stage reads is done, and nothing else
    /// is read. None (and the list not made) if the description gives no
    /// layout, an entry needs a single slot and none is free, or there is no
    /// scratch memory.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn stand(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap: &crate::descriptor::Heap,
        heap_key: usize,
        staged_here: bool,
        (table, first, described): (u64, u32, Described),
        now: Counts,
        reads: Reads<'_>,
        built: &mut Built,
    ) -> Option<()> {
        use crate::tablefill::{self, N};
        let writes = match described {
            Described::Persistent(i) => tablefill::writes(i),
            _ => 0,
        };
        let stands = built.made
            && built.part == self.part
            && built.list == list.id()
            && built.live == self.live.serial()
            && built.heap == heap_key
            && built.writes == writes;
        // The entries with a record: those in the heap ([`entries_in`]).
        let in_heap = entries_in(heap, table);
        let title = |k: u32| (k < in_heap).then_some(first + k);
        let handle = |k: u32| table + u64::from(k) * 32;
        if !stands {
            let _split = super::bindsplit::span(super::bindsplit::BUILD);
            // Built from the list of the fill before at this root slot
            // ([`Built`]), where that list would stand now but for the new
            // fill: it stood when this fill was bound, in the same part of
            // the title's list, host list, live serial and view heap, with
            // no staged slot moved since its words were taken, and the
            // layout is the same one and, read now, names the same entries.
            let layout = match described {
                Described::Transient(layout) => layout,
                _ => 0,
            };
            let from_before = std::mem::take(&mut built.prior)
                && layout != 0
                && built.layout == layout
                && built.part == self.part
                && built.list == list.id()
                && built.live == self.live.serial()
                && built.heap == heap_key
                && built.counts.moved == now.moved;
            built.made = false;
            std::mem::swap(&mut built.entries, &mut built.before);
            std::mem::swap(&mut built.bytes, &mut built.before_bytes);
            built.entries.clear();
            built.bytes.clear();
            let count = {
                let _split = super::bindsplit::span(super::bindsplit::LAYOUT);
                crate::tablefill::entries(described, &mut built.entries)?
            };
            if from_before
                && built.entries.len() == built.before.len()
                && (built.records.len() != built.entries.len()
                    || !sized_for(count, built.words.len(), built.at.len()))
            {
                // (Issue 3844: such a build wrote a record past the end.)
                once!(
                    entries = built.entries.len(),
                    records = built.records.len(),
                    words = built.words.len(),
                    at = built.at.len(),
                    count,
                    "descriptor tables: the list before is short of a record, a word or a place for some entry; built whole (said once)"
                );
            }
            let from_before = from_before
                && count == built.count
                && names_the_same(&built.entries, &built.before, built.records.len())
                && sized_for(count, built.words.len(), built.at.len());
            if !from_before {
                built.words.clear();
                built.words.resize(count.max(1) as usize, host.title_null());
                built.at.clear();
                built.at.resize(built.words.len(), 0);
                built.records.clear();
                built.records.resize(built.entries.len(), None);
            }
            // What lasted until a count that moved is owed again by a
            // carried entry, as by a standing list's below.
            let emptied = (built.counts.buffers, built.counts.textures) != (now.buffers, now.textures);
            let opened = built.counts.objects != now.objects;
            // Whether a word is another than the list before had there (the
            // draws recorded before read that list where it lies).
            let mut changed = !from_before;
            let (mut carried, mut next_bytes) = (0u64, 0);
            built.found.clear();
            if from_before {
                built.found.resize(built.words.len().div_ceil(64), 0);
            }
            // The kept views the entries name, asked for together.
            if load_ahead() {
                for &e in &built.entries {
                    let k = e & tablefill::INDEX;
                    if title(k).is_some() {
                        crate::descriptor::load_ahead(handle(k));
                    }
                }
            }
            built.rebuild_entries(|built, i, e| {
                let k = e & tablefill::INDEX;
                let slot = k as TableSlot;
                let was_bytes = from_before && built.before_bytes.get(next_bytes) == Some(&slot);
                next_bytes += usize::from(was_bytes);
                let kept = if from_before {
                    // SAFETY: an entry of the transient table in the view heap, 32 bytes.
                    let record = title(k).map(|_| unsafe { (handle(k) as *const [u64; 4]).read_unaligned() });
                    // The entry of the list before, if its word was found from
                    // this very record; and whether its word names bytes by
                    // their place (the slots of those are in the entries' order).
                    let before = (record.is_some() && built.records[i] == record).then(|| built.before[i]);
                    // Carried: a staged view's slot or the null slot, bytes'
                    // place, the place of constants the card reads in place.
                    let carries = |old: u32| match Own::of(old) {
                        Own::None => true,
                        Own::Place => was_bytes || built.words[k as usize] & palmline_shader::emit::CONSTANTS_IN_HEAP != 0,
                        Own::View | Own::Refused => false,
                    };
                    match before {
                        Some(old) if carries(old) => {
                            #[cfg(feature = "diagnostics")]
                            self.carry_checked(list, title(k), host, heap_key, staged_here, handle(k), old, built.words[k as usize], was_bytes);
                            let carried_entry = match Lasts::of(old) {
                                Lasts::Counts if emptied => old | OWED,
                                Lasts::Opening if opened => old | OWED,
                                _ => old,
                            };
                            if was_bytes {
                                built.bytes.push(slot);
                            }
                            carried += 1;
                            return Some(carried_entry);
                        }
                        // A single slot of the list's own with a view of the
                        // record: taken again for the same record, as at a walk
                        // again. (A constant view's bytes are taken anew.)
                        Some(old) if Own::of(old) != Own::Place => {
                            Some((Own::of(old), table_word_slot(built.words[k as usize])))
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if from_before {
                    built.found[k as usize / 64] |= 1 << (k % 64);
                }
                let slot_read = {
                    let _split = super::bindsplit::span(super::bindsplit::SLOT);
                    title(k).map(|_| crate::descriptor::read_slot(handle(k)))
                };
                let entry = match slot_read.and_then(|s| match s.kind {
                    crate::descriptor::SlotKind::Staged(r) => bytes_word(list, host, &r),
                    _ => None,
                }) {
                    Some(word) => {
                        built.bytes.push(slot);
                        Entry { word, owed: false, lasts: Lasts::List, own: Own::Place }
                    }
                    None => self.list_entry(
                        list,
                        host,
                        heap_key,
                        staged_here,
                        slot_read.map(|s| s.kind),
                        entry_kind(e),
                        reads.has(k),
                        kept,
                    )?,
                };
                changed |= entry.word != built.words[k as usize];
                built.words[k as usize] = entry.word;
                built.at[k as usize] = i as u16 + 1;
                built.records[i] = slot_read.map(|s| s.raw);
                Some(walked(e, &entry))
            })?;
            if changed {
                (built.chunk, built.offset) = self.put(list, heap_key, host, &built.words)?;
            }
            (built.part, built.list, built.live, built.heap, built.writes) =
                (self.part, list.id(), self.live.serial(), heap_key, writes);
            (built.counts, built.count, built.layout, built.made) = (now, count, layout, true);
            tablefill::add(if matches!(described, Described::Persistent(_)) { N::BuiltPersistent } else { N::BuiltTransient }, 1);
            tablefill::add(N::Entries, built.entries.len() as u64);
            tablefill::add(N::Bytes, built.bytes.len() as u64);
            if super::bindsplit::repeats() {
                let records = super::bindsplit::records_hash(built.records.iter().copied());
                super::bindsplit::built_content(layout ^ u64::from(count) << 48, records, list.id(), built.entries.len());
            }
            if from_before {
                super::bindsplit::add(super::bindsplit::FROM_BEFORE, 1);
                super::bindsplit::add(super::bindsplit::CARRIED, carried);
            }
            if !from_before {
                return Some(());
            }
            tablefill::add(N::Carries, 1);
            tablefill::add(N::Carried, carried);
            tablefill::add(N::CarriesInPlace, u64::from(!changed));
            // (The work owed by the carried entries this stage reads: below,
            // as a standing list's; not that of the entries found anew,
            // whose work this build did.)
        }
        if built.counts.moved != now.moved {
            // Taken again by the function that built it: a word that changed
            // (a staged view's slot moved) is written with the rest anew, as
            // the draws recorded before read the list where it lies.
            tablefill::add(N::Retaken, 1);
            let mut changed = false;
            for e in &mut built.entries {
                let k = *e & tablefill::INDEX;
                // (Bytes named by their place lie there for the run.)
                if built.bytes.contains(&(k as TableSlot)) {
                    continue;
                }
                let word = &mut built.words[k as usize];
                let kept = match Own::of(*e) {
                    Own::None => None,
                    Own::Place => Some((Own::Place, *word)),
                    own => Some((own, table_word_slot(*word))),
                };
                let slot_kind = title(k).map(|_| crate::descriptor::read_slot(handle(k)).kind);
                let entry =
                    self.list_entry(list, host, heap_key, staged_here, slot_kind, entry_kind(*e), reads.has(k), kept);
                let Some(entry) = entry else {
                    built.made = false;
                    return None;
                };
                changed |= entry.word != *word;
                *word = entry.word;
                *e = walked(*e, &entry);
            }
            built.owe();
            if changed {
                let Some(place) = self.put(list, heap_key, host, &built.words) else {
                    built.made = false;
                    return None;
                };
                (built.chunk, built.offset) = place;
            }
            built.counts = now;
            return Some(());
        }
        if built.counts != now {
            // What lasted until a count that moved is owed again: bits
            // emptied, a write lock on a buffer object opened.
            let emptied = (built.counts.buffers, built.counts.textures) != (now.buffers, now.textures);
            let opened = built.counts.objects != now.objects;
            if emptied {
                tablefill::add(N::Emptied, 1);
            }
            if opened {
                tablefill::add(N::Opened, 1);
            }
            for e in &mut built.entries {
                match Lasts::of(*e) {
                    Lasts::Counts if emptied => *e |= OWED,
                    Lasts::Opening if opened => *e |= OWED,
                    _ => {}
                }
            }
            built.owe();
            built.counts = now;
        }
        // Nothing owed by any entry: nothing to read.
        if built.owed == 0 {
            built.found.clear();
            if stands {
                tablefill::add(N::Found, 1);
                tablefill::add(N::Skipped, 1);
                super::bindsplit::add(super::bindsplit::STOOD, 1);
            }
            return Some(());
        }
        // The work owed by the entries this stage reads: those it names,
        // then those the bind selects beside them.
        let _owed_split = super::bindsplit::span(super::bindsplit::OWED);
        // The kept views of the owed entries the stage names, asked for
        // together (as at a build).
        if load_ahead() {
            for at in 0..built.owing.len().min(reads.bits.len()) {
                let mut both = built.owing[at] & reads.bits[at] & !built.found.get(at).copied().unwrap_or(0);
                while both != 0 {
                    let k = at as u32 * 64 + both.trailing_zeros();
                    if title(k).is_some() {
                        crate::descriptor::load_ahead(handle(k));
                    }
                    both &= both - 1;
                }
            }
        }
        let mut worked = 0;
        let mut work = |state: &mut Self, built: &mut Built, k: u32| {
            let i = usize::from(built.at[k as usize]) - 1;
            let e = built.entries[i];
            worked += 1;
            if let Some(lasts) = state.read_entry(list, title(k), built.words[k as usize], handle(k), entry_kind(e)) {
                built.entries[i] = e & !(OWED | 3 << LASTS_SHIFT) | (lasts as u32) << LASTS_SHIFT;
                built.owed -= 1;
                built.owing[k as usize / 64] &= !(1 << (k % 64));
            }
        };
        for at in 0..built.owing.len().min(reads.bits.len()) {
            let mut both = built.owing[at] & reads.bits[at] & !built.found.get(at).copied().unwrap_or(0);
            while both != 0 {
                work(self, built, at as u32 * 64 + both.trailing_zeros());
                both &= both - 1;
            }
        }
        for &k in reads.picks {
            if !reads.names(k) && built.owes(k) && !built.found.get(k as usize / 64).is_some_and(|w| w & 1 << (k % 64) != 0) {
                work(self, built, k);
            }
        }
        built.found.clear();
        if !stands {
            // (A list just built: not a bind of a standing list.)
        } else if worked == 0 {
            tablefill::add(N::Found, 1);
        } else {
            tablefill::add(N::Worked, 1);
            tablefill::add(N::WorkedEntries, worked);
        }
        Some(())
    }

    /// Diagnostics builds: the word a build finds
    /// for the record at `handle`, against `word`, which the list carries
    /// for it from the list before as entry `old`. Found as a build finds it
    /// for a stage that does not read the entry (a view not staged yet is
    /// made, nothing is made readable). The first differences are said.
    #[cfg(feature = "diagnostics")]
    #[allow(clippy::too_many_arguments)]
    fn carry_checked(
        &mut self,
        list: &HostList,
        title: Option<u32>,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        staged_here: bool,
        handle: u64,
        old: u32,
        word: u32,
        was_bytes: bool,
    ) {
        use crate::tablefill::{self, N};
        let slot_kind = title.map(|_| crate::descriptor::read_slot(handle).kind);
        let found = if was_bytes {
            slot_kind.and_then(|k| match k {
                crate::descriptor::SlotKind::Staged(r) => bytes_word(list, host, &r),
                _ => None,
            })
        } else {
            self.list_entry(list, host, heap_key, staged_here, slot_kind, entry_kind(old), false, None)
                .filter(|e| e.own == Own::of(old))
                .map(|e| e.word)
        };
        tablefill::add(N::CarryCompared, 1);
        if found == Some(word) {
            return;
        }
        // A slot of a set of views of per-frame memory that ended (a new
        // frame began, or the set was full): a build makes the view again
        // in the thread's new set, and the list's word shows the same view
        // until the list ends (`stage::moved`), as a standing list's does.
        let record = match slot_kind {
            Some(crate::descriptor::SlotKind::Staged(r)) => Some(r),
            _ => None,
        };
        if !was_bytes && Own::of(old) == Own::None && crate::descriptor::stage::of_ended_set(table_word_slot(word)) {
            tablefill::add(N::CarrySetEnded, 1);
            return;
        }
        tablefill::add(N::CarryDifferent, 1);
        static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::warn!(
                handle = format_args!("{handle:#x}"),
                word = format_args!("{word:#x}"),
                found = ?found.map(|w| format!("{w:#x}")),
                was_bytes,
                own = Own::of(old) as u32,
                record = ?record.map(|r| format!("i {:#x} generation {:#x} carried {:x?}", r.i, r.generation, r.carried)),
                quick = ?record.as_ref().and_then(crate::descriptor::stage::quick).map(|q| format!("{:#x} carried {}", q.index, q.carried)),
                "table lists: a list carries for a record another word than a build finds (the first 8 are said)"
            );
        }
    }

    /// The memory of a list's entry made readable for a stage that reads
    /// it, at a bind after the one that took its slot: `word` is the list's
    /// word for the record at `handle`, an entry its layout names as `kind`,
    /// and stands ([`Built`]). Whether nothing is owed at its next read, and
    /// for how long: the list's bits say its staged slot is ready
    /// ([`Seen`]), or `readable` gave a steady answer. The view is the one
    /// the record names, found with nothing taken or made: a staged view at
    /// the slot the record gives with one load (`stage::quick`), else the
    /// record's own view. `title`: as for [`State::list_entry`].
    fn read_entry(
        &mut self,
        list: &HostList,
        title: Option<u32>,
        word: u32,
        handle: u64,
        kind: ResourceType,
    ) -> Option<Lasts> {
        use crate::descriptor::stage;
        if title.is_none() {
            return Some(Lasts::List);
        }
        let slot = if word & palmline_shader::emit::BYTES_IN_HEAP == 0 {
            Some(table_word_slot(word))
        } else {
            None
        };
        if let Some(slot) = slot
            && let Some(r) = crate::descriptor::staged_record(handle)
            && let Some(q) = stage::quick(&r)
            && q.index == slot
            && let Some(n) = stage::numbered(slot)
        {
            if self.seen.named.test(n)
                && let Some(lasts) = self.seen.ready(list, n, kind, q.texture)
            {
                #[cfg(feature = "diagnostics")]
                self.repeat_checked(list, &r, !q.texture);
                count_view(Sight::Repeat);
                return Some(lasts);
            }
            if let Some(taken) = stage::find(&r, &self.live)
                && taken.index() == slot
            {
                return match readable(list, kind, taken.view(), Some(&taken)) {
                    Some(steady) if self.seen.named.test(n) => {
                        self.seen.made_ready(list, n, steady);
                        Some(steady.lasts())
                    }
                    _ => None,
                };
            }
        }
        match crate::descriptor::view(handle) {
            Some(View::Constant(..)) | None => Some(Lasts::List),
            Some(view) => readable(list, kind, &view, None).map(Steady::lasts),
        }
    }

    /// Diagnostics builds, at an entry of
    /// record `r` named with no more work as a staged slot: (`refreshed`: a
    /// buffer view made readable) the list has its refresh, or holds its
    /// copy whose card buffer is the layer's; of a buffer object's copy, if
    /// no write lock on an object opened since the bind's count ([`Seen`])
    /// and one on this object is open, the list noted its use under the open
    /// lock (the lock was open at the ask the slot's bit stands on).
    #[cfg(feature = "diagnostics")]
    pub(super) fn repeat_checked(&self, list: &HostList, r: &crate::descriptor::Record, refreshed: bool) {
        use crate::descriptor::host::drawstat;
        drawstat::add(drawstat::REPEAT_COMPARED, 1);
        let Some(taken) = crate::descriptor::stage::find(r, &self.live) else {
            return;
        };
        let Some(((shadow, address, len), _, _)) = taken.answer().filter(|_| refreshed) else {
            return;
        };
        if !shadow.refresh_asked(list, address, len) {
            repeat_differs("a staged buffer view's refresh or its copy's hold", address, list.refresh_key().1);
        }
        if let Some(object) = shadow.object()
            && object.in_class()
            && self.seen.opened == crate::bufobj::opened()
            && object.lock_open()
            && !list.noted_open_use(object)
        {
            repeat_differs("a buffer object's use under an open write lock", address, self.seen.opened);
        }
    }
}

#[cfg(test)]
mod names_the_same_tests {
    use super::{OWED, names_the_same, sized_for};
    use crate::tablefill::{CBV, CLASS_SHIFT, SRV, UAV};

    fn entry(k: u32, class: u32) -> u32 {
        k | class << CLASS_SHIFT
    }

    #[test]
    fn the_same_entries_with_a_record_each_carry() {
        let now = [entry(0, SRV), entry(1, SRV), entry(4, UAV), entry(7, CBV)];
        // (The list before keeps its entries' other bits: they are not the shape.)
        let before = [entry(0, SRV) | OWED, entry(1, SRV), entry(4, UAV) | 1 << 30, entry(7, CBV)];
        assert!(names_the_same(&now, &before, 4));
        assert!(names_the_same(&[], &[], 0));
    }

    #[test]
    fn another_index_class_or_length_does_not_carry() {
        let now = [entry(0, SRV), entry(1, SRV)];
        assert!(!names_the_same(&now, &[entry(0, SRV), entry(2, SRV)], 2));
        assert!(!names_the_same(&now, &[entry(0, SRV), entry(1, UAV)], 2));
        assert!(!names_the_same(&now, &[entry(0, SRV)], 2));
    }

    /// Issue 3844: seven entries and seven before them, with six records,
    /// was built from the list before and wrote a seventh record.
    #[test]
    fn a_list_before_short_of_records_does_not_carry() {
        let now: Vec<u32> = (0..7).map(|k| entry(k, SRV)).collect();
        assert!(!names_the_same(&now, &now, 6));
        assert!(!names_the_same(&now, &now, 8));
        assert!(names_the_same(&now, &now, 7));
    }

    /// The words and the places are read and written by an entry's index
    /// in the same build: a list before whose sizes are not a whole build's
    /// for the table does not carry either.
    #[test]
    fn words_or_places_of_another_size_do_not_carry() {
        assert!(sized_for(7, 7, 7));
        assert!(sized_for(0, 1, 1));
        assert!(!sized_for(7, 6, 6));
        assert!(!sized_for(7, 8, 8));
        assert!(!sized_for(7, 7, 6));
        assert!(!sized_for(0, 0, 0));
    }
}
