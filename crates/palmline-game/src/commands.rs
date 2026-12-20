//! The title's script commands the mod host may call, per build: where each
//! one's handler lies and the bytes that prove it is that command.
//!
//! The title's scripts reach the game through commands, each a handler
//! `void handler(Ctx*)` named by a 64-bit hash. Every handler starts by
//! checking the argument count in its context; a negative count makes it
//! store its own hash in the argument buffer, with a `movabs rcx, <hash>`
//! a few bytes on. That instruction is the proof: a table entry holds the
//! handler's first bytes and the place of its `movabs`, and [`verify`]
//! compares both, with the hash, before anything is called. A build whose
//! bytes differ gets no command at all, said in one log line by the caller.
//!
//! Where build 1.0.2.1's hashes come from is said per command: from
//! GPL-3.0 projects that name them (credited in NOTICE.md), or read by us
//! from the executable. Every handler, entry and `movabs` place was then
//! found again in the executable's bytes by its hash, the way the title's
//! handlers carry it.
//!
//! "Verified" here means those bytes: the hash is that handler's. What a
//! command does is its source's reading, or ours; the commands marked
//! "not yet called in game" have not been called by Palmline in the game.
//!
//! How a handler is called (the context's layout, the argument slots) is
//! `palmline_modhost::command`'s; this module holds only facts and the check.

/// One script command of one build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    /// The command's name, for the log.
    pub name: &'static str,
    /// The hash the title's scripts name it by.
    pub hash: u64,
    /// The handler's offset in the image.
    pub handler: usize,
    /// The handler's first bytes.
    pub entry: &'static [u8],
    /// Offset in the image of the handler's `movabs rcx, <hash>`.
    pub id: usize,
}

impl Command {
    /// The ten bytes of `movabs rcx, <hash>`.
    pub fn id_bytes(&self) -> [u8; 10] {
        let mut out = [0u8; 10];
        out[0] = 0x48;
        out[1] = 0xB9;
        out[2..].copy_from_slice(&self.hash.to_le_bytes());
        out
    }
}

/// One of the title's internal functions (not a script command) that
/// Palmline calls, with the bytes that prove it is that function: its first
/// bytes, and a call of it in the title's own code that passes a known
/// argument (`movabs rcx, <arg>` then `call rel32` to it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Function {
    pub name: &'static str,
    /// The function's offset in the image.
    pub rva: usize,
    /// Its first bytes.
    pub entry: &'static [u8],
    /// Offset in the image of a `call rel32` (`E8`) whose target is [`Function::rva`].
    pub call_site: usize,
    /// The argument that call passes: the `movabs rcx, <arg>` just before it.
    pub call_arg: u64,
}

impl Function {
    /// The fifteen bytes at `call_site - 10`: `movabs rcx, <arg>`, then the call.
    pub fn call_bytes(&self) -> [u8; 15] {
        let mut out = [0u8; 15];
        out[0] = 0x48;
        out[1] = 0xB9;
        out[2..10].copy_from_slice(&self.call_arg.to_le_bytes());
        out[10] = 0xE8;
        let rel = (self.rva as i64 - (self.call_site as i64 + 5)) as i32;
        out[11..].copy_from_slice(&rel.to_le_bytes());
        out
    }
}

/// The commands of one build.
#[derive(Debug, Clone, Copy)]
pub struct Commands {
    /// BLAKE3 of the original executable, hex.
    pub blake3: &'static str,
    /// The commands mods and Palmline's own features may call: checked all or none.
    pub list: &'static [Command],
    /// Commands whose reading is not sure yet, or that take pointers (their
    /// bytes are checked as the list's, one by one): only Palmline's own
    /// developer probes (`PALMLINE_TRAINER_PROBE`, `PALMLINE_MP_PROBE`) and
    /// the multiplayer game side call them; never mods, never the menu.
    pub candidates: &'static [Command],
    /// Internal functions, each checked by its bytes before it is called.
    pub functions: &'static [Function],
    /// Offset in the image of the global that holds the player's current
    /// vehicle (zero on foot); the probe only reads it.
    pub player_vehicle_global: Option<usize>,
}

// The names are the older title's for what each command was read to do; this title
// names none of them. "El1xr" is kylepelham/El1xr at cdf6cdf5,
// `third_party/victory/crates/victory-gpu/src/modmenu/`; "triumph" is
// jleybourne/triumph-rebuild at a947376, `crates/devmenu/src/native.rs`
// and `docs/research/devmenu.md`; "mandy" is ProjectLeonida-mandy at
// aa918e5d9f (`docs/character_models.md`, `docs/world_names.md`,
// `docs/mod-menu.md`, `d3d12/crates/leonida-loader/src/game_actions.rs`).
// All GPL-3.0. "Own" is our reading of the executable, read only.
//
// Model hashes are `crate::models::model_hash` of the model's name.

/// `() -> handle`: the local player's ped, a 16-byte handle in two result
/// slots (all zero while there is none). Source: El1xr `model.rs`
/// (`NATIVE_PLAYER_PED_ID`). Called in game (`PALMLINE_MOD_TICK`).
pub const PLAYER_PED_ID: u64 = 0x6471_F11F_F69D_8A77;
/// `(handle entity, bool) -> vec3`: an entity's position in the world, in
/// two result slots (`x, y` and `z`). The flag picks the entity itself over
/// its ped facade; pass false. Source: El1xr `model.rs`
/// (`NATIVE_GET_ENTITY_COORDS`) and triumph (`known::GET_ENTITY_COORDS`,
/// the same handler). Called in game.
pub const GET_ENTITY_COORDS: u64 = 0x6C66_0BB2_5792_A0F9;
/// `() -> i32`: the hour of the game's clock. Source: El1xr `model.rs`
/// (`NATIVE_CLOCK_HOURS`). Called in game.
pub const GET_CLOCK_HOURS: u64 = 0x3D4E_6E66_37D3_0DF7;
/// `() -> i32`: the minute of the game's clock. Source: El1xr `model.rs`
/// (`NATIVE_CLOCK_MINUTES`). Not yet called in game by Palmline.
pub const GET_CLOCK_MINUTES: u64 = 0x47DC_2440_B1E9_DDCE;
/// `(i32 hour, i32 minute, i32 second, bool)`: sets the game's clock. Pass
/// false for the flag (El1xr: it first runs a step of its own, unknown).
/// Source: El1xr `model.rs` (`NATIVE_SET_CLOCK_TIME`). Not yet confirmed in
/// game by Palmline (`PALMLINE_MOD_TICK=write`).
pub const SET_CLOCK_TIME: u64 = 0x04D2_1127_C5AD_3A60;
/// `(bool)`: the clock-pause flag (the older title's `PAUSE_CLOCK`-like). It stores
/// the bool in one global byte, which [`IS_CLOCK_PAUSED`] reads back, and
/// in bit 1 of a flags byte of the clock's owner. Whether the clock then
/// stands still is El1xr's reading, which its own finder was written to
/// prove in game: it pauses the time of day at most, never the world.
/// Source: El1xr `clock.rs` (`PAUSE`). Not yet called in game.
pub const PAUSE_CLOCK: u64 = 0x6D40_C881_B2E5_A6F3;
/// `() -> bool`: reads the byte [`PAUSE_CLOCK`] sets. Source: El1xr
/// `clock.rs` (`PAUSE`). The NativeDB guesses IS_CINEMATIC_IDLE_CAM_RENDERING
/// (inferred-medium); own reading 2026-12-12: the getter's inner function
/// (0x3CE13C0) returns the global byte at 0x92E0031, which is exactly the
/// byte PAUSE_CLOCK's inner function (0x29974E0) writes. Not yet called in
/// game.
pub const IS_CLOCK_PAUSED: u64 = 0xE140_157F_368C_1995;
/// `(handle entity) -> i32`: an entity's health (for a ped `(1 - damage) *
/// max`, El1xr). Source: El1xr `stats.rs` (`NATIVE_HEALTH`), read in game by
/// El1xr. Not yet called in game by Palmline.
pub const GET_ENTITY_HEALTH: u64 = 0x158C_3F08_7DC9_7878;
/// `(handle entity) -> i32`: an entity's most health. Source: El1xr
/// `stats.rs` (`NATIVE_MAX_HEALTH`). Not yet called in game by Palmline.
pub const GET_ENTITY_MAX_HEALTH: u64 = 0x92E8_F3C3_EA28_A89F;
/// `(handle entity, vec3, bool, bool, bool, f32)`: moves an entity to a
/// place (the older title's `SET_ENTITY_COORDS`-like): the handle in slots 0-1, the
/// place in 2-3, three flags in 4-6 and a float in 7; pass zeros. Read by us
/// from the executable: the command checks that `x` and `y` are in the
/// world's range, takes the entity, and hands the place to the ped's, the
/// vehicle's or the object's own move by the entity's type (the ped's after
/// comparing it with where the ped stands). El1xr lists it among its
/// teleport candidates (`candidates.rs`, `TELEPORT`). Not yet called in game.
pub const SET_ENTITY_COORDS: u64 = 0x53E2_5C7A_DC65_CCAE;
/// `(f32 scale)`: the scripts' time-scale request (the older title's
/// `SET_TIME_SCALE`-like). Read by us from the executable: unless a global
/// lock flag is set, it stores the value in one of seven request slots and
/// sets the effective scale to the least of the seven (the most under a
/// mode flag); some thirty places of the game read that effective scale,
/// several multiplying a time step by it. 1.0 is normal speed. Whether 0.0
/// stops the world (a pause behind a menu) is to be checked in game.
/// Not yet called in game.
pub const SET_TIME_SCALE: u64 = 0xAF7A_B7A9_697D_509F;
/// `(u64 model)`: asks the streaming for a model (and, for a vehicle, the
/// model it depends on) and keeps it asked for in the scripts' request
/// table until [`SET_MODEL_AS_NO_LONGER_NEEDED`]. Own reading of handler
/// 0x4461060: its inner function (0x19477F0, a second flag 0) builds a
/// streaming request for the model's index, recurses into a vehicle's
/// dependent model and adds the request to the script's resource list. The
/// ScriptHook VI NativeDB (CC BY 4.0) names it the same.
///
/// Until 2026-12-12 this constant held 0xD742B065B5269106, which is the
/// release below: the names were swapped, so every "request" let go of the
/// model instead (the MP puppet's character model, the trainer's spawn).
pub const REQUEST_MODEL: u64 = 0x9DB9_03CF_05D7_01C5;
/// `(u64 model)`: lets go of a [`REQUEST_MODEL`]. Own reading of handler
/// 0x4460770: its inner function (0x4482280) looks the model up in the
/// script's request map (a hash map keyed by the model hash) and marks its
/// entries released, after the same recursion into a vehicle's dependent
/// model. The NativeDB names it the same.
pub const SET_MODEL_AS_NO_LONGER_NEEDED: u64 = 0xD742_B065_B526_9106;
/// `(u64 model) -> bool`: whether a model is loaded. Own reading of handler
/// 0x44695E0: its inner function (0x1B95E00) takes the model's streaming
/// state, for a vehicle also its dependent model's. The NativeDB
/// (corroborated) names it the same. Use this, not the candidate
/// [`HAS_MODEL_LOADED_A`], which says 1 as soon as the model has an index.
pub const HAS_MODEL_LOADED: u64 = 0x622A_2E49_ED7C_4747;
/// `(u64 model) -> bool`: whether the model is a vehicle's (its model
/// info's type 5). Own reading. Not yet called in game.
pub const IS_MODEL_A_VEHICLE: u64 = 0xD218_24F5_CAB0_9D98;
/// `(u64 model) -> bool`: whether the model is a ped's (type 6). Own
/// reading. Not yet called in game.
pub const IS_MODEL_A_PED: u64 = 0x292E_8225_3C0F_6216;
/// `(handle entity, f32 radians)`: turns an entity; the angle is wrapped
/// into (-pi, pi]. Own reading; El1xr lists it among float setters
/// (`candidates.rs`). Not yet called in game.
pub const SET_ENTITY_HEADING: u64 = 0xBA3B_9AE4_30D4_63F9;
/// `(handle entity) -> f32`: where an entity faces, radians in [0, 2pi).
/// Own reading (it stands among the entity getters, beside
/// [`GET_ENTITY_COORDS`] and [`GET_ENTITY_HEALTH`]). Not yet called in game.
pub const GET_ENTITY_HEADING: u64 = 0x91D0_AAF8_3DCF_226A;
/// `(handle entity) -> f32`: how fast an entity moves, metres a second
/// (VISE's `ENTITY::GET_ENTITY_SPEED`; the trainer probe's `drive` step).
pub const GET_ENTITY_SPEED: u64 = 0x5ACC_207E_0494_5AEF;
/// `(handle ped, bool) -> handle`: the vehicle the ped is in or getting
/// into, none as 0 (VISE's `PED::GET_VEHICLE_PED_IS_USING`; the trainer
/// probe's `drive` step).
pub const GET_VEHICLE_PED_IS_USING: u64 = 0xE5D1_5782_9F6B_52FE;
/// `(handle vehicle) -> bool`: the vehicle's handbrake is on, by the
/// player's input or by a script (VISE's `VEHICLE::_IS_VEHICLE_HANDBRAKE_ON`;
/// the trainer probe's `drive` step).
pub const IS_VEHICLE_HANDBRAKE_ON: u64 = 0x2BDA_CD95_9D42_23F0;
/// `(i32 control, u32 input) -> f32`: how far the title's input `input`
/// is pressed for the player's controls (0), 0 where a script disabled it
/// (VISE's `PAD::GET_CONTROL_NORMAL`; the trainer probe's `drive` step).
pub const GET_CONTROL_NORMAL: u64 = 0xACD8_4A9C_13C3_6472;
/// `(handle ped, i32 level)`: 0 clears the ped's wanted level (the inner
/// function 0x2367480 takes its own clear path for 0); a level above the
/// current one raises it (the NativeDB names it VI_RAISE_PLAYER_WANTED_LEVEL;
/// what a lower level above 0 does is not read). It takes the ped, not a
/// player id. Own reading (checked again 2026-12-12); mandy's mod menu
/// (`game_actions.rs`) calls the same inner function.
pub const SET_WANTED_LEVEL: u64 = 0x88C9_7E5E_37D8_2C5F;
/// `(handle ped) -> i32`: a ped's wanted level. Own reading. Not yet called
/// in game.
pub const GET_WANTED_LEVEL: u64 = 0xF674_0262_543A_CD06;

// Candidates (`Commands::candidates`), named by what they may be.

/// `(u64 model) -> bool`, own reading, low-medium.
pub const HAS_MODEL_LOADED_A: u64 = 0xF305_9961_D8B1_1E46;
/// `(u64 model, ?, ?) -> bool`, own reading, low.
pub const HAS_MODEL_LOADED_B: u64 = 0x8D3B_F924_9A71_45EE;
/// `(u64 model) -> bool`, own reading, medium.
pub const IS_MODEL_VALID: u64 = 0xF848_F103_C6D3_7271;
/// `(struct of 12 slots, u64, i32) -> u64 token`, own reading, medium-low.
pub const CREATE_VEHICLE: u64 = 0xE964_9529_58DE_F7B3;
/// `(handle ped, handle vehicle, i32 seat)`, -1 the driver; own reading, medium.
pub const SET_PED_INTO_VEHICLE: u64 = 0x4259_BC14_8557_FDF6;
/// The same shape, perhaps a task's form; own reading, medium-low.
pub const SET_PED_INTO_VEHICLE_ALT: u64 = 0xEE3A_097B_6582_F6EB;
/// `(player or ped, bool)`: El1xr's invincibility candidates (`god.rs`), low.
pub const GOD_MODE_CANDIDATES: &[u64] = &[
    0x33C1_2DA8_7A6E_1196,
    0xF646_A451_0EBC_893F,
    0xFC2F_B742_A0E6_A6F3,
    0x080F_FE81_EDA3_499E,
    0xE640_2D98_5973_A366,
    0x1F25_C3E7_BBDD_3228,
    0x9E14_7BC5_472B_7FB4,
    0xC77B_034A_D5AF_FB48,
    0xA029_F630_0779_6864,
    0x8157_FC4F_AB4E_F884,
    0x7C0C_547C_04BD_E545,
    0x109F_8E3B_535B_A223,
    0x7FB3_84F8_DD8F_14DF,
    0x7E33_202D_1FBB_8210,
    0x4C0C_8FDC_2397_7D64,
];
/// `() -> 16 bytes` (a handle or a vector): own reading; among them the
/// waypoint's place, to be told apart by a map marker. The two marked
/// "vehicle" read the player's ped and may give its vehicle.
pub const VECTOR_GETTER_CANDIDATES: &[u64] = &[
    0xA411_D12C_1B51_6328,
    0xF467_A691_A6AC_DFDF,
    0x13D4_BE90_ACAD_1FDA,
    0x96B4_308C_DB2A_FE46,
    0xA651_9DD0_7680_0888,
    0xA7C8_BB82_E66E_A20D,
    0x3C08_78C4_D64C_F2F8,
    0xDA47_D31E_9BE2_9968,
    VEHICLE_OF_PLAYER_CANDIDATES[0],
    0x5C2C_B31B_3FF3_4ADB,
    0xD178_99AA_468E_B30F,
    VEHICLE_OF_PLAYER_CANDIDATES[1],
    0xF011_E5C2_6FC8_F141,
    0x23E1_FA79_0505_58B9,
    0x1BA2_B343_6D1E_15B6,
    0x9E92_2CE0_1563_A2C8,
];
/// The vector getters that read the player's ped (own reading).
pub const VEHICLE_OF_PLAYER_CANDIDATES: [u64; 2] = [0xF4F4_E615_D069_188D, 0x4696_A1E6_56B0_C1F5];
/// Commands that reach the game's downward ground probe (own reading); shapes unclear.
pub const GROUND_Z_CANDIDATES: &[u64] = &[0xFBAF_C777_947C_9E81, 0x1588_2A4E_C477_D569, 0x75BE_6635_49E3_7178];

// Multiplayer (`apps/palmline/src/mp`), candidates too: never in the
// handshake probe unless said, as a negative count stores the hash in slot 0
// and then runs the body with it, which those taking a pointer, a weather
// hash, a handle or a key would use.

/// `() -> i32`: the second of the game's clock. Own reading: the only
/// `() -> int` handler that reads the clock's third field, beside
/// [`GET_CLOCK_HOURS`] and [`GET_CLOCK_MINUTES`]. Safe to handshake. Not yet
/// called in game.
pub const GET_CLOCK_SECONDS: u64 = 0x9D4A_0F7F_49EF_E541;
/// `(u32* from, u32* to, f32* mix)`: the weather now, as the hashes of the
/// two weathers the sky blends and how far (0 to 1); three **pointers**,
/// written before it returns. Own reading. Never handshake it (the hash
/// becomes a pointer). Not yet called in game.
pub const GET_CURR_WEATHER_STATE: u64 = 0xCBD0_EB0D_F539_864D;
/// `(u32 from, u32 to, f32 mix, bool)`: sets the blend of two weathers.
/// Each hash is looked up in the game's weather table and an unknown one
/// becomes index -1, used unchecked: pass only hashes found in that table
/// (`title_code::WEATHER_FIND`). Own reading; El1xr names it among its
/// weather setters (`weather.rs`, `Layout::Pair`). Never handshake it. Not
/// yet called in game.
pub const SET_CURR_WEATHER_STATE: u64 = 0x5E21_92A2_05C1_C357;
/// `() -> u32`: the hash of the weather the sky blends to. El1xr
/// (`weather.rs`) and own reading. Safe to handshake. Not yet called in game.
pub const GET_NEXT_WEATHER: u64 = 0x09D5_557C_AEFD_E2C9;
/// `() -> u32`: the hash of the weather the sky blends from. El1xr and own
/// reading. Safe to handshake. Not yet called in game.
pub const GET_PREV_WEATHER: u64 = 0x4358_CD16_B414_BD51;
/// `(handle entity)`: deletes an entity (the older title's `DELETE_ENTITY`-like). Own
/// reading: by the entity's kind, a ped's path does nothing for a player's
/// ped. Never pass the player's ped. Not yet called in game.
pub const DELETE_ENTITY: u64 = 0x18DF_83E9_A16B_15F6;
/// `(handle ped, vec3 place, f32 move blend ratio, f32)`: the ped goes to
/// the place on its own feet, walking (1.0), running (2.0) or sprinting (3.0),
/// by the game's path finding (the older title's `TASK_FOLLOW_NAV_MESH_TO_COORD`-like).
/// Own reading, medium-low: the handler builds a navigation target from the
/// place, a move of the ratio (beside it 0.5 and 5) and a task of kind 0xAC
/// from the task pool, and gives it to the ped as the other task commands
/// do; the last float is stored in the task (+0x2F4) and not read yet. Only
/// `PALMLINE_MP_PROBE`'s m8 `walk` calls it. Not yet called in game.
pub const TASK_GO_TO_PLACE: u64 = 0xE289_0029_CD45_BC3A;
/// `(handle ped, u32 motion state, bool, i32, bool) -> bool`:
/// `FORCE_PED_MOTION_STATE` (the ScriptHook VI NativeDB's name, CC BY 4.0,
/// "corroborated"; GotTwoApples' research table lists it too). Own reading
/// of the handler: under the script lock, the handle as a ped, then the
/// game's setter with slot 2 (the state's hash), slot 4 (1: the ped's
/// motion is also updated at once) and slot 5 as a bool; slot 3 is not
/// read. The setter refuses a hash its own check refuses (crouch and a few
/// others need a condition; walk, run, sprint and idle pass) and reads no
/// running script. Only `PALMLINE_MP_MOTION=1` calls it, for walking
/// puppets. Not yet called in game.
pub const FORCE_PED_MOTION_STATE: u64 = 0xB0A8_F235_0D76_9A2F;
/// Motion states for [`FORCE_PED_MOTION_STATE`]: the joaat of the older title's names
/// (`MotionState_Idle`, `_Walk`, `_Run`, `_Sprint`); each is a constant in
/// 30 to 60 places of build 1.0.2.1's code.
pub const MOTION_STATE_IDLE: u32 = 0x9072_A713;
pub const MOTION_STATE_WALK: u32 = 0xD827_C3DB;
pub const MOTION_STATE_RUN: u32 = 0xFFF7_E7A4;
pub const MOTION_STATE_SPRINT: u32 = 0xBD88_17DB;
/// `(handle entity, i32 alpha, bool)`: `SET_ENTITY_ALPHA`. Own reading of
/// its entity side (0x3C27EC0): it clears and sets bits of the entity's
/// flags at +0x34 (bit 25 when the alpha is 0), marks +0xE8 bit 6, then the
/// ped's or vehicle's own setter, which keeps "alpha under 255" as a
/// see-through bit. The ScriptHook VI NativeDB (CC BY 4.0) names this hash
/// so too. Until 2026-12-11 we took it for `SET_ENTITY_AS_MISSION_ENTITY`
/// and called it with alpha 0: the body swap's kept own ped went invisible,
/// and stayed so after the undo. Not called any more.
pub const SET_ENTITY_ALPHA: u64 = 0xE261_8458_F208_96D4;
/// `(handle entity)`: `RESET_ENTITY_ALPHA`, the reverse of
/// [`SET_ENTITY_ALPHA`]: its entity side (0x3C28C50) clears the same flag
/// bits and +0xE8 bit 6 (own reading; the NativeDB agrees). The body swap's
/// undo calls it on the own ped, which also mends a ped an older build made
/// see-through.
pub const RESET_ENTITY_ALPHA: u64 = 0xB886_2654_8BB4_610B;
/// Ped-creation candidates (own reading, low; none has the older title's shape),
/// best first: three of one family, `(u32 key, vec3, f32, bool x5, f32, u64,
/// u32) -> u64`, and one taking a 0x30-byte description `{u32, u32, vec,
/// vec}`, a u64 and a u32 -> u64. Only `PALMLINE_MP_PROBE` and
/// `PALMLINE_MP_CREATE` call one, one per run.
pub const CREATE_PED_CANDIDATES: [u64; 4] = [0xCF90_2F3C_2A90_438D, 0x0565_F19B_4871_29C6, 0x2871_A7B6_560A_108E, 0xDE51_9674_CF96_B70D];

// The trainer's true change of the player's model (`apps/palmline`
// `trainer/body.rs`), a candidate: only the trainer's own swap and its
// probe call it, never mods.

/// `(i32 player, handle ped, bool, bool, bool) -> bool`: the player becomes
/// that ped (the older title's `CHANGE_PLAYER_PED`-like, with a third flag). Own
/// reading: under the script lock (`title_code::SCRIPT_LOCK_GLOBAL`) it
/// takes player 0 only (the player's ped global, else nothing), the handle
/// as a ped (a type check), then the game's change of the player's ped
/// (`title_code::BODY`) with slots 3 and 4 as its two flags and slot 5 for
/// what happens to the old ped. True when the player's ped was changed.
/// The flags' meaning is not sure; the trainer passes all three false. Not
/// yet called in game.
pub const CHANGE_PLAYER_PED: u64 = 0x0AB7_68C9_0340_657C;

/// `fn(u64 model)`: the game's own vehicle-cheat spawn: the model's index,
/// a stream request, and if the model is in memory a vehicle made in front
/// of the player. It does not wait for the model: when it is not loaded
/// yet nothing is made (ask with [`REQUEST_MODEL`] first). The title's
/// vehicle cheats call it on the update thread with a model hash. Source:
/// mandy (the cheat table), confirmed by our reading. Not yet called in game.
pub const SPAWN_VEHICLE_HELPER: &str = "SPAWN_VEHICLE_HELPER";

/// The prologue and count check every listed handler of this shape starts with.
const E_56_57_28_28: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x28];
const E_56_57_28_32: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x32];
const E_56_57_28_37: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x37];
const E_56_57_28_2E: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x2E];
const E_56_57_48_4A: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x48, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x4A];
const E_56_57_48_44: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x48, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x44];
const E_56_57_53_30_37: &[u8] =
    &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x37];
const E_56_57_28_2B: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x2B];
const E_56_57_28_30: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x30];
const E_56_57_38_32: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x32];
const E_56_57_38_3D: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x3D];
const E_56_57_48_5B: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x48, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x5B];
/// Six pushes, a large frame, and the count check's `js rel32` to a tail 0xa6 bytes on.
const E_CREATE_PED_KEY: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x88, 0x00, 0x00, 0x00, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89,
    0xCE, 0x0F, 0x88, 0xA6, 0x00, 0x00, 0x00,
];

/// A candidate of the 1.0.2.1 table, by its hash, handler and `movabs` place.
const fn cand(name: &'static str, hash: u64, handler: usize, entry: &'static [u8], id: usize) -> Command {
    Command { name, hash, handler, entry, id }
}

const TABLES: &[Commands] = &[Commands {
    blake3: "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93",
    list: &[
        // El1xr model.rs, NATIVE_PLAYER_PED_ID; place found by its hash.
        Command {
            name: "PLAYER_PED_ID",
            hash: PLAYER_PED_ID,
            handler: 0x450_4480,
            entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x37],
            id: 0x450_44CA,
        },
        // El1xr model.rs, NATIVE_GET_ENTITY_COORDS; triumph names the same
        // hash at the same handler.
        Command {
            name: "GET_ENTITY_COORDS",
            hash: GET_ENTITY_COORDS,
            handler: 0x3C0_9D00,
            entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x40, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x4F],
            id: 0x3C0_9D62,
        },
        // El1xr model.rs, NATIVE_CLOCK_HOURS.
        Command {
            name: "GET_CLOCK_HOURS",
            hash: GET_CLOCK_HOURS,
            handler: 0x3CD_0E10,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x2B],
            id: 0x3CD_0E4D,
        },
        // El1xr model.rs, NATIVE_CLOCK_MINUTES.
        Command {
            name: "GET_CLOCK_MINUTES",
            hash: GET_CLOCK_MINUTES,
            handler: 0x3CD_0E60,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x2B],
            id: 0x3CD_0E9D,
        },
        // El1xr model.rs, NATIVE_SET_CLOCK_TIME.
        Command {
            name: "SET_CLOCK_TIME",
            hash: SET_CLOCK_TIME,
            handler: 0x3CD_69A0,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x36],
            id: 0x3CD_69E8,
        },
        // El1xr clock.rs, PAUSE (setter).
        Command {
            name: "PAUSE_CLOCK",
            hash: PAUSE_CLOCK,
            handler: 0x3CD_53C0,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x2B],
            id: 0x3CD_53FD,
        },
        // El1xr clock.rs, PAUSE (getter).
        Command {
            name: "IS_CLOCK_PAUSED",
            hash: IS_CLOCK_PAUSED,
            handler: 0x3CD_3E10,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x2C],
            id: 0x3CD_3E4E,
        },
        // El1xr stats.rs, NATIVE_HEALTH.
        Command {
            name: "GET_ENTITY_HEALTH",
            hash: GET_ENTITY_HEALTH,
            handler: 0x3C0_9F50,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x3B],
            id: 0x3C0_9F9D,
        },
        // El1xr stats.rs, NATIVE_MAX_HEALTH.
        Command {
            name: "GET_ENTITY_MAX_HEALTH",
            hash: GET_ENTITY_MAX_HEALTH,
            handler: 0x3C0_A3E0,
            entry: &[0x56, 0x48, 0x83, 0xEC, 0x30, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x55],
            id: 0x3C0_A446,
        },
        // Read by us from the executable (see the constant); also in El1xr
        // candidates.rs, TELEPORT.
        Command {
            name: "SET_ENTITY_COORDS",
            hash: SET_ENTITY_COORDS,
            handler: 0x3C1_36D0,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x58, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x67],
            id: 0x3C1_3749,
        },
        // Read by us from the executable (see the constant).
        Command {
            name: "SET_TIME_SCALE",
            hash: SET_TIME_SCALE,
            handler: 0x3E9_1720,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x29],
            id: 0x3E9_175B,
        },
        // Own reading (see each constant); found by its hash.
        Command { name: "REQUEST_MODEL", hash: REQUEST_MODEL, handler: 0x446_1060, entry: E_56_57_28_28, id: 0x446_109A },
        Command {
            name: "SET_MODEL_AS_NO_LONGER_NEEDED",
            hash: SET_MODEL_AS_NO_LONGER_NEEDED,
            handler: 0x446_0770,
            entry: E_56_57_28_28,
            id: 0x446_07AA,
        },
        Command { name: "HAS_MODEL_LOADED", hash: HAS_MODEL_LOADED, handler: 0x446_95E0, entry: E_56_57_28_32, id: 0x446_9624 },
        Command { name: "IS_MODEL_A_VEHICLE", hash: IS_MODEL_A_VEHICLE, handler: 0x446_0540, entry: E_56_57_28_32, id: 0x446_0584 },
        Command { name: "IS_MODEL_A_PED", hash: IS_MODEL_A_PED, handler: 0x446_04E0, entry: E_56_57_28_32, id: 0x446_0524 },
        // Own reading; El1xr candidates.rs lists it as a float setter.
        Command {
            name: "SET_ENTITY_HEADING",
            hash: SET_ENTITY_HEADING,
            handler: 0x3C1_3B80,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x37],
            id: 0x3C1_3BC9,
        },
        // Own reading.
        Command {
            name: "GET_ENTITY_HEADING",
            hash: GET_ENTITY_HEADING,
            handler: 0x3C0_9ED0,
            entry: &[0x56, 0x48, 0x83, 0xEC, 0x30, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x5F],
            id: 0x3C0_9F40,
        },
        // Own reading; mandy game_actions.rs calls the same inner function.
        Command {
            name: "SET_WANTED_LEVEL",
            hash: SET_WANTED_LEVEL,
            handler: 0x3E9_1DB0,
            entry: &[0x56, 0x48, 0x83, 0xEC, 0x30, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x51],
            id: 0x3E9_1E12,
        },
        // Own reading.
        Command {
            name: "GET_WANTED_LEVEL",
            hash: GET_WANTED_LEVEL,
            handler: 0x3E8_85A0,
            entry: &[0x56, 0x48, 0x83, 0xEC, 0x30, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x55],
            id: 0x3E8_8606,
        },
        // From here on: commands for the built-in mods (lightbar, open-interiors, flying-cars),
        // named with hash and handler by VISE (letilav0/VISE, MIT, profiles/natives.1.0.2.1.json);
        // each entry and movabs place read again from the executable (the test at the end).
        // VISE natives.1.0.2.1.json (ENTITY::SET_ENTITY_VELOCITY); entry and movabs read from the executable.
        Command {
            name: "SET_ENTITY_VELOCITY",
            hash: 0x9169_2E90_E366_4484,
            handler: 0x3C1_4F10,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x48, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x40],
            id: 0x3C1_4F62,
        },
        // VISE natives.1.0.2.1.json (ENTITY::GET_ENTITY_VELOCITY); entry and movabs read from the executable.
        Command {
            name: "GET_ENTITY_VELOCITY",
            hash: 0x2730_6B56_B7FA_2D4E,
            handler: 0x3C0_AAB0,
            entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x40, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x4B],
            id: 0x3C0_AB0E,
        },
        // VISE natives.1.0.2.1.json (ENTITY::SET_ENTITY_ROTATION); entry and movabs read from the executable.
        Command {
            name: "SET_ENTITY_ROTATION",
            hash: 0x0121_BBE1_6337_CEB2,
            handler: 0x3C1_4D00,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x48, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x4C],
            id: 0x3C1_4D5E,
        },
        // VISE natives.1.0.2.1.json (ENTITY::GET_ENTITY_ROTATION); entry and movabs read from the executable.
        Command {
            name: "GET_ENTITY_ROTATION",
            hash: 0x3CD3_4B70_1F63_5079,
            handler: 0x3C0_A7B0,
            entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x40, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x4B],
            id: 0x3C0_A80E,
        },
        // VISE natives.1.0.2.1.json (ENTITY::GET_ENTITY_FORWARD_VECTOR); entry and movabs read from the executable.
        Command {
            name: "GET_ENTITY_FORWARD_VECTOR",
            hash: 0xA44F_6468_DBED_263F,
            handler: 0x3C0_9E60,
            entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x40, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x47],
            id: 0x3C0_9EBA,
        },
        // VISE natives.1.0.2.1.json (ENTITY::GET_ENTITY_SPEED); entry and movabs read from the executable.
        Command {
            name: "GET_ENTITY_SPEED",
            hash: 0x5ACC_207E_0494_5AEF,
            handler: 0x3C0_A900,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x45],
            id: 0x3C0_A957,
        },
        // VISE natives.1.0.2.1.json (ENTITY::GET_ENTITY_HEIGHT_ABOVE_GROUND); entry and movabs read from the executable.
        Command {
            name: "GET_ENTITY_HEIGHT_ABOVE_GROUND",
            hash: 0x5F70_9C16_F2C4_A451,
            handler: 0x3C0_9FB0,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x4C],
            id: 0x3C0_A00E,
        },
        // VISE natives.1.0.2.1.json (ENTITY::IS_ENTITY_IN_AIR); entry and movabs read from the executable.
        Command {
            name: "IS_ENTITY_IN_AIR",
            hash: 0xB68D_FF49_7791_C813,
            handler: 0x3C0_DED0,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x3C],
            id: 0x3C0_DF1E,
        },
        // VISE natives.1.0.2.1.json (ENTITY::SET_ENTITY_ANGULAR_VELOCITY); entry and movabs read from the executable.
        Command {
            name: "SET_ENTITY_ANGULAR_VELOCITY",
            hash: 0x6C02_4422_F1CA_C1EA,
            handler: 0x3C1_2E90,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x48, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x40],
            id: 0x3C1_2EE2,
        },
        // VISE natives.1.0.2.1.json (PED::GET_VEHICLE_PED_IS_USING); entry and movabs read from the executable.
        Command {
            name: "GET_VEHICLE_PED_IS_USING",
            hash: 0xE5D1_5782_9F6B_52FE,
            handler: 0x4BF_5050,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x6A],
            id: 0x4BF_50CC,
        },
        // VISE natives.1.0.2.1.json (PED::IS_PED_IN_ANY_VEHICLE); entry and movabs read from the executable.
        Command {
            name: "IS_PED_IN_ANY_VEHICLE",
            hash: 0xE2DA_35F4_6685_4298,
            handler: 0x4BF_5E90,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x53],
            id: 0x4BF_5EF5,
        },
        // VISE natives.1.0.2.1.json (VEHICLE::GET_PED_IN_VEHICLE_SEAT); entry and movabs read from the executable.
        Command {
            name: "GET_PED_IN_VEHICLE_SEAT",
            hash: 0x8F49_AC99_44BF_22DD,
            handler: 0x4A8_5110,
            entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x40, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x4B],
            id: 0x4A8_516E,
        },
        // VISE natives.1.0.2.1.json (VEHICLE::IS_VEHICLE_SIREN_ON); entry and movabs read from the executable.
        Command {
            name: "IS_VEHICLE_SIREN_ON",
            hash: 0x2BD8_340A_7E06_12F6,
            handler: 0x4A8_A7E0,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x3C],
            id: 0x4A8_A82E,
        },
        // VISE natives.1.0.2.1.json (VEHICLE::IS_VEHICLE_SIREN_AUDIO_ON); entry and movabs read from the executable.
        Command {
            name: "IS_VEHICLE_SIREN_AUDIO_ON",
            hash: 0xC320_47AE_EAF9_E21B,
            handler: 0x4A8_A780,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x3C],
            id: 0x4A8_A7CE,
        },
        // VISE natives.1.0.2.1.json (VEHICLE::SET_VEHICLE_HAS_MUTED_SIRENS); entry and movabs read from the executable.
        Command {
            name: "SET_VEHICLE_HAS_MUTED_SIRENS",
            hash: 0xA8F2_1F3C_1960_BF50,
            handler: 0x4A9_3600,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x39],
            id: 0x4A9_364B,
        },
        // VISE natives.1.0.2.1.json (VEHICLE::_SET_VEHICLE_SPECIAL_LIGHTS); entry and movabs read from the executable.
        Command {
            name: "SET_VEHICLE_SPECIAL_LIGHTS",
            hash: 0x1B91_07B9_A2DD_FF65,
            handler: 0x4A9_4780,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x39],
            id: 0x4A9_47CB,
        },
        // VISE natives.1.0.2.1.json (VEHICLE::SET_VEHICLE_SIREN); entry and movabs read from the executable.
        Command {
            name: "SET_VEHICLE_SIREN",
            hash: 0xBF8D_B170_0AE9_3DC1,
            handler: 0x4A9_4660,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x39],
            id: 0x4A9_46AB,
        },
        // VISE natives.1.0.2.1.json (VEHICLE::IS_VEHICLE_ON_ALL_WHEELS); entry and movabs read from the executable.
        Command {
            name: "IS_VEHICLE_ON_ALL_WHEELS",
            hash: 0xD69A_B11F_F2A2_EE6A,
            handler: 0x4A8_A420,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x3C],
            id: 0x4A8_A46E,
        },
        // VISE natives.1.0.2.1.json (VEHICLE::GET_VEHICLE_ESTIMATED_MAX_SPEED); entry and movabs read from the executable.
        Command {
            name: "GET_VEHICLE_ESTIMATED_MAX_SPEED",
            hash: 0x6EAD_60F4_01AD_0CBB,
            handler: 0x4A8_66B0,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x45],
            id: 0x4A8_6707,
        },
        // VISE natives.1.0.2.1.json (MISC::_SET_UNAVAILABLE_CONTENT_LOCATION); entry and movabs read from the executable.
        Command {
            name: "SET_UNAVAILABLE_CONTENT_LOCATION",
            hash: 0x4FE6_BB85_FEA3_3ED6,
            handler: 0x3CD_8AA0,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x2E],
            id: 0x3CD_8AE0,
        },
        // VISE natives.1.0.2.1.json (VEHICLE::GET_VEHICLE_CLASS); entry and movabs read from the executable.
        Command {
            name: "GET_VEHICLE_CLASS",
            hash: 0xB9A1_D69F_41F0_839E,
            handler: 0x4A8_62E0,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x3B],
            id: 0x4A8_632D,
        },
        // VISE natives.1.0.2.1.json (VEHICLE::_IS_LAW_ENFORCEMENT_VEHICLE); entry and movabs read from the executable.
        Command {
            name: "IS_LAW_ENFORCEMENT_VEHICLE",
            hash: 0x1A22_2320_871F_DED3,
            handler: 0x4A8_9010,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x3C],
            id: 0x4A8_905E,
        },
        // VISE natives.1.0.2.1.json (PAD::GET_CONTROL_NORMAL); entry and movabs read from the executable.
        Command {
            name: "GET_CONTROL_NORMAL",
            hash: 0xACD8_4A9C_13C3_6472,
            handler: 0x4BC_A980,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x3D],
            id: 0x4BC_A9CF,
        },
        // VISE natives.1.0.2.1.json (PAD::IS_CONTROL_JUST_PRESSED); entry and movabs read from the executable.
        Command {
            name: "IS_CONTROL_JUST_PRESSED",
            hash: 0xE224_B6D0_A7FB_E8EF,
            handler: 0x4BC_F540,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x34],
            id: 0x4BC_F586,
        },
        // VISE natives.1.0.2.1.json (PAD::DISABLE_CONTROL_ACTION); entry and movabs read from the executable.
        Command {
            name: "DISABLE_CONTROL_ACTION",
            hash: 0xF863_0943_0166_4992,
            handler: 0x4BC_94F0,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x32],
            id: 0x4BC_9534,
        },
        // VISE natives.1.0.2.1.json (ENTITY::DOES_ENTITY_EXIST); entry and movabs read from the executable.
        Command {
            name: "DOES_ENTITY_EXIST",
            hash: 0xD1F0_E988_2BD4_2914,
            handler: 0x3C0_7510,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x3C],
            id: 0x3C0_755E,
        },
        // VISE natives.1.0.2.1.json (ENTITY::GET_ENTITY_SPEED_VECTOR); entry and movabs read from the executable.
        Command {
            name: "GET_ENTITY_SPEED_VECTOR",
            hash: 0x95BE_623A_0D24_F67E,
            handler: 0x3C0_A880,
            entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x40, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x4F],
            id: 0x3C0_A8E2,
        },
        // VISE natives.1.0.2.1.json (VEHICLE::_IS_VEHICLE_HANDBRAKE_ON); entry and movabs read from the executable.
        Command {
            name: "IS_VEHICLE_HANDBRAKE_ON",
            hash: 0x2BDA_CD95_9D42_23F0,
            handler: 0x4A8_A160,
            entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x3C],
            id: 0x4A8_A1AE,
        },
    ],
    candidates: &[
        // Own reading.
        cand("HAS_MODEL_LOADED_A", HAS_MODEL_LOADED_A, 0x446_05A0, E_56_57_28_32, 0x446_05E4),
        cand("HAS_MODEL_LOADED_B", HAS_MODEL_LOADED_B, 0x446_1000, E_56_57_28_37, 0x446_1049),
        cand("IS_MODEL_VALID", IS_MODEL_VALID, 0x445_F9B0, E_56_57_28_32, 0x445_F9F4),
        cand(
            "CREATE_VEHICLE",
            CREATE_VEHICLE,
            0x4A8_0260,
            &[0x56, 0x57, 0x48, 0x81, 0xEC, 0x88, 0x00, 0x00, 0x00, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x5B],
            0x4A8_02D0,
        ),
        cand("SET_PED_INTO_VEHICLE", SET_PED_INTO_VEHICLE, 0x44C_8410, E_56_57_48_44, 0x44C_8466),
        cand("SET_PED_INTO_VEHICLE_ALT", SET_PED_INTO_VEHICLE_ALT, 0x4BF_A240, E_56_57_48_44, 0x4BF_A296),
        // El1xr god.rs (invincibility candidates); places found by their hashes.
        cand("GOD_MODE_33C12DA8", GOD_MODE_CANDIDATES[0], 0x450_44E0, E_56_57_28_2E, 0x450_4520),
        cand("GOD_MODE_F646A451", GOD_MODE_CANDIDATES[1], 0x450_4580, E_56_57_28_2E, 0x450_45C0),
        cand("GOD_MODE_FC2FB742", GOD_MODE_CANDIDATES[2], 0x3E9_0510, E_56_57_28_2E, 0x3E9_0550),
        cand("GOD_MODE_080FFE81", GOD_MODE_CANDIDATES[3], 0x3E9_05E0, E_56_57_28_2E, 0x3E9_0620),
        cand("GOD_MODE_E6402D98", GOD_MODE_CANDIDATES[4], 0x3C1_2370, E_56_57_28_2E, 0x3C1_23B0),
        cand("GOD_MODE_1F25C3E7", GOD_MODE_CANDIDATES[5], 0x3C1_23C0, E_56_57_28_2E, 0x3C1_2400),
        cand("GOD_MODE_9E147BC5", GOD_MODE_CANDIDATES[6], 0x3C1_2410, E_56_57_28_2E, 0x3C1_2450),
        cand("GOD_MODE_C77B034A", GOD_MODE_CANDIDATES[7], 0x3C1_2460, E_56_57_28_2E, 0x3C1_24A0),
        cand("GOD_MODE_A029F630", GOD_MODE_CANDIDATES[8], 0x44F_D720, E_56_57_28_2E, 0x44F_D760),
        cand("GOD_MODE_8157FC4F", GOD_MODE_CANDIDATES[9], 0x450_6260, E_56_57_28_2E, 0x450_62A0),
        cand("GOD_MODE_7C0C547C", GOD_MODE_CANDIDATES[10], 0x450_7CC0, E_56_57_28_2E, 0x450_7D00),
        cand("GOD_MODE_109F8E3B", GOD_MODE_CANDIDATES[11], 0x450_7D10, E_56_57_28_2E, 0x450_7D50),
        cand("GOD_MODE_7FB384F8", GOD_MODE_CANDIDATES[12], 0x450_8020, E_56_57_28_2E, 0x450_8060),
        cand("GOD_MODE_7E33202D", GOD_MODE_CANDIDATES[13], 0x450_8250, E_56_57_28_2E, 0x450_8290),
        cand("GOD_MODE_4C0C8FDC", GOD_MODE_CANDIDATES[14], 0x450_8AF0, E_56_57_28_2E, 0x450_8B30),
        // Own reading: no arguments, 16 bytes back. triumph names 0x96B4308C...
        // PLAYER_PED_ID; El1xr's PLAYER_PED_ID is the one in the list above.
        cand("VECTOR_GETTER_A411D12C", VECTOR_GETTER_CANDIDATES[0], 0x3C0_9240, E_56_57_53_30_37, 0x3C0_928A),
        cand("VECTOR_GETTER_F467A691", VECTOR_GETTER_CANDIDATES[1], 0x3CD_1E40, E_56_57_53_30_37, 0x3CD_1E8A),
        cand("VECTOR_GETTER_13D4BE90", VECTOR_GETTER_CANDIDATES[2], 0x3CD_2F10, E_56_57_53_30_37, 0x3CD_2F5A),
        cand("VECTOR_GETTER_96B4308C", VECTOR_GETTER_CANDIDATES[3], 0x446_1C00, E_56_57_53_30_37, 0x446_1C4A),
        cand("VECTOR_GETTER_A6519DD0", VECTOR_GETTER_CANDIDATES[4], 0x446_7310, E_56_57_53_30_37, 0x446_735A),
        cand("VECTOR_GETTER_A7C8BB82", VECTOR_GETTER_CANDIDATES[5], 0x446_7370, E_56_57_53_30_37, 0x446_73BA),
        cand("VECTOR_GETTER_3C0878C4", VECTOR_GETTER_CANDIDATES[6], 0x44B_E440, E_56_57_53_30_37, 0x44B_E48A),
        cand("VECTOR_GETTER_DA47D31E", VECTOR_GETTER_CANDIDATES[7], 0x450_0980, E_56_57_53_30_37, 0x450_09CA),
        cand("VEHICLE_OF_PLAYER_F4F4E615", VECTOR_GETTER_CANDIDATES[8], 0x450_1530, E_56_57_53_30_37, 0x450_157A),
        cand("VECTOR_GETTER_5C2CB31B", VECTOR_GETTER_CANDIDATES[9], 0x450_1E10, E_56_57_53_30_37, 0x450_1E5A),
        cand("VECTOR_GETTER_D17899AA", VECTOR_GETTER_CANDIDATES[10], 0x450_1F40, E_56_57_53_30_37, 0x450_1F8A),
        cand("VEHICLE_OF_PLAYER_4696A1E6", VECTOR_GETTER_CANDIDATES[11], 0x4A8_3E40, E_56_57_53_30_37, 0x4A8_3E8A),
        cand("VECTOR_GETTER_F011E5C2", VECTOR_GETTER_CANDIDATES[12], 0x4BC_8C20, E_56_57_53_30_37, 0x4BC_8C6A),
        cand("VECTOR_GETTER_23E1FA79", VECTOR_GETTER_CANDIDATES[13], 0x4BC_E380, E_56_57_53_30_37, 0x4BC_E3CA),
        cand("VECTOR_GETTER_1BA2B343", VECTOR_GETTER_CANDIDATES[14], 0x4BD_36C0, E_56_57_53_30_37, 0x4BD_370A),
        cand("VECTOR_GETTER_9E922CE0", VECTOR_GETTER_CANDIDATES[15], 0x4BF_3240, E_56_57_53_30_37, 0x4BF_328A),
        // Own reading: they reach the ground probe.
        cand(
            "GROUND_Z_FBAFC777",
            GROUND_Z_CANDIDATES[0],
            0x3C1_70A0,
            &[0x56, 0x48, 0x83, 0xEC, 0x40, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x67],
            0x3C1_7118,
        ),
        cand(
            "GROUND_Z_15882A4E",
            GROUND_Z_CANDIDATES[1],
            0x3E8_2F40,
            &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x3B],
            0x3E8_2F8D,
        ),
        cand(
            "GROUND_Z_75BE6635",
            GROUND_Z_CANDIDATES[2],
            0x4BC_E580,
            &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x4B],
            0x4BC_E5DD,
        ),
        // Multiplayer: own reading; the weather setter and the next/previous
        // getters are also El1xr's (weather.rs).
        cand("GET_CLOCK_SECONDS", GET_CLOCK_SECONDS, 0x3CD_0F00, E_56_57_28_2B, 0x3CD_0F3D),
        cand("GET_CURR_WEATHER_STATE", GET_CURR_WEATHER_STATE, 0x3E8_89D0, E_56_57_28_30, 0x3E8_8A12),
        cand("SET_CURR_WEATHER_STATE", SET_CURR_WEATHER_STATE, 0x3E9_2010, E_56_57_28_37, 0x3E9_2059),
        cand("GET_NEXT_WEATHER", GET_NEXT_WEATHER, 0x3E8_6810, E_56_57_28_2B, 0x3E8_684D),
        cand("GET_PREV_WEATHER", GET_PREV_WEATHER, 0x3E8_6EC0, E_56_57_28_2B, 0x3E8_6EFD),
        cand("DELETE_ENTITY", DELETE_ENTITY, 0x3C0_6F90, E_56_57_38_32, 0x3C0_6FD4),
        cand("SET_ENTITY_ALPHA", SET_ENTITY_ALPHA, 0x3C1_2E30, E_56_57_38_3D, 0x3C1_2E7F),
        cand("RESET_ENTITY_ALPHA", RESET_ENTITY_ALPHA, 0x3C1_1D20, E_56_57_38_32, 0x3C1_1D64),
        // Own reading: the puppets' walk (task kind 0xAC).
        cand("TASK_GO_TO_PLACE", TASK_GO_TO_PLACE, 0x44C_8290, E_56_57_48_4A, 0x44C_82EC),
        // Own reading of the handler; the NativeDB's name (CC BY 4.0).
        cand(
            "FORCE_PED_MOTION_STATE",
            FORCE_PED_MOTION_STATE,
            0x4BC_A100,
            &[0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x6D],
            0x4BC_A181,
        ),
        // Own reading: the trainer's true change of the player's model.
        cand("CHANGE_PLAYER_PED", CHANGE_PLAYER_PED, 0x44F_CEA0, E_56_57_48_5B, 0x44F_CF0D),
        cand("CREATE_PED_CF902F3C", CREATE_PED_CANDIDATES[0], 0x4BC_8F60, E_CREATE_PED_KEY, 0x4BC_9025),
        cand("CREATE_PED_0565F19B", CREATE_PED_CANDIDATES[1], 0x4BC_9040, E_CREATE_PED_KEY, 0x4BC_9105),
        cand("CREATE_PED_2871A7B6", CREATE_PED_CANDIDATES[2], 0x4BC_8E80, E_CREATE_PED_KEY, 0x4BC_8F45),
        cand(
            "CREATE_PED_DE519674",
            CREATE_PED_CANDIDATES[3],
            0x446_5A60,
            &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x58, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x4E],
            0x446_5AC0,
        ),
    ],
    functions: &[
        // mandy: the cheat table's vehicle cheats call it; own reading
        // confirms it. The proof is the comet cheat: `movabs rcx, <comet>`
        // and a call to it.
        Function {
            name: SPAWN_VEHICLE_HELPER,
            rva: 0x301_1D30,
            entry: &[0x56, 0x48, 0x81, 0xEC, 0xE0, 0x07, 0x00, 0x00, 0xC5, 0xF8, 0x29, 0xB4, 0x24, 0xD0, 0x07, 0x00, 0x00],
            call_site: 0x301_33BE,
            call_arg: 0xC39F_87F8_ECBD_A3FB,
        },
    ],
    player_vehicle_global: Some(0xAB7_60C8),
}];

/// The commands of the build whose executable has this BLAKE3, unchecked.
pub fn commands(blake3_hex: &str) -> Option<&'static Commands> {
    TABLES.iter().find(|t| t.blake3.eq_ignore_ascii_case(blake3_hex))
}

/// How far a handler's `movabs` may lie from its start: it is in the
/// handler's own short tail, reached by the count check's `js rel8`.
const ID_REACH: usize = 0x100;

/// Why a command was not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mismatch {
    /// The handler or its `movabs` lies outside the image.
    OutOfImage { name: &'static str, rva: usize },
    /// The table's own entry is malformed: the `movabs` is not near the
    /// handler (a table error, never the image's).
    BadEntry { name: &'static str },
    /// The handler's first bytes are not the table's.
    Entry { name: &'static str, rva: usize, found: Vec<u8> },
    /// The `movabs rcx, <hash>` is not there: another command, or another build.
    Hash { name: &'static str, rva: usize, found: Vec<u8> },
    /// A function's known call (`movabs rcx, <arg>`, `call` to it) is not there.
    Call { name: &'static str, rva: usize, found: Vec<u8> },
    /// A stretch of code (`crate::title_code`) differs from its bytes in the
    /// file, first at byte `at`.
    Code { name: &'static str, rva: usize, at: usize },
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ");
        match self {
            Mismatch::OutOfImage { name, rva } => write!(f, "{name}: title+{rva:#x} lies outside the image"),
            Mismatch::BadEntry { name } => write!(f, "{name}: the table's entry is malformed"),
            Mismatch::Entry { name, rva, found } => {
                write!(f, "{name}: the handler at title+{rva:#x} starts with {}, not the table's bytes", hex(found))
            }
            Mismatch::Hash { name, rva, found } => {
                write!(f, "{name}: title+{rva:#x} holds {}, not the command's movabs of its hash", hex(found))
            }
            Mismatch::Call { name, rva, found } => {
                write!(f, "{name}: title+{rva:#x} holds {}, not the known call of the function", hex(found))
            }
            Mismatch::Code { name, rva, at } => {
                write!(f, "{name}: the code at title+{rva:#x} differs from the expected, first at +{at:#x}")
            }
        }
    }
}

/// Checks one command against the image: `read(rva, len)` gives the image's
/// bytes at that offset, or `None` outside it.
pub fn verify_one<'a>(c: &Command, read: &impl Fn(usize, usize) -> Option<&'a [u8]>) -> Result<(), Mismatch> {
    if c.id <= c.handler || c.id - c.handler > ID_REACH || c.entry.len() < 5 {
        return Err(Mismatch::BadEntry { name: c.name });
    }
    let entry = read(c.handler, c.entry.len()).ok_or(Mismatch::OutOfImage { name: c.name, rva: c.handler })?;
    if entry != c.entry && !detoured(entry, c.entry) {
        return Err(Mismatch::Entry { name: c.name, rva: c.handler, found: entry.to_vec() });
    }
    let want = c.id_bytes();
    let id = read(c.id, want.len()).ok_or(Mismatch::OutOfImage { name: c.name, rva: c.id })?;
    if id != want {
        return Err(Mismatch::Hash { name: c.name, rva: c.id, found: id.to_vec() });
    }
    Ok(())
}

/// Whether `found` is `want` with its first instructions hooked: a `jmp rel32`
/// over them, padded with up to three `nop`s, the rest unchanged. The Raxu
/// menu (`third_party/raxu-menu`, `scriptthread.rs`) hooks PLAYER_PED_ID that
/// way for its script tick, from its own thread, so whether the check here
/// sees the hook or the title's bytes is a race. The command's hash after the
/// entry is still checked, and calls go through the hook either way.
fn detoured(found: &[u8], want: &[u8]) -> bool {
    if found.len() != want.len() || found.len() < 5 || found[0] != 0xE9 {
        return false;
    }
    let pad = found[5..].iter().take_while(|&&b| b == 0x90).count();
    pad <= 3 && found[5 + pad..] == want[5 + pad..]
}

/// Checks every command of a table against the image. All or nothing: the
/// first mismatch is returned and no command should be called then, as a
/// build that differs in one place may differ in others.
pub fn verify<'a>(list: &[Command], read: impl Fn(usize, usize) -> Option<&'a [u8]>) -> Result<(), Mismatch> {
    list.iter().try_for_each(|c| verify_one(c, &read))
}

/// How far before its function a known call may lie: the vehicle cheats sit
/// a few kilobytes after the spawn helper.
const CALL_REACH: usize = 0x10_0000;

/// Checks one internal function against the image: its first bytes, and the
/// known call of it (`movabs rcx, <arg>` then `call rel32` to it).
pub fn verify_function<'a>(f: &Function, read: &impl Fn(usize, usize) -> Option<&'a [u8]>) -> Result<(), Mismatch> {
    if f.entry.len() < 8 || f.call_site < 10 || f.call_site.abs_diff(f.rva) > CALL_REACH {
        return Err(Mismatch::BadEntry { name: f.name });
    }
    let entry = read(f.rva, f.entry.len()).ok_or(Mismatch::OutOfImage { name: f.name, rva: f.rva })?;
    if entry != f.entry {
        return Err(Mismatch::Entry { name: f.name, rva: f.rva, found: entry.to_vec() });
    }
    let want = f.call_bytes();
    let at = f.call_site - 10;
    let call = read(at, want.len()).ok_or(Mismatch::OutOfImage { name: f.name, rva: at })?;
    if call != want {
        return Err(Mismatch::Call { name: f.name, rva: at, found: call.to_vec() });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake image of `size` bytes with each command's bytes written where
    /// the table says.
    fn image_with(list: &[Command], size: usize) -> Vec<u8> {
        let mut image = vec![0xCCu8; size];
        for c in list {
            image[c.handler..c.handler + c.entry.len()].copy_from_slice(c.entry);
            image[c.id..c.id + 10].copy_from_slice(&c.id_bytes());
        }
        image
    }

    fn reader<'a>(image: &'a [u8]) -> impl Fn(usize, usize) -> Option<&'a [u8]> + 'a {
        move |rva, len| image.get(rva..rva.checked_add(len)?)
    }

    /// A small table at low offsets, so the fake image stays small.
    const FAKE: &[Command] = &[
        Command { name: "A", hash: 0x1122_3344_5566_7788, handler: 0x100, entry: &[0x56, 0x48, 0x83, 0xEC, 0x20], id: 0x120 },
        Command { name: "B", hash: 0x0102_0304_0506_0708, handler: 0x200, entry: &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28], id: 0x240 },
    ];

    #[test]
    fn a_matching_image_passes() {
        let image = image_with(FAKE, 0x400);
        assert_eq!(verify(FAKE, reader(&image)), Ok(()));
    }

    #[test]
    fn the_movabs_encodes_the_hash_little_endian() {
        let c = FAKE[0];
        assert_eq!(c.id_bytes(), [0x48, 0xB9, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
    }

    #[test]
    fn a_different_entry_byte_is_named() {
        let mut image = image_with(FAKE, 0x400);
        image[0x203] ^= 0xFF;
        match verify(FAKE, reader(&image)) {
            Err(Mismatch::Entry { name: "B", rva: 0x200, found }) => assert_eq!(found.len(), FAKE[1].entry.len()),
            other => panic!("{other:?}"),
        }
    }

    /// PLAYER_PED_ID's entry, as the build's table has it.
    const LONG: &[Command] = &[Command {
        name: "L",
        hash: 0x1122_3344_5566_7788,
        handler: 0x100,
        entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xCE, 0x78, 0x37],
        id: 0x14A,
    }];

    #[test]
    fn a_menus_hook_over_the_entry_passes() {
        // What the Raxu menu leaves: jmp rel32 to its trampoline, two nops.
        let mut image = image_with(LONG, 0x400);
        image[0x100..0x107].copy_from_slice(&[0xE9, 0x7B, 0xBB, 0xAB, 0xFB, 0x90, 0x90]);
        assert_eq!(verify(LONG, reader(&image)), Ok(()));
    }

    #[test]
    fn a_hook_with_changed_bytes_after_it_is_refused() {
        let mut image = image_with(LONG, 0x400);
        image[0x100..0x107].copy_from_slice(&[0xE9, 0x7B, 0xBB, 0xAB, 0xFB, 0x90, 0x90]);
        image[0x10A] ^= 0xFF;
        assert!(matches!(verify(LONG, reader(&image)), Err(Mismatch::Entry { name: "L", .. })));
    }

    #[test]
    fn a_hook_still_needs_the_commands_hash() {
        let mut image = image_with(LONG, 0x400);
        image[0x100..0x107].copy_from_slice(&[0xE9, 0x7B, 0xBB, 0xAB, 0xFB, 0x90, 0x90]);
        image[0x14C] ^= 0xFF;
        assert!(matches!(verify(LONG, reader(&image)), Err(Mismatch::Hash { name: "L", .. })));
    }

    #[test]
    fn another_hash_is_refused() {
        let mut image = image_with(FAKE, 0x400);
        // The handler is there, but it stores another command's hash.
        image[0x122] ^= 0x01;
        assert!(matches!(verify(FAKE, reader(&image)), Err(Mismatch::Hash { name: "A", rva: 0x120, .. })));
    }

    #[test]
    fn a_handler_past_the_image_is_refused() {
        let image = image_with(&FAKE[..1], 0x200);
        assert_eq!(verify(FAKE, reader(&image)), Err(Mismatch::OutOfImage { name: "B", rva: 0x200 }));
    }

    #[test]
    fn a_movabs_far_from_its_handler_is_a_table_error() {
        let far = [Command { id: 0x100 + ID_REACH + 1, ..FAKE[0] }];
        let image = image_with(&FAKE[..1], 0x400);
        assert_eq!(verify(&far, reader(&image)), Err(Mismatch::BadEntry { name: "A" }));
    }

    /// A fake image with a function and its known call written where the entry says.
    #[test]
    fn a_function_is_checked_by_its_start_and_its_known_call() {
        let f = Function {
            name: "F",
            rva: 0x100,
            entry: &[0x56, 0x48, 0x81, 0xEC, 0xE0, 0x07, 0x00, 0x00],
            call_site: 0x30A,
            call_arg: 0xC39F_87F8_ECBD_A3FB,
        };
        let mut image = vec![0xCCu8; 0x400];
        image[0x100..0x108].copy_from_slice(f.entry);
        image[0x300..0x30F].copy_from_slice(&f.call_bytes());
        // The call's displacement lands on the function.
        let rel = i32::from_le_bytes(image[0x30B..0x30F].try_into().unwrap());
        assert_eq!((0x30F_i64 + i64::from(rel)) as usize, 0x100);
        assert_eq!(verify_function(&f, &reader(&image)), Ok(()));
        let mut other = image.clone();
        other[0x302] ^= 1;
        assert!(matches!(verify_function(&f, &reader(&other)), Err(Mismatch::Call { name: "F", rva: 0x300, .. })), "another argument");
        let mut moved = image.clone();
        moved[0x30B] ^= 1;
        assert!(matches!(verify_function(&f, &reader(&moved)), Err(Mismatch::Call { .. })), "a call elsewhere");
        let mut start = image;
        start[0x104] = 0;
        assert!(matches!(verify_function(&f, &reader(&start)), Err(Mismatch::Entry { name: "F", rva: 0x100, .. })));
        let short = Function { entry: &[0x56], ..f };
        assert_eq!(verify_function(&short, &reader(&[])), Err(Mismatch::BadEntry { name: "F" }));
    }

    #[test]
    fn the_shipped_tables_are_well_formed() {
        for table in TABLES {
            assert_eq!(table.blake3.len(), 64);
            for c in table.list.iter().chain(table.candidates) {
                assert!(c.id > c.handler && c.id - c.handler <= ID_REACH, "{}", c.name);
                // Every handler checks its argument count first: `cmp dword [rcx+10h], 0`
                // then `mov rsi, rcx` and `js` to the tail that stores the hash.
                let at = c.entry.windows(4).position(|w| w == [0x83, 0x79, 0x10, 0x00]);
                assert!(at.is_some(), "{}: no count check in its entry", c.name);
                // The js (`78 rel8`, or `0F 88 rel32` closing the entry) lands on
                // `mov rax, [rsi]` just before the movabs.
                let n = c.entry.len();
                let target = if n > 6 && c.entry[n - 6..n - 4] == [0x0F, 0x88] {
                    let rel = i32::from_le_bytes(c.entry[n - 4..].try_into().unwrap());
                    (c.handler + n).wrapping_add_signed(rel as isize)
                } else {
                    let js = c.entry.iter().rposition(|&b| b == 0x78).expect("a js");
                    let rel = c.entry.get(js + 1).copied().expect("the js's displacement in the entry") as i8;
                    (c.handler + js + 2).wrapping_add_signed(rel as isize)
                };
                assert_eq!(target + 3, c.id, "{}: the count check's branch does not reach the movabs", c.name);
            }
            let hashes: std::collections::BTreeSet<u64> = table.list.iter().chain(table.candidates).map(|c| c.hash).collect();
            assert_eq!(hashes.len(), table.list.len() + table.candidates.len(), "a hash twice, or in both lists");
            for f in table.functions {
                assert!(f.entry.len() >= 8 && f.call_site.abs_diff(f.rva) <= CALL_REACH, "{}", f.name);
            }
            // Every candidate group's hashes are in the candidates.
            let candidates: Vec<u64> = table.candidates.iter().map(|c| c.hash).collect();
            let groups =
                [GOD_MODE_CANDIDATES, VECTOR_GETTER_CANDIDATES, GROUND_Z_CANDIDATES, &VEHICLE_OF_PLAYER_CANDIDATES, &CREATE_PED_CANDIDATES];
            for h in groups.iter().copied().flatten() {
                assert!(candidates.contains(h), "{h:#x} is not among the candidates");
            }
        }
        // The spawn helper's proof is the comet cheat.
        assert_eq!(TABLES[0].functions[0].call_arg, crate::models::model_hash("comet"));
        assert!(commands(&TABLES[0].blake3.to_ascii_uppercase()).is_some());
        assert!(commands("00").is_none());
    }

    /// With `PALMLINE_TEST_GAME_EXE` naming build 1.0.2.1's executable (read
    /// only, never written): the table checked against its bytes, mapped
    /// through its section headers. Without it, nothing to check.
    #[test]
    fn the_table_matches_the_executable_when_one_is_given() {
        let Some(path) = std::env::var_os("PALMLINE_TEST_GAME_EXE") else { return };
        let file = std::fs::read(path).expect("the executable reads");
        let u16_at = |at: usize| u16::from_le_bytes([file[at], file[at + 1]]) as usize;
        let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let pe = u32_at(0x3C);
        let sections = pe + 24 + u16_at(pe + 20);
        let headers: Vec<(usize, usize, usize)> = (0..u16_at(pe + 6))
            .map(|i| sections + i * 40)
            .map(|s| (u32_at(s + 12), u32_at(s + 16), u32_at(s + 20)))
            .collect();
        let read = |rva: usize, len: usize| -> Option<&[u8]> {
            let &(va, _, raw) = headers.iter().find(|&&(va, size, _)| rva >= va && rva + len <= va + size)?;
            file.get(raw + rva - va..raw + rva - va + len)
        };
        assert_eq!(verify(TABLES[0].list, read), Ok(()));
        for c in TABLES[0].candidates {
            assert_eq!(verify_one(c, &read), Ok(()), "{}", c.name);
        }
        for f in TABLES[0].functions {
            assert_eq!(verify_function(f, &read), Ok(()), "{}", f.name);
        }
    }
}
