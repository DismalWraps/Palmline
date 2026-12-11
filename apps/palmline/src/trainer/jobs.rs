//! The trainer's work that calls the title's own functions
//! (`palmline_game::title_code`): heal, god mode's refill, the factory
//! spawn and the seat, the clothes, and a look (another model's own outfit
//! on Lucia: "Lucia looks like Mandy"). It runs on the game's task queue
//! (`super::phase`), as the game's own cheats do; the tick only queues it.
//!
//! Each job says its calls before it makes them and what it read back
//! after, so a crash leaves the call it died in as the last line.
//! [`Inner`] is the game as a job sees it; the live one is `super::live`.

use std::time::{Duration, Instant};

use palmline_game::models::model_hash;
use palmline_game::trainer::{LOOK_BODY, Look as LookOf, Piece};

use super::catalog::{self, List, Scan};
use super::clothes::{self, GuardAsk, Look, Strip, StripAsk, Wardrobe, Worn};

/// The player's ped as a job sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Player {
    /// The ped's address.
    pub ped: usize,
    /// Its entity id.
    pub id: u32,
    /// Its model's hash.
    pub model: u64,
}

/// How a piece went back on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Equipped {
    /// At once.
    Now,
    /// Its asset is being streamed; it goes on when it is in memory.
    Streaming,
}

/// The title's functions, as the jobs call them; the live one is
/// `super::live::Live`.
pub(crate) trait Inner {
    fn player(&mut self) -> Option<Player>;
    /// Whether the game does not heal the player now (dead, or a state it keeps).
    fn heal_blocked(&mut self, p: &Player) -> bool;
    /// Health now and its most.
    fn health(&mut self, p: &Player) -> Option<(f32, f32)>;
    fn refill(&mut self, p: &Player);
    /// A vehicle of `model` asked of the game's factory in front of the
    /// player; with `seat` the player is put in once it stands. What it did.
    fn spawn(&mut self, p: &Player, model: u64, seat: bool) -> Result<String, String>;
    /// The vehicle the trainer spawned last, while it is still that vehicle.
    fn last_vehicle(&mut self) -> Option<usize>;
    /// The player into the vehicle's driver's seat.
    fn warp(&mut self, p: &Player, vehicle: usize);
    /// What the player wears; `None` when it cannot be read.
    fn worn(&mut self, p: &Player) -> Option<Worn>;
    fn remove(&mut self, p: &Player, piece: Piece);
    fn equip(&mut self, p: &Player, piece: Piece) -> Result<Equipped, String>;
    /// The pieces the game refused when they were put on, tried again (an
    /// outfit's record can be in memory before it is wholly loaded); what
    /// happened said.
    fn retry_refused(&mut self, _p: &Player, _say: &mut dyn FnMut(String)) {}
    /// The records of what the player wears, a line each (the probe's look
    /// at what tells a top from underwear); nothing where they cannot be read.
    fn describe_worn(&mut self, _p: &Player) -> Vec<String> {
        Vec::new()
    }
    /// The game's own list of the vehicles it has registered now; why not
    /// where it cannot be read.
    fn vehicles(&mut self) -> Result<Scan, String>;
    /// A ped model's own outfits, in its table's order: each one's hash and
    /// whether the game uses it; why not where they cannot be read.
    fn model_outfits(&mut self, model: u64) -> Result<Vec<(u32, bool)>, String>;
    /// One of a model's own outfits put on the player.
    fn equip_model_outfit(&mut self, p: &Player, model: u64, outfit: u32) -> Result<Equipped, String>;
    /// An outfit asked for is not wanted any more: not put on when its
    /// asset arrives, and not tried again.
    fn drop_pending(&mut self, _hash: u32) {}
    /// The probe's look at the outfit route (steps L0-L2): each call said
    /// before it is made and with what it gave; the player is not changed.
    fn look_probe(&mut self, _p: &Player, _what: LookProbe, say: &mut dyn FnMut(String)) {
        say("the look probe does not run here".to_owned());
    }
}

/// What the look probe reads (`super::probe`, the research's L0-L2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LookProbe {
    /// L0: the models looked up: index, type, outfit key, clothing set, bucket.
    Models,
    /// L1: their outfit tables, every entry.
    Tables,
    /// L2: Mandy's outfit ids made, in memory or not, their records; with
    /// `stream` those not in memory asked for (callbacks that only say so).
    Ids { stream: bool },
}

/// A job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Job {
    Heal,
    /// God mode was turned on or off: says the health (on) or the refills (off).
    God(bool),
    /// God mode's refill, while it is on.
    GodRefill,
    /// The player's health read (the probe's read-back).
    Health,
    /// A vehicle from the factory; `seat`: the player put in.
    Spawn { model: u64, seat: bool },
    /// The player into the vehicle the trainer spawned last.
    Seat,
    ClothesOff,
    ClothesOn,
    Piece(Piece),
    /// What the player wears read and said (the probe).
    ReadWorn,
    /// What the player wears read, said only when it cannot be (for the menu's rows).
    Peek,
    /// The "no nudity" guard's check.
    Guard,
    /// The pieces the game refused tried again.
    RetryRefused,
    /// The game's list of vehicles read for the vehicle page (no player needed).
    Vehicles,
    /// The worn records' words said (the probe's strip step).
    DescribeWorn,
    /// "Clothes off"'s next stage, while it is under way.
    StripStep,
    /// Lucia in one of `model`'s own outfits: `outfit`, else the first the
    /// game uses, or the next one while she wears that model's look.
    Look { model: u64, outfit: Option<u32> },
    /// The look's next stage while its outfit waits for the base outfit.
    LookStep,
    /// The look taken off, what she wore before put back.
    LookUndo,
    /// The look probe's reads.
    LookProbe(LookProbe),
}

/// A job as it waits: who asked, for the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Queued {
    pub job: Job,
    /// The probe step that asked (`p10 heal`); `None`: the menu, a slot or the trainer itself.
    pub probe: Option<String>,
}

/// What the jobs keep between them.
#[derive(Debug, Default)]
pub(crate) struct State {
    pub wardrobe: Wardrobe,
    /// God mode's refills since it was turned on.
    pub refills: u64,
    /// When god mode's last refill line was said.
    refill_said: Option<Instant>,
    /// The vehicle page's list, the last one read.
    pub vehicles: Option<List>,
    /// The vehicle page has a new list (for the open menu, at the next tick).
    pub vehicles_changed: bool,
    /// The game's list could not be read: why; the cheat vehicles the game
    /// knows are listed in its place at the next tick.
    pub vehicles_fallback: Option<String>,
    /// Why the game's list could not be read was said (once a session).
    pub fallback_said: bool,
    /// Models of characters the game's files named (not one of the looks
    /// named by hand) whose look found no outfit: the bridge no longer
    /// offers them as a look this session.
    pub no_outfits: Vec<u64>,
}

impl State {
    /// A new list for the vehicle page.
    pub(crate) fn set_vehicles(&mut self, list: List) {
        self.vehicles = Some(list);
        self.vehicles_changed = true;
    }
}

/// God mode says a refill at most this often.
const REFILL_LINE_EVERY: Duration = Duration::from_secs(10);

/// What the jobs are told of the session.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Session {
    /// `PALMLINE_NO_NUDITY` is on.
    pub no_nudity: bool,
}

/// Runs `job`, saying each step to `say`.
pub(crate) fn run(inner: &mut dyn Inner, state: &mut State, job: Job, session: Session, now: Instant, say: &mut dyn FnMut(String)) {
    if job == Job::Vehicles {
        vehicles(inner, state, say);
        return;
    }
    let Some(p) = inner.player() else {
        if !matches!(job, Job::GodRefill | Job::Guard | Job::Peek | Job::RetryRefused | Job::StripStep | Job::LookStep) {
            say(format!("{}: not run: no player in the game", name(job)));
        }
        return;
    };
    if matches!(
        job,
        Job::ClothesOff
            | Job::ClothesOn
            | Job::Piece(_)
            | Job::ReadWorn
            | Job::Peek
            | Job::Guard
            | Job::StripStep
            | Job::Look { .. }
            | Job::LookStep
            | Job::LookUndo
    ) && state.wardrobe.owner_is(p.ped, p.model)
    {
        say("another ped or model than before: what the trainer took off is forgotten".to_owned());
    }
    match job {
        Job::Heal => heal(inner, &p, say),
        Job::God(on) => god(inner, state, &p, on, say),
        Job::GodRefill => refill(inner, state, &p, now, say),
        Job::Health => say(format!("health {}", health_text(inner.health(&p)))),
        Job::Spawn { model, seat } => {
            say(format!("spawn {model:#018x}{}: model lookup, streaming, the factory", if seat { " and sit in it" } else { "" }));
            match inner.spawn(&p, model, seat) {
                Ok(text) => say(text),
                Err(why) => say(format!("spawn {model:#018x}: not made: {why}")),
            }
        }
        Job::Seat => match inner.last_vehicle() {
            Some(v) => {
                say(format!("seat: the warp into the driver's seat of the vehicle at {v:#x}"));
                inner.warp(&p, v);
                say("seat: done; the player should sit in it".to_owned());
            }
            None => say("seat: not run: no vehicle the trainer spawned is there (spawn one first)".to_owned()),
        },
        Job::ClothesOff => clothes_off(inner, state, &p, now, say),
        Job::StripStep => strip_step(inner, state, &p, now, say),
        Job::ClothesOn => clothes_on(inner, state, &p, now, say),
        Job::Piece(piece) => one_piece(inner, state, &p, piece, session, now, say),
        Job::ReadWorn => {
            say("read what the player wears: the clothing component, its worn set".to_owned());
            match read(inner, state, &p, now) {
                Some(w) => say(format!("the player wears {}: {}", w.summary(), w.listing())),
                None => say("what the player wears cannot be read".to_owned()),
            }
        }
        Job::Peek => {
            if read(inner, state, &p, now).is_none() {
                say("what the player wears cannot be read: the clothing page has no pieces".to_owned());
            }
        }
        Job::Guard => guard(inner, state, &p, now, say),
        Job::RetryRefused => inner.retry_refused(&p, say),
        Job::DescribeWorn => {
            let lines = inner.describe_worn(&p);
            if lines.is_empty() {
                say("the worn records cannot be read".to_owned());
            }
            for line in lines {
                say(line);
            }
        }
        Job::Look { model, outfit } => look(inner, state, &p, model, outfit, now, say),
        Job::LookStep => look_step(inner, state, &p, now, say),
        Job::LookUndo => look_undo(inner, state, &p, now, say),
        Job::LookProbe(what) => inner.look_probe(&p, what, say),
        Job::Vehicles => {}
    }
}

/// The game's list of vehicles read for the vehicle page, sorted; where it
/// cannot be read (or has none), the cheat vehicles the game knows are
/// asked for in its place (`super::known_cheat_vehicles`, at the next tick).
fn vehicles(inner: &mut dyn Inner, state: &mut State, say: &mut dyn FnMut(String)) {
    say("vehicle list: the game's vehicle store walked, each model looked up, its name and class read".to_owned());
    let why = match inner.vehicles() {
        Ok(scan) if !scan.entries.is_empty() => {
            let list = catalog::sorted(scan.entries);
            let classes = list.iter().map(|e| e.class).collect::<std::collections::BTreeSet<u8>>().len();
            let named = list.iter().filter(|e| e.name.is_some()).count();
            say(format!(
                "vehicle list: {} vehicles the game has registered now ({named} named, {classes} classes), of {} entries in its store ({} valid, {} not registered, {} not vehicles)",
                list.len(),
                scan.store,
                scan.valid,
                scan.not_registered,
                scan.not_vehicle
            ));
            state.set_vehicles(List::Game(list));
            return;
        }
        Ok(scan) => format!("the game has none of the {} vehicles of its store registered now ({} valid)", scan.store, scan.valid),
        Err(why) => why,
    };
    state.vehicles_fallback = Some(why);
}

/// A job's name for the log.
pub(crate) fn name(job: Job) -> String {
    match job {
        Job::Heal => "heal".to_owned(),
        Job::God(true) => "god mode on".to_owned(),
        Job::God(false) => "god mode off".to_owned(),
        Job::GodRefill => "god mode's refill".to_owned(),
        Job::Health => "health".to_owned(),
        Job::Spawn { model, .. } => format!("spawn {model:#018x}"),
        Job::Seat => "seat".to_owned(),
        Job::ClothesOff => "clothes off".to_owned(),
        Job::ClothesOn => "clothes on".to_owned(),
        Job::Piece(p) => format!("piece {}", p.id()),
        Job::ReadWorn => "read the clothes".to_owned(),
        Job::Peek => "read the clothes for the menu".to_owned(),
        Job::Guard => "no nudity".to_owned(),
        Job::RetryRefused => "refused clothing again".to_owned(),
        Job::Vehicles => "the vehicle list".to_owned(),
        Job::DescribeWorn => "the worn records".to_owned(),
        Job::StripStep => "clothes off's next step".to_owned(),
        Job::Look { model, outfit: Some(o) } => format!("look {model:#018x} outfit {o:08x}"),
        Job::Look { model, outfit: None } => format!("look {model:#018x}"),
        Job::LookStep => "the look's next step".to_owned(),
        Job::LookUndo => "look undo".to_owned(),
        Job::LookProbe(LookProbe::Models) => "look probe: the models".to_owned(),
        Job::LookProbe(LookProbe::Tables) => "look probe: the outfit tables".to_owned(),
        Job::LookProbe(LookProbe::Ids { stream: true }) => "look probe: Mandy's ids, streamed".to_owned(),
        Job::LookProbe(LookProbe::Ids { stream: false }) => "look probe: Mandy's ids again".to_owned(),
    }
}

fn health_text(h: Option<(f32, f32)>) -> String {
    h.map_or_else(|| "cannot be read".to_owned(), |(now, most)| format!("{now:.0} of {most:.0}"))
}

fn heal(inner: &mut dyn Inner, p: &Player, say: &mut dyn FnMut(String)) {
    say("heal: heal guard, then health refill".to_owned());
    if inner.heal_blocked(p) {
        say("heal: not run: the game does not heal the player now (dead, or a state it keeps)".to_owned());
        return;
    }
    let before = inner.health(p);
    inner.refill(p);
    say(format!("heal: health {} -> {}", health_text(before), health_text(inner.health(p))));
}

fn god(inner: &mut dyn Inner, state: &mut State, p: &Player, on: bool, say: &mut dyn FnMut(String)) {
    if on {
        state.refills = 0;
        state.refill_said = None;
        say(format!("god mode on: health {}; refilled whenever it drops, ten times a second", health_text(inner.health(p))));
    } else {
        say(format!("god mode off after {} refills; health {}", state.refills, health_text(inner.health(p))));
    }
}

fn refill(inner: &mut dyn Inner, state: &mut State, p: &Player, now: Instant, say: &mut dyn FnMut(String)) {
    if inner.heal_blocked(p) {
        return;
    }
    let Some((was, most)) = inner.health(p) else { return };
    if was >= most {
        return;
    }
    inner.refill(p);
    state.refills += 1;
    if state.refill_said.is_none_or(|t| now.saturating_duration_since(t) >= REFILL_LINE_EVERY) {
        state.refill_said = Some(now);
        say(format!("god mode refilled health {was:.0} -> {} ({} refills so far)", health_text(inner.health(p)), state.refills));
    }
}

/// A reading, kept in the wardrobe.
fn read(inner: &mut dyn Inner, state: &mut State, p: &Player, now: Instant) -> Option<Worn> {
    let w = inner.worn(p)?;
    state.wardrobe.seen(w.clone(), now);
    Some(w)
}

/// "Clothes off": the outfits off, so the game dresses the player in its
/// base outfit, the underwear (`super::clothes::Strip`); [`strip_step`]
/// waits for that. No single item is taken off (the body's parts are items
/// too). Also with `PALMLINE_NO_NUDITY` on.
fn clothes_off(inner: &mut dyn Inner, state: &mut State, p: &Player, now: Instant, say: &mut dyn FnMut(String)) {
    let Some(before) = read(inner, state, p, now) else {
        say("clothes off: not run: what the player wears cannot be read".to_owned());
        return;
    };
    if before.outfits.is_empty() {
        say(format!("clothes off: the player wears no outfit ({}): nothing to take off; single items stay on", before.summary()));
        return;
    }
    say(format!(
        "clothes off: the player wears {}: {}; the outfits off, the game's base outfit (the underwear) follows; single items stay on",
        before.summary(),
        before.listing()
    ));
    for piece in before.pieces().into_iter().filter(|p| p.outfit) {
        inner.remove(p, piece);
        state.wardrobe.stripped(piece);
    }
    state.wardrobe.strip = Some(Strip::new(before, now));
}

/// "Clothes off"'s next stage (asked each step while it is under way).
fn strip_step(inner: &mut dyn Inner, state: &mut State, p: &Player, now: Instant, say: &mut dyn FnMut(String)) {
    let Some(mut strip) = state.wardrobe.strip.take() else { return };
    let Some(worn) = read(inner, state, p, now) else {
        say("clothes off: what the player wears cannot be read: stopped".to_owned());
        return;
    };
    match strip.next(&worn, now) {
        StripAsk::Wait => state.wardrobe.strip = Some(strip),
        StripAsk::PutBack(outfits) => {
            say("clothes off: the outfit was the game's base outfit (nothing worn without it): back on".to_owned());
            for piece in outfits {
                put_on(inner, state, p, piece, say);
            }
            state.wardrobe.strip = Some(strip);
        }
        StripAsk::Done => say(format!("clothes off: done; the player wears {}: {}", worn.summary(), worn.listing())),
    }
}

/// `piece` back on; says how. Whether it went on (now or once streamed).
fn put_on(inner: &mut dyn Inner, state: &mut State, p: &Player, piece: Piece, say: &mut dyn FnMut(String)) -> bool {
    match inner.equip(p, piece) {
        Ok(how) => {
            state.wardrobe.put_back(piece);
            say(format!(
                "{} back on{}",
                piece.id(),
                if how == Equipped::Streaming { " once its asset is streamed" } else { "" }
            ));
            true
        }
        Err(why) => {
            say(format!("{} not put back: {why}", piece.id()));
            false
        }
    }
}

fn clothes_on(inner: &mut dyn Inner, state: &mut State, p: &Player, now: Instant, say: &mut dyn FnMut(String)) {
    let taken = state.wardrobe.taken_in_order();
    if taken.is_empty() {
        say("clothes on: nothing to put back: the trainer took nothing off".to_owned());
        return;
    }
    say(format!("clothes on: {} pieces back on (outfits first): bucket, id, the equip", taken.len()));
    let on = taken.iter().filter(|&&piece| put_on(inner, state, p, piece, say)).count();
    match read(inner, state, p, now) {
        Some(after) => say(format!("clothes on: {on} of {} put back; now {}: {}", taken.len(), after.summary(), after.listing())),
        None => say(format!("clothes on: {on} of {} put back; what is worn now cannot be read", taken.len())),
    }
}

fn one_piece(
    inner: &mut dyn Inner,
    state: &mut State,
    p: &Player,
    piece: Piece,
    session: Session,
    now: Instant,
    say: &mut dyn FnMut(String),
) {
    let id = piece.id();
    if state.wardrobe.is_taken(piece) {
        say(format!("{id}: the trainer took it off: back on"));
        put_on(inner, state, p, piece, say);
    } else {
        let Some(before) = read(inner, state, p, now) else {
            say(format!("{id}: not run: what the player wears cannot be read"));
            return;
        };
        if !before.has(piece) {
            say(format!("{id}: not run: the player does not wear it now"));
            return;
        }
        if session.no_nudity {
            say(format!("{id}: not taken off: no nudity is on (PALMLINE_NO_NUDITY)"));
            return;
        }
        say(format!("{id}: taken off ({}), remembered", if piece.outfit { "remove outfit" } else { "remove item" }));
        inner.remove(p, piece);
        state.wardrobe.took(piece);
    }
    match read(inner, state, p, now) {
        Some(after) => say(format!("{id}: now {}; it is {}", after.summary(), if after.has(piece) { "worn" } else { "not worn" })),
        None => say(format!("{id}: what is worn now cannot be read")),
    }
}

/// A look: one of `model`'s own outfits on Lucia. Her own outfits come off
/// first as "clothes off" takes them ([`look_step`] waits for the game's
/// base outfit), then the model's outfit goes on. With a look on already,
/// only the model's outfit is changed: the old one off, the new one on.
fn look(inner: &mut dyn Inner, state: &mut State, p: &Player, model: u64, outfit: Option<u32>, now: Instant, say: &mut dyn FnMut(String)) {
    if p.model != model_hash(LOOK_BODY) {
        say(format!(
            "look: not run: the player's model {:#018x} is not Lucia's; another body needs a true change of the model",
            p.model
        ));
        return;
    }
    say(format!("look {model:#018x}: the model's outfit table (model outfit table)"));
    let table = match inner.model_outfits(model) {
        Ok(t) => t,
        Err(why) => {
            say(format!("look {model:#018x}: not run: {why}"));
            no_outfits(state, model, say);
            return;
        }
    };
    let in_use = table.iter().filter(|e| e.1).count();
    let listing: Vec<String> = table.iter().map(|(h, on)| format!("{h:08x}{}", if *on { "" } else { " (not in use)" })).collect();
    say(format!("look {model:#018x}: {} outfits in its table, {in_use} in use: {}", table.len(), listing.join(", ")));
    let current = state.wardrobe.look.as_ref().filter(|l| l.model == model).map(|l| l.outfit);
    let Some((hash, index, count)) = clothes::pick_outfit(&table, outfit, current) else {
        say(format!("look {model:#018x}: not run: {}", outfit.map_or("its table is empty".to_owned(), |o| format!("{o:08x} is not one of its outfits"))));
        if outfit.is_none() {
            no_outfits(state, model, say);
        }
        return;
    };
    if let Some(mut l) = state.wardrobe.look.take() {
        if l.on {
            say(format!("look: {:08x} off (remove outfit) for {hash:08x}", l.outfit));
            inner.remove(p, l.piece());
            inner.drop_pending(l.outfit);
        }
        (l.model, l.outfit, l.index, l.count, l.on) = (model, hash, index, count, false);
        if l.swap.is_none() && !put_look_on(inner, &mut l, p, say) {
            look_back(inner, l, p, say);
            return;
        }
        state.wardrobe.look = Some(l);
        return;
    }
    let Some(before) = read(inner, state, p, now) else {
        say("look: not run: what the player wears cannot be read".to_owned());
        return;
    };
    let mut l = Look { model, outfit: hash, index, count, before: before.clone(), took: Vec::new(), swap: None, on: false };
    if before.outfits.is_empty() {
        say(format!("look: the player wears no outfit ({}): {hash:08x} goes on at once", before.summary()));
        if put_look_on(inner, &mut l, p, say) {
            state.wardrobe.look = Some(l);
        }
        return;
    }
    say(format!(
        "look: the player wears {}: {}; her outfits off first (the game's base outfit follows), then {hash:08x}",
        before.summary(),
        before.listing()
    ));
    for piece in before.pieces().into_iter().filter(|p| p.outfit) {
        inner.remove(p, piece);
        l.took.push(piece);
    }
    l.swap = Some(Strip::new(before, now));
    state.wardrobe.look = Some(l);
}

/// A character found in the game's files whose look found no outfit: the
/// bridge no longer offers it as a look this session (the looks named by
/// hand stay).
fn no_outfits(state: &mut State, model: u64, say: &mut dyn FnMut(String)) {
    if !LookOf::ALL.iter().any(|l| model_hash(l.model()) == model) && !state.no_outfits.contains(&model) {
        state.no_outfits.push(model);
        say(format!("look {model:#018x}: no outfits of its own: the character page no longer offers it as a look this session"));
    }
}

/// The look's next stage while its outfit waits for the base outfit (asked
/// each step while it does): as "clothes off" waits, then the model's outfit on.
fn look_step(inner: &mut dyn Inner, state: &mut State, p: &Player, now: Instant, say: &mut dyn FnMut(String)) {
    let Some(mut l) = state.wardrobe.look.take() else { return };
    let Some(mut swap) = l.swap.take() else {
        state.wardrobe.look = Some(l);
        return;
    };
    let Some(worn) = read(inner, state, p, now) else {
        say("look: what the player wears cannot be read: her own clothes back".to_owned());
        look_back(inner, l, p, say);
        return;
    };
    match swap.next(&worn, now) {
        StripAsk::Wait => l.swap = Some(swap),
        StripAsk::PutBack(outfits) => {
            say("look: her outfit was the game's base outfit (nothing worn without it): back on, the look goes over it".to_owned());
            for piece in outfits {
                match inner.equip(p, piece) {
                    Ok(_) => l.took.retain(|&x| x != piece),
                    Err(why) => say(format!("{} not put back: {why}", piece.id())),
                }
            }
            l.swap = Some(swap);
        }
        StripAsk::Done => {
            say(format!("look: the player wears {}: {}; now the look", worn.summary(), worn.listing()));
            if !put_look_on(inner, &mut l, p, say) {
                look_back(inner, l, p, say);
                return;
            }
        }
    }
    state.wardrobe.look = Some(l);
}

/// The look's outfit put on; says how. Whether it went on (now or once streamed).
fn put_look_on(inner: &mut dyn Inner, l: &mut Look, p: &Player, say: &mut dyn FnMut(String)) -> bool {
    say(format!("look: model outfit id, then the equip of {:08x} ({} of {})", l.outfit, l.index + 1, l.count));
    match inner.equip_model_outfit(p, l.model, l.outfit) {
        Ok(how) => {
            l.on = true;
            say(format!("look: {:08x} on{}", l.outfit, if how == Equipped::Streaming { " once its asset is streamed" } else { "" }));
            true
        }
        Err(why) => {
            say(format!("look: {:08x} not put on: {why}", l.outfit));
            false
        }
    }
}

/// What the look took off put back (it failed, or was undone after its outfit came off).
fn look_back(inner: &mut dyn Inner, l: Look, p: &Player, say: &mut dyn FnMut(String)) {
    if l.took.is_empty() {
        return;
    }
    say(format!("look: {} of her own outfits back on", l.took.len()));
    for piece in l.took {
        match inner.equip(p, piece) {
            Ok(how) => say(format!("{} back on{}", piece.id(), if how == Equipped::Streaming { " once its asset is streamed" } else { "" })),
            Err(why) => say(format!("{} not put back: {why}", piece.id())),
        }
    }
}

/// The look taken off: the model's outfit by its hash, then what she wore
/// back on; the last reading compared with the one before the look.
fn look_undo(inner: &mut dyn Inner, state: &mut State, p: &Player, now: Instant, say: &mut dyn FnMut(String)) {
    let Some(l) = state.wardrobe.look.take() else {
        say("look undo: nothing to undo: no look is on".to_owned());
        return;
    };
    if l.on {
        say(format!("look undo: {:08x} off (remove outfit)", l.outfit));
        inner.remove(p, l.piece());
    }
    inner.drop_pending(l.outfit);
    let before = l.before.clone();
    look_back(inner, l, p, say);
    match read(inner, state, p, now) {
        Some(after) if after.pieces().iter().all(|&x| before.has(x)) && before.pieces().iter().all(|&x| after.has(x)) => {
            say(format!("look undo: done; the player wears what she wore before: {}", after.listing()))
        }
        Some(after) => say(format!(
            "look undo: done; now {} (before the look: {}; pieces streamed in come later)",
            after.listing(),
            before.listing()
        )),
        None => say("look undo: done; what is worn now cannot be read".to_owned()),
    }
}

fn guard(inner: &mut dyn Inner, state: &mut State, p: &Player, now: Instant, say: &mut dyn FnMut(String)) {
    if read(inner, state, p, now).is_none() {
        return;
    }
    match state.wardrobe.guard(now) {
        GuardAsk::Nothing => {}
        GuardAsk::PutBack(pieces) => {
            say(format!("no nudity: {} pieces the trainer took off put back", pieces.len()));
            for piece in pieces {
                put_on(inner, state, p, piece, say);
            }
        }
        GuardAsk::Redress(pieces) => {
            say(format!("no nudity: nothing worn for {} s: the last clothes read on the player ({}) put back on", super::clothes::BARE_WAIT.as_secs(), pieces.len()));
            for piece in pieces {
                put_on(inner, state, p, piece, say);
            }
        }
        GuardAsk::GiveUp => say(format!(
            "no nudity: the player stays without clothes after {} tries; the guard waits until a reading finds clothes again",
            super::clothes::TRIES
        )),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A stand-in for the title's functions.
    #[derive(Default)]
    pub(crate) struct FakeInner {
        pub player: Option<Player>,
        pub blocked: bool,
        pub health: (f32, f32),
        pub refills: u32,
        pub worn: Option<Worn>,
        pub removed: Vec<Piece>,
        pub equipped: Vec<Piece>,
        pub stream: bool,
        pub spawned: Vec<(u64, bool)>,
        pub vehicle: Option<usize>,
        pub warped: Vec<usize>,
        /// The game's list; `None`: it cannot be read.
        pub vehicles: Option<Scan>,
        /// What the game dresses the player in when an outfit is taken off.
        pub base: Option<Worn>,
        /// The model outfit tables by model.
        pub tables: Vec<(u64, Vec<(u32, bool)>)>,
        /// Model outfits put on: model and hash.
        pub looks: Vec<(u64, u32)>,
        pub dropped: Vec<u32>,
    }

    impl FakeInner {
        pub(crate) fn with_player() -> FakeInner {
            FakeInner { player: Some(Player { ped: 0x1000, id: 0x6_0001, model: 0xABC }), health: (100.0, 200.0), ..FakeInner::default() }
        }
    }

    impl Inner for FakeInner {
        fn player(&mut self) -> Option<Player> {
            self.player
        }
        fn heal_blocked(&mut self, _: &Player) -> bool {
            self.blocked
        }
        fn health(&mut self, _: &Player) -> Option<(f32, f32)> {
            Some(self.health)
        }
        fn refill(&mut self, _: &Player) {
            self.refills += 1;
            self.health.0 = self.health.1;
        }
        fn spawn(&mut self, _: &Player, model: u64, seat: bool) -> Result<String, String> {
            self.spawned.push((model, seat));
            Ok("asked of the factory".to_owned())
        }
        fn last_vehicle(&mut self) -> Option<usize> {
            self.vehicle
        }
        fn warp(&mut self, _: &Player, vehicle: usize) {
            self.warped.push(vehicle);
        }
        fn worn(&mut self, _: &Player) -> Option<Worn> {
            self.worn.clone()
        }
        fn remove(&mut self, _: &Player, piece: Piece) {
            self.removed.push(piece);
            if piece.outfit {
                if let Some(base) = self.base.take() {
                    self.worn = Some(base);
                    return;
                }
            }
            if let Some(w) = self.worn.as_mut() {
                if piece.outfit { w.outfits.retain(|&h| h != piece.hash) } else { w.items.retain(|&h| h != piece.hash) }
            }
        }
        fn equip(&mut self, _: &Player, piece: Piece) -> Result<Equipped, String> {
            self.equipped.push(piece);
            if let Some(w) = self.worn.as_mut() {
                if piece.outfit { w.outfits.push(piece.hash) } else { w.items.push(piece.hash) }
            }
            Ok(if self.stream { Equipped::Streaming } else { Equipped::Now })
        }
        fn vehicles(&mut self) -> Result<Scan, String> {
            self.vehicles.clone().ok_or_else(|| "the store cannot be read".to_owned())
        }
        fn model_outfits(&mut self, model: u64) -> Result<Vec<(u32, bool)>, String> {
            self.tables.iter().find(|(m, _)| *m == model).map(|(_, t)| t.clone()).ok_or_else(|| "no table".to_owned())
        }
        fn equip_model_outfit(&mut self, _: &Player, model: u64, outfit: u32) -> Result<Equipped, String> {
            self.looks.push((model, outfit));
            if let Some(w) = self.worn.as_mut() {
                w.outfits.push(outfit);
            }
            Ok(if self.stream { Equipped::Streaming } else { Equipped::Now })
        }
        fn drop_pending(&mut self, hash: u32) {
            self.dropped.push(hash);
        }
    }

    fn go(inner: &mut FakeInner, state: &mut State, job: Job, session: Session) -> Vec<String> {
        let mut lines = Vec::new();
        run(inner, state, job, session, Instant::now(), &mut |l| lines.push(l));
        lines
    }

    const ITEM: Piece = Piece { hash: 0x11, outfit: false };
    const OUTFIT: Piece = Piece { hash: 0x99, outfit: true };

    fn dressed() -> FakeInner {
        FakeInner { worn: Some(Worn { items: vec![0x11, 0x22], outfits: vec![0x99] }), ..FakeInner::with_player() }
    }

    #[test]
    fn heal_refills_unless_the_game_says_no_and_reads_back() {
        let mut inner = FakeInner::with_player();
        let mut state = State::default();
        let lines = go(&mut inner, &mut state, Job::Heal, Session::default());
        assert_eq!(inner.refills, 1);
        assert_eq!(lines.last().unwrap(), "heal: health 100 of 200 -> 200 of 200");
        let mut inner = FakeInner { blocked: true, ..FakeInner::with_player() };
        let lines = go(&mut inner, &mut state, Job::Heal, Session::default());
        assert_eq!(inner.refills, 0);
        assert!(lines.last().unwrap().contains("does not heal"));
    }

    #[test]
    fn god_mode_refills_only_below_the_most_and_counts() {
        let mut inner = FakeInner::with_player();
        let mut state = State::default();
        go(&mut inner, &mut state, Job::God(true), Session::default());
        let first = go(&mut inner, &mut state, Job::GodRefill, Session::default());
        assert_eq!((inner.refills, state.refills), (1, 1));
        assert!(first[0].starts_with("god mode refilled health 100 -> 200"), "{first:?}");
        assert!(go(&mut inner, &mut state, Job::GodRefill, Session::default()).is_empty(), "at its most: nothing");
        inner.health.0 = 50.0;
        let quiet = go(&mut inner, &mut state, Job::GodRefill, Session::default());
        assert_eq!(state.refills, 2);
        assert!(quiet.is_empty(), "a line every ten seconds at most");
        let off = go(&mut inner, &mut state, Job::God(false), Session::default());
        assert_eq!(off, ["god mode off after 2 refills; health 200 of 200"]);
    }

    #[test]
    fn without_a_player_nothing_is_called_and_the_upkeep_is_quiet() {
        let mut inner = FakeInner::default();
        let mut state = State::default();
        assert!(go(&mut inner, &mut state, Job::GodRefill, Session::default()).is_empty());
        assert!(go(&mut inner, &mut state, Job::Guard, Session::default()).is_empty());
        assert_eq!(go(&mut inner, &mut state, Job::Heal, Session::default()), ["heal: not run: no player in the game"]);
        assert_eq!(inner.refills, 0);
    }

    #[test]
    fn the_seat_needs_a_vehicle_the_trainer_spawned() {
        let mut inner = FakeInner::with_player();
        let mut state = State::default();
        let lines = go(&mut inner, &mut state, Job::Seat, Session::default());
        assert!(inner.warped.is_empty() && lines[0].contains("spawn one first"));
        inner.vehicle = Some(0xBEEF0);
        go(&mut inner, &mut state, Job::Seat, Session::default());
        assert_eq!(inner.warped, [0xBEEF0]);
        go(&mut inner, &mut state, Job::Spawn { model: 0xC39F, seat: true }, Session::default());
        assert_eq!(inner.spawned, [(0xC39F, true)]);
    }

    /// Dressed, with the base outfit 0x88 the game puts on when the outfit
    /// goes: its own item 0x55 and the first items back.
    fn dressed_with_a_base() -> FakeInner {
        FakeInner { base: Some(Worn { items: vec![0x55, 0x11, 0x22], outfits: vec![0x88] }), ..dressed() }
    }

    #[test]
    fn clothes_off_swaps_the_outfit_for_the_base_and_on_puts_it_back() {
        let mut inner = dressed_with_a_base();
        let mut state = State::default();
        let lines = go(&mut inner, &mut state, Job::ClothesOff, Session::default());
        assert_eq!(inner.removed, [OUTFIT], "the outfit first, alone");
        assert!(lines[0].contains("single items stay on"), "{lines:?}");
        assert!(state.wardrobe.strip.is_some());
        let lines = go(&mut inner, &mut state, Job::StripStep, Session::default());
        assert_eq!(inner.removed, [OUTFIT], "no item");
        assert_eq!(lines, ["clothes off: done; the player wears 3 items, 1 outfits: outfit 00000088, 00000055, 00000011, 00000022"]);
        assert!(state.wardrobe.strip.is_none());
        assert!(go(&mut inner, &mut state, Job::StripStep, Session::default()).is_empty(), "nothing under way");
        let lines = go(&mut inner, &mut state, Job::ClothesOn, Session::default());
        assert_eq!(inner.equipped, [OUTFIT]);
        assert!(state.wardrobe.taken.is_empty() && state.wardrobe.by_strip.is_empty());
        assert!(lines.last().unwrap().starts_with("clothes on: 1 of 1 put back"), "{lines:?}");
        let lines = go(&mut inner, &mut state, Job::ClothesOn, Session::default());
        assert!(lines[0].contains("nothing to put back"));
    }

    #[test]
    fn no_nudity_lets_clothes_off_keep_the_underwear_and_refuses_single_pieces() {
        let mut inner = dressed_with_a_base();
        let mut state = State::default();
        let guard = Session { no_nudity: true };
        go(&mut inner, &mut state, Job::ClothesOff, guard);
        go(&mut inner, &mut state, Job::StripStep, guard);
        assert_eq!(inner.removed, [OUTFIT]);
        assert!(go(&mut inner, &mut state, Job::Guard, guard).is_empty(), "the guard leaves clothes off as it is");
        assert!(inner.equipped.is_empty());
    }

    #[test]
    fn no_nudity_refuses_a_piece_and_still_puts_back() {
        let mut inner = dressed();
        let mut state = State::default();
        let guard = Session { no_nudity: true };
        let lines = go(&mut inner, &mut state, Job::Piece(ITEM), guard);
        assert!(inner.removed.is_empty() && lines.iter().any(|l| l.contains("not taken off")));
        // Taken off before the switch was turned on: the guard puts it back.
        go(&mut inner, &mut state, Job::Piece(ITEM), Session::default());
        assert_eq!(inner.removed, [ITEM]);
        let lines = go(&mut inner, &mut state, Job::Guard, guard);
        assert_eq!(inner.equipped, [ITEM]);
        assert!(lines[0].starts_with("no nudity: 1 pieces the trainer took off put back"), "{lines:?}");
    }

    #[test]
    fn a_piece_toggles_and_a_piece_not_worn_is_left() {
        let mut inner = dressed();
        let mut state = State::default();
        go(&mut inner, &mut state, Job::Piece(ITEM), Session::default());
        assert_eq!(inner.removed, [ITEM]);
        assert!(state.wardrobe.is_taken(ITEM));
        let lines = go(&mut inner, &mut state, Job::Piece(ITEM), Session::default());
        assert_eq!(inner.equipped, [ITEM]);
        assert!(lines.last().unwrap().ends_with("it is worn"), "{lines:?}");
        let lines = go(&mut inner, &mut state, Job::Piece(Piece { hash: 0x77, outfit: false }), Session::default());
        assert!(lines.last().unwrap().contains("does not wear it"));
        assert_eq!(inner.removed.len(), 1);
    }

    #[test]
    fn the_guard_dresses_a_bare_player_in_the_last_clothes_read() {
        let mut inner = dressed();
        let mut state = State::default();
        let t0 = Instant::now();
        let guard = Session { no_nudity: true };
        let mut lines = Vec::new();
        run(&mut inner, &mut state, Job::Guard, guard, t0, &mut |l| lines.push(l));
        assert!(lines.is_empty(), "dressed: nothing said");
        inner.worn = Some(Worn::default());
        run(&mut inner, &mut state, Job::Guard, guard, t0 + Duration::from_secs(1), &mut |l| lines.push(l));
        assert!(inner.equipped.is_empty(), "not bare long enough");
        run(&mut inner, &mut state, Job::Guard, guard, t0 + Duration::from_secs(5), &mut |l| lines.push(l));
        assert_eq!(inner.equipped, [OUTFIT, ITEM, Piece { hash: 0x22, outfit: false }]);
        assert!(lines[0].starts_with("no nudity: nothing worn for 3 s"), "{lines:?}");
    }

    fn vehicle(hash: u64, name: &str, class: u8) -> catalog::VehicleEntry {
        catalog::VehicleEntry { hash, name: Some(name.to_owned()), make: None, class, class_text: None }
    }

    #[test]
    fn the_vehicle_list_is_read_sorted_without_a_player_and_marked_new() {
        let scan = Scan { entries: vec![vehicle(2, "Zentorno", 7), vehicle(1, "Adder", 7), vehicle(3, "Blista", 0)], store: 10, valid: 8, not_registered: 4, not_vehicle: 1 };
        let mut inner = FakeInner { vehicles: Some(scan), ..FakeInner::default() };
        let mut state = State::default();
        let lines = go(&mut inner, &mut state, Job::Vehicles, Session::default());
        let Some(List::Game(list)) = &state.vehicles else { panic!("{:?}", state.vehicles) };
        assert_eq!(list.iter().map(|e| e.hash).collect::<Vec<_>>(), [3, 1, 2], "by class, then name");
        assert!(state.vehicles_changed && state.vehicles_fallback.is_none());
        assert!(lines.last().unwrap().starts_with("vehicle list: 3 vehicles the game has registered now (3 named, 2 classes), of 10 entries"), "{lines:?}");
    }

    #[test]
    fn a_vehicle_list_that_cannot_be_read_or_is_empty_asks_for_the_fallback() {
        let mut inner = FakeInner::with_player();
        let mut state = State::default();
        go(&mut inner, &mut state, Job::Vehicles, Session::default());
        assert_eq!(state.vehicles_fallback.as_deref(), Some("the store cannot be read"));
        assert!(state.vehicles.is_none() && !state.vehicles_changed);
        inner.vehicles = Some(Scan { store: 5, valid: 5, not_registered: 5, ..Scan::default() });
        let mut state = State::default();
        go(&mut inner, &mut state, Job::Vehicles, Session::default());
        assert!(state.vehicles_fallback.as_deref().unwrap().contains("none of the 5"), "{:?}", state.vehicles_fallback);
    }

    const MANDY: u64 = 0x9546_0BFD_B390_7738;

    /// Lucia dressed (outfit 0x99), with the base outfit 0x88, and Mandy's table.
    fn lucia() -> FakeInner {
        let mut inner = dressed_with_a_base();
        inner.player.as_mut().unwrap().model = model_hash(LOOK_BODY);
        inner.tables = vec![(MANDY, vec![(0xA1, true), (0xA2, false), (0xA3, true)])];
        inner
    }

    #[test]
    fn a_found_character_without_outfits_is_remembered_and_lucia_stays_as_she_is() {
        let bert = model_hash("cs_bert");
        let mut inner = lucia();
        inner.tables.push((bert, Vec::new()));
        let mut state = State::default();
        let lines = go(&mut inner, &mut state, Job::Look { model: bert, outfit: None }, Session::default());
        assert!(lines.iter().any(|l| l.ends_with("not run: its table is empty")), "{lines:#?}");
        assert_eq!(state.no_outfits, [bert]);
        assert!(inner.removed.is_empty() && inner.looks.is_empty() && state.wardrobe.look.is_none(), "nothing taken off");
        // No table at all: the same; once only.
        let wyman = model_hash("cs_wyman");
        go(&mut inner, &mut state, Job::Look { model: wyman, outfit: None }, Session::default());
        go(&mut inner, &mut state, Job::Look { model: wyman, outfit: None }, Session::default());
        assert_eq!(state.no_outfits, [bert, wyman]);
        // A look named by hand is never dropped from the page.
        let vicki = model_hash("cs_vicki");
        go(&mut inner, &mut state, Job::Look { model: vicki, outfit: None }, Session::default());
        assert_eq!(state.no_outfits, [bert, wyman]);
    }

    #[test]
    fn a_look_takes_her_outfit_off_waits_for_the_base_then_puts_the_models_on_and_undo_puts_hers_back() {
        let mut inner = lucia();
        let mut state = State::default();
        let t0 = Instant::now();
        let mut lines = Vec::new();
        run(&mut inner, &mut state, Job::Look { model: MANDY, outfit: None }, Session::default(), t0, &mut |l| lines.push(l));
        assert_eq!(inner.removed, [OUTFIT], "her outfit off first");
        assert!(inner.looks.is_empty(), "not before the base outfit");
        assert!(state.wardrobe.taken.is_empty(), "not the trainer's taken: the guard leaves it");
        run(&mut inner, &mut state, Job::LookStep, Session::default(), t0, &mut |l| lines.push(l));
        assert_eq!(inner.looks, [(MANDY, 0xA1)], "{lines:#?}");
        let l = state.wardrobe.look.as_ref().unwrap();
        assert!(l.on && l.swap.is_none() && (l.index, l.count) == (0, 2));
        assert_eq!(inner.worn.as_ref().unwrap().outfits, [0x88, 0xA1]);
        // Enter again: her next outfit, the first one off.
        run(&mut inner, &mut state, Job::Look { model: MANDY, outfit: None }, Session::default(), t0, &mut |l| lines.push(l));
        assert_eq!(inner.looks, [(MANDY, 0xA1), (MANDY, 0xA3)]);
        assert_eq!(inner.removed, [OUTFIT, Piece { hash: 0xA1, outfit: true }]);
        assert_eq!(state.wardrobe.look.as_ref().unwrap().index, 1);
        // The guard leaves her outfit off under the look.
        let guard = Session { no_nudity: true };
        run(&mut inner, &mut state, Job::Guard, guard, t0, &mut |l| lines.push(l));
        assert!(inner.equipped.is_empty(), "{lines:#?}");
        // Undo: Mandy's off by its hash, hers back on.
        let undo = go(&mut inner, &mut state, Job::LookUndo, Session::default());
        assert_eq!(inner.removed.last(), Some(&Piece { hash: 0xA3, outfit: true }));
        assert_eq!(inner.equipped, [OUTFIT]);
        assert!(inner.dropped.contains(&0xA3));
        assert!(state.wardrobe.look.is_none());
        assert!(undo.last().unwrap().starts_with("look undo: done"), "{undo:#?}");
        assert_eq!(go(&mut inner, &mut state, Job::LookUndo, Session::default()), ["look undo: nothing to undo: no look is on"]);
    }

    #[test]
    fn a_look_runs_only_on_lucias_body_and_with_an_outfit_of_the_model() {
        let mut inner = lucia();
        inner.player.as_mut().unwrap().model = 0xFBF1_DAE4_1545_B75D;
        let mut state = State::default();
        let lines = go(&mut inner, &mut state, Job::Look { model: MANDY, outfit: None }, Session::default());
        assert!(lines[0].contains("not Lucia's"), "{lines:?}");
        assert!(inner.removed.is_empty() && state.wardrobe.look.is_none());
        let mut inner = lucia();
        let lines = go(&mut inner, &mut state, Job::Look { model: MANDY, outfit: Some(0x77) }, Session::default());
        assert!(lines.last().unwrap().contains("00000077 is not one of its outfits"), "{lines:?}");
        let lines = go(&mut inner, &mut state, Job::Look { model: 0x1234, outfit: None }, Session::default());
        assert!(lines.iter().any(|l| l.ends_with("not run: no table")), "{lines:?}");
        assert!(lines.last().unwrap().contains("no outfits of its own"), "{lines:?}");
        assert!(inner.removed.is_empty() && inner.looks.is_empty());
    }

    #[test]
    fn a_look_without_an_outfit_worn_goes_on_at_once() {
        let mut inner = lucia();
        inner.worn = Some(Worn { items: vec![0x11], outfits: vec![] });
        inner.base = None;
        let mut state = State::default();
        go(&mut inner, &mut state, Job::Look { model: MANDY, outfit: Some(0xA3) }, Session::default());
        assert_eq!(inner.looks, [(MANDY, 0xA3)]);
        assert!(inner.removed.is_empty());
        let lines = go(&mut inner, &mut state, Job::LookUndo, Session::default());
        assert_eq!(inner.removed, [Piece { hash: 0xA3, outfit: true }]);
        assert!(inner.equipped.is_empty(), "nothing of hers to put back");
        assert!(lines.last().unwrap().contains("what she wore before"), "{lines:?}");
    }

    #[test]
    fn an_unreadable_worn_set_changes_nothing() {
        let mut inner = FakeInner::with_player();
        let mut state = State::default();
        let lines = go(&mut inner, &mut state, Job::ClothesOff, Session::default());
        assert!(inner.removed.is_empty() && lines[0].contains("cannot be read"));
        assert!(go(&mut inner, &mut state, Job::Guard, Session { no_nudity: true }).is_empty());
    }
}
