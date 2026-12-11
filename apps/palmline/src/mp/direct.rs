//! A ped made at once, without a game script and without the spawn queue
//! (`PALMLINE_MP_CREATE=direct`, a developer switch): the game's own direct
//! creation (`title_code::PED_CREATE_SEATED`), done by us. The steps and the
//! names of the four functions follow GotTwoApples (TideOPL/GotTwoApples,
//! GPL-3.0-or-later, its `spawn_coop_peer_ped`); the code is ours, from our
//! reading of build 1.0.2.1 (`palmline_game::title_code::PED_DIRECT`).
//!
//! 1. The model's index by the game's model lookup; a ped's type; the model
//!    in memory (read from its slot: the creation gives null otherwise).
//! 2. Under the lock the script command handlers hold: the parameters made
//!    ready by the game (`PED_PARAMS_INIT`, index and matrix), the fields
//!    the game's own sequence sets after it ([`fill_params`]), the creation
//!    (`PED_CREATE_DIRECT`), which makes the ped on this thread at once.
//! 3. Its random variation (the game passes two zeros), its script handle.
//! 4. The hand-over to an owner (`PED_ADD_TO_WORLD`, GotTwoApples'
//!    `add_ped_to_world`). Own reading: with no owner given it takes the
//!    running script's, and with no script running it does nothing; while a
//!    script runs on this thread it is not called (the puppet must not
//!    belong to a game script).
//! 5. The model's own first enabled outfit put on (the trainer's "looks
//!    like" path): at once when its asset is in memory, else streamed and put
//!    on by a later tick ([`dress_later`]).
//!
//! Nothing of the parameters is kept: the creation copies what it needs
//! (the game's own caller has them on its stack).

use palmline_game::title_code as tc;

use super::game::Game;
use super::local;
use super::queue::{self, Matrix};

/// An outfit's id as the game builds it (`MODEL_OUTFIT_ID`), 12 bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) struct OutfitId(pub [u32; 3]);

/// The parameters' fields the game's own direct creation sets after their
/// init (`PED_CREATE_SEATED` at `+0x14e..+0x16f`, its fifth argument 0): the
/// rest stays as the init made it. The game writes a word at +8 (the kind,
/// 6; +9 cleared), where the spawn queue's request writes a byte.
pub(crate) fn fill_params(p: &mut [u8]) {
    p[0..2].copy_from_slice(&1u16.to_le_bytes());
    p[4..8].copy_from_slice(&7u32.to_le_bytes());
    p[8..10].copy_from_slice(&6u16.to_le_bytes());
    p[0x60] = 0;
    p[0x64] = 1;
    p[0x69] = 1;
}

/// How a made ped is dressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dress {
    /// Nothing put on (said why).
    Bare,
    /// The outfit (its hash) is on.
    Worn(u32),
    /// Its asset streams; [`dress_later`] puts it on.
    Waiting { outfit: u32, id: OutfitId },
}

/// A ped made directly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Made {
    pub ped: usize,
    pub handle: [u64; 2],
    pub at: Option<[f32; 3]>,
    pub dress: Dress,
}

/// Why nothing is made, from what was read before any call; `None`: go on.
pub(crate) fn refusal(found: Option<(u32, u8)>, loaded: Option<bool>) -> Option<String> {
    match (found, loaded) {
        (None, _) => Some("the model is not registered in the game (or the model lookup is not checked)".to_owned()),
        (Some((_, k)), _) if k & tc::MODEL_TYPE_MASK != tc::MODEL_TYPE_PED => {
            Some(format!("the model's type is {}, not a ped's ({})", k & tc::MODEL_TYPE_MASK, tc::MODEL_TYPE_PED))
        }
        (_, None) => Some("whether the model is in memory cannot be read (or the direct creation's code is not checked)".to_owned()),
        (_, Some(false)) => Some("the model is not in memory (the creation would give null)".to_owned()),
        _ => None,
    }
}

/// A ped of `model` made at once at `at` facing `heading`, each step said.
/// `Err` when none was made (and whether something was called).
pub(crate) fn make(game: &mut dyn Game, model: u64, at: [f32; 3], heading: f32, say: &mut dyn FnMut(String)) -> Result<Made, String> {
    let found = game.model_index(model);
    let loaded = found.and_then(|(index, _)| game.model_loaded(index));
    match found {
        Some((index, kind)) => say(format!("model {model:#018x}: index {index:#x}, type byte {kind:#04x}, in memory {loaded:?}")),
        None => say(format!("model {model:#018x}: not found by the model lookup")),
    }
    if let Some(why) = refusal(found, loaded) {
        return Err(format!("{why}: nothing called"));
    }
    let Some((index, _)) = found else { return Err("no model index".to_owned()) };
    let m = queue::matrix(at, heading);
    say(format!(
        "the parameters' init, the game's fields, the creation, under the handlers' lock: index {index:#x} at {:.2}, {:.2}, {:.2}, heading {heading:.3} rad",
        at[0], at[1], at[2]
    ));
    let ped = game.create_direct(index, &m)?;
    if ped == 0 {
        return Err("the creation gave null: none made".to_owned());
    }
    if Some(ped) == game.player_entity() {
        return Err(format!("the creation gave {ped:#x}, the player's own ped: not taken"));
    }
    match game.random_variation(ped) {
        Ok(()) => say(format!("ped {ped:#x} made; its random variation (0, 0)")),
        Err(e) => say(format!("ped {ped:#x} made; its random variation not called: {e}")),
    }
    let Some(handle) = game.handle_of(ped) else {
        return Err(format!("ped {ped:#x} was made but gives no script handle: it stays in the world and cannot be deleted"));
    };
    if local::player_ped(game) == Some(handle) {
        return Err(format!("ped {ped:#x}'s handle is the player's: not taken"));
    }
    if game.script_running() {
        say("a game script runs on this thread: the hand-over is not called (the puppet would belong to that script)".to_owned());
    } else {
        match game.hand_over(ped) {
            Ok(()) => say("the hand-over (GotTwoApples' add_ped_to_world) called with no owner; with no script running the game's code does nothing (own reading)".to_owned()),
            Err(e) => say(format!("the hand-over not called: {e}")),
        }
    }
    let dress = dress(game, ped, model, say);
    let read = local::coords(game, handle).filter(|p| *p != [0.0; 3]);
    say(format!("handle {:#x}:{:#x}, at {read:?} (asked {at:?}), dress {dress:?}", handle[0], handle[1]));
    Ok(Made { ped, handle, at: read, dress })
}

/// The model's first enabled outfit put on `ped`: at once when its asset is
/// in memory, else streamed ([`Dress::Waiting`]).
pub(crate) fn dress(game: &mut dyn Game, ped: usize, model: u64, say: &mut dyn FnMut(String)) -> Dress {
    let outfit = match game.model_outfits(model) {
        Ok(list) => match list.iter().find(|(_, enabled)| *enabled) {
            Some(&(hash, _)) => hash,
            None => {
                say(format!("outfit: none of the model's {} outfits is enabled: none put on", list.len()));
                return Dress::Bare;
            }
        },
        Err(e) => {
            say(format!("outfit: the model's outfits cannot be read ({e}): none put on"));
            return Dress::Bare;
        }
    };
    let id = match game.outfit_id(model, outfit) {
        Ok(id) if id.0[0] != 0 => id,
        Ok(_) => {
            say(format!("outfit {outfit:08x}: the game made no id for it: none put on"));
            return Dress::Bare;
        }
        Err(e) => {
            say(format!("outfit {outfit:08x}: no id ({e}): none put on"));
            return Dress::Bare;
        }
    };
    match game.outfit_loaded(&id) {
        Some(true) => match game.equip(ped, &id) {
            Ok(true) => {
                say(format!("outfit {outfit:08x} put on at once"));
                Dress::Worn(outfit)
            }
            Ok(false) => {
                say(format!("outfit {outfit:08x}: the game refused it now; tried again by the next ticks"));
                Dress::Waiting { outfit, id }
            }
            Err(e) => {
                say(format!("outfit {outfit:08x}: not put on ({e})"));
                Dress::Bare
            }
        },
        Some(false) => match game.stream_outfit(&id) {
            Ok(()) => {
                say(format!("outfit {outfit:08x}: its asset streams; put on once it is in memory"));
                Dress::Waiting { outfit, id }
            }
            Err(e) => {
                say(format!("outfit {outfit:08x}: its asset cannot be streamed ({e}): none put on"));
                Dress::Bare
            }
        },
        None => {
            say(format!("outfit {outfit:08x}: whether its asset is in memory cannot be read: none put on"));
            Dress::Bare
        }
    }
}

/// A waiting outfit tried again on the ped made at `ped` with `handle` (only
/// while that is still the ped: its model and its handle read back).
/// `Some(true)`: on; `Some(false)`: not yet; `None`: given up.
pub(crate) fn dress_later(game: &mut dyn Game, ped: usize, handle: [u64; 2], model: u64, id: &OutfitId) -> Option<bool> {
    if game.entity_model(ped) != Some(model) || game.handle_of(ped) != Some(handle) {
        return None;
    }
    match game.outfit_loaded(id)? {
        false => Some(false),
        true => game.equip(ped, id).ok(),
    }
}

/// Whether the model of `index` is in memory, by reads (the game's own
/// check, `title_code::MODEL_LOADED`, faults on a slot that is not there):
/// `ptr` reads a pointer, `byte` a byte, `word` a `u32`, `global` gives an
/// image global's address. `Some(false)` when its slot is not there.
pub(crate) fn loaded_by_reads(
    index: u32,
    global: impl Fn(usize) -> usize,
    ptr: impl Fn(usize) -> Option<usize>,
    byte: impl Fn(usize) -> Option<u8>,
    word: impl Fn(usize) -> Option<u32>,
) -> Option<bool> {
    let index = index & tc::NO_MODEL;
    if index == tc::NO_MODEL {
        return Some(false);
    }
    let bitmap = ptr(global(tc::MODEL_SLOT_BITMAP_GLOBAL))?;
    let bits = byte(bitmap + (index >> 3) as usize)?;
    if bits & (1 << (index & 7)) == 0 {
        return Some(false);
    }
    let table = ptr(global(tc::MODEL_SLOT_TABLE_GLOBAL))?;
    let stride = word(global(tc::MODEL_SLOT_STRIDE_GLOBAL))?;
    let Some(slot) = ptr(table + index.wrapping_mul(stride) as usize) else { return Some(false) };
    Some(byte(slot + tc::MODEL_SLOT_LOADED)? & tc::MODEL_LOADED_BIT != 0)
}

// The live side: the checked functions called.

#[repr(C, align(16))]
struct Params([u8; tc::PED_PARAMS_SIZE]);

#[repr(C, align(16))]
struct Aligned(Matrix);

/// The checked code a live creation calls, by address.
pub(crate) struct Code {
    pub base: usize,
    pub init: usize,
    pub create: usize,
    pub variation: usize,
    pub hand_over: usize,
    pub enter: usize,
    pub leave: usize,
}

impl Code {
    fn lock(&self) -> Result<usize, String> {
        // The lock reads the owner's id from the title's block of this thread.
        let Some(block) = queue::title_block() else {
            return Err("this thread has no block of the title's thread-local data (the lock needs it): not called".to_owned());
        };
        if crate::trainer::peek(block + 0x1454, 4).is_none() {
            return Err("the title's thread-local block cannot be read at +0x1454 (the lock's owner id): not called".to_owned());
        }
        let lock = self.base + tc::SCRIPT_LOCK_GLOBAL;
        if crate::trainer::peek(lock, 8).is_none() || crate::trainer::peek(lock + 0x1C, 4).is_none() {
            return Err(format!("the handlers' lock at +{:#x} cannot be read: not called", tc::SCRIPT_LOCK_GLOBAL));
        }
        Ok(lock)
    }

    /// `f` between the lock's enter and leave, as a ped handler does.
    fn locked<T>(&self, f: impl FnOnce() -> T) -> Result<T, String> {
        type Lock = unsafe extern "system" fn(usize);
        let lock = self.lock()?;
        // SAFETY: the checked recursive lock's enter and leave
        // (`LOCK_ENTER`, `LOCK_LEAVE`) on the checked lock global, on the
        // title's update thread whose title block was read above.
        let enter: Lock = unsafe { std::mem::transmute::<usize, Lock>(self.enter) };
        let leave: Lock = unsafe { std::mem::transmute::<usize, Lock>(self.leave) };
        unsafe { enter(lock) };
        let out = f();
        unsafe { leave(lock) };
        Ok(out)
    }

    /// The parameters made ready and filled, and the ped created: its
    /// address (0: the game gave null).
    pub(crate) fn create(&self, index: u32, m: &Matrix) -> Result<usize, String> {
        type Init = unsafe extern "system" fn(*mut u8, *const u32, *const Matrix) -> *mut u8;
        type Create = unsafe extern "system" fn(*mut u8) -> usize;
        if index >= tc::NO_MODEL {
            return Err(format!("the model index {index:#x} is none: not called"));
        }
        if m.iter().flatten().any(|v| !v.is_finite()) {
            return Err("the matrix is not finite: not called".to_owned());
        }
        let mut params = Box::new(Params([0; tc::PED_PARAMS_SIZE]));
        let matrix = Box::new(Aligned(*m));
        let index = Box::new(index);
        // SAFETY: the checked functions with the signatures the game's own
        // sequence (`PED_CREATE_SEATED`) calls them with: a zeroed 16-aligned
        // buffer larger than the game's own, the index and a 16-aligned
        // matrix, all ours and alive for the call; on the update thread under
        // the handlers' lock.
        let ped = self.locked(|| unsafe {
            let init: Init = std::mem::transmute::<usize, Init>(self.init);
            let create: Create = std::mem::transmute::<usize, Create>(self.create);
            let p = params.0.as_mut_ptr();
            init(p, &*index, &matrix.0);
            fill_params(&mut params.0);
            create(params.0.as_mut_ptr())
        })?;
        // The game's caller lets go of two references the parameters may hold
        // (+0x110, +0x130); the init sets both to null and nothing of ours sets
        // them, so they are only read here (a leak, never a double free).
        let held = |at: usize| u64::from_le_bytes(params.0[at..at + 8].try_into().unwrap_or([0; 8]));
        if held(0x110) != 0 || held(0x130) != 0 {
            tracing::info!("multiplayer: direct creation: the parameters hold {:#x} and {:#x} after it (not let go)", held(0x110), held(0x130));
        }
        Ok(ped)
    }

    /// The ped's random variation with (0, 0).
    pub(crate) fn variation(&self, ped: usize) -> Result<(), String> {
        type Variation = unsafe extern "system" fn(usize, u32, u32);
        // SAFETY: the checked function as the game calls it right after a
        // creation, with a ped the creation gave, under the lock.
        self.locked(|| unsafe { std::mem::transmute::<usize, Variation>(self.variation)(ped, 0, 0) })
    }

    /// The hand-over with no owner, only while its pool has a free entry.
    pub(crate) fn hand_over(&self, ped: usize) -> Result<(), String> {
        type HandOver = unsafe extern "system" fn(usize, u32, u32, usize, usize, u8);
        let pool = crate::trainer::peek(self.base + tc::PED_OWNER_POOL_GLOBAL, 8).map(|v| v as usize).filter(|&p| p != 0);
        let free = pool.and_then(|p| Some((crate::trainer::peek(p, 8)?, crate::trainer::peek(p + tc::PED_OWNER_POOL_HEAD, 4)? as u32)));
        match free {
            Some((storage, head)) if storage != 0 && head != tc::PED_OWNER_POOL_EMPTY => {}
            _ => return Err(format!("its pool is not there or full ({free:?}): it would stop at an int3")),
        }
        // SAFETY: the checked function with the arguments the game's own
        // sequence passes (two false, no owner ped, no owner, false), a ped the
        // creation gave, under the lock; its pool has a free entry.
        self.locked(|| unsafe { std::mem::transmute::<usize, HandOver>(self.hand_over)(ped, 0, 0, 0, 0, 0) })
    }
}

/// A closure as the game's streaming takes it.
#[repr(C)]
struct Closure {
    data: *const u8,
    invoke: usize,
    manage: usize,
    finish: usize,
}

/// The checked outfit code, by address (the trainer's "looks like" path).
pub(crate) struct Outfits {
    pub table: usize,
    pub id: usize,
    pub is_loaded: usize,
    pub stream: usize,
    pub equip: usize,
    pub copy_12: usize,
    pub nothing: usize,
}

impl Outfits {
    /// The model's own outfits: hash and enabled.
    pub(crate) fn list(&self, model: u64) -> Result<Vec<(u32, bool)>, String> {
        type Table = unsafe extern "system" fn(u64) -> usize;
        // SAFETY: the checked function with a model hash, as the trainer calls it.
        let table = unsafe { std::mem::transmute::<usize, Table>(self.table)(model) };
        if table == 0 {
            return Err("the game has no outfit table for the model".to_owned());
        }
        let count = crate::trainer::peek(table + tc::OUTFIT_TABLE_COUNT, 4).ok_or("the outfit table cannot be read")? as usize;
        if count == 0 || count > tc::OUTFIT_TABLE_MOST {
            return Err(format!("the outfit table says {count} entries"));
        }
        let entries = crate::trainer::peek(table + tc::OUTFIT_TABLE_ENTRIES, 8).filter(|&p| p != 0).ok_or("the outfit table has no entries")? as usize;
        (0..count)
            .map(|i| {
                let e = entries + i * tc::OUTFIT_ENTRY_SIZE;
                Some((crate::trainer::peek(e, 4)? as u32, crate::trainer::peek(e + tc::OUTFIT_ENTRY_ENABLED, 1)? != 0))
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| "an outfit entry cannot be read".to_owned())
    }

    pub(crate) fn id(&self, model: u64, outfit: u32) -> OutfitId {
        type Make = unsafe extern "system" fn(*mut OutfitId, u64, u32) -> *mut OutfitId;
        let mut id = OutfitId::default();
        // SAFETY: the checked function with room for the id, a model hash and an outfit hash (the trainer's call).
        unsafe { std::mem::transmute::<usize, Make>(self.id)(&mut id, model, outfit) };
        id
    }

    pub(crate) fn is_loaded(&self, id: &OutfitId) -> bool {
        type Loaded = unsafe extern "system" fn(*const OutfitId) -> u8;
        // SAFETY: the checked function with an id the builder made.
        unsafe { std::mem::transmute::<usize, Loaded>(self.is_loaded)(id) != 0 }
    }

    /// The id's asset asked for, with closures that do nothing (the game's
    /// own empty function): a later tick checks it and puts it on.
    pub(crate) fn stream(&self, id: &OutfitId) -> Result<(), String> {
        type Stream = unsafe extern "system" fn(*mut OutfitId, *const OutfitId, u32, *const [u64; 2], *const Closure, *const Closure);
        let data = (id as *const OutfitId).cast();
        let ok = Closure { data, invoke: self.nothing, manage: self.copy_12, finish: self.nothing };
        let failed = Closure { data, invoke: self.nothing, manage: self.copy_12, finish: self.nothing };
        let context = [0u64; 2];
        let mut out = OutfitId::default();
        // SAFETY: the checked streaming as the trainer calls it (kind 6, a
        // zero context, two closures whose capture is the 12-byte id copied by
        // the game's own 12-byte copy), every pointer ours and alive for the call.
        unsafe { std::mem::transmute::<usize, Stream>(self.stream)(&mut out, id, 6, &context, &ok, &failed) };
        if out.0[0] == 0 {
            return Err("the game could not queue its asset".to_owned());
        }
        Ok(())
    }

    pub(crate) fn equip(&self, ped: usize, id: &OutfitId) -> bool {
        type Equip = unsafe extern "system" fn(usize, *const OutfitId, u8, usize, *const [u64; 4], *const [u64; 4]) -> u8;
        let none = [0u64; 4];
        // SAFETY: the checked equip as the trainer calls it (1: at once), with
        // a ped the creation gave and still reads as one.
        unsafe { std::mem::transmute::<usize, Equip>(self.equip)(ped, id, 1, 0, &none, &none) != 0 }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::mp::game::tests::Fake;
    use palmline_game::models::model_hash;

    #[test]
    fn the_params_get_the_fields_the_games_own_sequence_sets() {
        let mut p = [0xAAu8; tc::PED_PARAMS_SIZE];
        fill_params(&mut p);
        assert_eq!(&p[0..10], &[1, 0, 0xAA, 0xAA, 7, 0, 0, 0, 6, 0]);
        assert_eq!((p[0x60], p[0x61], p[0x62], p[0x63], p[0x64], p[0x69]), (0, 0xAA, 0xAA, 0xAA, 1, 1));
        // The matrix and the index stay as the init made them.
        assert_eq!((p[0x0C], p[0x10], p[0x54], p[0x6D], p[0x73]), (0xAA, 0xAA, 0xAA, 0xAA, 0xAA));
    }

    #[test]
    fn a_models_memory_is_read_as_the_game_reads_it() {
        // Bitmap at 0x1000, slots from 0x2000 (stride 8), index 10's slot points to 0x3000.
        let mem: HashMap<usize, u64> = [
            (0x10 + tc::MODEL_SLOT_BITMAP_GLOBAL, 0x1000),
            (0x10 + tc::MODEL_SLOT_TABLE_GLOBAL, 0x2000),
            (0x10 + tc::MODEL_SLOT_STRIDE_GLOBAL, 8),
            (0x1000 + 1, 0b0000_0110), // indexes 9 and 10 there
            (0x2000 + 10 * 8, 0x3000),
            (0x3000 + tc::MODEL_SLOT_LOADED, 0x08),
            (0x2000 + 9 * 8, 0x4000),
            (0x4000 + tc::MODEL_SLOT_LOADED, 0xF7),
        ]
        .into_iter()
        .collect();
        let global = |g: usize| 0x10 + g;
        let ptr = |a: usize| mem.get(&a).map(|&v| v as usize).filter(|&v| v != 0);
        let byte = |a: usize| Some(mem.get(&a).copied().unwrap_or(0) as u8);
        let word = |a: usize| mem.get(&a).map(|&v| v as u32);
        assert_eq!(loaded_by_reads(10, global, ptr, byte, word), Some(true));
        assert_eq!(loaded_by_reads(9, global, ptr, byte, word), Some(false), "bit 3 clear");
        assert_eq!(loaded_by_reads(11, global, ptr, byte, word), Some(false), "no slot: the game's own check would fault");
        assert_eq!(loaded_by_reads(tc::NO_MODEL, global, ptr, byte, word), Some(false));
        assert_eq!(loaded_by_reads(10, |g| g, ptr, byte, word), None, "the globals cannot be read");
    }

    fn ready() -> (Fake, u64) {
        let mut game = Fake { no_script: true, ..Fake::with_player() };
        let model = model_hash("player_story000_00");
        game.model_indexes.insert(model, (0x1234, 6));
        game.loaded.insert(0x1234, true);
        game.direct_ped = 0x2000;
        game.models.insert(0x2000, model);
        game.handles.insert(0x2000, [0xB, 0xC]);
        game.coords.insert([0xB, 0xC], [13.0, 20.0, 5.0]);
        game.outfits = vec![(0x1111, false), (0x2222, true), (0x3333, true)];
        game.outfit_ready = true;
        (game, model)
    }

    #[test]
    fn make_calls_create_variation_hand_over_and_outfit_in_the_games_order() {
        let (mut game, model) = ready();
        let mut lines = Vec::new();
        let made = make(&mut game, model, [13.0, 20.0, 5.0], 0.5, &mut |l| lines.push(l)).unwrap();
        assert_eq!(made, Made { ped: 0x2000, handle: [0xB, 0xC], at: Some([13.0, 20.0, 5.0]), dress: Dress::Worn(0x2222) });
        assert_eq!(
            game.direct,
            [
                "loaded 0x1234",
                "create 0x1234",
                "variation 0x2000",
                "hand over 0x2000",
                "outfits",
                "outfit id 0x2222",
                "outfit loaded 0x2222",
                "equip 0x2000 0x2222"
            ]
        );
        assert_eq!(game.created, [(0x1234, queue::matrix([13.0, 20.0, 5.0], 0.5))]);
        // No script command creates it.
        assert!(crate::mp::create::CREATORS.iter().all(|cr| game.called(cr.hash).is_empty()));
    }

    #[test]
    fn nothing_is_called_for_another_type_or_a_model_not_in_memory() {
        for change in 0..4 {
            let (mut game, model) = ready();
            match change {
                0 => {
                    game.model_indexes.insert(model, (0x1234, 5));
                }
                1 => {
                    game.loaded.insert(0x1234, false);
                }
                2 => game.loaded.clear(),
                _ => game.model_indexes.clear(),
            }
            let e = make(&mut game, model, [0.0; 3], 0.0, &mut |_| {}).unwrap_err();
            assert!(e.contains("nothing called"), "{change}: {e}");
            assert!(game.created.is_empty(), "{change}");
        }
    }

    #[test]
    fn a_null_ped_or_the_players_own_is_not_taken() {
        let (mut game, model) = ready();
        game.direct_ped = 0;
        assert!(make(&mut game, model, [0.0; 3], 0.0, &mut |_| {}).unwrap_err().contains("null"));
        assert_eq!(game.direct, ["loaded 0x1234", "create 0x1234"]);
        let (mut game, model) = ready();
        game.direct_ped = 0x1000;
        assert!(make(&mut game, model, [0.0; 3], 0.0, &mut |_| {}).is_err());
        assert!(!game.direct.iter().any(|c| c.starts_with("variation")));
    }

    #[test]
    fn while_a_script_runs_the_ped_is_not_handed_over() {
        let (mut game, model) = ready();
        game.no_script = false;
        let mut lines = Vec::new();
        make(&mut game, model, [13.0, 20.0, 5.0], 0.0, &mut |l| lines.push(l)).unwrap();
        assert!(!game.direct.iter().any(|c| c.starts_with("hand over")));
        assert!(lines.iter().any(|l| l.contains("script runs")), "{lines:?}");
    }

    #[test]
    fn an_outfit_not_in_memory_streams_and_goes_on_later() {
        let (mut game, model) = ready();
        game.outfit_ready = false;
        let made = make(&mut game, model, [13.0, 20.0, 5.0], 0.0, &mut |_| {}).unwrap();
        let Dress::Waiting { outfit, id } = made.dress else { panic!("{:?}", made.dress) };
        assert_eq!(outfit, 0x2222);
        assert!(game.direct.contains(&"stream 0x2222".to_owned()));
        assert_eq!(dress_later(&mut game, made.ped, made.handle, model, &id), Some(false));
        game.outfit_ready = true;
        assert_eq!(dress_later(&mut game, made.ped, made.handle, model, &id), Some(true));
        assert_eq!(game.direct.last().unwrap(), "equip 0x2000 0x2222");
        // Another ped at that address since: given up, nothing put on.
        game.models.insert(0x2000, 0x55);
        let n = game.direct.len();
        assert_eq!(dress_later(&mut game, made.ped, made.handle, model, &id), None);
        assert_eq!(game.direct.len(), n);
    }

    #[test]
    fn without_an_enabled_outfit_the_ped_stays_as_made() {
        let (mut game, model) = ready();
        game.outfits = vec![(0x1111, false)];
        let made = make(&mut game, model, [13.0, 20.0, 5.0], 0.0, &mut |_| {}).unwrap();
        assert_eq!(made.dress, Dress::Bare);
        assert!(!game.direct.iter().any(|c| c.starts_with("equip") || c.starts_with("stream")));
    }
}
