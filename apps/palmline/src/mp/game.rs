//! What multiplayer calls and reads in the game, behind a trait so the
//! logic is tested with a stand-in: the checked script commands (the main
//! list and the multiplayer candidates of `palmline_game::commands`), and
//! reads of the title's memory that cannot fault (`crate::trainer::peek`)
//! at places the checked title code proves (`palmline_game::title_code`
//! `MULTIPLAYER`).

use std::collections::HashMap;

use palmline_game::commands as c;
use palmline_game::title_code as tc;
use palmline_modhost::command;

use super::direct::{self, OutfitId};
use super::queue::{self, Heard, Matrix, SpawnQueue, Ticket};

/// The calls and reads multiplayer makes.
pub(crate) trait Game {
    /// A checked command by its hash; `None` when it is not checked in this
    /// build (then nothing is called).
    fn call(&mut self, hash: u64, args: &[u64], n_results: usize) -> Option<[u64; command::MAX_RESULTS]>;
    /// The handshake of a checked command (the hash it stores). Only for
    /// commands that take no pointer, handle, key or weather hash.
    fn handshake(&mut self, hash: u64) -> Option<u64>;
    /// Whether the command is checked in this build.
    fn has(&self, hash: u64) -> bool;
    /// The global with the player's vehicle (zero on foot).
    fn player_vehicle(&mut self) -> Option<u64>;
    /// The player's ped's address.
    fn player_entity(&mut self) -> Option<usize>;
    /// An entity's model hash (`[[entity + 0x20] + 0x60]`).
    fn entity_model(&mut self, entity: usize) -> Option<u64>;
    /// The hashes of the game's weather table, in its order.
    fn weathers(&mut self) -> Option<Vec<u32>>;
    /// The weather at `index` of that table at once, locked or not (the
    /// game's own setter); `None` when it is not checked or the index is
    /// past the table.
    fn set_weather_now(&mut self, index: u32, lock: bool) -> Option<()>;
    /// Whether a game script runs on this thread now. The ped-creation
    /// candidates read the running script from the thread's TLS slot 0 at
    /// [`SCRIPT_CONTEXT`] and fault without one (2026-12-09: every one of
    /// them, called after the in-game tick, read address 0 or 4).
    fn script_running(&mut self) -> bool;
    /// The entity an id names now (the game's own resolution, done by reads).
    fn entity_by_id(&mut self, id: u32) -> Option<usize>;
    /// An entity's script handle (the game's function `PLAYER_PED_ID` uses).
    fn handle_of(&mut self, entity: usize) -> Option<[u64; 2]>;
    /// A model's index and its type byte (`title_code::MODEL_INFO_TYPE`) by
    /// the game's model lookup; `None` when the spawn queue's code is not
    /// checked or the model is not registered.
    fn model_index(&mut self, model: u64) -> Option<(u32, u8)>;
    /// The game's spawn queue (`super::queue`); `None` when its code is not
    /// checked or it has no manager.
    fn spawn_queue(&mut self) -> Option<SpawnQueue>;
    /// A ped of model `index` asked of the spawn queue with the matrix `m`:
    /// the request id (-1: refused) and the ticket of its callbacks; `Err`
    /// when nothing was called, and why.
    fn queue_ped(&mut self, index: u32, m: &Matrix) -> Result<(i32, Ticket), String>;
    /// What the callbacks of `ticket` reported so far.
    fn heard(&mut self, ticket: Ticket) -> Heard;
    /// The request of `ticket` no longer wanted (its "wanted" answers no).
    fn drop_queued(&mut self, ticket: Ticket);
    /// Whether the model of `index` is in memory (read; `super::direct`);
    /// `None` when the direct creation's code is not checked or it cannot be read.
    fn model_loaded(&mut self, _index: u32) -> Option<bool> {
        None
    }
    /// A ped of model `index` made at once with the matrix `m`
    /// (`super::direct`): its address, 0 when the game gave null; `Err` when
    /// nothing was called, and why.
    fn create_direct(&mut self, _index: u32, _m: &Matrix) -> Result<usize, String> {
        Err(NO_DIRECT.to_owned())
    }
    /// A made ped's random variation (0, 0).
    fn random_variation(&mut self, _ped: usize) -> Result<(), String> {
        Err(NO_DIRECT.to_owned())
    }
    /// A made ped handed over with no owner (`title_code::PED_ADD_TO_WORLD`).
    fn hand_over(&mut self, _ped: usize) -> Result<(), String> {
        Err(NO_DIRECT.to_owned())
    }
    /// A model's own outfits: hash and enabled.
    fn model_outfits(&mut self, _model: u64) -> Result<Vec<(u32, bool)>, String> {
        Err(NO_DIRECT.to_owned())
    }
    /// The id of `model`'s outfit `outfit` (first word 0: none).
    fn outfit_id(&mut self, _model: u64, _outfit: u32) -> Result<OutfitId, String> {
        Err(NO_DIRECT.to_owned())
    }
    /// Whether an outfit's asset is in memory; `None` when not checked.
    fn outfit_loaded(&mut self, _id: &OutfitId) -> Option<bool> {
        None
    }
    /// An outfit's asset asked for.
    fn stream_outfit(&mut self, _id: &OutfitId) -> Result<(), String> {
        Err(NO_DIRECT.to_owned())
    }
    /// An outfit put on a made ped at once; false when the game refused it now.
    fn equip(&mut self, _ped: usize, _id: &OutfitId) -> Result<bool, String> {
        Err(NO_DIRECT.to_owned())
    }

    /// The player's model hash.
    fn player_model(&mut self) -> Option<u64> {
        let ped = self.player_entity()?;
        self.entity_model(ped).filter(|&m| m != 0)
    }
}

/// What a game without the direct creation says (the trait's defaults).
const NO_DIRECT: &str = "the direct creation is not available here";

/// Where the game keeps the script running on a thread: the qword at this
/// offset of the title's thread-local block (its code reads `gs:[0x58]`,
/// then `[0]`, which the loader redirects to the title's own TLS index);
/// set only while its script interpreter (+0x3de1f10) runs one, null
/// otherwise.
pub(crate) const SCRIPT_CONTEXT: usize = 0x1478;

/// More entries than this in the weather table is a wrong reading. The test save's table
/// holds 168 (2026-12-09; ReVictory-RDNA3 reads the same table up to 128).
pub(crate) const MOST_WEATHERS: u32 = 256;

/// The candidates multiplayer takes from the table (checked one by one).
pub(crate) const CANDIDATES: &[u64] = &[
    c::GET_CLOCK_SECONDS,
    c::GET_CURR_WEATHER_STATE,
    c::SET_CURR_WEATHER_STATE,
    c::GET_NEXT_WEATHER,
    c::GET_PREV_WEATHER,
    c::DELETE_ENTITY,
    c::SET_ENTITY_ALPHA,
    c::RESET_ENTITY_ALPHA,
    c::TASK_GO_TO_PLACE,
    c::FORCE_PED_MOTION_STATE,
    c::HAS_MODEL_LOADED_A,
    c::CREATE_PED_CANDIDATES[0],
    c::CREATE_PED_CANDIDATES[1],
    c::CREATE_PED_CANDIDATES[2],
    c::CREATE_PED_CANDIDATES[3],
];

/// What passed the checks, set once before the title runs.
pub(crate) struct Armed {
    pub base: usize,
    /// Checked commands: hash to name and address.
    pub calls: HashMap<u64, (&'static str, usize)>,
    /// The checked title code of `MULTIPLAYER`: name and address.
    pub code: Vec<(&'static str, usize)>,
    pub player_vehicle: Option<usize>,
    /// What did not pass, for the start's line.
    pub problems: Vec<String>,
}

impl Armed {
    fn code_at(&self, name: &str) -> Option<usize> {
        self.code.iter().find(|(n, _)| *n == name).map(|&(_, a)| a)
    }

    fn has_code(&self, names: &[&str]) -> bool {
        names.iter().all(|n| self.code_at(n).is_some())
    }

    /// The direct creation's code, when all of it passed.
    fn direct_code(&self) -> Result<direct::Code, String> {
        let missing: Vec<&str> = tc::PED_DIRECT.iter().copied().filter(|n| self.code_at(n).is_none()).collect();
        if !missing.is_empty() {
            return Err(format!("not checked in this build: {}; not called", missing.join(", ")));
        }
        let at = |name: &str| self.code_at(name).unwrap_or(0);
        Ok(direct::Code {
            base: self.base,
            init: at(tc::PED_PARAMS_INIT),
            create: at(tc::PED_CREATE_DIRECT),
            variation: at(tc::PED_RANDOM_VARIATION),
            hand_over: at(tc::PED_ADD_TO_WORLD),
            enter: at(tc::LOCK_ENTER),
            leave: at(tc::LOCK_LEAVE),
        })
    }

    /// The outfit code a directly made ped is dressed with, when all of it passed.
    fn outfit_code(&self) -> Result<direct::Outfits, String> {
        let missing: Vec<&str> = tc::PED_DIRECT_OUTFIT.iter().copied().filter(|n| self.code_at(n).is_none()).collect();
        if !missing.is_empty() {
            return Err(format!("not checked in this build: {}", missing.join(", ")));
        }
        let at = |name: &str| self.code_at(name).unwrap_or(0);
        Ok(direct::Outfits {
            table: at(tc::MODEL_OUTFIT_TABLE),
            id: at(tc::MODEL_OUTFIT_ID),
            is_loaded: at(tc::CLOTHING_IS_LOADED),
            stream: at(tc::CLOTHING_STREAM_ASYNC),
            equip: at(tc::CLOTHING_EQUIP),
            copy_12: at(tc::COPY_12_BYTES),
            nothing: at(tc::EMPTY_FUNCTION),
        })
    }
}

/// The title code multiplayer takes from the trainer's check.
pub(crate) fn groups() -> impl Iterator<Item = &'static &'static str> {
    tc::MULTIPLAYER.iter().chain(tc::PED_QUEUE).chain(tc::PED_DIRECT).chain(tc::PED_DIRECT_OUTFIT)
}

/// Checks what multiplayer calls against the image at `base` (`size` bytes
/// mapped): the main list (all or none, the mod host's check), the
/// multiplayer candidates one by one, and the title code the trainer checked
/// (`crate::trainer::start` runs first).
pub(crate) fn arm(blake3_hex: &str, base: usize, size: usize) -> Armed {
    let mut calls = HashMap::new();
    let mut problems = Vec::new();
    match crate::hooks::verified_commands(blake3_hex, base, size) {
        Ok(list) => {
            for v in list {
                calls.insert(v.hash, (v.name, v.address));
            }
        }
        Err(e) => problems.push(e.clone()),
    }
    // SAFETY: the image is mapped at `base` for `size` bytes, readable, and
    // no title code runs yet that could change it.
    let read = |rva: usize, len: usize| -> Option<&'static [u8]> {
        (rva.checked_add(len)? <= size).then(|| unsafe { std::slice::from_raw_parts((base + rva) as *const u8, len) })
    };
    let table = c::commands(blake3_hex);
    let mut player_vehicle = None;
    if let Some(t) = table.filter(|_| !calls.is_empty()) {
        for cand in t.candidates.iter().filter(|x| CANDIDATES.contains(&x.hash)) {
            match c::verify_one(cand, &read) {
                Ok(()) => {
                    calls.insert(cand.hash, (cand.name, base + cand.handler));
                }
                Err(e) => problems.push(e.to_string()),
            }
        }
        player_vehicle = t.player_vehicle_global.filter(|&g| g % 8 == 0 && g + 8 <= size).map(|g| base + g);
    }
    let code: Vec<(&'static str, usize)> = crate::trainer::armed_code()
        .map(|(_, code)| code.iter().copied().filter(|(n, _)| groups().any(|g| g == n)).collect())
        .unwrap_or_default();
    let mut said = Vec::new();
    for name in groups() {
        if !code.iter().any(|(n, _)| n == name) && !said.contains(name) {
            said.push(*name);
            problems.push(format!("{name}: the title's code is not as expected"));
        }
    }
    Armed { base, calls, code, player_vehicle, problems }
}

/// [`Game::script_running`] for the calling thread: the title's
/// thread-local block (at its TLS index, not slot 0: slot 0 is another
/// module's block), then the qword at [`SCRIPT_CONTEXT`], both read so that
/// a bad address cannot fault.
fn script_running_here() -> bool {
    queue::title_block().and_then(|b| b.checked_add(SCRIPT_CONTEXT)).and_then(peek_ptr).is_some()
}

/// The live game: the checked handlers and code at their addresses.
pub(crate) struct Live<'a>(pub &'a Armed);

fn peek_ptr(address: usize) -> Option<usize> {
    crate::trainer::peek(address, 8).map(|v| v as usize).filter(|&p| p != 0)
}

fn peek_u32(address: usize) -> Option<u32> {
    crate::trainer::peek(address, 4).map(|v| v as u32)
}

impl Game for Live<'_> {
    fn call(&mut self, hash: u64, args: &[u64], n: usize) -> Option<[u64; command::MAX_RESULTS]> {
        let &(_, address) = self.0.calls.get(&hash)?;
        // SAFETY: a handler checked against this image at the start, called
        // with the slots its reading says (pointers only to our own locals,
        // weather hashes only from the game's table), on the title's update
        // thread after its in-game tick (`mp::tick`'s only caller).
        unsafe { command::call(address, args, n) }.ok()
    }

    fn handshake(&mut self, hash: u64) -> Option<u64> {
        let &(_, address) = self.0.calls.get(&hash)?;
        // SAFETY: as above; the probe gives it only getters without
        // arguments, whose body ignores the stored hash.
        unsafe { command::handshake(address, 1) }.ok()
    }

    fn has(&self, hash: u64) -> bool {
        self.0.calls.contains_key(&hash)
    }

    fn player_vehicle(&mut self) -> Option<u64> {
        crate::trainer::peek(self.0.player_vehicle?, 8)
    }

    fn player_entity(&mut self) -> Option<usize> {
        self.0.code_at(tc::PLAYER_PED)?;
        peek_ptr(self.0.base + tc::PLAYER_PED_GLOBAL)
    }

    fn entity_model(&mut self, entity: usize) -> Option<u64> {
        let info = peek_ptr(entity.checked_add(tc::ENTITY_MODEL_INFO)?)?;
        crate::trainer::peek(info.checked_add(tc::MODEL_INFO_HASH)?, 8)
    }

    fn weathers(&mut self) -> Option<Vec<u32>> {
        // (Why the table cannot be read is said once a run: the probe of
        // 2026-12-09 found it unreadable and did not tell which part.)
        static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let why = |text: String| {
            if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                tracing::info!("multiplayer: the game's weather table cannot be read: {text}");
            }
        };
        if self.0.code_at(tc::WEATHER_FIND).is_none() {
            why(format!("the code of {} is not checked", tc::WEATHER_FIND));
            return None;
        }
        let Some(count) = peek_u32(self.0.base + tc::WEATHER_COUNT_GLOBAL) else {
            why(format!("its count at +{:#x} cannot be read", tc::WEATHER_COUNT_GLOBAL));
            return None;
        };
        if count == 0 || count > MOST_WEATHERS {
            why(format!("its count at +{:#x} is {count}, not 1 to {MOST_WEATHERS}", tc::WEATHER_COUNT_GLOBAL));
            return None;
        }
        let Some(table) = peek_ptr(self.0.base + tc::WEATHER_TABLE_GLOBAL) else {
            why(format!("its pointer at +{:#x} cannot be read ({count} weathers)", tc::WEATHER_TABLE_GLOBAL));
            return None;
        };
        let hashes: Option<Vec<u32>> = (0..count as usize).map(|i| peek_u32(table + i * tc::WEATHER_STRIDE)).collect();
        if hashes.is_none() {
            why(format!("an entry of the {count} at {table:#x} cannot be read"));
        }
        hashes
    }

    fn set_weather_now(&mut self, index: u32, lock: bool) -> Option<()> {
        let f = self.0.code_at(tc::WEATHER_SET_NOW)?;
        let count = peek_u32(self.0.base + tc::WEATHER_COUNT_GLOBAL)?;
        if index >= count || count > MOST_WEATHERS {
            return None;
        }
        type SetNow = unsafe extern "system" fn(u32, u32);
        // SAFETY: the function checked by its bytes (and its count and lock
        // globals by a test against the exe); an index inside the table it
        // checks itself, flags 0 or 1, on the title's update thread after its
        // in-game tick (`mp::tick`'s only caller).
        let f: SetNow = unsafe { std::mem::transmute::<usize, SetNow>(f) };
        unsafe { f(index, u32::from(lock)) };
        Some(())
    }

    fn script_running(&mut self) -> bool {
        script_running_here()
    }

    fn entity_by_id(&mut self, id: u32) -> Option<usize> {
        if !self.0.has_code(&[tc::RESOLVE_ENTITY_ID, tc::ENTITY_ID_POOL]) {
            return None;
        }
        resolve_id(id, |a| peek_ptr(self.0.base + tc::ENTITY_POOLS_GLOBAL + a), peek_ptr, peek_u32)
    }

    fn handle_of(&mut self, entity: usize) -> Option<[u64; 2]> {
        if !self.0.has_code(&[tc::PLAYER_PED_HANDLE]) {
            return None;
        }
        let f = self.0.code_at(tc::ENTITY_TO_HANDLE)?;
        // Only what reads as an entity with a model.
        self.entity_model(entity).filter(|&m| m != 0)?;
        type ToHandle = unsafe extern "system" fn(usize, *mut [u64; 2], i32);
        // SAFETY: the function checked by its bytes and by PLAYER_PED_ID's
        // own jump to it with mode 2; given an entity that reads as one,
        // our own 16 bytes to write and mode 2, on the update thread.
        let f: ToHandle = unsafe { std::mem::transmute::<usize, ToHandle>(f) };
        let mut out = [0u64; 2];
        unsafe { f(entity, &mut out, 2) };
        (out != [0, 0]).then_some(out)
    }

    fn model_index(&mut self, model: u64) -> Option<(u32, u8)> {
        if !self.0.has_code(tc::PED_QUEUE) {
            return None;
        }
        queue::lookup_model(self.0.code_at(tc::MODEL_LOOKUP)?, model)
    }

    fn spawn_queue(&mut self) -> Option<SpawnQueue> {
        if !self.0.has_code(tc::PED_QUEUE) {
            return None;
        }
        queue::read_queue(self.0.base)
    }

    fn queue_ped(&mut self, index: u32, m: &Matrix) -> Result<(i32, Ticket), String> {
        let at = |name: &str| self.0.code_at(name).ok_or_else(|| format!("{name}: the title's code is not as expected: not called"));
        let missing: Vec<&str> = tc::PED_QUEUE.iter().copied().filter(|n| self.0.code_at(n).is_none()).collect();
        if !missing.is_empty() {
            return Err(format!("not checked in this build: {}; not called", missing.join(", ")));
        }
        let code = queue::Code {
            base: self.0.base,
            init: at(tc::PED_PARAMS_INIT)?,
            enqueue: at(tc::PED_SPAWN_ENQUEUE)?,
            enter: at(tc::LOCK_ENTER)?,
            leave: at(tc::LOCK_LEAVE)?,
        };
        queue::enqueue(&code, index, m)
    }

    fn heard(&mut self, ticket: Ticket) -> Heard {
        queue::heard(ticket)
    }

    fn drop_queued(&mut self, ticket: Ticket) {
        queue::drop_request(ticket);
    }

    fn model_loaded(&mut self, index: u32) -> Option<bool> {
        if !self.0.has_code(tc::PED_DIRECT) {
            return None;
        }
        let base = self.0.base;
        let byte = |a: usize| crate::trainer::peek(a, 1).map(|v| v as u8);
        direct::loaded_by_reads(index, |g| base + g, peek_ptr, byte, peek_u32)
    }

    fn create_direct(&mut self, index: u32, m: &Matrix) -> Result<usize, String> {
        self.0.direct_code()?.create(index, m)
    }

    fn random_variation(&mut self, ped: usize) -> Result<(), String> {
        self.0.direct_code()?.variation(ped)
    }

    fn hand_over(&mut self, ped: usize) -> Result<(), String> {
        self.0.direct_code()?.hand_over(ped)
    }

    fn model_outfits(&mut self, model: u64) -> Result<Vec<(u32, bool)>, String> {
        self.0.outfit_code()?.list(model)
    }

    fn outfit_id(&mut self, model: u64, outfit: u32) -> Result<OutfitId, String> {
        Ok(self.0.outfit_code()?.id(model, outfit))
    }

    fn outfit_loaded(&mut self, id: &OutfitId) -> Option<bool> {
        Some(self.0.outfit_code().ok()?.is_loaded(id))
    }

    fn stream_outfit(&mut self, id: &OutfitId) -> Result<(), String> {
        self.0.outfit_code()?.stream(id)
    }

    fn equip(&mut self, ped: usize, id: &OutfitId) -> Result<bool, String> {
        // Only what still reads as an entity with a model.
        self.entity_model(ped).filter(|&m| m != 0).ok_or("the ped does not read as one any more")?;
        Ok(self.0.outfit_code()?.equip(ped, id))
    }
}

/// The game's resolution of an entity id (`title_code::RESOLVE_ENTITY_ID`),
/// with reads: `pool(offset)` reads the pools' array, `ptr` and `u32` any
/// address. The id's bits 0-16 are the slot (all ones: none), 17-21 the
/// pool, 22-31 the slot's generation.
pub(crate) fn resolve_id(
    id: u32,
    pool: impl Fn(usize) -> Option<usize>,
    ptr: impl Fn(usize) -> Option<usize>,
    u32_at: impl Fn(usize) -> Option<u32>,
) -> Option<usize> {
    let slot = id & 0x1_FFFF;
    if slot == 0x1_FFFF {
        return None;
    }
    let p = pool(((id >> 17) & 0x1F) as usize * 8)?;
    let flags = u32_at(ptr(p + tc::POOL_FLAGS)? + slot as usize * 4)?;
    let live = u32_at(p + tc::POOL_LIVE)?;
    if (flags >> 17) & 0x3FF != id >> 22 || !flags & live != 0 {
        return None;
    }
    let size = u32_at(p + tc::POOL_ITEM_SIZE)?;
    let first = ptr(p + tc::POOL_ITEMS)?;
    Some(first + (slot.wrapping_mul(size)) as usize)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A stand-in game: answers by hash, records every call.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub answers: HashMap<u64, Vec<u64>>,
        pub calls: Vec<(u64, Vec<u64>)>,
        pub unchecked: Vec<u64>,
        pub vehicle: u64,
        pub player: Option<usize>,
        pub models: HashMap<usize, u64>,
        pub weathers: Option<Vec<u32>>,
        /// The weather setter at once: `None` unchecked, else what it was given.
        pub set_now: Option<Vec<(u32, bool)>>,
        /// No game script runs (the ped-creation candidates refused).
        pub no_script: bool,
        pub ids: HashMap<u32, usize>,
        pub handles: HashMap<usize, [u64; 2]>,
        /// What GET_ENTITY_COORDS gives per handle.
        pub coords: HashMap<[u64; 2], [f32; 3]>,
        /// The model lookup: index and type byte per model.
        pub model_indexes: HashMap<u64, (u32, u8)>,
        /// The spawn queue as read.
        pub queue: Option<SpawnQueue>,
        /// The spawn queue's code not checked.
        pub queue_unchecked: bool,
        /// What the enqueue gives.
        pub queue_id: i32,
        /// What was asked of the spawn queue: index and matrix.
        pub queued: Vec<(u32, Matrix)>,
        /// What every request's callbacks reported.
        pub heard: Heard,
        /// Requests dropped.
        pub dropped: Vec<Ticket>,
        /// The direct creation: whether a model index is in memory (absent: unreadable).
        pub loaded: HashMap<u32, bool>,
        /// What the direct creation gives.
        pub direct_ped: usize,
        /// What was made directly: index and matrix.
        pub created: Vec<(u32, Matrix)>,
        /// The direct path's calls, in order.
        pub direct: Vec<String>,
        /// The model's outfits.
        pub outfits: Vec<(u32, bool)>,
        /// Whether an outfit's asset is in memory.
        pub outfit_ready: bool,
    }

    impl Fake {
        pub(crate) fn with_player() -> Fake {
            let mut f = Fake { player: Some(0x1000), ..Fake::default() };
            f.answers.insert(c::PLAYER_PED_ID, vec![0xAAAA, 0x0001_0002]);
            f.models.insert(0x1000, palmline_game::models::model_hash("player_story000_00"));
            f.coords.insert([0xAAAA, 0x0001_0002], [10.0, 20.0, 5.0]);
            f
        }

        pub(crate) fn called(&self, hash: u64) -> Vec<Vec<u64>> {
            self.calls.iter().filter(|(h, _)| *h == hash).map(|(_, a)| a.clone()).collect()
        }
    }

    impl Game for Fake {
        fn call(&mut self, hash: u64, args: &[u64], _n: usize) -> Option<[u64; command::MAX_RESULTS]> {
            if self.unchecked.contains(&hash) {
                return None;
            }
            self.calls.push((hash, args.to_vec()));
            let mut out = [0u64; command::MAX_RESULTS];
            if hash == c::GET_ENTITY_COORDS {
                if let Some(p) = self.coords.get(&[args[0], args[1]]) {
                    out[..2].copy_from_slice(&command::vec_slots(*p));
                }
                return Some(out);
            }
            if hash == c::SET_ENTITY_COORDS {
                let p = command::vec3(&args[2..4]);
                self.coords.insert([args[0], args[1]], p);
            }
            if let Some(a) = self.answers.get(&hash) {
                out[..a.len()].copy_from_slice(a);
            }
            Some(out)
        }

        fn handshake(&mut self, hash: u64) -> Option<u64> {
            (!self.unchecked.contains(&hash)).then_some(hash)
        }

        fn has(&self, hash: u64) -> bool {
            !self.unchecked.contains(&hash)
        }

        fn player_vehicle(&mut self) -> Option<u64> {
            Some(self.vehicle)
        }

        fn player_entity(&mut self) -> Option<usize> {
            self.player
        }

        fn entity_model(&mut self, entity: usize) -> Option<u64> {
            self.models.get(&entity).copied()
        }

        fn weathers(&mut self) -> Option<Vec<u32>> {
            self.weathers.clone()
        }

        fn set_weather_now(&mut self, index: u32, lock: bool) -> Option<()> {
            self.set_now.as_mut()?.push((index, lock));
            Some(())
        }

        fn script_running(&mut self) -> bool {
            !self.no_script
        }

        fn entity_by_id(&mut self, id: u32) -> Option<usize> {
            self.ids.get(&id).copied()
        }

        fn handle_of(&mut self, entity: usize) -> Option<[u64; 2]> {
            self.handles.get(&entity).copied()
        }

        fn model_index(&mut self, model: u64) -> Option<(u32, u8)> {
            self.model_indexes.get(&model).copied()
        }

        fn spawn_queue(&mut self) -> Option<SpawnQueue> {
            self.queue
        }

        fn queue_ped(&mut self, index: u32, m: &Matrix) -> Result<(i32, Ticket), String> {
            if self.queue_unchecked {
                return Err("not checked".to_owned());
            }
            self.queued.push((index, *m));
            Ok((self.queue_id, Ticket(self.queued.len())))
        }

        fn heard(&mut self, _ticket: Ticket) -> Heard {
            self.heard
        }

        fn drop_queued(&mut self, ticket: Ticket) {
            self.dropped.push(ticket);
        }

        fn model_loaded(&mut self, index: u32) -> Option<bool> {
            self.direct.push(format!("loaded {index:#x}"));
            self.loaded.get(&index).copied()
        }

        fn create_direct(&mut self, index: u32, m: &Matrix) -> Result<usize, String> {
            self.direct.push(format!("create {index:#x}"));
            self.created.push((index, *m));
            Ok(self.direct_ped)
        }

        fn random_variation(&mut self, ped: usize) -> Result<(), String> {
            self.direct.push(format!("variation {ped:#x}"));
            Ok(())
        }

        fn hand_over(&mut self, ped: usize) -> Result<(), String> {
            self.direct.push(format!("hand over {ped:#x}"));
            Ok(())
        }

        fn model_outfits(&mut self, _model: u64) -> Result<Vec<(u32, bool)>, String> {
            self.direct.push("outfits".to_owned());
            Ok(self.outfits.clone())
        }

        fn outfit_id(&mut self, _model: u64, outfit: u32) -> Result<OutfitId, String> {
            self.direct.push(format!("outfit id {outfit:#x}"));
            Ok(OutfitId([outfit, 1, 2]))
        }

        fn outfit_loaded(&mut self, id: &OutfitId) -> Option<bool> {
            self.direct.push(format!("outfit loaded {:#x}", id.0[0]));
            Some(self.outfit_ready)
        }

        fn stream_outfit(&mut self, id: &OutfitId) -> Result<(), String> {
            self.direct.push(format!("stream {:#x}", id.0[0]));
            Ok(())
        }

        fn equip(&mut self, ped: usize, id: &OutfitId) -> Result<bool, String> {
            self.direct.push(format!("equip {ped:#x} {:#x}", id.0[0]));
            Ok(true)
        }
    }

    #[test]
    fn an_id_resolves_as_the_game_does_by_reads() {
        // Pool 2 at 0x5000: items from 0x10_0000, 0x40 bytes each, flags at 0x6000, live mask 0x1.
        let mem: HashMap<usize, u64> = [
            (0x5000 + tc::POOL_ITEMS, 0x10_0000),
            (0x5000 + tc::POOL_ITEM_SIZE, 0x40),
            (0x5000 + tc::POOL_FLAGS, 0x6000),
            (0x5000 + tc::POOL_LIVE, 0x1),
            // Slot 3: generation 5, live.
            (0x6000 + 3 * 4, (5 << 17) | 1),
            // Slot 4: generation 5, not live.
            (0x6000 + 4 * 4, 5 << 17),
        ]
        .into_iter()
        .collect();
        let pool = |off: usize| (off == 2 * 8).then_some(0x5000);
        let ptr = |a: usize| mem.get(&a).map(|&v| v as usize);
        let u32_at = |a: usize| mem.get(&a).map(|&v| v as u32);
        let id = |generation: u32, pool: u32, slot: u32| (generation << 22) | (pool << 17) | slot;
        assert_eq!(resolve_id(id(5, 2, 3), pool, ptr, u32_at), Some(0x10_0000 + 3 * 0x40));
        assert_eq!(resolve_id(id(6, 2, 3), pool, ptr, u32_at), None, "another generation");
        assert_eq!(resolve_id(id(5, 2, 4), pool, ptr, u32_at), None, "not live");
        assert_eq!(resolve_id(id(5, 1, 3), pool, ptr, u32_at), None, "an empty pool");
        assert_eq!(resolve_id(id(5, 2, 0x1_FFFF), pool, ptr, u32_at), None, "no slot");
        assert_eq!(resolve_id(id(5, 2, 9), pool, ptr, u32_at), None, "an unreadable slot");
    }
}
