//! What the player wears, as the trainer keeps it: the last reading of the
//! worn set (`palmline_game::title_code::WORN`), what the trainer took off
//! (to put it back), and the "no nudity" guard's rule
//! (`PALMLINE_NO_NUDITY`). Facts and decisions only; the calls are the
//! jobs' (`super::jobs`), on the game's task queue.
//!
//! The guard, while it is on:
//! - what the trainer itself took off is put back at its next check;
//! - the player is dressed again in the last clothes read on them when a
//!   reading finds nothing worn at all (no item and no outfit) for
//!   [`BARE_WAIT`], at most [`TRIES`] times per bare spell, [`TRY_GAP`]
//!   apart.
//!
//! "Nothing worn" is all a reading can tell: which item covers which part
//! of the body is not known, so a player in shoes only counts as dressed.
//!
//! "Clothes off" swaps the outfit for the game's base outfit ([`Strip`]):
//! taking the outfit off makes the game dress the player in its base
//! outfit, the underwear (seen in the game, 2026-12-10). Single items are
//! never taken off by it: the body's own parts (head, torso and arms, legs)
//! are items too, and taking them off left only the underwear in the air.
//! Where taking the outfit off leaves nothing worn, that outfit was the
//! base outfit and goes back on at once.
//!
//! A look ([`Look`], "Lucia looks like Mandy"): one of another model's own
//! outfits on the player. Her own outfits come off first as "clothes off"
//! takes them (the game's base outfit follows), then the model's outfit goes
//! on. What she wore is kept to be put back by the look's undo; the guard
//! leaves her outfits off while the look is on (they are not in
//! [`Wardrobe::taken`]), as it leaves what "clothes off" took.

use std::time::{Duration, Instant};

use palmline_game::trainer::Piece;

/// How long a reading must find nothing worn before the guard dresses the
/// player: a moment of nothing (a load, a change of clothes) is not bare.
pub(crate) const BARE_WAIT: Duration = Duration::from_secs(3);
/// How often the guard dresses the player in one bare spell.
pub(crate) const TRIES: u32 = 3;
/// The wait between two of those.
pub(crate) const TRY_GAP: Duration = Duration::from_secs(5);

/// How long "clothes off" waits for the game to change the outfit.
pub(crate) const SWAP_WAIT: Duration = Duration::from_secs(3);
/// How long the player may wear nothing after the outfit went before it is
/// put back: that outfit was the game's base outfit (seen: taking it off
/// left nothing worn, and the game put nothing on in its place).
pub(crate) const BARE_BACK: Duration = Duration::from_millis(800);

/// "Clothes off" under way: the first reading and when the outfit went.
#[derive(Clone, Debug)]
pub(crate) struct Strip {
    pub first: Worn,
    pub since: Instant,
    /// The first outfits were put back (they were the base outfit).
    pub kept_outfit: bool,
}

/// What "clothes off" does at a step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StripAsk {
    /// The game has not changed the outfit yet.
    Wait,
    /// The outfit that went was the base outfit: back on.
    PutBack(Vec<Piece>),
    Done,
}

impl Strip {
    pub(crate) fn new(first: Worn, now: Instant) -> Strip {
        Strip { first, since: now, kept_outfit: false }
    }

    /// The next step after the reading `worn` at `now`.
    pub(crate) fn next(&mut self, worn: &Worn, now: Instant) -> StripAsk {
        let waited = now.saturating_duration_since(self.since);
        if worn.bare() {
            if !self.kept_outfit && !self.first.outfits.is_empty() && waited >= BARE_BACK {
                self.kept_outfit = true;
                self.since = now;
                return StripAsk::PutBack(self.first.outfits.iter().map(|&hash| Piece { hash, outfit: true }).collect());
            }
            return if waited >= SWAP_WAIT * 3 { StripAsk::Done } else { StripAsk::Wait };
        }
        let changed = self.first.outfits.is_empty() || self.kept_outfit || worn.outfits != self.first.outfits;
        if changed || waited >= SWAP_WAIT { StripAsk::Done } else { StripAsk::Wait }
    }
}

/// A look on the player, or on its way: one of a model's own outfits.
#[derive(Clone, Debug)]
pub(crate) struct Look {
    /// The model whose outfit it is.
    pub model: u64,
    /// The outfit, by hash.
    pub outfit: u32,
    /// Its place among the outfits the look steps through (from 0), and how many there are.
    pub index: usize,
    pub count: usize,
    /// What the player wore before the look.
    pub before: Worn,
    /// The player's own outfits the look took off (back on with its undo).
    pub took: Vec<Piece>,
    /// Waiting for the game's base outfit before the model's outfit goes on.
    pub swap: Option<Strip>,
    /// The model's outfit was put on (at once, or once streamed).
    pub on: bool,
}

impl Look {
    /// The model's outfit, as a piece the removal takes.
    pub(crate) fn piece(&self) -> Piece {
        Piece { hash: self.outfit, outfit: true }
    }
}

/// The outfit a look puts on from a model's table (each entry's hash and
/// whether the game uses it): `wanted` when the table has it, else the one
/// after `current` (the first when `current` is none of them), among the
/// entries in use (all of them where none is). Its hash, its place among
/// those and their number; `None` for an empty table or an outfit it lacks.
pub(crate) fn pick_outfit(table: &[(u32, bool)], wanted: Option<u32>, current: Option<u32>) -> Option<(u32, usize, usize)> {
    let in_use: Vec<u32> = table.iter().filter(|e| e.1).map(|e| e.0).collect();
    let list: Vec<u32> = if in_use.is_empty() { table.iter().map(|e| e.0).collect() } else { in_use };
    if let Some(w) = wanted {
        if let Some(i) = list.iter().position(|&h| h == w) {
            return Some((w, i, list.len()));
        }
        // An entry the game does not use: asked for by its hash, so taken.
        return table.iter().any(|e| e.0 == w).then_some((w, list.len(), list.len()));
    }
    let next = current.and_then(|c| list.iter().position(|&h| h == c)).map_or(0, |i| (i + 1) % list.len().max(1));
    list.get(next).map(|&h| (h, next, list.len()))
}

/// A reading of the worn set: the hashes of the worn items and outfits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Worn {
    pub items: Vec<u32>,
    pub outfits: Vec<u32>,
}

impl Worn {
    /// Every piece, the outfits first.
    pub(crate) fn pieces(&self) -> Vec<Piece> {
        let outfits = self.outfits.iter().map(|&hash| Piece { hash, outfit: true });
        outfits.chain(self.items.iter().map(|&hash| Piece { hash, outfit: false })).collect()
    }

    pub(crate) fn has(&self, p: Piece) -> bool {
        if p.outfit { self.outfits.contains(&p.hash) } else { self.items.contains(&p.hash) }
    }

    /// Nothing worn at all.
    pub(crate) fn bare(&self) -> bool {
        self.items.is_empty() && self.outfits.is_empty()
    }

    /// `3 items, 1 outfit`, for the log.
    pub(crate) fn summary(&self) -> String {
        format!("{} items, {} outfits", self.items.len(), self.outfits.len())
    }

    /// The hashes, for the log.
    pub(crate) fn listing(&self) -> String {
        let p = self.pieces();
        if p.is_empty() {
            return "nothing".to_owned();
        }
        p.iter().map(|p| format!("{}{:08x}", if p.outfit { "outfit " } else { "" }, p.hash)).collect::<Vec<_>>().join(", ")
    }
}

/// What the guard asks for at a check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GuardAsk {
    Nothing,
    /// What the trainer took off, back on.
    PutBack(Vec<Piece>),
    /// The last clothes read on the player, back on.
    Redress(Vec<Piece>),
    /// It dressed the player [`TRIES`] times in this bare spell and stops.
    GiveUp,
}

/// The trainer's memory of the player's clothes.
#[derive(Debug, Default)]
pub(crate) struct Wardrobe {
    /// The ped (its address) and its model the memory is of.
    owner: Option<(usize, u64)>,
    /// The last reading.
    pub last: Option<Worn>,
    /// What the trainer took off, in order.
    pub taken: Vec<Piece>,
    /// Of those, what "clothes off" took (the guard leaves it off).
    pub by_strip: Vec<Piece>,
    /// "Clothes off" under way.
    pub strip: Option<Strip>,
    /// A look on, or on its way.
    pub look: Option<Look>,
    /// The last reading with something worn.
    dressed: Option<Worn>,
    bare_since: Option<Instant>,
    tries: u32,
    last_try: Option<Instant>,
    gave_up: bool,
}

impl Wardrobe {
    /// The memory is of `ped` with `model`; another ped or model (a load,
    /// the other character) starts it afresh. Says whether it was dropped.
    pub(crate) fn owner_is(&mut self, ped: usize, model: u64) -> bool {
        if self.owner == Some((ped, model)) {
            return false;
        }
        let had = self.owner.is_some();
        *self = Wardrobe { owner: Some((ped, model)), ..Wardrobe::default() };
        had
    }

    /// A reading of what is worn now.
    pub(crate) fn seen(&mut self, worn: Worn, now: Instant) {
        if worn.bare() {
            self.bare_since.get_or_insert(now);
        } else {
            self.dressed = Some(worn.clone());
            self.bare_since = None;
            self.tries = 0;
            self.gave_up = false;
        }
        self.last = Some(worn);
    }

    /// The trainer took `p` off.
    pub(crate) fn took(&mut self, p: Piece) {
        if !self.taken.contains(&p) {
            self.taken.push(p);
        }
    }

    /// The trainer put `p` back.
    pub(crate) fn put_back(&mut self, p: Piece) {
        self.taken.retain(|&x| x != p);
        self.by_strip.retain(|&x| x != p);
    }

    /// "Clothes off" took `p` off.
    pub(crate) fn stripped(&mut self, p: Piece) {
        self.took(p);
        if !self.by_strip.contains(&p) {
            self.by_strip.push(p);
        }
    }

    /// What the trainer took off, the outfits first.
    pub(crate) fn taken_in_order(&self) -> Vec<Piece> {
        let mut t = self.taken.clone();
        t.sort_by_key(|p| !p.outfit);
        t
    }

    /// The guard's check after a reading.
    pub(crate) fn guard(&mut self, now: Instant) -> GuardAsk {
        let own: Vec<Piece> = self.taken_in_order().into_iter().filter(|p| !self.by_strip.contains(p)).collect();
        if !own.is_empty() {
            return GuardAsk::PutBack(own);
        }
        let (Some(since), Some(dressed)) = (self.bare_since, self.dressed.as_ref()) else { return GuardAsk::Nothing };
        if now.saturating_duration_since(since) < BARE_WAIT {
            return GuardAsk::Nothing;
        }
        if self.tries >= TRIES {
            if self.gave_up {
                return GuardAsk::Nothing;
            }
            self.gave_up = true;
            return GuardAsk::GiveUp;
        }
        if self.last_try.is_some_and(|t| now.saturating_duration_since(t) < TRY_GAP) {
            return GuardAsk::Nothing;
        }
        self.tries += 1;
        self.last_try = Some(now);
        GuardAsk::Redress(dressed.pieces())
    }

    /// The menu's rows: each piece of the last reading (worn), then what
    /// the trainer took off (not worn); `None` before a reading.
    pub(crate) fn rows(&self) -> Option<Vec<(Piece, bool)>> {
        let last = self.last.as_ref()?;
        let worn = last.pieces().into_iter().map(|p| (p, true));
        let off = self.taken.iter().filter(|p| !last.has(**p)).map(|&p| (p, false));
        Some(worn.chain(off).collect())
    }

    /// Whether the trainer took `p` off and it is not back yet.
    pub(crate) fn is_taken(&self, p: Piece) -> bool {
        self.taken.contains(&p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worn(items: &[u32], outfits: &[u32]) -> Worn {
        Worn { items: items.to_vec(), outfits: outfits.to_vec() }
    }

    const ITEM: Piece = Piece { hash: 0x11, outfit: false };
    const OUTFIT: Piece = Piece { hash: 0x99, outfit: true };

    #[test]
    fn a_reading_lists_outfits_first_and_knows_bare() {
        let w = worn(&[0x11, 0x22], &[0x99]);
        assert_eq!(w.pieces(), [OUTFIT, ITEM, Piece { hash: 0x22, outfit: false }]);
        assert!(w.has(OUTFIT) && w.has(ITEM) && !w.has(Piece { hash: 0x99, outfit: false }));
        assert!(!w.bare() && worn(&[], &[]).bare());
        assert_eq!(w.summary(), "2 items, 1 outfits");
        assert_eq!(w.listing(), "outfit 00000099, 00000011, 00000022");
        assert_eq!(worn(&[], &[]).listing(), "nothing");
    }

    #[test]
    fn another_ped_or_model_forgets_everything() {
        let mut w = Wardrobe::default();
        assert!(!w.owner_is(1, 7), "the first owner drops nothing");
        w.took(ITEM);
        w.seen(worn(&[0x22], &[]), Instant::now());
        assert!(!w.owner_is(1, 7));
        assert_eq!(w.taken, [ITEM]);
        assert!(w.owner_is(1, 8), "the other character");
        assert!(w.taken.is_empty() && w.last.is_none());
    }

    #[test]
    fn the_rows_are_the_worn_pieces_then_the_taken_ones() {
        let mut w = Wardrobe::default();
        assert_eq!(w.rows(), None, "no reading yet");
        w.seen(worn(&[0x22], &[0x99]), Instant::now());
        w.took(ITEM);
        w.took(ITEM);
        let rows = w.rows().unwrap();
        assert_eq!(rows, [(OUTFIT, true), (Piece { hash: 0x22, outfit: false }, true), (ITEM, false)]);
        w.put_back(ITEM);
        assert!(!w.is_taken(ITEM));
        assert_eq!(w.rows().unwrap().len(), 2);
    }

    #[test]
    fn the_guard_puts_back_its_own_first() {
        let mut w = Wardrobe::default();
        let t0 = Instant::now();
        w.seen(worn(&[0x22], &[]), t0);
        w.took(ITEM);
        w.took(OUTFIT);
        assert_eq!(w.guard(t0), GuardAsk::PutBack(vec![OUTFIT, ITEM]), "outfits first");
    }

    #[test]
    fn the_guard_dresses_after_a_bare_spell_a_few_times_then_stops() {
        let mut w = Wardrobe::default();
        let t0 = Instant::now();
        assert_eq!(w.guard(t0), GuardAsk::Nothing, "nothing known");
        w.seen(worn(&[0x11], &[0x99]), t0);
        assert_eq!(w.guard(t0), GuardAsk::Nothing, "dressed");
        w.seen(worn(&[], &[]), t0 + Duration::from_secs(1));
        assert_eq!(w.guard(t0 + Duration::from_secs(2)), GuardAsk::Nothing, "not bare long enough");
        let at = |s: u64| t0 + Duration::from_secs(1) + BARE_WAIT + Duration::from_secs(s);
        assert_eq!(w.guard(at(0)), GuardAsk::Redress(vec![OUTFIT, ITEM]));
        assert_eq!(w.guard(at(1)), GuardAsk::Nothing, "a gap between tries");
        assert!(matches!(w.guard(at(5)), GuardAsk::Redress(_)));
        assert!(matches!(w.guard(at(10)), GuardAsk::Redress(_)));
        assert_eq!(w.guard(at(15)), GuardAsk::GiveUp);
        assert_eq!(w.guard(at(20)), GuardAsk::Nothing, "said once");
        // Dressed again: a new spell may be guarded again.
        w.seen(worn(&[0x11], &[]), at(21));
        w.seen(worn(&[], &[]), at(22));
        assert_eq!(w.guard(at(22) + BARE_WAIT), GuardAsk::Redress(vec![ITEM]));
    }

    #[test]
    fn the_guard_leaves_off_what_clothes_off_took() {
        let mut w = Wardrobe::default();
        let t0 = Instant::now();
        w.seen(worn(&[0x22], &[0x88]), t0);
        w.stripped(OUTFIT);
        w.stripped(ITEM);
        assert_eq!(w.guard(t0), GuardAsk::Nothing, "the underwear is on");
        w.took(Piece { hash: 0x22, outfit: false });
        assert_eq!(w.guard(t0), GuardAsk::PutBack(vec![Piece { hash: 0x22, outfit: false }]), "a single piece is put back");
        w.put_back(ITEM);
        assert!(!w.by_strip.contains(&ITEM));
    }

    #[test]
    fn clothes_off_waits_for_the_base_outfit_and_takes_no_item() {
        let t0 = Instant::now();
        let mut s = Strip::new(worn(&[0x11, 0x22], &[0x99]), t0);
        assert_eq!(s.next(&worn(&[], &[]), t0), StripAsk::Wait, "a moment of nothing");
        assert_eq!(s.next(&worn(&[0x11, 0x22], &[0x99]), t0 + Duration::from_secs(1)), StripAsk::Wait, "the outfit is still the first");
        assert_eq!(s.next(&worn(&[0x55, 0x11], &[0x88]), t0 + Duration::from_secs(1)), StripAsk::Done, "the base outfit is on");
        let mut s = Strip::new(worn(&[0x11], &[0x99]), t0);
        assert_eq!(s.next(&worn(&[0x11], &[0x99]), t0 + SWAP_WAIT), StripAsk::Done, "no change after its wait");
        let mut s = Strip::new(worn(&[0x11], &[]), t0);
        assert_eq!(s.next(&worn(&[0x11], &[]), t0), StripAsk::Done, "no outfit: nothing to do");
    }

    #[test]
    fn a_base_outfit_that_leaves_nothing_is_put_back_once() {
        let t0 = Instant::now();
        let mut s = Strip::new(worn(&[0x11, 0x22], &[0x99]), t0);
        assert_eq!(s.next(&worn(&[], &[]), t0), StripAsk::Wait);
        assert_eq!(s.next(&worn(&[], &[]), t0 + BARE_BACK), StripAsk::PutBack(vec![OUTFIT]));
        assert_eq!(s.next(&worn(&[], &[]), t0 + BARE_BACK), StripAsk::Wait, "put back once");
        assert_eq!(s.next(&worn(&[0x11, 0x22], &[0x99]), t0 + BARE_BACK * 2), StripAsk::Done);
        let mut s = Strip::new(worn(&[0x11], &[0x99]), t0);
        s.next(&worn(&[], &[]), t0 + BARE_BACK);
        assert_eq!(s.next(&worn(&[], &[]), t0 + BARE_BACK + SWAP_WAIT * 3), StripAsk::Done, "still nothing: over");
    }

    #[test]
    fn a_look_steps_through_the_outfits_in_use() {
        let table = [(0xA, true), (0xB, false), (0xC, true), (0xD, true)];
        assert_eq!(pick_outfit(&table, None, None), Some((0xA, 0, 3)), "the first in use");
        assert_eq!(pick_outfit(&table, None, Some(0xA)), Some((0xC, 1, 3)), "the next one");
        assert_eq!(pick_outfit(&table, None, Some(0xD)), Some((0xA, 0, 3)), "round again");
        assert_eq!(pick_outfit(&table, None, Some(0x77)), Some((0xA, 0, 3)), "another model's: the first");
        assert_eq!(pick_outfit(&table, Some(0xC), None), Some((0xC, 1, 3)));
        assert_eq!(pick_outfit(&table, Some(0xB), None), Some((0xB, 3, 3)), "one not in use, by its hash");
        assert_eq!(pick_outfit(&table, Some(0x77), None), None, "not the model's");
        assert_eq!(pick_outfit(&[(0xE, false), (0xF, false)], None, Some(0xE)), Some((0xF, 1, 2)), "none in use: all");
        assert_eq!(pick_outfit(&[], None, None), None);
    }

    #[test]
    fn the_guard_leaves_off_what_a_look_took() {
        let mut w = Wardrobe::default();
        let t0 = Instant::now();
        w.seen(worn(&[0x22], &[0x99]), t0);
        w.look = Some(Look {
            model: 7,
            outfit: 0xA,
            index: 0,
            count: 1,
            before: worn(&[0x22], &[0x99]),
            took: vec![OUTFIT],
            swap: None,
            on: true,
        });
        w.seen(worn(&[0x22], &[0xA]), t0);
        assert_eq!(w.guard(t0 + BARE_WAIT * 4), GuardAsk::Nothing, "her outfit stays off under the look");
        assert!(w.taken.is_empty());
        assert_eq!(w.look.as_ref().unwrap().piece(), Piece { hash: 0xA, outfit: true });
    }

    #[test]
    fn a_player_never_seen_dressed_is_left_alone() {
        let mut w = Wardrobe::default();
        let t0 = Instant::now();
        w.seen(worn(&[], &[]), t0);
        assert_eq!(w.guard(t0 + BARE_WAIT * 4), GuardAsk::Nothing);
    }
}
