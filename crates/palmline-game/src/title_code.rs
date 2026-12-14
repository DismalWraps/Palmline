//! The title's own functions and globals the trainer calls beside its script
//! commands (`crate::commands`), per build, each proven by its bytes before
//! anything is called: the game's task queue that its cheats run on, the
//! health refill, the vehicle factory and the seat warp, the player's
//! clothing, and the game's own list of vehicles with their names.
//!
//! A [`Code`] entry is the first bytes of a function (or of the code that
//! reads a global or a structure, which proves where those lie) as the
//! executable holds them. [`verify_code`] compares them with the mapped
//! image before the title runs; [`same_code`] takes a TLS-array load
//! (`mov r64, gs:[0x58]`) that the loader rewrote into a call of its thunk
//! (`palmline_loader` `tls.rs`) as the load it was. A feature runs only
//! when every entry it needs passed (`crate::trainer::Feature::needs`).
//!
//! Where it comes from: every entry but four (and the vehicle list's, below) is ReVictory's,
//! VGLALALA/ReVictory-RDNA3 at 9052c60 (`crates/larp-hle/src/rv/cheats.rs`,
//! its `CHECKS`), which builds on ReTerryDavis/ReVIctory; GPL-3.0, credited
//! in NOTICE.md. Their bytes were compared again with build 1.0.2.1's
//! executable, read only. The four marked "own reading" are ours, read from
//! the same executable: where the player's clothing component lies and how
//! the game's own removal searches what the ped wears ([`WORN`]). Names are
//! ReVictory's check names. The multiplayer entries ([`MULTIPLAYER`],
//! [`PED_QUEUE`]) are own readings too, from the same executable, and so
//! are a model's own outfits ([`LOOK`]), the change of the player's ped
//! ([`BODY`]) and the gameplay camera ([`CAMERA`], [`CAMERA_READS`]).
//!
//! The vehicle list's entries ([`VEHICLE_LIST`]) come from ReVictory-RDNA3
//! (GPL-3), VGLALALA/ReVictory-RDNA3 at 17a95ed,
//! `crates/victory-hle/src/title_cheats.rs` (its vehicle catalog: the
//! metadata store and the localized text, and the two functions it names
//! as the reading of a model info's class and name); their bytes are build
//! 1.0.2.1's, and the tests prove the globals and offsets from them.
//!
//! The map waypoint's entries ([`WAYPOINT`]) come from Nesyth's
//! ReVictory-RT (GPL-3.0), Nesyth/ReVictory-RT at 75cc47a,
//! `crates/victory-hle/src/title_cheats.rs` (its checks of the waypoint's
//! getter, its "is set" and its setter, and the reading of x and y in
//! `teleport_to_waypoint`); the setter's is longer here. Where the game's
//! start puts the waypoint ([`SYSTEMS_WAYPOINT`]) is our own reading.
//! Nothing of them is called: the waypoint is read from memory.
//!
//! "Verified" means those bytes; what each function does is ReVictory's
//! reading (or ours), and none was called by Palmline in the game before
//! this table.

/// One stretch of the title's code, by where it lies and its bytes in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Code {
    pub name: &'static str,
    /// Its offset in the image.
    pub rva: usize,
    /// Its bytes in the executable, hex.
    pub hex: &'static str,
}

impl Code {
    /// The bytes [`Code::hex`] spells.
    pub fn bytes(&self) -> Vec<u8> {
        (0..self.hex.len() / 2).filter_map(|i| u8::from_str_radix(self.hex.get(2 * i..2 * i + 2)?, 16).ok()).collect()
    }
}

/// The code of one build.
#[derive(Debug, Clone, Copy)]
pub struct Build {
    /// BLAKE3 of the original executable, hex.
    pub blake3: &'static str,
    pub code: &'static [Code],
}

// The game's task queue (ReVictory: its cheats hand their work to it).

/// `fn(i32 phase, *const Closure)`: hands a closure to the calling thread's
/// task queue of `phase`, or runs it at once when the thread has no task
/// queues or is in that phase already. The game's own cheats use phase
/// [`CHEAT_PHASE`].
pub const TASK_QUEUE: &str = "task queue";
/// `fn(*mut u32 to, *const u32 from)`: the copy of a closure's 4-byte capture.
pub const CLOSURE_COPY: &str = "closure copy";
/// The copy of a closure's 12-byte capture (a clothing item's id).
pub const COPY_12_BYTES: &str = "copy 12 bytes";
/// `ret`: a closure's finish that does nothing.
pub const EMPTY_FUNCTION: &str = "empty function";
/// A function of the game's cheats that reads the player's ped from
/// [`PLAYER_PED_GLOBAL`]: the proof of that global's place.
pub const PLAYER_PED: &str = "player ped";

// Health.

/// The game's own heal cheat: [`HEAL_GUARD`] on the player's entity id, then
/// [`HEALTH_REFILL`] on the ped (the proof that the two go together so).
pub const HEAL_CHEAT: &str = "heal cheat";
/// `fn(u32 entity id) -> u8`: bit 0 set while the game does not heal the
/// player (dead, or a state it keeps).
pub const HEAL_GUARD: &str = "heal guard";
/// `fn(ped)`: health to its most.
pub const HEALTH_REFILL: &str = "health refill";
/// `fn(ped, u8 0) -> health component`: the ped's health, now at
/// [`HEALTH_NOW`], its most at [`HEALTH_MOST`] (`f32`).
pub const HEALTH_COMPONENT: &str = "health component";
/// Code that reads a health component's two values (the proof of their offsets).
pub const HEALTH_VALUES: &str = "health values";

// The vehicle factory and the seat.

/// The game's vehicle-cheat spawn (`crate::commands::SPAWN_VEHICLE_HELPER`):
/// the factory path below follows its steps without its freeze in the air.
pub const VEHICLE_SPAWNER: &str = "vehicle spawner";
/// `fn(u64 model hash, *mut u32 index, u8 0) -> model info`.
pub const MODEL_LOOKUP: &str = "model lookup";
/// `fn(*const Closure made, *const Closure failed, *mut description, *const [u64; 4]) -> i32`:
/// a vehicle asked of the game's factory; `made(capture, request, vehicle)`
/// is called once it stands, on the game's thread.
pub const VEHICLE_FACTORY_SPAWN: &str = "vehicle factory spawn";
/// `fn(*mut [u8; 16] request, u32 model index)`.
pub const STREAMING_REQUEST_LOAD: &str = "streaming request load";
/// `fn(*const [u8; 16] request) -> u8`.
pub const STREAMING_IS_LOADED: &str = "streaming is loaded";
/// `fn(*mut [u8; 16] request)`.
pub const STREAMING_RELEASE: &str = "streaming release";
/// `fn(*mut [u8; 0x740])`: a spawn description made ready.
pub const SPAWN_DESC_INIT: &str = "spawn desc init";
/// The description's first clean-up (at its `+0x280`).
pub const SPAWN_DESC_CLEANUP1: &str = "spawn desc cleanup1";
/// The description's second clean-up (the object at its `+0x130`).
pub const SPAWN_DESC_CLEANUP2: &str = "spawn desc cleanup2";
/// `fn(f32 x, f32 y) -> f32`: the ground's height there.
pub const GET_GROUND_Z: &str = "get ground z";
/// `fn(*mut [f32; 4])`: the player's place in the world.
pub const PLAYER_WORLD_POS: &str = "player world pos";
/// `fn(ped, vehicle, u8 seat, i32 0)`: the ped put into the seat at once (0: the driver's).
pub const WARP_PED_INTO_VEHICLE: &str = "warp ped into vehicle";
/// `fn(u32 entity id) -> entity`: the entity an id names now, or null.
pub const RESOLVE_ENTITY_ID: &str = "resolve entity id";

// Multiplayer (`apps/palmline/src/mp`), own reading.

/// The rest of [`RESOLVE_ENTITY_ID`] after the pools' `lea`: how an id
/// becomes an entity, which the multiplayer probe does with reads alone
/// ([`ENTITY_POOLS_GLOBAL`] and the `POOL_*` offsets).
pub const ENTITY_ID_POOL: &str = "entity id pool";
/// `fn(entity, *mut [u64; 2] handle, i32 mode)`: the script handle of an
/// entity; mode 2 is what [`PLAYER_PED_HANDLE`] passes.
pub const ENTITY_TO_HANDLE: &str = "entity to handle";
/// The body `PLAYER_PED_ID` runs: the handle zeroed, then
/// [`PLAYER_PED_GLOBAL`] to [`ENTITY_TO_HANDLE`] (a `jmp`) with mode 2; the
/// proof of that function.
pub const PLAYER_PED_HANDLE: &str = "player ped handle";
/// `fn(u32 hash) -> i32`: a weather's index in the game's weather table
/// (-1 none), after a table of renamed hashes; the proof of
/// [`WEATHER_COUNT_GLOBAL`], [`WEATHER_TABLE_GLOBAL`] and [`WEATHER_STRIDE`].
pub const WEATHER_FIND: &str = "weather find";
/// `fn(u32 index, u32 flags)`: the weather at `index` of the weather table
/// at once (blended from and to), nothing for an index past the count;
/// flags bit 0 locks it ([`WEATHER_LOCKED_GLOBAL`]). Read as
/// ReVictory-RDNA3 (GPL-3.0) reads it; its globals checked below.
pub const WEATHER_SET_NOW: &str = "weather set now";

// A ped asked of the game's spawn queue without a game script ("Route B";
// own reading, the bytes certain, several fields' meaning not).

/// `fn(*mut [u8; 0x200] params, *const u32 model index, *const [[f32; 4]; 4] matrix)`:
/// a ped request's parameters made ready (the index at +0xc, the matrix
/// at +0x10; the rest set to the game's defaults). The buffer must be
/// 16-aligned.
pub const PED_PARAMS_INIT: &str = "ped params init";
/// `fn(*const Closure created, *const Closure failed, *const Closure wanted, *mut params, u16 1, *const [u64; 4] zeros) -> i32`:
/// a ped asked of the spawn queue at [`SPAWN_MANAGER_GLOBAL`]; the request
/// id, or -1 (not a ped's model, or no room). It copies the parameters and
/// the closures' captures (by their copy function); later, on the game's
/// thread, `created(capture, u32, ped)`, `failed(capture, u32 request)`,
/// and `wanted(capture) -> u8` (0: drop it) while it waits.
pub const PED_SPAWN_ENQUEUE: &str = "ped spawn enqueue";
/// The game's own ped request, which the `CREATE_PED` candidates reach (it
/// needs a running game script). Not called: the proof of
/// [`SPAWN_MANAGER_GLOBAL`] and of the room check it makes under the
/// queue's own lock ([`SPAWN_QUEUE_FIRST`] against [`SPAWN_QUEUE_SECOND`]).
pub const PED_SPAWN_REQUEST: &str = "ped spawn request";
/// `fn(*mut lock)`: the game's recursive lock taken (re-entries by its
/// owner thread counted); the thread's id read from the title's TLS block.
pub const LOCK_ENTER: &str = "lock enter";
/// `fn(*mut lock)`: the same lock let go.
pub const LOCK_LEAVE: &str = "lock leave";
/// The `CREATE_PED` candidate `CF902F3C`'s handler: [`LOCK_ENTER`] on
/// [`SCRIPT_LOCK_GLOBAL`], the creation, [`LOCK_LEAVE`]. Not called: the
/// proof of the lock every ped handler holds while it creates.
pub const PED_CREATE_HANDLER: &str = "ped create handler";

// A ped made at once, without a game script and without the spawn queue
// (`PALMLINE_MP_CREATE=direct`). The four functions are named so by
// GotTwoApples (TideOPL/GotTwoApples, GPL-3.0-or-later, `config/rvas.json`
// `ped_params_ctor`, `create_ped_direct`, `set_ped_random_variation`,
// `add_ped_to_world`; its `spawn_coop_peer_ped` calls them in this order);
// their bytes, signatures and the game's own use of them
// ([`PED_CREATE_SEATED`]) are our own reading of build 1.0.2.1.

/// `fn(*mut params) -> ped`, whole: with the parameters' kind byte (+8)
/// 0x22 it first picks a random outfit of the model into
/// [`PED_PARAMS_OUTFIT`] when that is empty; then the creation itself
/// (`0x23639a0`), which gives null while the model is not in memory
/// ([`MODEL_LOADED`] is its first check). The ped is made at once, on the
/// calling thread; it reads no running script.
pub const PED_CREATE_DIRECT: &str = "ped create direct";
/// `fn(ped, u32 0, u32 0)`, its start: the ped's random variation (the
/// game passes two zeros after a creation).
pub const PED_RANDOM_VARIATION: &str = "ped random variation";
/// `fn(ped, bool, bool, *owner ped, *owner, bool)`, whole: the ped handed to
/// an owner, once (nothing when it has that component already). With no
/// owner given, the owner is the handler of the script that runs on the
/// calling thread ([`RUNNING_SCRIPT_OWNER`]); **with no script running it
/// does nothing**. With an owner and a full pool ([`PED_OWNER_POOL_GLOBAL`])
/// it stops at an `int3`.
pub const PED_ADD_TO_WORLD: &str = "ped add to world";
/// The game's own direct creation (a ped in a vehicle's seat, reached from
/// the script command `0xC66E5C39D8F38065`), up to its hand-over: the
/// model's index by [`MODEL_LOOKUP`], [`PED_PARAMS_INIT`], the fields it
/// sets after it, [`PED_CREATE_DIRECT`], [`PED_RANDOM_VARIATION`] with two
/// zeros, the handle by [`ENTITY_TO_HANDLE`] (mode 2), [`PED_ADD_TO_WORLD`]
/// with no owner. Not called: the proof of the order and the fields.
pub const PED_CREATE_SEATED: &str = "ped create seated";
/// `fn(u32 index) -> slot`, whole: a model's slot, null when its bit in
/// [`MODEL_SLOT_BITMAP_GLOBAL`] is clear. Not called: the proof of the
/// globals the direct creation reads (the game's own check faults on a
/// null slot, so Palmline reads instead).
pub const MODEL_SLOT: &str = "model slot";
/// `fn(u32 index) -> bool`, whole: bit 3 of the byte at
/// [`MODEL_SLOT_LOADED`] of the model's slot: the model is in memory (the
/// first check of [`PED_CREATE_DIRECT`]'s creation). Not called (it reads a
/// null slot unchecked): Palmline reads the same bytes.
pub const MODEL_LOADED: &str = "model loaded";
/// `fn(*mut u32 owner)`, its start: the id of the script running on the
/// calling thread ([`RUNNING_SCRIPT_ID`]); 0 ends it with 0.
pub const RUNNING_SCRIPT_OWNER: &str = "running script owner";
/// `fn(*mut u32)`, whole: `[title TLS block + 0x1478]` (the running
/// script, `mp::game::SCRIPT_CONTEXT`), 0 when none runs, else its id.
pub const RUNNING_SCRIPT_ID: &str = "running script id";

// The change of the player's ped (the trainer's true model swap,
// `apps/palmline` `trainer/body.rs`); own reading. Nothing of it is called
// but the script command `crate::commands::CHANGE_PLAYER_PED`, whose
// handler and path these prove.

/// The handler of `CHANGE_PLAYER_PED` whole: [`LOCK_ENTER`] on
/// [`SCRIPT_LOCK_GLOBAL`], slot 0 as a byte (the player), slots 1-2 (the
/// handle), slots 3, 4 and 5 as bools to [`CHANGE_PLAYER_PED_INNER`], its
/// bool to the result, [`LOCK_LEAVE`].
pub const CHANGE_PLAYER_PED_HANDLER: &str = "change player ped handler";
/// `fn(u8 player, *const handle, bool, bool, bool) -> bool`, whole: the
/// player by [`PLAYER_BY_INDEX`], the handle as a ped (null: false), then a
/// jump to [`CHANGE_PLAYER_PED_CORE`] with [`SWITCH_MANAGER`]'s object, the
/// ped and the three bools.
pub const CHANGE_PLAYER_PED_INNER: &str = "change player ped inner";
/// `fn(u8 player) -> ped`: [`PLAYER_PED_GLOBAL`] for player 0, null for any other.
pub const PLAYER_BY_INDEX: &str = "player by index";
/// `fn() -> object`: `[`[`SWITCH_MANAGER_GLOBAL`]`] + `[`SWITCH_MANAGER_OFFSET`],
/// the object whose pending change the core clears (`+0x18`, `+0x10`,
/// `+0x14`): with a null global it is a small address, so the trainer reads
/// the global first and does nothing while it is null.
pub const SWITCH_MANAGER: &str = "switch manager";
/// `fn(object, new ped, bool, bool, bool) -> bool`, its start: the old ped
/// from [`PLAYER_PED_GLOBAL`], the fifth argument (what happens to the old
/// ped) kept, the change itself called with the old ped, the new one and
/// the first two bools; on success the object's `+0x18` cleared.
pub const CHANGE_PLAYER_PED_CORE: &str = "change player ped core";

// The gameplay camera after a change of the player's ped (own reading,
// build 1.0.2.1, 2026-12-11). The gameplay director follows the ped of
// [`FOLLOW_PED`] by itself; after `CHANGE_PLAYER_PED` the camera stayed at
// the old place. The game resets the director after a respawn
// ([`RESPAWN_CAMERA_RESET`]); the trainer does the same once after a
// change. Nothing else here is called: the rest proves what the trainer's
// camera reading reads.

/// `fn()`, whole: [`GAMEPLAY_DIRECTOR`], then a jump to
/// [`DIRECTOR_RESET_SET`] with it. No null check: the trainer reads
/// [`GAMEPLAY_DIRECTOR_GLOBAL`] first and calls nothing while it is null.
pub const DIRECTOR_RESET: &str = "gameplay director reset";
/// `fn(director)`, whole: the byte at [`DIRECTOR_RESET_FLAG`] set to 1.
pub const DIRECTOR_RESET_SET: &str = "director reset flag set";
/// `fn() -> director`, whole: `[`[`GAMEPLAY_DIRECTOR_GLOBAL`]`]`.
pub const GAMEPLAY_DIRECTOR: &str = "gameplay director";
/// The director's update, its start: the byte at [`DIRECTOR_RESET_FLAG`]
/// set goes to [`DIRECTOR_FULL_RESET_CALL`]; then [`FOLLOW_PED`] compared
/// with the ped the director follows now ([`DIRECTOR_CACHED_PED`]).
pub const DIRECTOR_RESET_CHECK: &str = "director reset check";
/// Where that goes: [`DIRECTOR_FULL_RESET`] on the director.
pub const DIRECTOR_FULL_RESET_CALL: &str = "director full reset call";
/// `fn(director)`, its start: [`DIRECTOR_RESET_DONE`] set to 1, the
/// followed ped's reference (at `+0x920`, the pointer at
/// [`DIRECTOR_CACHED_PED`]) cleared; the cameras are made anew for the
/// ped of [`FOLLOW_PED`] in the same update. The flag is cleared later in
/// that update.
pub const DIRECTOR_FULL_RESET: &str = "director full reset";
/// `fn() -> ped`, whole: `[`[`FOLLOW_PED_GLOBAL`]`]`, the ped the camera follows.
pub const FOLLOW_PED: &str = "follow ped";
/// `fn() -> ped`, whole: `[`[`PLAYER_PED_GLOBAL`]`]`, what [`FOLLOW_PED_UPDATE`] starts from.
pub const PLAYER_PED_GET: &str = "player ped get";
/// `fn() -> bool`, whole: a switch camera is active (`[`[`SWITCH_CAMERA_GLOBAL`]`]`
/// not null, bit 0 of [`SWITCH_CAMERA_FLAGS`], [`SWITCH_CAMERA_COUNT`] above 0).
pub const SWITCH_CAMERA_ACTIVE: &str = "switch camera active";
/// The end of the game's respawn: [`DIRECTOR_RESET`] only while
/// [`SWITCH_CAMERA_ACTIVE`] says no (and its own bool asks for it). The
/// trainer keeps the same guard.
pub const RESPAWN_CAMERA_RESET: &str = "respawn camera reset";
/// In the director's update: the camera at [`DIRECTOR_ACTIVE_CAMERA`] read.
pub const DIRECTOR_CAMERA: &str = "director camera";
/// In the director's update: [`DIRECTOR_STATE`] set to 1 (the camera to be
/// made again), then [`DIRECTOR_CACHED_PED`] read.
pub const DIRECTOR_CAMERA_STATE: &str = "director camera state";
/// The follow ped's update, its start: [`PLAYER_PED_GET`], replaced by
/// `[`[`SCRIPT_FOLLOW_PED_GLOBAL`]`]` when that is set, and by the switch
/// camera's ped ([`SWITCH_CAMERA_PED`]) while that camera is active.
pub const FOLLOW_PED_UPDATE: &str = "follow ped update";
/// `fn() -> director`, whole: `[`[`DOMINANT_DIRECTOR_GLOBAL`]`]`.
pub const DOMINANT_DIRECTOR: &str = "dominant director";
/// `fn(*const [u8; 16] packed, *mut [f32; 4])`, whole: a packed position
/// unpacked ([`unpack_position`]) with [`POSITION_SCALE`].
pub const POSITION_UNPACK: &str = "packed position";
/// The scale of a packed position's tiles: `32.0, 32.0, 0, 0` (`f32`).
pub const POSITION_SCALE: &str = "packed position scale";
/// A reader of the camera's place: [`GAMEPLAY_DIRECTOR`], then the packed
/// position at [`DIRECTOR_FRAME_POSITION`] unpacked as [`POSITION_UNPACK`] does.
pub const DIRECTOR_POSITION: &str = "director camera position";

// Clothing.

/// `fn(u64 model hash) -> u8`: the model's clothing bucket (bit 0).
pub const PED_CLOTHING_BUCKET: &str = "ped clothing bucket";
/// `fn(*mut ClothingId, u32 hash, u32 bucket)`: an item's or an outfit's
/// 12-byte id; its first word is 0 when the hash is none of the bucket's.
pub const CLOTHING_BUILD_ID: &str = "clothing build id";
/// `fn(*const ClothingId) -> u8`: whether its asset is in memory.
pub const CLOTHING_IS_LOADED: &str = "clothing is loaded";
/// Own reading. `fn(*const ClothingId) -> *const record`: the id's loaded
/// record (null when it has none), from the map [`CLOTHING_IS_LOADED`]
/// reads. The equip refuses an id whose record is missing, whose load
/// mask at +0x39 lacks the id's bits (`& 3 == 3` for the ids the builder
/// makes), or whose owner at +0x3D8 is not 0; the trainer logs these when
/// an equip is refused. Not needed by any feature.
pub const CLOTHING_RECORD: &str = "clothing record";
/// The loaded record's load mask (`u8`) and owner (`u64`).
pub const CLOTHING_RECORD_MASK: usize = 0x39;
pub const CLOTHING_RECORD_OWNER: usize = 0x3D8;
/// `fn(*mut ClothingId out, *const ClothingId, u32 6, *const [u64; 2], *const Closure ok, *const Closure failed)`:
/// the asset streamed; `ok(id)` once it is in memory.
pub const CLOTHING_STREAM_ASYNC: &str = "clothing stream async";
/// `fn(ped, *const ClothingId, u8 1, usize 0, *const [u64; 4], *const [u64; 4]) -> u8`:
/// put on at once (1).
pub const CLOTHING_EQUIP: &str = "clothing equip";
/// `fn(u32 entity id, u32 item hash, u32 0)`: an item taken off.
pub const CLOTHING_REMOVE_ITEM: &str = "clothing remove item";
/// `fn(u32 entity id, u32 outfit hash)`: an outfit taken off.
pub const CLOTHING_REMOVE_OUTFIT: &str = "clothing remove outfit";
/// Own reading. `fn(u32 entity id) -> clothing component` (null for no
/// ped): what [`CLOTHING_REMOVE_ITEM`] and [`CLOTHING_REMOVE_OUTFIT`] call
/// first, a component lookup of the game's entity system.
pub const CLOTHING_COMPONENT: &str = "clothing component";
/// Own reading. The removal's inner step: it hands the component's worn
/// set at [`WORN`] to [`WORN_ITEM_SEARCH`].
pub const CLOTHING_REMOVE_INNER: &str = "clothing remove inner";
/// Own reading. The search of the worn items by hash (the proof of
/// [`WORN_ITEM_COUNT`], [`WORN_ITEM_CHUNKS`], [`WORN_ITEM_ENTRY`],
/// [`WORN_ITEMS_PER_CHUNK`] and [`WORN_ITEM_HASH`]).
pub const WORN_ITEM_SEARCH: &str = "worn item search";
/// Own reading. The search of the worn outfits by hash (the proof of
/// [`WORN_OUTFIT_COUNT`] and [`WORN_OUTFITS`]).
pub const WORN_OUTFIT_SEARCH: &str = "worn outfit search";

// A story character's own outfits on the player ("Lucia looks like Mandy";
// own reading, build 1.0.2.1, 2026-12-10).

/// Own reading. `fn(u64 model hash) -> *const table`: a ped model's own
/// outfit table, null where it has none (no such model, not a ped's
/// ([`MODEL_TYPE_PED`]), or no entry under its key). The table lies in the
/// map at [`MODEL_OUTFIT_MAP_GLOBAL`], keyed by the model info's
/// [`MODEL_INFO_OUTFIT_KEY`]. In a table: the number of entries at
/// [`OUTFIT_TABLE_COUNT`] (`u32`), the entries at [`OUTFIT_TABLE_ENTRIES`]
/// (a pointer), [`OUTFIT_ENTRY_SIZE`] bytes each: the outfit's hash at +0
/// (`u32`), whether it is in use at [`OUTFIT_ENTRY_ENABLED`] (`u8`; the
/// game's ped spawn picks one of those). The table's layout is read from
/// the code that uses it, not from these bytes; the trainer reads it with
/// reads that cannot fault, its count bounded.
pub const MODEL_OUTFIT_TABLE: &str = "model outfit table";
/// Own reading. `fn(*mut ClothingId out, u64 model hash, u32 outfit hash) -> *mut ClothingId`:
/// the 12-byte id of one of a model's own outfits (a model outfit, kind 4,
/// its context the model info's [`MODEL_INFO_OUTFIT_KEY`]); its first word
/// is 0 for an outfit hash the model does not have. The id then streams and
/// goes on a ped as a wardrobe outfit's ([`CLOTHING_STREAM_ASYNC`],
/// [`CLOTHING_EQUIP`]); no check of the ped's model against the outfit's was
/// found in the equip.
pub const MODEL_OUTFIT_ID: &str = "model outfit id";

// The game's own list of vehicles (the trainer's vehicle page).

/// `fn(u64 model hash) -> ...`: whether the game's vehicle metadata holds
/// a spawnable entry for the model. Not called: the proof of
/// [`VEHICLE_STORE_GLOBAL`] and [`METADATA_POOL_GLOBAL`] and of how the
/// store is walked ([`STORE_COUNT`], [`STORE_OFFSETS`], [`METADATA_VALID`],
/// [`METADATA_MODEL`]).
pub const VEHICLE_METADATA: &str = "vehicle metadata store";
/// `fn(u32 text hash, u32 0) -> *const u8`: the game's text for a hash in
/// its language (a UTF-8 C string), null when it has none.
pub const LOCALIZED_TEXT: &str = "localized text";
/// `fn(u64 model hash) -> u32`: a vehicle model's class, the
/// `GET_VEHICLE_CLASS_FROM_NAME` the source names. Not called: the proof
/// of [`MODEL_INFO_CLASS`] and [`VEHICLE_CLASS_MASK`].
pub const VEHICLE_CLASS_OF_MODEL: &str = "vehicle class of model";
/// `fn(*mut u32 out, u64 model hash)`: a model's display-name hash, taken
/// only from a vehicle's model info. Not called: the proof of
/// [`MODEL_INFO_TYPE`], [`MODEL_TYPE_VEHICLE`] and [`MODEL_INFO_NAME`].
pub const VEHICLE_NAME_OF_MODEL: &str = "vehicle name of model";

// The map waypoint (Nesyth's ReVictory-RT, `title_cheats.rs`; only read,
// never called: what the two short ones do is plain from their bytes).

/// `fn() -> waypoint`: `mov rax, [rip + ..]; ret`, the proof of
/// [`WAYPOINT_GLOBAL`].
pub const WAYPOINT_GET: &str = "gps waypoint get";
/// `fn(waypoint) -> u8`: whether a waypoint is set, `[+0x8] != 0` or the
/// byte at `+0x2e`; the proof of [`WAYPOINT_BLIP`] and [`WAYPOINT_KEPT`].
pub const WAYPOINT_ACTIVE: &str = "gps waypoint active";
/// `fn(waypoint, *const [f32; 4] place, entity, u32)`: a waypoint placed.
/// Not called: here up to its store of x and y at [`WAYPOINT_X`] (one
/// 8-byte store), longer than ReVictory-RT's check.
pub const WAYPOINT_SET: &str = "gps waypoint set";
/// Own reading: where the game's start puts the waypoint object, inside one
/// large block of the game's systems ([`WAYPOINT_IN_SYSTEMS`]), and stores
/// its address in [`WAYPOINT_GLOBAL`]. Not called (it is the middle of that
/// start); the GPS probe reads the block around the waypoint.
pub const SYSTEMS_WAYPOINT: &str = "systems block waypoint";
/// Own reading: where the game makes its GPS routes: one block of
/// [`GPS_ROUTE_INSTANCES`] routes ([`GPS_ROUTE_SIZE`] bytes each), each
/// made by the same function, its address stored in [`GPS_ROUTE_GLOBAL`].
/// Not called; the bytes say the block's size, the routes' places in it
/// and the global (`mov [rip + 0x1c174a3], rsi` at `+0x5e`).
pub const GPS_ROUTE_SETUP: &str = "gps route setup";
/// Own reading: a route's drawn points made from its found ones: the found
/// count (a `u32` at `+0x17cd0`) is taken when it is 1 to [`GPS_ROUTE_MOST`]
/// (`cmp eax, 0x9fe` after `dec eax`), the drawn ones go to `+0x10`
/// ([`GPS_ROUTE_COUNT`]). Not called.
pub const GPS_ROUTE_BUILD: &str = "gps route build";

/// What every feature that goes through the task queue needs.
pub const ALWAYS: &[&str] = &[TASK_QUEUE, CLOSURE_COPY, EMPTY_FUNCTION, PLAYER_PED];
/// Heal and god mode.
pub const HEALTH: &[&str] = &[HEAL_CHEAT, HEAL_GUARD, HEALTH_REFILL, HEALTH_COMPONENT, HEALTH_VALUES];
/// A vehicle from the factory, and the player put into it.
pub const SPAWN_AND_SEAT: &[&str] = &[
    VEHICLE_SPAWNER,
    MODEL_LOOKUP,
    VEHICLE_FACTORY_SPAWN,
    STREAMING_REQUEST_LOAD,
    STREAMING_IS_LOADED,
    STREAMING_RELEASE,
    SPAWN_DESC_INIT,
    SPAWN_DESC_CLEANUP1,
    SPAWN_DESC_CLEANUP2,
    GET_GROUND_Z,
    PLAYER_WORLD_POS,
    WARP_PED_INTO_VEHICLE,
    RESOLVE_ENTITY_ID,
];
/// What the player wears read, taken off and put back on.
pub const CLOTHES: &[&str] = &[
    PED_CLOTHING_BUCKET,
    CLOTHING_BUILD_ID,
    CLOTHING_IS_LOADED,
    CLOTHING_STREAM_ASYNC,
    CLOTHING_EQUIP,
    COPY_12_BYTES,
    CLOTHING_REMOVE_ITEM,
    CLOTHING_REMOVE_OUTFIT,
    CLOTHING_COMPONENT,
    CLOTHING_REMOVE_INNER,
    WORN_ITEM_SEARCH,
    WORN_OUTFIT_SEARCH,
];
/// A model's own outfit put on the player ("looks like"), beside
/// [`CLOTHES`], which streams it, puts it on and takes it off.
pub const LOOK: &[&str] = &[MODEL_LOOKUP, MODEL_OUTFIT_TABLE, MODEL_OUTFIT_ID];

/// The game's own list of the vehicles it has registered, with their names
/// and classes.
pub const VEHICLE_LIST: &[&str] = &[MODEL_LOOKUP, VEHICLE_METADATA, LOCALIZED_TEXT, VEHICLE_CLASS_OF_MODEL, VEHICLE_NAME_OF_MODEL];

/// What the multiplayer game side reads and calls beside script commands:
/// the player's ped and model, the weather table, entities by id and their
/// handles.
pub const MULTIPLAYER: &[&str] = &[PLAYER_PED, RESOLVE_ENTITY_ID, ENTITY_ID_POOL, ENTITY_TO_HANDLE, PLAYER_PED_HANDLE, WEATHER_FIND, WEATHER_SET_NOW];

/// A ped asked of the game's spawn queue without a game script (the
/// multiplayer probe's `PALMLINE_MP_CREATE=queue`): all of it, or none.
pub const PED_QUEUE: &[&str] = &[MODEL_LOOKUP, PED_PARAMS_INIT, PED_SPAWN_ENQUEUE, PED_SPAWN_REQUEST, LOCK_ENTER, LOCK_LEAVE, PED_CREATE_HANDLER];

/// A ped made at once without a game script (`PALMLINE_MP_CREATE=direct`):
/// all of it, or none.
pub const PED_DIRECT: &[&str] = &[
    MODEL_LOOKUP,
    PED_PARAMS_INIT,
    PED_CREATE_DIRECT,
    PED_RANDOM_VARIATION,
    PED_ADD_TO_WORLD,
    PED_CREATE_SEATED,
    MODEL_SLOT,
    MODEL_LOADED,
    RUNNING_SCRIPT_OWNER,
    RUNNING_SCRIPT_ID,
    LOCK_ENTER,
    LOCK_LEAVE,
    PED_CREATE_HANDLER,
    ENTITY_TO_HANDLE,
];
/// The model's own outfit put on a directly made ped: the trainer's
/// "looks like" path ([`LOOK`], the streaming and the equip of [`CLOTHES`]).
pub const PED_DIRECT_OUTFIT: &[&str] =
    &[MODEL_OUTFIT_TABLE, MODEL_OUTFIT_ID, CLOTHING_IS_LOADED, CLOTHING_STREAM_ASYNC, CLOTHING_EQUIP, COPY_12_BYTES, EMPTY_FUNCTION];

/// The change of the player's ped by `CHANGE_PLAYER_PED`: all of it, or none.
pub const BODY: &[&str] = &[CHANGE_PLAYER_PED_HANDLER, CHANGE_PLAYER_PED_INNER, PLAYER_BY_INDEX, SWITCH_MANAGER, CHANGE_PLAYER_PED_CORE];

/// What the trainer's swap reads of the player and of entities beside
/// [`PED_QUEUE`] and [`BODY`]: the player's ped, an entity by its id, a
/// handle of an entity.
pub const BODY_READS: &[&str] = &[PLAYER_PED, RESOLVE_ENTITY_ID, ENTITY_ID_POOL, ENTITY_TO_HANDLE, PLAYER_PED_HANDLE];

/// The gameplay director's reset after a change of the player's ped: all
/// of it, or the reset is not called.
pub const CAMERA: &[&str] = &[
    DIRECTOR_RESET,
    DIRECTOR_RESET_SET,
    GAMEPLAY_DIRECTOR,
    DIRECTOR_RESET_CHECK,
    DIRECTOR_FULL_RESET_CALL,
    DIRECTOR_FULL_RESET,
    FOLLOW_PED,
    PLAYER_PED_GET,
    SWITCH_CAMERA_ACTIVE,
    RESPAWN_CAMERA_RESET,
];

/// What the camera reading reads (only reads); each value is read only
/// where the code that proves its place passed.
pub const CAMERA_READS: &[&str] = &[
    PLAYER_PED_GET,
    FOLLOW_PED,
    GAMEPLAY_DIRECTOR,
    DIRECTOR_RESET_CHECK,
    DIRECTOR_FULL_RESET,
    DIRECTOR_CAMERA,
    DIRECTOR_CAMERA_STATE,
    FOLLOW_PED_UPDATE,
    SWITCH_CAMERA_ACTIVE,
    DOMINANT_DIRECTOR,
    POSITION_UNPACK,
    POSITION_SCALE,
    DIRECTOR_POSITION,
    PLAYER_WORLD_POS,
];

/// The map waypoint read ([`crate::waypoint`]): all of it, or none.
pub const WAYPOINT: &[&str] = &[WAYPOINT_GET, WAYPOINT_ACTIVE, WAYPOINT_SET];
/// The GPS route as the game draws it on the map ([`GPS_ROUTE_GLOBAL`]).
pub const GPS_ROUTE: &[&str] = &[GPS_ROUTE_SETUP, GPS_ROUTE_BUILD];

/// The task queue's phase the game's cheats go to.
pub const CHEAT_PHASE: i32 = 4;
/// `[+0xabbe7c0]`: 32 entity pools by the id's bits 17-21 (own reading of
/// [`RESOLVE_ENTITY_ID`]); in a pool, the first entity at [`POOL_ITEMS`],
/// the `u32` size of one at [`POOL_ITEM_SIZE`], the slots' `u32` flags
/// (bits 17-26 the generation) at [`POOL_FLAGS`] (a pointer), and the
/// flags a live slot has all of at [`POOL_LIVE`] (`u32`).
pub const ENTITY_POOLS_GLOBAL: usize = 0xABB_E7C0;
pub const POOL_ITEMS: usize = 0x0;
pub const POOL_ITEM_SIZE: usize = 0x8;
pub const POOL_FLAGS: usize = 0x28;
pub const POOL_LIVE: usize = 0x30;
/// The `u32` number of a pool's slots, for walking every slot: as the mod
/// menu by Raxu reads its ped pool (pool 3; `third_party/raxu-menu`,
/// `core/src/people.rs` `peds_near`, worldsmith by worldsmithh), not yet
/// read in game by ours.
pub const POOL_COUNT: usize = 0xC;
/// `[+0xab45e80]` the number of weathers (`u32`), `[+0xab45eb8]` the table
/// (a pointer), entries [`WEATHER_STRIDE`] bytes apart with the hash
/// (`u32`) first: [`WEATHER_FIND`]'s reading, own.
pub const WEATHER_COUNT_GLOBAL: usize = 0xAB4_5E80;
pub const WEATHER_TABLE_GLOBAL: usize = 0xAB4_5EB8;
pub const WEATHER_STRIDE: usize = 0x38;
/// `[+0xab461ac]`: the weather lock (`u8`) [`WEATHER_SET_NOW`] writes.
pub const WEATHER_LOCKED_GLOBAL: usize = 0xAB4_61AC;
/// `[+0xab56e38]`: the player's ped (null while there is none); read by the
/// code of [`PLAYER_PED`] and [`HEAL_CHEAT`].
pub const PLAYER_PED_GLOBAL: usize = 0xAB5_6E38;
/// `[+0xabbe8c8]`: the vehicles' pool; read by [`VEHICLE_SPAWNER`], which
/// makes nothing while fewer than [`SPAWN_POOL_LEAST_FREE`] of its slots are
/// free (its size at [`POOL_SIZE`] less its used at [`POOL_USED`], `u32`).
pub const SPAWN_POOL_GLOBAL: usize = 0xABB_E8C8;
pub const POOL_SIZE: usize = 0xC;
pub const POOL_USED: usize = 0x10;
pub const SPAWN_POOL_LEAST_FREE: u32 = 5;
/// An entity's id (`u32`), in it.
pub const ENTITY_ID: usize = 0x9C;
/// An entity's model info (pointer), in it.
pub const ENTITY_MODEL_INFO: usize = 0x20;
/// A model info's model hash (`u64`).
pub const MODEL_INFO_HASH: usize = 0x60;
/// An entity's forward direction (`x`, `y` as `f32`).
pub const ENTITY_FORWARD: usize = 0x50;
/// An entity's frozen flag (bit 0 of this byte).
pub const ENTITY_FROZEN: usize = 0xE8;
/// A vehicle model info's lowest point under its origin (`f32`).
pub const MODEL_BOTTOM: usize = 0x38;
/// A health component's health now (`f32`).
pub const HEALTH_NOW: usize = 0x40;
/// A health component's most health (`f32`).
pub const HEALTH_MOST: usize = 0x38;
/// The model index that is none.
pub const NO_MODEL: u32 = 0x3F_FFFF;
/// Own reading: the worn set, in the clothing component.
pub const WORN: usize = 0xC8;
/// Own reading: the number of worn items (`u32`), in the worn set.
pub const WORN_ITEM_COUNT: usize = 0x98;
/// Own reading: the worn items' chunks (pointers, inline), in the worn set.
pub const WORN_ITEM_CHUNKS: usize = 0xA0;
/// Own reading: entries per chunk.
pub const WORN_ITEMS_PER_CHUNK: usize = 3;
/// Own reading: an entry's size; its first word points at the item's record.
pub const WORN_ITEM_ENTRY: usize = 0x28;
/// Own reading: an item record's hash (`u32`), the one [`CLOTHING_REMOVE_ITEM`] takes.
pub const WORN_ITEM_HASH: usize = 0x50;
/// Own reading: the number of worn outfits (`u32`), in the worn set.
pub const WORN_OUTFIT_COUNT: usize = 0x1FC;
/// Own reading: the worn outfits (a pointer to pointers to records whose
/// first word is the hash [`CLOTHING_REMOVE_OUTFIT`] takes), in the worn set.
pub const WORN_OUTFITS: usize = 0x200;
/// The most chunks the worn set holds before its outfits begin.
pub const WORN_MOST_CHUNKS: usize = (WORN_OUTFIT_COUNT - WORN_ITEM_CHUNKS) / 8;
/// `[+0xa922f30]`: the game's store of vehicle metadata (a pointer, null
/// while there is none), read by [`VEHICLE_METADATA`]: the number of its
/// entries at [`STORE_COUNT`] (`u32`), their offsets into the pool at
/// [`STORE_OFFSETS`] (a pointer to `u32`s, 0: none).
pub const VEHICLE_STORE_GLOBAL: usize = 0xA92_2F30;
pub const STORE_COUNT: usize = 0x14;
pub const STORE_OFFSETS: usize = 0x18;
/// `[+0xab83ec0]`: the pool the store's offsets count from (a pointer),
/// read by [`VEHICLE_METADATA`]. In an entry: 1 at [`METADATA_VALID`]
/// (`u8`) for one the game takes, its model's hash at [`METADATA_MODEL`]
/// (`u64`).
pub const METADATA_POOL_GLOBAL: usize = 0xAB8_3EC0;
pub const METADATA_VALID: usize = 0x19;
pub const METADATA_MODEL: usize = 0x20;
/// ReVictory's reading, not in checked code: an entry's metadata (a
/// pointer) at +0x10, in it text hashes of the vehicle's name at
/// [`METADATA_NAME`], its make at [`METADATA_MAKE`] and a label at
/// [`METADATA_LABEL`] (`u32` each). Only the names' fallbacks read them.
pub const METADATA_INFO: usize = 0x10;
pub const METADATA_NAME: usize = 0x18;
pub const METADATA_MAKE: usize = 0x1C;
pub const METADATA_LABEL: usize = 0xB4;
/// The most entries the trainer reads from the store.
pub const STORE_MOST: usize = 8192;
/// A model info's type (`u8`, `& MODEL_TYPE_MASK`), [`MODEL_TYPE_VEHICLE`]
/// for a vehicle's ([`VEHICLE_NAME_OF_MODEL`]).
pub const MODEL_INFO_TYPE: usize = 0x99;
pub const MODEL_TYPE_MASK: u8 = 7;
pub const MODEL_TYPE_VEHICLE: u8 = 5;
/// A vehicle model info's display-name text hash (`u32`), [`VEHICLE_NAME_OF_MODEL`].
pub const MODEL_INFO_NAME: usize = 0x118;
/// A vehicle model info's class (`u8`, `& VEHICLE_CLASS_MASK`), [`VEHICLE_CLASS_OF_MODEL`].
pub const MODEL_INFO_CLASS: usize = 0x3DA;
pub const VEHICLE_CLASS_MASK: u8 = 0x1F;
/// `[+0x78a9640]`: the map of the ped models' own outfit tables (a
/// pointer), read by [`MODEL_OUTFIT_TABLE`].
pub const MODEL_OUTFIT_MAP_GLOBAL: usize = 0x78A_9640;
/// A ped model info's key (`u32`) into that map, and the context
/// [`MODEL_OUTFIT_ID`] puts in an id's second word.
pub const MODEL_INFO_OUTFIT_KEY: usize = 0x21C;
/// A ped model info's clothing set (`u32`); [`PED_CLOTHING_BUCKET`] is
/// whether it is not `0xf6a70676`, [`MODEL_OUTFIT_ID`] passes it on.
pub const MODEL_INFO_CLOTHING_SET: usize = 0x264;
/// In a model's outfit table ([`MODEL_OUTFIT_TABLE`]).
pub const OUTFIT_TABLE_COUNT: usize = 0x4;
pub const OUTFIT_TABLE_ENTRIES: usize = 0x8;
pub const OUTFIT_ENTRY_SIZE: usize = 0x20;
pub const OUTFIT_ENTRY_ENABLED: usize = 0x18;
/// The most entries the trainer reads from one table.
pub const OUTFIT_TABLE_MOST: usize = 256;
/// A ped's model type ([`MODEL_INFO_TYPE`] `& MODEL_TYPE_MASK`), the one
/// [`PED_SPAWN_ENQUEUE`] asks for.
pub const MODEL_TYPE_PED: u8 = 6;
/// `[+0xaad3cd0]`: the spawn queue's manager (a pointer, null while there
/// is none), read by [`PED_SPAWN_ENQUEUE`] and [`PED_SPAWN_REQUEST`]. Own
/// reading, medium confidence: the game's request fails when its two `u32`
/// at [`SPAWN_QUEUE_FIRST`] and [`SPAWN_QUEUE_SECOND`] are equal (no room,
/// it seems), read under the queue's own lock at +0.
pub const SPAWN_MANAGER_GLOBAL: usize = 0xAAD_3CD0;
pub const SPAWN_QUEUE_FIRST: usize = 0x18;
pub const SPAWN_QUEUE_SECOND: usize = 0x1C;
/// `[+0xaad44e0]`: the lock object the `CREATE_PED` handlers hold
/// ([`PED_CREATE_HANDLER`]); a recursive lock ([`LOCK_ENTER`]).
pub const SCRIPT_LOCK_GLOBAL: usize = 0xAAD_44E0;
/// A ped's parameters: the 12-byte outfit id [`PED_CREATE_DIRECT`] fills
/// for kind 0x22 and hands to the creation for every kind.
pub const PED_PARAMS_OUTFIT: usize = 0x54;
/// The model slots ([`MODEL_SLOT`]): a bitmap of the slots that are there
/// (a pointer; bit `index & 7` of byte `index >> 3`), the slots (a
/// pointer) and their stride (`u32`); a slot's first qword points to
/// what [`MODEL_LOADED`] reads: bit [`MODEL_LOADED_BIT`] of its byte at
/// [`MODEL_SLOT_LOADED`]. Own reading.
pub const MODEL_SLOT_BITMAP_GLOBAL: usize = 0x76D_5CC0;
pub const MODEL_SLOT_TABLE_GLOBAL: usize = 0x76D_5C98;
pub const MODEL_SLOT_STRIDE_GLOBAL: usize = 0x76D_5CA0;
pub const MODEL_SLOT_LOADED: usize = 0x84;
pub const MODEL_LOADED_BIT: u8 = 8;
/// `[+0x7bc4fd8]`: the pool [`PED_ADD_TO_WORLD`] takes an entry from (a
/// pointer): its storage at +0, the free list's head at
/// [`PED_OWNER_POOL_HEAD`] (its low `u32` [`PED_OWNER_POOL_EMPTY`]: none
/// free, the function stops at an `int3`). Own reading.
pub const PED_OWNER_POOL_GLOBAL: usize = 0x7BC_4FD8;
pub const PED_OWNER_POOL_HEAD: usize = 0x20;
pub const PED_OWNER_POOL_EMPTY: u32 = 0x1_FFFE;
/// `[+0xa94b7a8]`: the object [`SWITCH_MANAGER`] gives lies at the pointer
/// here plus [`SWITCH_MANAGER_OFFSET`]; null while there is none. Own reading.
pub const SWITCH_MANAGER_GLOBAL: usize = 0xA94_B7A8;
pub const SWITCH_MANAGER_OFFSET: usize = 0x158;
/// `[+0x99fece8]`: the gameplay director (a pointer), read by
/// [`GAMEPLAY_DIRECTOR`]. Own reading; in it: the reset flag (`u8`) at
/// [`DIRECTOR_RESET_FLAG`], the ped it follows now at [`DIRECTOR_CACHED_PED`]
/// (a pointer), its camera at [`DIRECTOR_ACTIVE_CAMERA`] (a pointer), the
/// state at [`DIRECTOR_STATE`] (`u32`, 1: the camera to be made again),
/// [`DIRECTOR_RESET_DONE`] (`u32`, 1 after a full reset), and the camera's
/// place, packed ([`unpack_position`]), at [`DIRECTOR_FRAME_POSITION`].
pub const GAMEPLAY_DIRECTOR_GLOBAL: usize = 0x99F_ECE8;
pub const DIRECTOR_RESET_FLAG: usize = 0xC26;
pub const DIRECTOR_CACHED_PED: usize = 0x928;
pub const DIRECTOR_ACTIVE_CAMERA: usize = 0x910;
pub const DIRECTOR_STATE: usize = 0xA68;
pub const DIRECTOR_RESET_DONE: usize = 0x258;
pub const DIRECTOR_FRAME_POSITION: usize = 0x1B0;
/// `[+0x9a631d8]`: the ped the camera follows ([`FOLLOW_PED`]).
pub const FOLLOW_PED_GLOBAL: usize = 0x9A6_31D8;
/// `[+0x8012960]`: a ped scripts may set for the camera to follow instead
/// ([`FOLLOW_PED_UPDATE`]); null normally.
pub const SCRIPT_FOLLOW_PED_GLOBAL: usize = 0x801_2960;
/// `[+0x9a62df0]`: the switch camera (a pointer): its flags (`u8`) at
/// [`SWITCH_CAMERA_FLAGS`], a count (`i32`) at [`SWITCH_CAMERA_COUNT`], its
/// ped at [`SWITCH_CAMERA_PED`] ([`FOLLOW_PED_UPDATE`], [`SWITCH_CAMERA_ACTIVE`]).
pub const SWITCH_CAMERA_GLOBAL: usize = 0x9A6_2DF0;
pub const SWITCH_CAMERA_FLAGS: usize = 0x48;
pub const SWITCH_CAMERA_COUNT: usize = 0x40;
pub const SWITCH_CAMERA_PED: usize = 0x28;
/// `[+0x98c14e8]`: the director that rules the picture now ([`DOMINANT_DIRECTOR`]).
pub const DOMINANT_DIRECTOR_GLOBAL: usize = 0x98C_14E8;
/// An entity's place, packed ([`unpack_position`]); [`PLAYER_WORLD_POS`]
/// reads it of the player's ped and hands it to [`POSITION_UNPACK`]. The
/// fourth row of the entity's matrix (its forward row is [`ENTITY_FORWARD`]).
pub const ENTITY_POSITION: usize = 0x70;
/// The size of a packed position's tile, metres ([`POSITION_SCALE`]).
pub const POSITION_TILE: f32 = 32.0;

/// A packed position as [`POSITION_UNPACK`] unpacks it: x, y and z as `f32`
/// at +0, +4 and +8; two `i16` at +12 and +14 count tiles of
/// [`POSITION_TILE`] metres added to x and y.
pub fn unpack_position(raw: &[u8; 16]) -> [f32; 3] {
    let f = |i: usize| f32::from_le_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]);
    let tile = |i: usize| f32::from(i16::from_le_bytes([raw[i], raw[i + 1]]));
    [f(0) + tile(12) * POSITION_TILE, f(4) + tile(14) * POSITION_TILE, f(8)]
}
/// The size of a ped request's parameters ([`PED_PARAMS_INIT`] writes up
/// to +0x16c; [`PED_SPAWN_ENQUEUE`]'s copy reads to about +0x190).
pub const PED_PARAMS_SIZE: usize = 0x200;
/// `[+0x74fc268]`: the map waypoint object (a pointer), read by
/// [`WAYPOINT_GET`] and written by [`SYSTEMS_WAYPOINT`]. In it: the blip the
/// waypoint shows as at [`WAYPOINT_BLIP`] (a pointer, null while none is
/// set), the place at [`WAYPOINT_X`] and [`WAYPOINT_Y`] (`f32`, written
/// together by [`WAYPOINT_SET`]), a byte at [`WAYPOINT_KEPT`] that also
/// counts as set ([`WAYPOINT_ACTIVE`]). ReVictory-RT's reading (Nesyth,
/// GPL-3.0); the offsets proved by the bytes below.
pub const WAYPOINT_GLOBAL: usize = 0x74F_C268;
pub const WAYPOINT_BLIP: usize = 0x8;
pub const WAYPOINT_X: usize = 0x14;
pub const WAYPOINT_Y: usize = 0x18;
pub const WAYPOINT_KEPT: usize = 0x2E;
/// Own reading: the waypoint object's place in the block of the game's
/// systems ([`SYSTEMS_WAYPOINT`]: `lea r8, [rdi + 0x89fb0]`), and how far
/// that block reaches (its last object the start sets up lies at
/// `+0xa0ac0`; rounded up). Its neighbours are other systems the start
/// makes; which of them, if any, keeps the GPS route is not known.
pub const WAYPOINT_IN_SYSTEMS: usize = 0x8_9FB0;
pub const SYSTEMS_SIZE: usize = 0xA_2000;
/// Own reading ([`GPS_ROUTE_SETUP`], [`GPS_ROUTE_BUILD`]), found by the GPS
/// probe (p17) with a route on the minimap, 2026-12-09: the global holds the
/// block of the game's GPS routes; the first is the one to the map
/// waypoint (the others were empty then). In a route: its drawn points'
/// count as a `u32` at [`GPS_ROUTE_COUNT`], the points from
/// [`GPS_ROUTE_POINTS`], [`GPS_ROUTE_POINT`] bytes each: x, y, z and a
/// fourth `f32` about 3.9 (the road's half width, by the look of it), from
/// the road near the player to the waypoint. It is worked out again as the
/// player moves; it holds no points while no route is shown.
pub const GPS_ROUTE_GLOBAL: usize = 0x745_7D70;
pub const GPS_ROUTE_INSTANCES: usize = 4;
pub const GPS_ROUTE_SIZE: usize = 0x2_FB90;
pub const GPS_ROUTE_COUNT: usize = 0x10;
pub const GPS_ROUTE_POINTS: usize = 0xA0;
pub const GPS_ROUTE_POINT: usize = 16;
pub const GPS_ROUTE_MOST: usize = 0x9FF;
// The game's notices with a picture (own reading): the feed's toast, as the
// game itself raises one for a named player or a character (`crate` users:
// `apps/palmline` `phone.rs`). Called: the init, the string copy, the post
// and the destructor; the getter only proves where the feed lies.

/// `fn() -> feed`: `mov rax, [rip + ..]; ret`, the proof of [`FEED_GLOBAL`]
/// (the UI's notice feed, null until the UI is up).
pub const FEED_GET: &str = "feed get";
/// `fn(*mut toast) -> *mut toast`: a toast made on the caller's memory
/// ([`TOAST_SIZE`] bytes): its base for kind 0xC, its picture slot, its texts
/// empty. The game's own uses make it on their stack.
pub const TOAST_INIT: &str = "feed toast init";
/// `fn(*mut *mut u8 slot, *const u8 text)`: a copy of a UTF-8 C string on the
/// game's heap put into an empty text slot (the game's `strdup`).
pub const TOAST_TEXT_SET: &str = "feed toast text set";
/// `fn(feed, *const toast) -> u32`: the toast copied (its texts copied
/// again) and queued for the UI, which shows it after the conditions of its
/// kind ([`TOAST_KIND`]) allow; the id, or 0 when they refused it.
pub const TOAST_POST: &str = "feed toast post";
/// `fn(*mut toast, u32 free) -> *mut toast`: the toast's destructor (its
/// texts freed); the memory itself only with `free` 1.
pub const TOAST_DROP: &str = "feed toast drop";
/// What a notice in the game's look needs: all of it, or none.
pub const TOAST: &[&str] = &[FEED_GET, TOAST_INIT, TOAST_TEXT_SET, TOAST_POST, TOAST_DROP];
/// `[+0x78aef28]`: the feed ([`FEED_GET`]).
pub const FEED_GLOBAL: usize = 0x78A_EF28;
/// A toast's size ([`TOAST_POST`]: `mov ecx, 0xc8` for its copy).
pub const TOAST_SIZE: usize = 0xC8;
/// In a toast: the kind's conditions hash (`u32`), which the feed asks
/// before it takes the toast; two `u32` style hashes; the seconds shown
/// (`f32`); the picture (`u64`); the title and the text (heap C strings).
pub const TOAST_KIND: usize = 0x34;
pub const TOAST_STYLE: usize = 0x3C;
pub const TOAST_STYLE_2: usize = 0x40;
pub const TOAST_SECONDS: usize = 0x4C;
pub const TOAST_PICTURE: usize = 0x58;
pub const TOAST_TITLE: usize = 0x98;
pub const TOAST_TEXT: usize = 0xA8;
/// The values the game gives the toast that names a player (its code at
/// `+0x2957d10`: the name as given, a text of its own): kind, style, picture
/// and seconds.
pub const TOAST_PLAYER_KIND: u32 = 0x3310_4E7C;
pub const TOAST_PLAYER_STYLE: u32 = 0xA738_9CF6;
pub const TOAST_PLAYER_STYLE_2: u32 = 0x13F7_21AC;
pub const TOAST_PLAYER_PICTURE: u64 = 0x45A6_A00E_796D_D897;
pub const TOAST_PLAYER_SECONDS: f32 = 5.0;
/// The pictures the game gives the toast of a character met (its code at
/// `+0x2846870`), one per character.
pub const TOAST_CHARACTER_PICTURES: [u64; 3] = [0xE03D_F9AA_43E0_B1CA, 0xCE7E_A918_43DC_DE03, 0x1108_29B2_6A12_FB4E];

/// Build 1.0.2.1's `.data` section (its writable globals, the zero-filled
/// rest included): offset and size in the image, from its section table.
pub const DATA_SECTION: usize = 0x67E_2000;
pub const DATA_SECTION_SIZE: usize = 0x43E_C398;

const TABLES: &[Build] = &[Build {
    blake3: "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93",
    code: &[
        // ReVictory-RDNA3 cheats.rs `CHECKS`, compared again with 1.0.2.1.
        Code { name: TASK_QUEUE, rva: 0x2E_5B80, hex: "41565657534883ec484889d78b059a2fb20665488b14255800000089ce488b04c280b808000000007505e8e55d2f0565488b042558000000488b08488b810014" },
        Code { name: CLOSURE_COPY, rva: 0x13B_41F0, hex: "4885c974048b028901c3" },
        Code { name: COPY_12_BYTES, rva: 0xAC_0700, hex: "4885c9740c8b4208894108488b02488901c3" },
        Code { name: EMPTY_FUNCTION, rva: 0x4380, hex: "c3" },
        Code { name: PLAYER_PED, rva: 0x301_19A0, hex: "4883ec28488b058d54b4074885c074264883782000741f8b05cf1d93073b05150fef047411e8060b32008b05bc1d93078905020fef044883c428c3" },
        Code { name: HEAL_CHEAT, rva: 0x301_19E0, hex: "5657534883ec20488b354a54b4074885f6740f8b8e9c000000e832e0e20184c074084883c4205b5f5ec3" },
        Code { name: HEAL_GUARD, rva: 0x4E3_FA30, hex: "564883ec20e84681f7ff4885c0750e4885c00f95c020c84883c4205ec3488b48204889c6e80700000089c14889f0ebdf" },
        Code { name: HEALTH_REFILL, rva: 0x2B8_3C90, hex: "4883ec2831d2e8255aedfe4885c0740c4889c14883c428e9046bcefe904883c428c3" },
        Code { name: HEALTH_COMPONENT, rva: 0x1A5_96C0, hex: "56534883ec284889ce8b899c00000089d380f301e867ff5e034885c00f95c108d974184885c0740f488b4020488b40684883c4285b5ec331c0ebf5488b0d2ed70f094889f2e8f6840000ebd7" },
        Code { name: HEALTH_VALUES, rva: 0x186_A7B0, hex: "41565657534883ec48c5f8297c2430c5f829742420c5fa107138c5fa1079404889cee8a91c07ff48" },
        Code { name: VEHICLE_SPAWNER, rva: 0x301_1D30, hex: "564881ece0070000c5f829b424d0070000488d74242c4531c04889f2c706ffff3f00e8b9da0afd8b06f7d0a9ffff3f000f8420020000e835fcffff8b0dbf14a803e85aeedb014885c074144889c131d2e85b8a9dfd810da114a803ffff0100488b0532cbba078b480c2b481083f9050f82e10100008b54242c488d7424284889f1e88a36b1004889f1e80237b10084c00f84b6010000488b056b50b407" },
        Code { name: MODEL_LOOKUP, rva: 0xB_F810, hex: "565755534885c9744b448b15b46461074d85d2743f4989d14889c831d249f7f24c8d1599646107486bd258428b44120c4885c0741f4a8d54120848c1e0034c8b" },
        Code { name: VEHICLE_FACTORY_SPAWN, rva: 0x79_20B0, hex: "4881ec88000000c4c17c10014c8d4c2460c4c17c1101c5fc1002488d542440c5fc1102c5fc1001488d4c2420c5fc1101" },
        Code { name: STREAMING_REQUEST_LOAD, rva: 0x3B2_5440, hex: "564883ec60895424484889cef7d266c7010000f7c2ffff3f00744d488d442450c5f857c04c8d4c244c4c8d057c62fc06" },
        Code { name: STREAMING_IS_LOADED, rva: 0x3B2_54C0, hex: "e92b2b6c01" },
        Code { name: STREAMING_RELEASE, rva: 0x52D_56F0, hex: "564883ec200fb701a9ff3f000075064883c4205ec34889cee8c3a320fb66c706" },
        Code { name: SPAWN_DESC_INIT, rva: 0x528_5AB0, hex: "5657534883ec30c5f82974242031c0c5f857c04889ce880148894108806110fec7411816cf8fe3c7411cffffffffc5f8" },
        Code { name: SPAWN_DESC_CLEANUP1, rva: 0x528_58D0, hex: "564883ec20488b41404885c0750e48c74140000000004883c4205ec34c8b0048" },
        Code { name: SPAWN_DESC_CLEANUP2, rva: 0x522_4170, hex: "4885c90f8507000000c3" },
        Code { name: GET_GROUND_Z, rva: 0xFD_BA70, hex: "41565657534881ec080e0000c578298424f00d0000c5f829bc24e00d0000c5f829b424d00d0000c4637921c110c4e339" },
        Code { name: PLAYER_WORLD_POS, rva: 0x4F9_3C60, hex: "4883ec38488b05cd31bc054889ca4885c0741bc5f8284070488d4c2420c5f829442420e808fbe2ff904883c438c3" },
        Code { name: WARP_PED_INTO_VEHICLE, rva: 0x4C0_3280, hex: "41574156565755534883ec384489cd4589c64889d64989cfe8a3dff5fc4885c00f84d3000000418b9f9c0000004889c7" },
        Code { name: RESOLVE_ENTITY_ID, rva: 0x4DD_0BD0, hex: "89c825ffff01003dffff0100744fba110500004c8d05d6dbde05c4e268f7d149" },
        Code { name: PED_CLOTHING_BUCKET, rva: 0x279_9490, hex: "564883ec2031d24531c031f6e86f6392fd4885c0740e81b8640200007606a7f6400f95c689f04883c4205ec3" },
        Code { name: CLOTHING_BUILD_ID, rva: 0x1A6_78A0, hex: "565755534883ec284489c58911c741040000000066c7410900034889cec6410bff4489c389d740c0e504408869084489" },
        Code { name: CLOTHING_IS_LOADED, rva: 0x36_9730, hex: "56574883ec288339000f84b0000000488d7424204889ca4889f1e821da7d008b" },
        Code { name: CLOTHING_RECORD, rva: 0x277_8940, hex: "5657534883ec30488d7424284889ca4889f1e8" },
        Code { name: CLOTHING_STREAM_ASYNC, rva: 0x7A_0E80, hex: "56574883ec784c89c84c8b8c24b80000004889cf488b8c24b00000004889d6488d542450c4c17c10014c8d4c2430c5fc" },
        Code { name: CLOTHING_EQUIP, rva: 0x19E_4E60, hex: "5657534881ec90000000488bb424d8000000488b8424d00000004c8d5424704c8d5c2450c5fc1006c4c17c1102c5fc10" },
        Code { name: CLOTHING_REMOVE_ITEM, rva: 0x19E_50C0, hex: "565755534883ec284489c389d689cde8dc3260ff4885c0742389e94889c7e86d" },
        Code { name: CLOTHING_REMOVE_OUTFIT, rva: 0x27A_B790, hex: "5657534883ec2089d689cbe810cc83fe4885c0741f89d94889c7e8a1d96a0244" },
        // Own reading: the component lookup both removals call first (their
        // bytes above hold the call), the removal's inner step that passes
        // `component + 0xc8`, and the two searches that walk the worn set.
        Code { name: CLOTHING_COMPONENT, rva: 0xFE_83B0, hex: "89c82500003e003d00000600753481e1ffff01000faf0d016bbd09488b05066bbd0983c1070fb70448483dffff00007411488b0d006bbd09480faf417848034170c331c0c3" },
        Code { name: CLOTHING_REMOVE_INNER, rva: 0x399_89B0, hex: "4156565755534883ec3089d74889ce4c8d742420b904000000ba140000004489cd4489c341c7460400000000e85f374001488d8ec800000089fa4d89f04989460841c70601000000e8c311e1fe" },
        Code { name: WORN_ITEM_SEARCH, rva: 0x27A_9BC0, hex: "415741564154565755534883ec20f0fe81880200004889ce448b89980000004585c90f84e40000004c8bbea000000089d7b301498b073950500f848700000041bb28000000b80100000031c948bbabaaaaaaaaaaaaaa41beabaaaaaa4531d24889c2c4e2ebf6d34139c10f849c0000004189c748d1ea4d89dc48ffc148ffc04983c2284983c3284d0faffe486bd27849c1ef214929d44e8bbcfea00000004b8b14278b6a504889cac4e2ebf6d339fd75ae48d1ea" },
        Code { name: WORN_OUTFIT_SEARCH, rva: 0x27A_9D10, hex: "56574883ec288b81fc0100004885c074464c8b810002000040b6014d8b0841391174204c8d50ff4531c94d39ca74284f8b5cc80849ffc141391375ee4939c1400f92c648" },
        // Own reading, a model's own outfits: the table lookup up to its
        // read of the key at +0x21c, and the id builder whole.
        Code { name: MODEL_OUTFIT_TABLE, rva: 0xFB_4C70, hex: "5657534883ec20488b3dc2498f064885ff0f94c04885c90f94c208c20f859b00000031d24531c031f6e872ab10ff4885c00f84880000008a889900000080e10780f9067578448b074585c00f84820000008b801c02000085c07478488b4f08" },
        Code { name: MODEL_OUTFIT_ID, rva: 0x279_46F0, hex: "564883ec204889ce48b800000000000003ff448901488941044585c0742e4889d131d24531c0e8f5b092fd4885c0741c4c8b40608b90640200004889f1e81e0000004889f1e836c700feeb084889f1e8dc40a5024889f04883c4205ec3" },
        // Own reading, for multiplayer.
        Code { name: ENTITY_ID_POOL, rva: 0x4DD_0BEA, hex: "c4e268f7d1498b14d04885d274354c8b42284189c1478b048841b9110a0000c44230f7c8c46238f24230410f94c0c1e9164139c975104584c074080faf4208480302c331c0c34531c0ebeb" },
        Code { name: ENTITY_TO_HANDLE, rva: 0x2A_6520, hex: "41565657534883ec38c5f857c04889d64889cfc5f8294424204183f802742041" },
        Code { name: PLAYER_PED_HANDLE, rva: 0x517_2940, hex: "c5f857c04889cac5f81101488b0de6449e054885c9740b41b802000000e9be3b13fbc3" },
        Code { name: WEATHER_FIND, rva: 0x1CD_5210, hex: "8b05be0ce7084885c0741d488b15b60ce7084531c042390cc27505428b4cc20449ffc04c39c075ed8b15420ce708b8ffffffff4885d2741b4c8b0d690ce7084531c0413909740d49ffc04983c1384c39c275efc34489c0c3" },
        Code { name: WEATHER_SET_NOW, rva: 0x237_1E60, hex: "56574883ec28390d14407d08764f89d689cfe8c9eaffff89f289f9c70543437d080000000083e202d1eae851e8a1ffc5f057c9b9ffffffff41b001893def427d08893ded427d08893d1f437d08e8feefffff4080e601408835ef427d084883c4285f5ec3" },
        // Own reading, a ped by the spawn queue (Route B): the parameters'
        // init up to the matrix's copy, the enqueue up to its load of the
        // manager, the game's own request up to its room check, the
        // recursive lock's two entries, and a ped handler whole.
        Code { name: PED_PARAMS_INIT, rva: 0x9A_C2E0, hex: "56574883ec38c5f82974242031ff4889ce668939897904c6410800806109fc8b0289410cc4c17c1000c4c17c104820c5fc114110c5fc114930" },
        Code { name: PED_SPAWN_ENQUEUE, rva: 0xC4_FF40, hex: "4157415641554154565755534881ec780200004889ce418b490c4d89ce4c89c34889d7e8682a2404bdffffffff4885c00f84e90000008a809900000024073c060f85d90000000fb7ac24e00200004c8bac24e80200004c89f1e8e203000041807e6e01750e498d4e5441c6465e01e8bd0eb5ff4c8dbc24e00000004c89f24c89f9e8da0000004c8b35033de809" },
        Code { name: PED_SPAWN_REQUEST, rva: 0x115_B2F0, hex: "4157415641554154565755534881ec68030000c578298c2450030000c57829842440030000c5f829bc2430030000c5f829b42420030000488b8424100400004c8b259a89970944884c243e48894c24588a9c24e0030000c5f828f24989d748bf00000000ffffffff49be0000000001000000488dac24f000000048894424604d8d6c2408418b042489c6a90000ff01744b8d8e0001000089f0f0410fb10c2475e7498b5500498b4d00c1ea0781e2ffffff0074374c39f17c1b4c8d04394889c8f04d0fb145004839c14889c17460ffca75e2eb17f390498b4d00ebf28d4e0189f0f0410fb10c24759feb4a498b450048898424f00000004c39f07d1e4c89e9ba010000004989e8e884adeafe84c0751e488b8424f0000000ebdd488d0c38f0490fb14d0048398424f000000075c189f0e953ffffff418b742418418b6c241c4c89e1e849811cff39ee0f85db000000" },
        Code { name: LOCK_ENTER, rva: 0x4B40, hex: "41574156565755534883ec288b691c488b1965488b0425580000004889ce488b008bb85414000083ffff0f84830000004889d848c1e82039c77505" },
        Code { name: LOCK_LEAVE, rva: 0x4D9_DAB0, hex: "488b01ff4910752a49b800000000ffffffff448d48ff4889c24d09c1f04c0fb1094839c275ecf7c2feffffff0f856ec127fbc3" },
        // Own reading, the change of the player's ped: the command's handler,
        // its inner function and the player by index whole, the switch
        // manager's getter whole, the core's start to its first calls.
        Code { name: CHANGE_PLAYER_PED_HANDLER, rva: 0x44F_CEA0, hex: "56574883ec48837910004889ce785b488d3d2a765d064889f9e8827cb0fb488b06488d542430c5f810400883782000448b5028410f95c183781800c5f829028a08410f95c04585d20f95442420e85eed0100488b4e080fb6c04889014889f94883c4485f5ee9a60b8a00488b0648b97c654003c968b70a488908eb93" },
        Code { name: CHANGE_PLAYER_PED_INNER, rva: 0x451_BC50, hex: "41565657534883ec384489cb4489c64889d7e8c946f9fb488b17488b4f084989c6488954242848894c24304885d27436488d4c2428e8b626d5004d85f674274889c74885c0741fe8f4acfe004889c14889fa4189f04189d94883c4385b5f5e415ee98aec32fe31c04883c4385b5f5e415ec3" },
        Code { name: PLAYER_BY_INDEX, rva: 0x4B_0330, hex: "84c97508488b05fd6a6a0ac331c0c3" },
        Code { name: SWITCH_MANAGER, rva: 0x550_6990, hex: "b8580100004803050c4e4405c3" },
        Code { name: CHANGE_PLAYER_PED_CORE, rva: 0x284_A940, hex: "4156565755534883ec20488b35e7c43008408a6c24704989ce4889d74889f1e88c85420389c384c0740849c7461800000000e8c9e16702e8541e98024889c1e8ec57bffd4839fe89e90f94" },
        // Own reading, the gameplay camera: the director's reset and its
        // getter whole, its update's reset check, the full reset's start,
        // the follow ped's getter and update, the switch camera's check and
        // the respawn's guarded reset, the readers of the camera's place.
        Code { name: DIRECTOR_RESET, rva: 0x3DD_C240, hex: "4883ec28e8c77929014889c14883c428e93b2c4300" },
        Code { name: DIRECTOR_RESET_SET, rva: 0x420_EE90, hex: "c681260c000001c3" },
        Code { name: GAMEPLAY_DIRECTOR, rva: 0x507_3C10, hex: "488b05d1b09804c3" },
        Code { name: DIRECTOR_RESET_CHECK, rva: 0x31_EFA0, hex: "8a81260c00004889ce84c00f853f040000e85ae6ee044885c00f8420040000c686b20a000000488b96280900004839d0" },
        Code { name: DIRECTOR_FULL_RESET_CALL, rva: 0x31_F3F0, hex: "4889f1e8d8dd8a05" },
        Code { name: DIRECTOR_FULL_RESET, rva: 0x5BC_D1D0, hex: "415741565657534883ec204889cee86dcffcfb4889f1c7865802000001000000e8bb060000488d8e80020000e86f060000488d8e2009000031d2e8a1ef4eff" },
        Code { name: FOLLOW_PED, rva: 0x520_D610, hex: "488b05c15b8504c3" },
        Code { name: PLAYER_PED_GET, rva: 0x2E_C830, hex: "488b0501a6860ac3" },
        Code { name: SWITCH_CAMERA_ACTIVE, rva: 0x7C_8560, hex: "488b0589a829094885c07406f6404801750331c0c3837840000f9fc0ebf6" },
        Code { name: RESPAWN_CAMERA_RESET, rva: 0x296_420E, hex: "e84d43e6fd84c0750c8074245f017505e81d804701" },
        Code { name: DIRECTOR_CAMERA, rva: 0x31_F007, hex: "488b8e100900004885c97454488b01" },
        Code { name: DIRECTOR_CAMERA_STATE, rva: 0x31_F067, hex: "c786680a000001000000488b9628090000" },
        Code { name: FOLLOW_PED_UPDATE, rva: 0x73_CA00, hex: "564883ec20e826febaff488b0d4f5f8d074889c6488b05d56332094885c9480f45f14885c07419f64048017413488b48284885c9480f44ce83784000480f4ff1" },
        Code { name: DOMINANT_DIRECTOR, rva: 0x50E_A1C0, hex: "488b0521737d04c3" },
        Code { name: POSITION_UNPACK, rva: 0x4DC_3790, hex: "c5f96f01c5f969c8c5f172e110c5f85bc9c5f1c6c903c4e279980de1643901c5f8290ac3" },
        Code { name: POSITION_SCALE, rva: 0x615_9C90, hex: "00000042000000420000000000000000" },
        Code { name: DIRECTOR_POSITION, rva: 0x3F_48E8, hex: "e823f3c704c5f96f80b0010000c5f969c8c5f172e110c5f85bc9c5f1c6c903c4e279980d8053d605" },
        Code { name: PED_CREATE_HANDLER, rva: 0x4BC_8F60, hex: "41574156565755534881ec88000000837910004889ce0f88a6000000488d3d5db5f0054889f9e8b5bb43fb488b064c8d5c2470488d542460c5fb104048448b40584c8b5050c5f8c6c004c4c1782903c5f810400883782000c5fa1050188b68308b58404c8b7038448b7828410f95c185edc5f829028b080f9544242885db44894424504c895424484c895c24404c897424300f954424384585ff0f95442420e80c4a0200488b4e084889014889f94881c4880000005b5d5f5e415e415fe98e4a1d00488b0648b98d43902a3c2f90cf488908e945ffffff" },
        // Own reading, a ped made at once (GotTwoApples' names): the
        // creation and the owner's hand-over whole, the variation's start,
        // the game's own sequence up to its hand-over, the model slot and
        // its loaded check whole, the running script's owner and id.
        Code { name: PED_CREATE_DIRECT, rva: 0x3B6_A750, hex: "5657534883ec30807908224889ce754a837e5400488d7e54751f8b560c488d5c24244531c04889d9e86349bffc8b4308894708488b034889078b4e0c4889fa4531c0e8c9047cfc84c0750fb918000000e88bc942014885c075114889f1e8ee917ffe904883c4305b5f5ec3448a4e088b560c4989f84889c14889c7e8505204024889f1e8c8917ffe4889f94889c6e8ed5f2302ba180000004889f9e8401923014889f0ebbd" },
        Code { name: PED_RANDOM_VARIATION, rva: 0x128_AC60, hex: "56534883ec584489c34189d08b157eb18b0931c04531c94889ce66c7442430ffffc74424200000000088442448884424" },
        Code { name: PED_ADD_TO_WORLD, rva: 0xCB_5900, hex: "41574156565755534883ec384885c90f84e40000004d89cf4489c389d64889cfe87b6618048b1511dfe2094889c1e8fd9a1d044885c00f85bd0000004c8bb424900000004d85f60f84ba000000488b0d84f6f006408aac249800000049b800000000ffffffff488b41203dfeff01000f84e60000004c8b59284189c14989c289c24d21c2478b1c8b4181e3ffff01004d09d3f04c0fb1592075d0f0ff41108b41304c8b4128430904884c8b394d85ff0f84a60000008b41080fafc24901c7488379180074084c89fae8636639ff4c89f94889fae8b8000000498b064020de4983c7084c89f14189d940886c24204c89fa4189f0ff9080000000904883c4385b5d5f5e415e415fc34d85ff75504c8d7424344c89f1e867c42a04418b0e85c974d9e80bc52a044885c074cf8a80440300003c0774c54c8d7424304c89f1e83fc42a04418b0ee8e7c42a044c8bb0780300004d85f60f85f4feffffeb9ecc4c89f9e83c6518048b15d2dde2094889c1e8be991d044885c074824889c1488b40084883c108ff50384989c6ebc6" },
        Code { name: PED_CREATE_SEATED, rva: 0x4C0_CC00, hex: "41574156565755534881ecf8010000c5f857c04889cb4589ce4c89c7c5f81101488b02488b4a08488944244048894c24484885c0740f488d4c2440e8108412fc4889c6eb0231f641bfffff3f00488d54243c4889f94531c044893ae8b02b4bfb4885f60f84030200008b6c243c4121ef4181ffffff3f000f84ef010000418d7e014183feff7c368b8e9c000000e8ee6a2a00488b48084989c6e8e2951a0039c70f8dc60100004983c64089fa4c89f1e8dc961a004885c00f85af01000089e9e80c5d28004885c00f849f01000089e9e83c94300084c00f8490010000c5fc104640c5fc104e504c8d8424b00100008a842460020000408aac24500200004c8d742440488d54243c4c89f1c4c17c114810c4c17c1100c5f96f46708805a885e405c5f969c8c5f172e110c5f85bc9c5f1c6c903c4e279980d55cf5401c4c178294830c5f877e897f5d9fb4c89f1b0016641c706010041c74604070000006641c74608060041886e604188466441884669e8dcd9f5fec6054d85e405004885c00f84af000000448abc24580200004889c131d24531c04989c6e8c4de67fc4c89f14889da41b802000000e8739769fb4c89f14489fa4189e84531c9c64424280048c744242000000000e8348b0afc" },
        Code { name: MODEL_SLOT, rva: 0x4E9_29D0, hex: "81e1ffff3f0081f9ffff3f00743b488b05db32840289ca4189c9c1ea034183e107440fb60410488b059b3284024885c00f94c2450fa3c8731784d275170faf0d8c328402488b0408c3b9ffffffffebbeb201ebe531c0c3" },
        Code { name: MODEL_LOADED, rva: 0x5F_30E0, hex: "4883ec2889c8f7d0a9ffff3f007415e8dcf889048a80840000002408c0e8034883c428c331c0ebf7" },
        Code { name: RUNNING_SCRIPT_OWNER, rva: 0x4F6_1E80, hex: "5657534883ec30488d7c242c4889ce4889f9e8690000008b0f31db85c9743fe8" },
        Code { name: RUNNING_SCRIPT_ID, rva: 0x4F6_1F00, hex: "65488b042558000000488b00488b907814000031c04885d275038901c3488b42088b80480300008901c3" },
        // The vehicle list: ReVictory-RDNA3's `title_cheats.rs` checks
        // (17a95ed) for the metadata store and the text, longer here, and
        // the two functions it names as its reading of a model info's class
        // and name, taken whole from 1.0.2.1.
        Code { name: VEHICLE_METADATA, rva: 0xC_6700, hex: "56488b1528c8850a4885d20f94c04885c9410f94c04108c00f85ab000000807a20017506807a2101753e8b42144885c00f8493000000488b52184c8b057fd7ab0a48c1e0024531c9468b1c0a4f8d14184d85db4d0f45da49394b2074564983c1044c39c875e2eb618b4214ffc8785a488b52184c8b0546d7ab0a4531c9458d1c0141d1eb428b349a4d8d14304885f6490f45f2488b76204839ce7417770841ffc34589d9eb0641ffcb4489d84139c17ecceb164d85d2741141807a1901750a" },
        Code { name: LOCALIZED_TEXT, rva: 0x10F_BF80, hex: "4883ec284189d089ca488d4c242048b800000000ffffffff488901e8509da8ff904883c428c3" },
        Code { name: VEHICLE_CLASS_OF_MODEL, rva: 0x4AA_C230, hex: "56574883ec28bfffff3f00488d5424244531c031f6893ae8c43561fb4885c07416237c242481ffffff3f00740a0fb6b0da03000083e61f89f04883c4285f5ec3" },
        Code { name: VEHICLE_NAME_OF_MODEL, rva: 0x4AB_2A70, hex: "56574883ec284889ce4889d131d24531c031ffe888cd60fb4885c074148a889900000080e10780f90575068bb818010000893e4883c4285f5ec3" },
        // The map waypoint: ReVictory-RT's checks (Nesyth, 75cc47a,
        // `title_cheats.rs`), the setter's taken on to its store of x and y.
        Code { name: WAYPOINT_GET, rva: 0xD8_A760, hex: "488b05011b7706c3cccccccccccccccc" },
        Code { name: WAYPOINT_ACTIVE, rva: 0xD8_A770, hex: "48837908000f95c00a412ec3cccccccc" },
        Code { name: WAYPOINT_SET, rva: 0x22E_0350, hex: "41574156565755534883ec78c5f8297c2460c5f829742450488b41084c89c34889ce488d79084885c0743d80b84a0100000075344885db74194889d94989d6e8ecd28300488b0f4c89f23b814001000074164989d64889f131d24531c04531c9e83bd7fcff4c89f2c5fb103ac5c0c6c724c4e37921720820c5fb117e14" },
        // Own reading: the game's start, from the object before the
        // waypoint's to its store of the waypoint's address.
        // Own reading: the block of the GPS routes made and its address stored.
        Code { name: GPS_ROUTE_SETUP, rva: 0x584_0868, hex: "b910000000ba40ee0b00e8c9b855ff4889c64885c0742f4889f1e8f9731b00488d8e90fb0200e8ed731b00488d8e20f70500e8e1731b004889f14881c1b0f20800e8d2731b000fb715c574c101488b0db474c101e85f0300004889f131d2488935a374c101c705a174c10104000400" },
        Code { name: GPS_ROUTE_BUILD, rva: 0x2A7_9680, hex: "41574156565753b8e07c0100e8afdabc024829c44889ce4881c110fa0200e8ddbf09ff488dbe70fb02004889f9e88eb458fd8b86d07c0100488d4e10ffc83dff0900000f9286e2fa02003dfe0900000f87e4000000488d5c24204c8d86d07c01004889dae867010000" },
        Code { name: SYSTEMS_WAYPOINT, rva: 0x584_1D94, hex: "488d8f20b908004c8d87b09f0800488d87a89f08004c8da710b40800488d9700b4080048890d9a60380248890d03d10602488d8f50c50800488905756dcb014c89058ea4cb01" },
        // Own reading: the feed's toast with a picture (`TOAST`).
        Code { name: FEED_GET, rva: 0x12_68F0, hex: "488b0531867807c3" },
        Code { name: TOAST_INIT, rva: 0x237_F0E0, hex: "564883ec20ba0c0000004889cee84ec14f03488d05878b0204488d0d18a9e40348890648894e10488d4e58e8f0c04f0331c0c5f857c089869000000048c78698000000000000008986a0000000c5f81186a8000000c5f81186b40000004889f04883c4205ec3" },
        Code { name: TOAST_TEXT_SET, rva: 0xC1_B970, hex: "56574883ec284889ce4889d1baffffffffe86aa23904488b0e4885c9750a4889064883c4285f5ec34889c7e8900718044889f8ebe9" },
        Code { name: TOAST_POST, rva: 0x225_CFC0, hex: "5657534883ec204889ceb9c80000004889d7e859a1d3024885c075174889f1ba0c0000004531c04883c4205b5f5ee9dd4ca4ff4889c14889fa4889c3e81fed74038a4728488d0d0dcaf603488d97880000008843288b4750894350488d055eac1404c5fc104730c5fc11433048890348894b104889d9c5fc104758c5fc104f684881c188000000c5fc114358c5fc114b68c5f877e8678e2503c5fa10878c000000baffffffffc5fa11838c0000008b8790000000898390000000488b8f98000000e86a8bd50248898398000000baffffffff8b87a00000008983a0000000488b8fa8000000e8468bd502488983a80000004889f1ba0c0000004989d8c5f81087b0000000c5f81183b00000008b87c00000008983c0000000e90affffff" },
        Code { name: TOAST_DROP, rva: 0x225_D170, hex: "56574883ec284889ce488b89a800000089d7e8c935d502488b8e98000000e8bd35d502488d8e88000000e8912ad902488d4e70e898c878ff488d05f1873c04488d0d42883c0448890648894e10488b4e184885c9740a488b01ba01000000ff10488d0541bffa034889f1488906e88e26d50285ff74084889f1e8f2eee5fd4889f04883c4285f5ec3" },
    ],
}];

/// The code of the build whose executable has this BLAKE3, unchecked.
pub fn build(blake3_hex: &str) -> Option<&'static Build> {
    TABLES.iter().find(|t| t.blake3.eq_ignore_ascii_case(blake3_hex))
}

/// `mov r64, gs:[0x58]` is `65 REX 8B ModRM 25 58 00 00 00`.
const LOAD_LEN: usize = 9;

/// Whether `c` starts with a load of the thread's TLS array.
fn is_tls_load(c: &[u8]) -> bool {
    if c.len() < LOAD_LEN {
        return false;
    }
    let rex = c[1];
    let reg = usize::from((c[3] >> 3) & 7) | if rex & 4 != 0 { 8 } else { 0 };
    c[0] == 0x65 && (rex == 0x48 || rex == 0x4C) && c[2] == 0x8B && c[3] & 0xC7 == 0x04 && c[4..LOAD_LEN] == [0x25, 0x58, 0, 0, 0] && reg != 4
}

/// Whether `c` starts with what the loader writes in place of such a load:
/// `call <thunk>`, then a four-byte `nop`.
fn is_redirected_load(c: &[u8]) -> bool {
    c.len() >= LOAD_LEN && c[0] == 0xE8 && c[5..LOAD_LEN] == [0x0F, 0x1F, 0x40, 0x00]
}

/// Whether `live` (the title's code as it is mapped) holds `expected` (its
/// bytes in the file), each TLS-array load of `expected` taken either as it
/// is or as the loader rewrote it. ReVictory's comparison (`rv/title.rs`).
pub fn same_code(live: &[u8], expected: &[u8]) -> bool {
    first_difference(live, expected).is_none() && live.len() == expected.len()
}

/// Where `live` first differs from `expected` (as [`same_code`] compares).
fn first_difference(live: &[u8], expected: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i < expected.len() {
        if live.len() < i + 1 {
            return Some(i);
        }
        if is_tls_load(&expected[i..])
            && live.len() >= i + LOAD_LEN
            && (live[i..i + LOAD_LEN] == expected[i..i + LOAD_LEN] || is_redirected_load(&live[i..]))
        {
            i += LOAD_LEN;
            continue;
        }
        if live[i] != expected[i] {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Checks one entry against the image: `read(rva, len)` gives the image's
/// bytes at that offset, or `None` outside it.
pub fn verify_code<'a>(c: &Code, read: &impl Fn(usize, usize) -> Option<&'a [u8]>) -> Result<(), crate::commands::Mismatch> {
    use crate::commands::Mismatch;
    let want = c.bytes();
    if want.is_empty() || want.len() * 2 != c.hex.len() {
        return Err(Mismatch::BadEntry { name: c.name });
    }
    let live = read(c.rva, want.len()).ok_or(Mismatch::OutOfImage { name: c.name, rva: c.rva })?;
    match first_difference(live, &want) {
        None => Ok(()),
        Some(at) => Err(Mismatch::Code { name: c.name, rva: c.rva, at }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_well_formed_and_every_group_names_its_entries() {
        for build in TABLES {
            assert_eq!(build.blake3.len(), 64);
            let names: std::collections::BTreeSet<&str> = build.code.iter().map(|c| c.name).collect();
            assert_eq!(names.len(), build.code.len(), "a name twice");
            for c in build.code {
                assert_eq!(c.bytes().len() * 2, c.hex.len(), "{}: not hex", c.name);
                assert!(c.hex.chars().all(|x| x.is_ascii_hexdigit() && !x.is_ascii_uppercase()), "{}", c.name);
            }
            for group in [ALWAYS, HEALTH, SPAWN_AND_SEAT, CLOTHES, LOOK, MULTIPLAYER, VEHICLE_LIST, PED_QUEUE, PED_DIRECT, PED_DIRECT_OUTFIT, WAYPOINT, &[SYSTEMS_WAYPOINT], GPS_ROUTE, BODY, BODY_READS, CAMERA, CAMERA_READS, TOAST] {
                for name in group {
                    assert!(names.contains(name), "{name} is in a group but not in the table");
                }
            }
        }
        assert!(build(&TABLES[0].blake3.to_ascii_uppercase()).is_some());
        assert!(build("00").is_none());
        // The worn set's chunk pointers end where its outfits begin.
        assert_eq!(WORN_MOST_CHUNKS, 43);
    }

    #[test]
    fn the_code_says_where_the_gps_routes_lie() {
        let at = |name: &str| {
            let c = TABLES[0].code.iter().find(|c| c.name == name).unwrap();
            (c.rva, c.bytes())
        };
        let (rva, setup) = at(GPS_ROUTE_SETUP);
        // `mov edx, size` of the allocation: all routes, back to back.
        assert_eq!(&setup[5..10], [&[0xba][..], &((GPS_ROUTE_SIZE * GPS_ROUTE_INSTANCES) as u32).to_le_bytes()].concat());
        // `mov [rip + d], rsi` at +0x5e: the global.
        assert_eq!(&setup[0x5e..0x61], [0x48, 0x89, 0x35]);
        let d = i32::from_le_bytes(setup[0x61..0x65].try_into().unwrap());
        assert_eq!((rva as i64 + 0x65 + i64::from(d)) as usize, GPS_ROUTE_GLOBAL);
        // `lea rcx, [rsi + size]`: the second route.
        assert!(setup.windows(7).any(|w| w == [&[0x48, 0x8d, 0x8e][..], &(GPS_ROUTE_SIZE as u32).to_le_bytes()].concat()));
        let (_, build) = at(GPS_ROUTE_BUILD);
        // `lea rcx, [rsi + 0x10]`: the drawn points; `cmp eax, 0x9ff` after `dec eax`.
        assert!(build.windows(4).any(|w| w == [0x48, 0x8d, 0x4e, GPS_ROUTE_COUNT as u8]));
        assert!(build.windows(5).any(|w| w == [&[0x3d][..], &(GPS_ROUTE_MOST as u32).to_le_bytes()].concat()));
    }

    #[test]
    fn the_code_says_the_places_the_trainer_reads() {
        let at = |name: &str| TABLES[0].code.iter().find(|c| c.name == name).unwrap().bytes();
        let has = |name: &str, bytes: &[u8]| at(name).windows(bytes.len()).any(|w| w == bytes);
        // `mov rax, [rip + 0x7b4548d]` at +0x301_19a4: the player's ped global.
        let player = at(PLAYER_PED);
        let rel = i32::from_le_bytes(player[7..11].try_into().unwrap());
        assert_eq!((0x301_19A0 + 11 + rel as i64) as usize, PLAYER_PED_GLOBAL);
        // The spawner: `mov rax, [rip + 0x7bacb32]` at +0x5f, the pool; `cmp ecx, 5`.
        let spawner = at(VEHICLE_SPAWNER);
        let rel = i32::from_le_bytes(spawner[0x62..0x66].try_into().unwrap());
        assert_eq!((0x301_1D30 + 0x66 + rel as i64) as usize, SPAWN_POOL_GLOBAL);
        assert_eq!(spawner[0x66..0x6F], [0x8B, 0x48, 0x0C, 0x2B, 0x48, 0x10, 0x83, 0xF9, 0x05]);
        // The heal cheat: the entity id at +0x9c to the guard.
        assert!(has(HEAL_CHEAT, &[0x8B, 0x8E, 0x9C, 0, 0, 0]));
        // The health values at +0x38 and +0x40.
        assert!(has(HEALTH_VALUES, &[0xC5, 0xFA, 0x10, 0x71, 0x38]) && has(HEALTH_VALUES, &[0xC5, 0xFA, 0x10, 0x79, 0x40]));
        // The removal's inner step: `lea rcx, [rsi + 0xc8]`.
        assert!(has(CLOTHING_REMOVE_INNER, &[0x48, 0x8D, 0x8E, 0xC8, 0, 0, 0]));
        // The item search: count at +0x98, chunks at +0xa0, hash at +0x50, entries 0x28 apart.
        assert!(has(WORN_ITEM_SEARCH, &[0x44, 0x8B, 0x89, 0x98, 0, 0, 0]));
        assert!(has(WORN_ITEM_SEARCH, &[0x4C, 0x8B, 0xBE, 0xA0, 0, 0, 0]));
        assert!(has(WORN_ITEM_SEARCH, &[0x39, 0x50, 0x50]));
        assert!(has(WORN_ITEM_SEARCH, &[0x41, 0xBB, 0x28, 0, 0, 0]));
        // ... three entries (0x78 bytes) to a chunk: `imul rdx, rdx, 0x78`.
        assert!(has(WORN_ITEM_SEARCH, &[0x48, 0x6B, 0xD2, 0x78]));
        // The outfit search: count at +0x1fc, the array at +0x200.
        assert!(has(WORN_OUTFIT_SEARCH, &[0x8B, 0x81, 0xFC, 0x01, 0, 0]));
        assert!(has(WORN_OUTFIT_SEARCH, &[0x4C, 0x8B, 0x81, 0x00, 0x02, 0, 0]));
        // Both removals call the component lookup first.
        for (name, call_at, rva) in [(CLOTHING_REMOVE_ITEM, 15, 0x19E_50C0), (CLOTHING_REMOVE_OUTFIT, 11, 0x27A_B790)] {
            let b = at(name);
            assert_eq!(b[call_at], 0xE8, "{name}");
            let rel = i32::from_le_bytes(b[call_at + 1..call_at + 5].try_into().unwrap());
            assert_eq!((rva + call_at as i64 + 5 + rel as i64) as usize, 0xFE_83B0, "{name}");
        }
    }

    /// `rip`-relative displacement at `at` of the instruction ending at `end`, both in `name`'s bytes.
    fn rip_target(name: &str, at: usize, end: usize) -> usize {
        let c = TABLES[0].code.iter().find(|c| c.name == name).unwrap();
        let b = c.bytes();
        (c.rva as i64 + end as i64 + i64::from(i32::from_le_bytes(b[at..at + 4].try_into().unwrap()))) as usize
    }

    #[test]
    fn the_code_says_the_places_multiplayer_reads() {
        let at = |name: &str| TABLES[0].code.iter().find(|c| c.name == name).unwrap().bytes();
        // The id resolver: `lea r8, [rip + ..]` at +0x13: the pools; its rest follows it.
        assert_eq!(rip_target(RESOLVE_ENTITY_ID, 0x16, 0x1A), ENTITY_POOLS_GLOBAL);
        let rest = TABLES[0].code.iter().find(|c| c.name == ENTITY_ID_POOL).unwrap();
        assert_eq!(rest.rva, 0x4DD_0BD0 + 0x1A);
        let pool = at(ENTITY_ID_POOL);
        let has = |bytes: &[u8]| pool.windows(bytes.len()).any(|w| w == bytes);
        // flags at +0x28, the live mask at +0x30, the size at +0x8, the first at +0.
        assert!(has(&[0x4C, 0x8B, 0x42, 0x28]) && has(&[0xF2, 0x42, 0x30]) && has(&[0x0F, 0xAF, 0x42, 0x08]) && has(&[0x48, 0x03, 0x02]));
        // The player's handle: the global, then `jmp` to the entity's handle with mode 2.
        assert_eq!(rip_target(PLAYER_PED_HANDLE, 0x0E, 0x12), PLAYER_PED_GLOBAL);
        let handle = at(PLAYER_PED_HANDLE);
        assert_eq!(handle[0x17..0x1D], [0x41, 0xB8, 0x02, 0, 0, 0]);
        assert_eq!(handle[0x1D], 0xE9);
        assert_eq!(rip_target(PLAYER_PED_HANDLE, 0x1E, 0x22), 0x2A_6520);
        // The weather lookup: count, table, entries 0x38 apart.
        assert_eq!(rip_target(WEATHER_FIND, 0x2A, 0x2E), WEATHER_COUNT_GLOBAL);
        assert_eq!(rip_target(WEATHER_FIND, 0x3B, 0x3F), WEATHER_TABLE_GLOBAL);
        let weather = at(WEATHER_FIND);
        assert!(weather.windows(4).any(|w| w == [0x49, 0x83, 0xC1, WEATHER_STRIDE as u8]));
        // The setter at once: the index against the same count, the lock from flags bit 0.
        assert_eq!(rip_target(WEATHER_SET_NOW, 8, 12), WEATHER_COUNT_GLOBAL);
        assert_eq!(rip_target(WEATHER_SET_NOW, 89, 93), WEATHER_LOCKED_GLOBAL);
        assert_eq!(at(WEATHER_SET_NOW)[82..85], [0x40, 0x80, 0xE6]);
    }

    #[test]
    fn the_code_says_where_the_spawn_queue_and_its_lock_lie() {
        let at = |name: &str| TABLES[0].code.iter().find(|c| c.name == name).unwrap().bytes();
        let has = |name: &str, bytes: &[u8]| at(name).windows(bytes.len()).any(|w| w == bytes);
        // The enqueue: `mov r14, [rip + ..]` at +0x86, the manager; a ped's model only.
        assert_eq!(at(PED_SPAWN_ENQUEUE)[0x86..0x89], [0x4C, 0x8B, 0x35]);
        assert_eq!(rip_target(PED_SPAWN_ENQUEUE, 0x89, 0x8D), SPAWN_MANAGER_GLOBAL);
        assert!(has(PED_SPAWN_ENQUEUE, &[0x8A, 0x80, MODEL_INFO_TYPE as u8, 0, 0, 0, 0x24, MODEL_TYPE_MASK, 0x3C, MODEL_TYPE_PED]));
        // ... the model index from the parameters' +0xc, the fifth argument a word.
        assert!(has(PED_SPAWN_ENQUEUE, &[0x41, 0x8B, 0x49, 0x0C]));
        assert!(has(PED_SPAWN_ENQUEUE, &[0x0F, 0xB7, 0xAC, 0x24, 0xE0, 0x02, 0, 0]));
        // The game's own request: `mov r12, [rip + ..]` at +0x3f, the same
        // manager; then +0x18 and +0x1c compared, unequal goes on.
        assert_eq!(at(PED_SPAWN_REQUEST)[0x3F..0x42], [0x4C, 0x8B, 0x25]);
        assert_eq!(rip_target(PED_SPAWN_REQUEST, 0x42, 0x46), SPAWN_MANAGER_GLOBAL);
        assert!(has(PED_SPAWN_REQUEST, &[0x41, 0x8B, 0x74, 0x24, SPAWN_QUEUE_FIRST as u8, 0x41, 0x8B, 0x6C, 0x24, SPAWN_QUEUE_SECOND as u8]));
        assert!(at(PED_SPAWN_REQUEST).ends_with(&[0x39, 0xEE, 0x0F, 0x85, 0xDB, 0, 0, 0]));
        // The parameters' init: the index to +0xc, the matrix to +0x10..+0x50.
        assert!(has(PED_PARAMS_INIT, &[0x8B, 0x02, 0x89, 0x41, 0x0C]));
        assert!(has(PED_PARAMS_INIT, &[0xC5, 0xFC, 0x11, 0x41, 0x10]) && has(PED_PARAMS_INIT, &[0xC5, 0xFC, 0x11, 0x49, 0x30]));
        // The handler: `lea rdi, [rip + ..]`, the lock; `call` the enter with it, `jmp` the leave with it.
        assert_eq!(at(PED_CREATE_HANDLER)[0x1C..0x1F], [0x48, 0x8D, 0x3D]);
        assert_eq!(rip_target(PED_CREATE_HANDLER, 0x1F, 0x23), SCRIPT_LOCK_GLOBAL);
        assert_eq!(at(PED_CREATE_HANDLER)[0x23..0x27], [0x48, 0x89, 0xF9, 0xE8]);
        assert_eq!(rip_target(PED_CREATE_HANDLER, 0x27, 0x2B), 0x4B40);
        assert_eq!(at(PED_CREATE_HANDLER)[0xBA..0xBE], [0x5E, 0x41, 0x5F, 0xE9]);
        assert_eq!(rip_target(PED_CREATE_HANDLER, 0xBE, 0xC2), 0x4D9_DAB0);
        let lock = |name: &str| TABLES[0].code.iter().find(|c| c.name == name).unwrap().rva;
        assert_eq!((lock(LOCK_ENTER), lock(LOCK_LEAVE)), (0x4B40, 0x4D9_DAB0));
        // The enter reads the owner's id at +0x1454 of the thread's block; the leave counts down +0x10.
        assert!(has(LOCK_ENTER, &[0x8B, 0xB8, 0x54, 0x14, 0, 0]));
        assert!(has(LOCK_LEAVE, &[0xFF, 0x49, 0x10]));
    }

    #[test]
    fn the_code_says_how_a_ped_is_made_directly() {
        let at = |name: &str| TABLES[0].code.iter().find(|c| c.name == name).unwrap().bytes();
        let rva = |name: &str| TABLES[0].code.iter().find(|c| c.name == name).unwrap().rva;
        // The creation: the kind byte against 0x22, the outfit id at +0x54
        // filled by the random pick, then the creation itself for every kind.
        let direct = at(PED_CREATE_DIRECT);
        assert_eq!(direct[7..11], [0x80, 0x79, 0x08, 0x22]);
        assert_eq!(direct[0x14..0x18], [0x48, 0x8D, 0x7E, PED_PARAMS_OUTFIT as u8]);
        assert_eq!(rip_target(PED_CREATE_DIRECT, 0x29, 0x2D), 0x75_F0E0);
        assert_eq!(rip_target(PED_CREATE_DIRECT, 0x5E, 0x62), 0x236_39A0);
        assert_eq!(rip_target(PED_CREATE_DIRECT, 0x84, 0x88), 0x236_39A0);
        // The game's own sequence: init, the fields, create, variation (0, 0),
        // the handle (mode 2), the hand-over with no owner.
        let seq = at(PED_CREATE_SEATED);
        assert_eq!(rip_target(PED_CREATE_SEATED, 0x5C, 0x60), rva(MODEL_LOOKUP));
        assert_eq!(rip_target(PED_CREATE_SEATED, 0xC0, 0xC4), rva(MODEL_SLOT));
        assert_eq!(rip_target(PED_CREATE_SEATED, 0x145, 0x149), rva(PED_PARAMS_INIT));
        assert_eq!(seq[0x14E..0x154], [0x66, 0x41, 0xC7, 0x06, 0x01, 0x00]);
        assert_eq!(seq[0x154..0x15C], [0x41, 0xC7, 0x46, 0x04, 0x07, 0, 0, 0]);
        assert_eq!(seq[0x15C..0x163], [0x66, 0x41, 0xC7, 0x46, 0x08, 0x06, 0x00]);
        assert_eq!(seq[0x163..0x16F], [0x41, 0x88, 0x6E, 0x60, 0x41, 0x88, 0x46, 0x64, 0x41, 0x88, 0x46, 0x69]);
        assert_eq!(rip_target(PED_CREATE_SEATED, 0x170, 0x174), rva(PED_CREATE_DIRECT));
        assert_eq!(seq[0x18F..0x194], [0x31, 0xD2, 0x45, 0x31, 0xC0]);
        assert_eq!(rip_target(PED_CREATE_SEATED, 0x198, 0x19C), rva(PED_RANDOM_VARIATION));
        assert_eq!(seq[0x1A2..0x1A8], [0x41, 0xB8, 0x02, 0, 0, 0]);
        assert_eq!(rip_target(PED_CREATE_SEATED, 0x1A9, 0x1AD), rva(ENTITY_TO_HANDLE));
        assert_eq!(seq[0x1B6..0x1C7], [0x45, 0x31, 0xC9, 0xC6, 0x44, 0x24, 0x28, 0x00, 0x48, 0xC7, 0x44, 0x24, 0x20, 0, 0, 0, 0]);
        assert_eq!(rip_target(PED_CREATE_SEATED, 0x1C8, 0x1CC), rva(PED_ADD_TO_WORLD));
        assert_eq!(seq.len(), 0x1CC);
        // The hand-over: its pool and the full pool's check; with no owner
        // the running script's, and nothing when that is 0.
        let add = at(PED_ADD_TO_WORLD);
        assert_eq!(add[0x4D..0x50], [0x48, 0x8B, 0x0D]);
        assert_eq!(rip_target(PED_ADD_TO_WORLD, 0x50, 0x54), PED_OWNER_POOL_GLOBAL);
        assert_eq!(add[0x66..0x6A], [0x48, 0x8B, 0x41, PED_OWNER_POOL_HEAD as u8]);
        assert_eq!(add[0x6A..0x6F], [&[0x3D][..], &PED_OWNER_POOL_EMPTY.to_le_bytes()].concat());
        assert_eq!(add[0x15B], 0xCC);
        assert_eq!(rip_target(PED_ADD_TO_WORLD, 0x115, 0x119), rva(RUNNING_SCRIPT_OWNER));
        assert_eq!(add[0x119..0x120], [0x41, 0x8B, 0x0E, 0x85, 0xC9, 0x74, 0xD9]);
        assert_eq!(0xCB_5A20usize.wrapping_add_signed(0xD9u8 as i8 as isize), 0xCB_59F9, "the je goes to the return");
        assert_eq!(rip_target(RUNNING_SCRIPT_OWNER, 0x13, 0x17), rva(RUNNING_SCRIPT_ID));
        assert_eq!(at(RUNNING_SCRIPT_OWNER)[0x17..0x1F], [0x8B, 0x0F, 0x31, 0xDB, 0x85, 0xC9, 0x74, 0x3F]);
        assert_eq!(at(RUNNING_SCRIPT_ID)[0xC..0x13], [0x48, 0x8B, 0x90, 0x78, 0x14, 0, 0]);
        // The model's slot and its loaded bit.
        assert_eq!(rip_target(MODEL_SLOT, 0x11, 0x15), MODEL_SLOT_BITMAP_GLOBAL);
        assert_eq!(rip_target(MODEL_SLOT, 0x29, 0x2D), MODEL_SLOT_TABLE_GLOBAL);
        assert_eq!(at(MODEL_SLOT)[0x3D..0x40], [0x0F, 0xAF, 0x0D]);
        assert_eq!(rip_target(MODEL_SLOT, 0x40, 0x44), MODEL_SLOT_STRIDE_GLOBAL);
        assert_eq!(rip_target(MODEL_LOADED, 0x10, 0x14), rva(MODEL_SLOT));
        assert_eq!(at(MODEL_LOADED)[0x14..0x1C], [0x8A, 0x80, MODEL_SLOT_LOADED as u8, 0, 0, 0, 0x24, MODEL_LOADED_BIT]);
        for g in [MODEL_SLOT_BITMAP_GLOBAL, MODEL_SLOT_TABLE_GLOBAL, MODEL_SLOT_STRIDE_GLOBAL, PED_OWNER_POOL_GLOBAL] {
            assert!((DATA_SECTION..DATA_SECTION + DATA_SECTION_SIZE).contains(&g), "{g:#x}");
        }
    }

    #[test]
    fn the_code_says_how_the_players_ped_is_changed() {
        let at = |name: &str| TABLES[0].code.iter().find(|c| c.name == name).unwrap().bytes();
        let rva = |name: &str| TABLES[0].code.iter().find(|c| c.name == name).unwrap().rva;
        // The handler: the command's count check and `movabs rcx, <hash>` at its tail.
        let h = at(CHANGE_PLAYER_PED_HANDLER);
        assert_eq!(h[0x6D..0x77], [&[0x48, 0xB9][..], &crate::commands::CHANGE_PLAYER_PED.to_le_bytes()].concat());
        // ... the lock (`lea rdi`, `call` the enter), the leave by `jmp`.
        assert_eq!(rip_target(CHANGE_PLAYER_PED_HANDLER, 0x12, 0x16), SCRIPT_LOCK_GLOBAL);
        assert_eq!(rip_target(CHANGE_PLAYER_PED_HANDLER, 0x1A, 0x1E), rva(LOCK_ENTER));
        assert_eq!(rip_target(CHANGE_PLAYER_PED_HANDLER, 0x66, 0x6A), rva(LOCK_LEAVE));
        // ... slots 1-2 (16 bytes from +8), the bools from slots 3, 4 and 5, the player from slot 0's byte.
        assert_eq!(h[0x26..0x2B], [0xC5, 0xF8, 0x10, 0x40, 0x08]);
        assert_eq!(h[0x37..0x3B], [0x83, 0x78, 0x18, 0x00]);
        assert_eq!(h[0x2B..0x2F], [0x83, 0x78, 0x20, 0x00]);
        assert_eq!(h[0x2F..0x33], [0x44, 0x8B, 0x50, 0x28]);
        assert_eq!(h[0x3F..0x41], [0x8A, 0x08]);
        // ... then the inner function, its bool the result.
        assert_eq!(rip_target(CHANGE_PLAYER_PED_HANDLER, 0x4E, 0x52), rva(CHANGE_PLAYER_PED_INNER));
        // The inner function: the player by index, the handle to a ped, the switch manager, a jump to the core.
        assert_eq!(rip_target(CHANGE_PLAYER_PED_INNER, 0x13, 0x17), rva(PLAYER_BY_INDEX));
        assert_eq!(rip_target(CHANGE_PLAYER_PED_INNER, 0x48, 0x4C), rva(SWITCH_MANAGER));
        assert_eq!(at(CHANGE_PLAYER_PED_INNER)[0x61], 0xE9);
        assert_eq!(rip_target(CHANGE_PLAYER_PED_INNER, 0x62, 0x66), rva(CHANGE_PLAYER_PED_CORE));
        // The player by index: the player's ped global for 0 only.
        assert_eq!(at(PLAYER_BY_INDEX)[..4], [0x84, 0xC9, 0x75, 0x08]);
        assert_eq!(rip_target(PLAYER_BY_INDEX, 0x07, 0x0B), PLAYER_PED_GLOBAL);
        // The switch manager: `mov eax, 0x158; add rax, [rip + ..]; ret`.
        let m = at(SWITCH_MANAGER);
        assert_eq!(m[..5], [&[0xB8][..], &(SWITCH_MANAGER_OFFSET as u32).to_le_bytes()].concat());
        assert_eq!(rip_target(SWITCH_MANAGER, 0x08, 0x0C), SWITCH_MANAGER_GLOBAL);
        // The core: the old ped from the player's global, the fifth argument kept, then the change.
        assert_eq!(rip_target(CHANGE_PLAYER_PED_CORE, 0x0D, 0x11), PLAYER_PED_GLOBAL);
        let core = at(CHANGE_PLAYER_PED_CORE);
        assert_eq!(core[0x11..0x16], [0x40, 0x8A, 0x6C, 0x24, 0x70]);
        assert_eq!(core[0x1F], 0xE8);
        assert_eq!(core[0x2A..0x32], [0x49, 0xC7, 0x46, 0x18, 0, 0, 0, 0]);
    }

    #[test]
    fn the_code_says_how_the_camera_is_reset_and_where_it_is_read() {
        let at = |name: &str| TABLES[0].code.iter().find(|c| c.name == name).unwrap().bytes();
        let rva = |name: &str| TABLES[0].code.iter().find(|c| c.name == name).unwrap().rva;
        let has = |name: &str, bytes: &[u8]| at(name).windows(bytes.len()).any(|w| w == bytes);
        let le = |v: usize| (v as u32).to_le_bytes();
        // The reset: `call` the director's getter, `jmp` the flag's store with it.
        let reset = at(DIRECTOR_RESET);
        assert_eq!((reset[4], reset[0x10]), (0xE8, 0xE9));
        assert_eq!(rip_target(DIRECTOR_RESET, 5, 9), rva(GAMEPLAY_DIRECTOR));
        assert_eq!(rip_target(DIRECTOR_RESET, 0x11, 0x15), rva(DIRECTOR_RESET_SET));
        // ... `mov byte [rcx + 0xc26], 1; ret`; the getter `mov rax, [rip + ..]; ret`.
        assert_eq!(at(DIRECTOR_RESET_SET), [&[0xC6, 0x81][..], &le(DIRECTOR_RESET_FLAG), &[1, 0xC3]].concat());
        assert_eq!(rip_target(GAMEPLAY_DIRECTOR, 3, 7), GAMEPLAY_DIRECTOR_GLOBAL);
        assert_eq!(at(GAMEPLAY_DIRECTOR)[7], 0xC3);
        // The update reads the flag, goes to the full reset's call when set,
        // then compares the follow ped with the one it follows (+0x928).
        let check = at(DIRECTOR_RESET_CHECK);
        assert_eq!(check[..6], [&[0x8A, 0x81][..], &le(DIRECTOR_RESET_FLAG)].concat());
        assert_eq!(check[0xB..0xD], [0x0F, 0x85]);
        assert_eq!(rip_target(DIRECTOR_RESET_CHECK, 0xD, 0x11), rva(DIRECTOR_FULL_RESET_CALL));
        assert_eq!(check[0x11], 0xE8);
        assert_eq!(rip_target(DIRECTOR_RESET_CHECK, 0x12, 0x16), rva(FOLLOW_PED));
        assert_eq!(check[0x26..0x2D], [&[0x48, 0x8B, 0x96][..], &le(DIRECTOR_CACHED_PED)].concat());
        assert_eq!(at(DIRECTOR_FULL_RESET_CALL)[3], 0xE8);
        assert_eq!(rip_target(DIRECTOR_FULL_RESET_CALL, 4, 8), rva(DIRECTOR_FULL_RESET));
        // The full reset: +0x258 = 1, the followed ped's reference at +0x920 cleared.
        assert!(has(DIRECTOR_FULL_RESET, &[&[0xC7, 0x86][..], &le(DIRECTOR_RESET_DONE), &[1, 0, 0, 0]].concat()));
        assert!(has(DIRECTOR_FULL_RESET, &[&[0x48, 0x8D, 0x8E][..], &le(DIRECTOR_CACHED_PED - 8), &[0x31, 0xD2]].concat()));
        // In the same update: the camera at +0x910, the state at +0xa68 set to 1.
        assert_eq!(rva(DIRECTOR_CAMERA), rva(DIRECTOR_RESET_CHECK) + 0x67);
        assert_eq!(at(DIRECTOR_CAMERA)[..7], [&[0x48, 0x8B, 0x8E][..], &le(DIRECTOR_ACTIVE_CAMERA)].concat());
        assert_eq!(rva(DIRECTOR_CAMERA_STATE), rva(DIRECTOR_RESET_CHECK) + 0xC7);
        assert_eq!(at(DIRECTOR_CAMERA_STATE), [&[0xC7, 0x86][..], &le(DIRECTOR_STATE), &[1, 0, 0, 0, 0x48, 0x8B, 0x96], &le(DIRECTOR_CACHED_PED)].concat());
        // The getters of the follow ped and the player's ped.
        assert_eq!(rip_target(FOLLOW_PED, 3, 7), FOLLOW_PED_GLOBAL);
        assert_eq!(rip_target(PLAYER_PED_GET, 3, 7), PLAYER_PED_GLOBAL);
        // The follow ped's update: the player's ped, the script's ped, the switch camera's.
        assert_eq!(rip_target(FOLLOW_PED_UPDATE, 6, 0xA), rva(PLAYER_PED_GET));
        assert_eq!(rip_target(FOLLOW_PED_UPDATE, 0xD, 0x11), SCRIPT_FOLLOW_PED_GLOBAL);
        assert_eq!(rip_target(FOLLOW_PED_UPDATE, 0x17, 0x1B), SWITCH_CAMERA_GLOBAL);
        for name in [FOLLOW_PED_UPDATE, SWITCH_CAMERA_ACTIVE] {
            assert!(has(name, &[0xF6, 0x40, SWITCH_CAMERA_FLAGS as u8, 0x01]), "{name}");
            assert!(has(name, &[0x83, 0x78, SWITCH_CAMERA_COUNT as u8, 0x00]), "{name}");
        }
        assert!(has(FOLLOW_PED_UPDATE, &[0x48, 0x8B, 0x48, SWITCH_CAMERA_PED as u8]));
        assert_eq!(rip_target(SWITCH_CAMERA_ACTIVE, 3, 7), SWITCH_CAMERA_GLOBAL);
        // The respawn: the switch camera's check, then the reset.
        assert_eq!(rip_target(RESPAWN_CAMERA_RESET, 1, 5), rva(SWITCH_CAMERA_ACTIVE));
        assert_eq!(at(RESPAWN_CAMERA_RESET)[0x10], 0xE8);
        assert_eq!(rip_target(RESPAWN_CAMERA_RESET, 0x11, 0x15), rva(DIRECTOR_RESET));
        assert_eq!(rip_target(DOMINANT_DIRECTOR, 3, 7), DOMINANT_DIRECTOR_GLOBAL);
        // Packed positions: the unpacking with the scale 32, 32, 0, 0.
        assert_eq!(rip_target(POSITION_UNPACK, 0x1B, 0x1F), rva(POSITION_SCALE));
        assert_eq!(at(POSITION_SCALE), [POSITION_TILE, POSITION_TILE, 0.0, 0.0].iter().flat_map(|f| f.to_le_bytes()).collect::<Vec<u8>>());
        // The camera's place: the director, its +0x1b0 unpacked the same way.
        assert_eq!(rip_target(DIRECTOR_POSITION, 1, 5), rva(GAMEPLAY_DIRECTOR));
        assert_eq!(at(DIRECTOR_POSITION)[5..0xD], [&[0xC5, 0xF9, 0x6F, 0x80][..], &le(DIRECTOR_FRAME_POSITION)].concat());
        assert_eq!(at(DIRECTOR_POSITION)[0xD..0x24], at(POSITION_UNPACK)[4..0x1B]);
        assert_eq!(rip_target(DIRECTOR_POSITION, 0x24, 0x28), rva(POSITION_SCALE));
        // A ped's place: the player's ped's +0x70 handed to the unpacking.
        assert_eq!(rip_target(PLAYER_WORLD_POS, 7, 0xB), PLAYER_PED_GLOBAL);
        assert_eq!(at(PLAYER_WORLD_POS)[0x13..0x18], [0xC5, 0xF8, 0x28, 0x40, ENTITY_POSITION as u8]);
        assert_eq!(rip_target(PLAYER_WORLD_POS, 0x24, 0x28), rva(POSITION_UNPACK));
        assert_eq!(ENTITY_POSITION, ENTITY_FORWARD + 0x20);
        for g in [GAMEPLAY_DIRECTOR_GLOBAL, FOLLOW_PED_GLOBAL, SCRIPT_FOLLOW_PED_GLOBAL, SWITCH_CAMERA_GLOBAL, DOMINANT_DIRECTOR_GLOBAL] {
            assert!((DATA_SECTION..DATA_SECTION + DATA_SECTION_SIZE).contains(&g), "{g:#x}");
        }
    }

    #[test]
    fn a_packed_position_adds_its_tiles() {
        let mut raw = [0u8; 16];
        raw[..4].copy_from_slice(&1.5f32.to_le_bytes());
        raw[4..8].copy_from_slice(&(-2.0f32).to_le_bytes());
        raw[8..12].copy_from_slice(&30.25f32.to_le_bytes());
        raw[12..14].copy_from_slice(&3i16.to_le_bytes());
        raw[14..16].copy_from_slice(&(-4i16).to_le_bytes());
        assert_eq!(unpack_position(&raw), [97.5, -130.0, 30.25]);
    }

    #[test]
    fn the_code_says_where_a_models_outfits_lie() {
        let at = |name: &str| TABLES[0].code.iter().find(|c| c.name == name).unwrap().bytes();
        // The table: `mov rdi, [rip + ..]` at +0x7, the map; `call` the model lookup at +0x29.
        let table = at(MODEL_OUTFIT_TABLE);
        assert_eq!(table[7..10], [0x48, 0x8B, 0x3D]);
        assert_eq!(rip_target(MODEL_OUTFIT_TABLE, 0x0A, 0x0E), MODEL_OUTFIT_MAP_GLOBAL);
        assert_eq!(table[0x29], 0xE8);
        assert_eq!(rip_target(MODEL_OUTFIT_TABLE, 0x2A, 0x2E), 0xB_F810);
        // ... a ped's model only (`byte [rax + 0x99] & 7 == 6`), then its key at +0x21c.
        assert_eq!(table[0x37..0x43], [0x8A, 0x88, MODEL_INFO_TYPE as u8, 0, 0, 0, 0x80, 0xE1, MODEL_TYPE_MASK, 0x80, 0xF9, MODEL_TYPE_PED]);
        assert_eq!(table[0x51..0x57], [&[0x8B, 0x80][..], &(MODEL_INFO_OUTFIT_KEY as u32).to_le_bytes()].concat());
        // The id: [8..12] = 00 00 03 ff and the hash at [0] first (`mov rax, 0xff03000000000000`,
        // `mov [rcx], r8d`, `mov [rcx + 4], rax`); none for hash 0.
        let id = at(MODEL_OUTFIT_ID);
        assert_eq!(id[8..0x19], [0x48, 0xB8, 0, 0, 0, 0, 0, 0, 0x03, 0xFF, 0x44, 0x89, 0x01, 0x48, 0x89, 0x41, 0x04]);
        // The model looked up (`call` at +0x26), its info's hash and clothing set passed on.
        assert_eq!(id[0x26], 0xE8);
        assert_eq!(rip_target(MODEL_OUTFIT_ID, 0x27, 0x2B), 0xB_F810);
        assert_eq!(id[0x30..0x3A], [&[0x4C, 0x8B, 0x40, MODEL_INFO_HASH as u8, 0x8B, 0x90][..], &(MODEL_INFO_CLOTHING_SET as u32).to_le_bytes()].concat());
        // Then the model's part of the id (+0x3d), the check against its table (+0x45), or the id made none (+0x4f).
        assert_eq!(rip_target(MODEL_OUTFIT_ID, 0x3E, 0x42), 0x279_4750);
        assert_eq!(rip_target(MODEL_OUTFIT_ID, 0x46, 0x4A), 0x7A_0E70);
        assert_eq!(rip_target(MODEL_OUTFIT_ID, 0x50, 0x54), 0x51E_8820);
        assert!(id.ends_with(&[0x48, 0x89, 0xF0, 0x48, 0x83, 0xC4, 0x20, 0x5E, 0xC3]), "the id returned");
        // The clothing bucket reads the same set.
        assert!(at(PED_CLOTHING_BUCKET).windows(6).any(|w| w == [&[0x81, 0xB8][..], &(MODEL_INFO_CLOTHING_SET as u32).to_le_bytes()].concat()));
    }

    #[test]
    fn a_rewritten_tls_load_is_the_same_code() {
        // mov rax, gs:[0x58] ; mov rax, [rax]
        let file = [0x65, 0x48, 0x8B, 0x04, 0x25, 0x58, 0, 0, 0, 0x48, 0x8B, 0x00];
        let loader = [0xE8, 1, 2, 3, 4, 0x0F, 0x1F, 0x40, 0x00, 0x48, 0x8B, 0x00];
        assert!(same_code(&file, &file));
        assert!(same_code(&loader, &file));
        let mut other = loader;
        other[10] = 0x8D;
        assert!(!same_code(&other, &file));
        assert_eq!(first_difference(&other, &file), Some(10));
        assert!(!same_code(&loader[..11], &file));
        // A call where no TLS load was is no load.
        let plain = [0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90];
        assert!(!same_code(&loader[..9], &plain));
    }

    #[test]
    fn verify_code_names_the_first_difference() {
        let c = Code { name: "X", rva: 4, hex: "56574883" };
        let image = [0u8, 0, 0, 0, 0x56, 0x57, 0x48, 0x83, 0];
        let read = |rva: usize, len: usize| image.get(rva..rva + len);
        assert_eq!(verify_code(&c, &read), Ok(()));
        let mut moved = image;
        moved[6] = 0;
        let read = |rva: usize, len: usize| moved.get(rva..rva + len);
        assert_eq!(verify_code(&c, &read), Err(crate::commands::Mismatch::Code { name: "X", rva: 4, at: 2 }));
        let far = Code { rva: 8, ..c };
        assert_eq!(verify_code(&far, &read), Err(crate::commands::Mismatch::OutOfImage { name: "X", rva: 8 }));
        assert_eq!(verify_code(&Code { hex: "5", ..c }, &read), Err(crate::commands::Mismatch::BadEntry { name: "X" }));
    }

    #[test]
    fn the_code_says_where_the_vehicle_list_lies() {
        let at = |name: &str| TABLES[0].code.iter().find(|c| c.name == name).unwrap().bytes();
        let has = |name: &str, bytes: &[u8]| at(name).windows(bytes.len()).any(|w| w == bytes);
        // `mov rdx, [rip + ..]` at +0x1: the store; `mov r8, [rip + ..]` at +0x3a and +0x73: the pool.
        assert_eq!(rip_target(VEHICLE_METADATA, 0x4, 0x8), VEHICLE_STORE_GLOBAL);
        assert_eq!(rip_target(VEHICLE_METADATA, 0x3D, 0x41), METADATA_POOL_GLOBAL);
        assert_eq!(rip_target(VEHICLE_METADATA, 0x76, 0x7A), METADATA_POOL_GLOBAL);
        // The count at +0x14, the offsets at +0x18, the model at +0x20, the valid byte at +0x19.
        assert!(has(VEHICLE_METADATA, &[0x8B, 0x42, STORE_COUNT as u8]));
        assert!(has(VEHICLE_METADATA, &[0x48, 0x8B, 0x52, STORE_OFFSETS as u8]));
        assert!(has(VEHICLE_METADATA, &[0x49, 0x39, 0x4B, METADATA_MODEL as u8]));
        assert!(has(VEHICLE_METADATA, &[0x41, 0x80, 0x7A, METADATA_VALID as u8, 0x01]));
        // Both readings of a model info look the model up first (`call` to the lookup).
        for (name, call_at) in [(VEHICLE_CLASS_OF_MODEL, 0x17), (VEHICLE_NAME_OF_MODEL, 0x13)] {
            assert_eq!(at(name)[call_at], 0xE8, "{name}");
            assert_eq!(rip_target(name, call_at + 1, call_at + 5), 0xB_F810, "{name}");
        }
        // The class: `movzx esi, byte [rax + 0x3da]`, `and esi, 0x1f`, after the index's check against none.
        assert!(has(VEHICLE_CLASS_OF_MODEL, &[0x0F, 0xB6, 0xB0, 0xDA, 0x03, 0, 0]));
        assert!(has(VEHICLE_CLASS_OF_MODEL, &[0x83, 0xE6, VEHICLE_CLASS_MASK]));
        assert!(has(VEHICLE_CLASS_OF_MODEL, &NO_MODEL.to_le_bytes()));
        assert_eq!(u16::from_le_bytes([0xDA, 0x03]) as usize, MODEL_INFO_CLASS);
        // The name: the type `byte [rax + 0x99] & 7 == 5`, then `mov edi, [rax + 0x118]`.
        assert!(has(VEHICLE_NAME_OF_MODEL, &[0x8A, 0x88, MODEL_INFO_TYPE as u8, 0, 0, 0]));
        assert!(has(VEHICLE_NAME_OF_MODEL, &[0x80, 0xE1, MODEL_TYPE_MASK, 0x80, 0xF9, MODEL_TYPE_VEHICLE]));
        assert!(has(VEHICLE_NAME_OF_MODEL, &[0x8B, 0xB8, 0x18, 0x01, 0, 0]));
        assert_eq!(u16::from_le_bytes([0x18, 0x01]) as usize, MODEL_INFO_NAME);
        // The text: (hash, 0) passed on with a "none" key under it.
        assert!(has(LOCALIZED_TEXT, &[0x48, 0xB8, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]));
    }

    #[test]
    fn the_code_says_where_the_waypoint_lies() {
        let at = |name: &str| TABLES[0].code.iter().find(|c| c.name == name).unwrap().bytes();
        // The getter: `mov rax, [rip + ..]; ret`.
        assert_eq!(at(WAYPOINT_GET)[..3], [0x48, 0x8B, 0x05]);
        assert_eq!(at(WAYPOINT_GET)[7], 0xC3);
        assert_eq!(rip_target(WAYPOINT_GET, 3, 7), WAYPOINT_GLOBAL);
        // Set: `cmp qword [rcx + 8], 0; setne al; or al, [rcx + 0x2e]; ret`.
        assert_eq!(at(WAYPOINT_ACTIVE)[..12], [0x48, 0x83, 0x79, WAYPOINT_BLIP as u8, 0, 0x0F, 0x95, 0xC0, 0x0A, 0x41, WAYPOINT_KEPT as u8, 0xC3]);
        // The setter reads the blip at +8 and ends with `vmovsd [rsi + 0x14], xmm7`
        // (x and y at once; rsi is its first argument, `mov rsi, rcx`).
        let set = at(WAYPOINT_SET);
        assert_eq!(set[0x18..0x1C], [0x48, 0x8B, 0x41, WAYPOINT_BLIP as u8]);
        assert_eq!(set[0x1F..0x22], [0x48, 0x89, 0xCE]);
        assert!(set.ends_with(&[0xC5, 0xFB, 0x11, 0x7E, WAYPOINT_X as u8]));
        assert_eq!(WAYPOINT_Y, WAYPOINT_X + 4);
        // The start: `lea r8, [rdi + 0x89fb0]`, later `mov [rip + ..], r8` into the global.
        let start = at(SYSTEMS_WAYPOINT);
        assert_eq!(start[7..10], [0x4C, 0x8D, 0x87]);
        assert_eq!(u32::from_le_bytes(start[10..14].try_into().unwrap()) as usize, WAYPOINT_IN_SYSTEMS);
        assert_eq!(start[0x3F..0x42], [0x4C, 0x89, 0x05]);
        assert_eq!(rip_target(SYSTEMS_WAYPOINT, 0x42, 0x46), WAYPOINT_GLOBAL);
        const { assert!(WAYPOINT_IN_SYSTEMS < SYSTEMS_SIZE && 0xA_0AC0 < SYSTEMS_SIZE) };
    }

    #[test]
    fn the_code_says_where_the_toast_and_its_fields_lie() {
        let at = |name: &str| TABLES[0].code.iter().find(|c| c.name == name).unwrap().bytes();
        let has = |name: &str, bytes: &[u8]| at(name).windows(bytes.len()).any(|w| w == bytes);
        // The getter: `mov rax, [rip + ..]; ret`, the feed.
        assert_eq!(at(FEED_GET)[..3], [0x48, 0x8B, 0x05]);
        assert_eq!(at(FEED_GET)[7], 0xC3);
        assert_eq!(rip_target(FEED_GET, 3, 7), FEED_GLOBAL);
        // The init: kind 0xC for its base (`mov edx, 0xc`), the picture slot
        // (`lea rcx, [rsi + 0x58]`), the title and the text emptied.
        assert!(has(TOAST_INIT, &[0xBA, 0x0C, 0, 0, 0]));
        assert!(has(TOAST_INIT, &[0x48, 0x8D, 0x4E, TOAST_PICTURE as u8]));
        assert!(has(TOAST_INIT, &[&[0x48, 0xC7, 0x86][..], &(TOAST_TITLE as u32).to_le_bytes(), &[0, 0, 0, 0]].concat()));
        assert!(has(TOAST_INIT, &[&[0xC5, 0xF8, 0x11, 0x86][..], &(TOAST_TEXT as u32).to_le_bytes()].concat()));
        // The post: its copy of `TOAST_SIZE` bytes (`mov ecx, 0xc8`), the
        // texts read from the title's and the text's slots.
        assert!(has(TOAST_POST, &[&[0xB9][..], &(TOAST_SIZE as u32).to_le_bytes()].concat()));
        assert!(has(TOAST_POST, &[&[0x48, 0x8B, 0x8F][..], &(TOAST_TITLE as u32).to_le_bytes()].concat()));
        assert!(has(TOAST_POST, &[&[0x48, 0x8B, 0x8F][..], &(TOAST_TEXT as u32).to_le_bytes()].concat()));
        // The destructor frees both texts; the memory only with its flag.
        assert!(has(TOAST_DROP, &[&[0x48, 0x8B, 0x89][..], &(TOAST_TEXT as u32).to_le_bytes()].concat()));
        assert!(has(TOAST_DROP, &[&[0x48, 0x8B, 0x8E][..], &(TOAST_TITLE as u32).to_le_bytes()].concat()));
        assert!(has(TOAST_DROP, &[0x85, 0xFF, 0x74]));
        // The text set: the copy, then stored only into an empty slot.
        assert!(has(TOAST_TEXT_SET, &[0xBA, 0xFF, 0xFF, 0xFF, 0xFF]));
        assert!(TOAST_SECONDS < TOAST_PICTURE && TOAST_TEXT + 8 <= TOAST_SIZE);
    }

    /// With the executable: `.data` is where its section table says.
    #[test]
    fn the_data_section_is_the_executables_when_one_is_given() {
        let Some(path) = std::env::var_os("PALMLINE_TEST_GAME_EXE") else { return };
        let file = std::fs::read(path).expect("the executable reads");
        let u16_at = |at: usize| u16::from_le_bytes([file[at], file[at + 1]]) as usize;
        let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let pe = u32_at(0x3C);
        let sections = pe + 24 + u16_at(pe + 20);
        let data = (0..u16_at(pe + 6)).map(|i| sections + i * 40).find(|&s| &file[s..s + 8] == b".data\0\0\0").expect("a .data section");
        assert_eq!((u32_at(data + 12), u32_at(data + 8)), (DATA_SECTION, DATA_SECTION_SIZE));
        const { assert!(WAYPOINT_GLOBAL >= DATA_SECTION && WAYPOINT_GLOBAL < DATA_SECTION + DATA_SECTION_SIZE) };
    }

    /// Build 1.0.2.1's executable as `PALMLINE_TEST_GAME_EXE` names it
    /// (read only, never written): `read(rva, len)` of its sections; `None`
    /// without the variable.
    fn executable() -> Option<impl Fn(usize, usize) -> Option<Vec<u8>>> {
        let path = std::env::var_os("PALMLINE_TEST_GAME_EXE")?;
        let file = std::fs::read(path).expect("the executable reads");
        let u16_at = |at: usize| u16::from_le_bytes([file[at], file[at + 1]]) as usize;
        let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let pe = u32_at(0x3C);
        let sections = pe + 24 + u16_at(pe + 20);
        let headers: Vec<(usize, usize, usize)> =
            (0..u16_at(pe + 6)).map(|i| sections + i * 40).map(|s| (u32_at(s + 12), u32_at(s + 16), u32_at(s + 20))).collect();
        Some(move |rva: usize, len: usize| -> Option<Vec<u8>> {
            let &(va, _, raw) = headers.iter().find(|&&(va, size, _)| rva >= va && rva + len <= va + size)?;
            file.get(raw + rva - va..raw + rva - va + len).map(<[u8]>::to_vec)
        })
    }

    /// With `PALMLINE_TEST_GAME_EXE` naming build 1.0.2.1's executable (read
    /// only, never written): every entry against its bytes in the file.
    #[test]
    fn the_table_matches_the_executable_when_one_is_given() {
        let Some(read) = executable() else { return };
        for c in TABLES[0].code {
            let live = read(c.rva, c.hex.len() / 2);
            let read = |_: usize, _: usize| live.as_deref();
            assert_eq!(verify_code(c, &read), Ok(()), "{}", c.name);
        }
    }

    /// With the executable: the vehicle list's globals are where the file's
    /// own code reads them (its bytes decoded, not the table's), and the
    /// model info's class and name are read at the offsets the trainer reads.
    #[test]
    fn the_vehicle_list_globals_are_the_executables_when_one_is_given() {
        let Some(read) = executable() else { return };
        let target = |rva: usize, at: usize, end: usize| {
            let b = read(rva + at, 4).expect("in the image");
            (rva as i64 + end as i64 + i64::from(i32::from_le_bytes(b.try_into().unwrap()))) as usize
        };
        // mov rdx, [rip + ..] (48 8b 15) and mov r8, [rip + ..] (4c 8b 05).
        assert_eq!(read(0xC_6701, 3).unwrap(), [0x48, 0x8B, 0x15]);
        assert_eq!(target(0xC_6700, 0x4, 0x8), VEHICLE_STORE_GLOBAL);
        assert_eq!(read(0xC_673A, 3).unwrap(), [0x4C, 0x8B, 0x05]);
        assert_eq!(target(0xC_6700, 0x3D, 0x41), METADATA_POOL_GLOBAL);
        assert_eq!(read(0xC_6773, 3).unwrap(), [0x4C, 0x8B, 0x05]);
        assert_eq!(target(0xC_6700, 0x76, 0x7A), METADATA_POOL_GLOBAL);
        // The class and name readers call the model lookup and read +0x3da and +0x118.
        assert_eq!(target(0x4AA_C230, 0x18, 0x1C), 0xB_F810);
        assert_eq!(read(0x4AA_C25D, 7).unwrap(), [0x0F, 0xB6, 0xB0, 0xDA, 0x03, 0, 0]);
        assert_eq!(target(0x4AB_2A70, 0x14, 0x18), 0xB_F810);
        assert_eq!(read(0x4AB_2A9B, 6).unwrap(), [0x8B, 0xB8, 0x18, 0x01, 0, 0]);
    }
}
