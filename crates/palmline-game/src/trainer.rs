//! Palmline's own trainer, the part that is facts and rules: its features,
//! what each one calls in the title, whether this build lets it run, and
//! the actions a menu row or a hotkey slot names. Running them is the
//! app's (`apps/palmline` `trainer`), on the title's update thread and the
//! game's task queue.
//!
//! A feature runs only when every script command (`crate::commands`) and
//! every stretch of the title's code (`crate::title_code`) it calls passed
//! the byte check against the running image; otherwise it is shown greyed
//! with the reason ([`Missing`]). The features that nothing verified
//! supports yet are listed all the same, greyed, so that the player sees
//! what is coming.

use crate::commands as c;
use crate::models::{CHEAT_VEHICLES, CheatVehicle};
use crate::title_code as t;

/// What a hotkey slot names the trainer's actions by: `palmline:<action id>`.
pub const SLOT_PREFIX: &str = "palmline";

/// A feature of the trainer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Feature {
    /// A vehicle made in front of the player.
    Spawn,
    /// The player put into the driver's seat of the vehicle the trainer
    /// spawned last, or at once after each spawn.
    SeatInVehicle,
    GodMode,
    ClearWanted,
    Heal,
    TeleportToWaypoint,
    /// All of the player's clothes off in one step.
    ClothesOff,
    /// The clothes taken off put back.
    ClothesOn,
    /// Clothes off and on piece by piece.
    ClothesPiece,
    /// A story character played with another one's look: for now Lucia in
    /// the own outfits of a woman of the story ([`Look`], the outfit route).
    ModelSwap,
    /// A character's own look back.
    ModelUndo,
    /// A true change of the model ([`Body`]): the player becomes a new ped
    /// of another story model, made by the game's spawn queue in the
    /// player's place, by the game's own change of the player's ped
    /// (`CHANGE_PLAYER_PED`); the former ped is deleted once the change is
    /// read back, and a ped of that model nearby gets the former model.
    BodySwap,
    /// The player's own model back after a [`Feature::BodySwap`], the same way.
    BodyUndo,
    /// The game's own list of the vehicles it has registered, with their
    /// names and classes, for the vehicle page (without it: the cheat
    /// vehicles the game knows as vehicles now).
    VehicleCatalog,
}

/// What the running build offers the trainer.
#[derive(Clone, Copy, Debug, Default)]
pub struct Support<'a> {
    /// The title's in-game tick is hooked: there is a place to call from.
    pub tick: bool,
    /// The build's command table passed its check (all or none).
    pub table: bool,
    /// The commands checked against the image.
    pub commands: &'a [u64],
    /// The candidates checked against the image one by one; only the
    /// trainer's own features that name them call them ([`Feature::candidates`]).
    pub candidates: &'a [u64],
    /// The internal functions and stretches of code checked against the
    /// image, by name (`crate::commands::Function`, `crate::title_code::Code`).
    pub functions: &'a [&'a str],
}

/// Why a feature does not run in this session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Missing {
    /// The in-game tick is not hooked for this build.
    NoTick,
    /// This build has no checked command table.
    NoTable,
    /// A command or function it calls did not pass the byte check (its name).
    Failed(&'static str),
    /// No command for it is known in this build yet.
    Unknown,
}

/// A command a feature calls, by hash and name.
type Need = (u64, &'static str);

/// The player's ped, which every action asks for first.
const PLAYER: &[Need] = &[(c::PLAYER_PED_ID, "PLAYER_PED_ID")];
/// The commands of a spawn: the model asked for, then let go.
const SPAWN: &[Need] = &[
    (c::PLAYER_PED_ID, "PLAYER_PED_ID"),
    (c::IS_MODEL_A_VEHICLE, "IS_MODEL_A_VEHICLE"),
    (c::REQUEST_MODEL, "REQUEST_MODEL"),
    (c::SET_MODEL_AS_NO_LONGER_NEEDED, "SET_MODEL_AS_NO_LONGER_NEEDED"),
];
const WANTED: &[Need] =
    &[(c::PLAYER_PED_ID, "PLAYER_PED_ID"), (c::SET_WANTED_LEVEL, "SET_WANTED_LEVEL"), (c::GET_WANTED_LEVEL, "GET_WANTED_LEVEL")];

/// Heal and god mode: the task queue, then the health refill (`title_code::ALWAYS`, `HEALTH`).
const HEALTH_CODE: &[&str] = &[
    t::TASK_QUEUE,
    t::CLOSURE_COPY,
    t::EMPTY_FUNCTION,
    t::PLAYER_PED,
    t::HEAL_CHEAT,
    t::HEAL_GUARD,
    t::HEALTH_REFILL,
    t::HEALTH_COMPONENT,
    t::HEALTH_VALUES,
];
/// The seat: the task queue, the factory and the warp (`title_code::ALWAYS`, `SPAWN_AND_SEAT`).
const SEAT_CODE: &[&str] = &[
    t::TASK_QUEUE,
    t::CLOSURE_COPY,
    t::EMPTY_FUNCTION,
    t::PLAYER_PED,
    t::VEHICLE_SPAWNER,
    t::MODEL_LOOKUP,
    t::VEHICLE_FACTORY_SPAWN,
    t::STREAMING_REQUEST_LOAD,
    t::STREAMING_IS_LOADED,
    t::STREAMING_RELEASE,
    t::SPAWN_DESC_INIT,
    t::SPAWN_DESC_CLEANUP1,
    t::SPAWN_DESC_CLEANUP2,
    t::GET_GROUND_Z,
    t::PLAYER_WORLD_POS,
    t::WARP_PED_INTO_VEHICLE,
    t::RESOLVE_ENTITY_ID,
];
/// The clothes: the task queue, then what the player wears (`title_code::ALWAYS`, `CLOTHES`).
const CLOTHES_CODE: &[&str] = &[
    t::TASK_QUEUE,
    t::CLOSURE_COPY,
    t::EMPTY_FUNCTION,
    t::PLAYER_PED,
    t::PED_CLOTHING_BUCKET,
    t::CLOTHING_BUILD_ID,
    t::CLOTHING_IS_LOADED,
    t::CLOTHING_STREAM_ASYNC,
    t::CLOTHING_EQUIP,
    t::COPY_12_BYTES,
    t::CLOTHING_REMOVE_ITEM,
    t::CLOTHING_REMOVE_OUTFIT,
    t::CLOTHING_COMPONENT,
    t::CLOTHING_REMOVE_INNER,
    t::WORN_ITEM_SEARCH,
    t::WORN_OUTFIT_SEARCH,
];
/// The look: the clothes, then a model's own outfits (`title_code::ALWAYS`, `CLOTHES`, `LOOK`).
const LOOK_CODE: &[&str] = &[
    t::TASK_QUEUE,
    t::CLOSURE_COPY,
    t::EMPTY_FUNCTION,
    t::PLAYER_PED,
    t::PED_CLOTHING_BUCKET,
    t::CLOTHING_BUILD_ID,
    t::CLOTHING_IS_LOADED,
    t::CLOTHING_STREAM_ASYNC,
    t::CLOTHING_EQUIP,
    t::COPY_12_BYTES,
    t::CLOTHING_REMOVE_ITEM,
    t::CLOTHING_REMOVE_OUTFIT,
    t::CLOTHING_COMPONENT,
    t::CLOTHING_REMOVE_INNER,
    t::WORN_ITEM_SEARCH,
    t::WORN_OUTFIT_SEARCH,
    t::MODEL_LOOKUP,
    t::MODEL_OUTFIT_TABLE,
    t::MODEL_OUTFIT_ID,
];
/// The true swap: the player and entities read, a ped by the spawn queue,
/// the change of the player's ped (`title_code::BODY_READS`, `PED_QUEUE`, `BODY`).
const BODY_CODE: &[&str] = &[
    t::PLAYER_PED,
    t::RESOLVE_ENTITY_ID,
    t::ENTITY_ID_POOL,
    t::ENTITY_TO_HANDLE,
    t::PLAYER_PED_HANDLE,
    t::MODEL_LOOKUP,
    t::PED_PARAMS_INIT,
    t::PED_SPAWN_ENQUEUE,
    t::PED_SPAWN_REQUEST,
    t::LOCK_ENTER,
    t::LOCK_LEAVE,
    t::PED_CREATE_HANDLER,
    t::CHANGE_PLAYER_PED_HANDLER,
    t::CHANGE_PLAYER_PED_INNER,
    t::PLAYER_BY_INDEX,
    t::SWITCH_MANAGER,
    t::CHANGE_PLAYER_PED_CORE,
];
/// The swap's commands of the main list: the player, where it stands and faces.
const BODY: &[Need] = &[
    (c::PLAYER_PED_ID, "PLAYER_PED_ID"),
    (c::GET_ENTITY_COORDS, "GET_ENTITY_COORDS"),
    (c::GET_ENTITY_HEADING, "GET_ENTITY_HEADING"),
];
/// The swap's candidates: the change, the own ped's alpha reset at the undo, the made ped deleted.
const BODY_CANDIDATES: &[Need] = &[
    (c::CHANGE_PLAYER_PED, "CHANGE_PLAYER_PED"),
    (c::RESET_ENTITY_ALPHA, "RESET_ENTITY_ALPHA"),
    (c::DELETE_ENTITY, "DELETE_ENTITY"),
];
/// The vehicle list: the task queue, then the game's list (`title_code::ALWAYS`, `VEHICLE_LIST`).
const VEHICLE_LIST_CODE: &[&str] = &[
    t::TASK_QUEUE,
    t::CLOSURE_COPY,
    t::EMPTY_FUNCTION,
    t::PLAYER_PED,
    t::MODEL_LOOKUP,
    t::VEHICLE_METADATA,
    t::LOCALIZED_TEXT,
    t::VEHICLE_CLASS_OF_MODEL,
    t::VEHICLE_NAME_OF_MODEL,
];

impl Feature {
    /// Every feature, in the menu's order.
    pub const ALL: [Feature; 14] = [
        Feature::Spawn,
        Feature::SeatInVehicle,
        Feature::GodMode,
        Feature::ClearWanted,
        Feature::Heal,
        Feature::TeleportToWaypoint,
        Feature::ClothesOff,
        Feature::ClothesOn,
        Feature::ClothesPiece,
        Feature::ModelSwap,
        Feature::ModelUndo,
        Feature::BodySwap,
        Feature::BodyUndo,
        Feature::VehicleCatalog,
    ];

    /// The script commands and the title's functions and code it calls;
    /// `None` while none is known that does what it needs.
    pub fn needs(self) -> Option<(&'static [Need], &'static [&'static str])> {
        match self {
            Feature::Spawn => Some((SPAWN, &[c::SPAWN_VEHICLE_HELPER])),
            Feature::ClearWanted => Some((WANTED, &[])),
            Feature::Heal | Feature::GodMode => Some((PLAYER, HEALTH_CODE)),
            Feature::SeatInVehicle => Some((SPAWN, SEAT_CODE)),
            Feature::ClothesOff | Feature::ClothesOn | Feature::ClothesPiece => Some((PLAYER, CLOTHES_CODE)),
            Feature::VehicleCatalog => Some((&[], VEHICLE_LIST_CODE)),
            // The outfit route: a model's own outfit on the player (own reading).
            Feature::ModelSwap | Feature::ModelUndo => Some((PLAYER, LOOK_CODE)),
            Feature::BodySwap | Feature::BodyUndo => Some((BODY, BODY_CODE)),
            // ReVictory moves the player to coordinates, not to the map's
            // marker: nothing verified does this.
            Feature::TeleportToWaypoint => None,
        }
    }

    /// The candidates (`crate::commands`, checked one by one) it calls
    /// beside [`Feature::needs`]; only the trainer's own feature calls them.
    pub fn candidates(self) -> &'static [Need] {
        match self {
            Feature::BodySwap | Feature::BodyUndo => BODY_CANDIDATES,
            _ => &[],
        }
    }

    /// Why it does not run with `support`; `None`: it runs.
    pub fn missing(self, support: &Support) -> Option<Missing> {
        let Some((commands, functions)) = self.needs() else { return Some(Missing::Unknown) };
        if !support.tick {
            return Some(Missing::NoTick);
        }
        if !support.table {
            return Some(Missing::NoTable);
        }
        if let Some(&(_, name)) = commands.iter().find(|(h, _)| !support.commands.contains(h)) {
            return Some(Missing::Failed(name));
        }
        if let Some(&(_, name)) = self.candidates().iter().find(|(h, _)| !support.candidates.contains(h)) {
            return Some(Missing::Failed(name));
        }
        functions.iter().copied().find(|f| !support.functions.contains(f)).map(Missing::Failed)
    }
}

/// One piece of clothing the player wears, by the hash the game's removal
/// takes: an item, or an outfit (a set of items).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Piece {
    pub hash: u32,
    pub outfit: bool,
}

impl Piece {
    /// Its id after `palmline:`: `item_<hash>` or `outfit_<hash>`, eight hex digits.
    pub fn id(&self) -> String {
        format!("{}_{:08x}", if self.outfit { "outfit" } else { "item" }, self.hash)
    }

    fn parse(id: &str) -> Option<Piece> {
        let (outfit, hex) = match id.split_once('_')? {
            ("item", hex) => (false, hex),
            ("outfit", hex) => (true, hex),
            _ => return None,
        };
        if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return None;
        }
        Some(Piece { hash: u32::from_str_radix(hex, 16).ok()?, outfit })
    }
}

/// The model whose body the looks fit: Lucia's.
pub const LOOK_BODY: &str = "player_story000_00";

/// A woman of the story whose own outfits Lucia can wear ("Lucia looks like
/// Mandy"): the model's outfit put on Lucia's body, which it shares. Jason
/// has another body; his rows are a true change of the model ([`Body`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Look {
    Mandy,
    MonaLisa,
    Vicki,
    Stefanie,
}

impl Look {
    pub const ALL: [Look; 4] = [Look::Mandy, Look::MonaLisa, Look::Vicki, Look::Stefanie];

    /// Its model's name (`crate::models::STORY_MODELS`).
    pub fn model(self) -> &'static str {
        match self {
            Look::Mandy => "cs_mandy",
            Look::MonaLisa => "cs_monalisa",
            Look::Vicki => "cs_vicki",
            Look::Stefanie => "cs_stefanie",
        }
    }

    /// Its id after `look_`.
    fn id(self) -> &'static str {
        match self {
            Look::Mandy => "mandy",
            Look::MonaLisa => "monalisa",
            Look::Vicki => "vicki",
            Look::Stefanie => "stefanie",
        }
    }

    /// The look of the model `name`, if it is one.
    pub fn of_model(name: &str) -> Option<Look> {
        Look::ALL.into_iter().find(|l| l.model() == name)
    }
}

/// A story model the player can become by a true change of the model
/// ([`Feature::BodySwap`]): a new ped of it takes the player's place, the
/// player's former ped is deleted, and a ped of that model near the player
/// gets the player's former model in its place (a swap both ways).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Body {
    Lucia,
    Jason,
    Mandy,
    MonaLisa,
    Vicki,
    Stefanie,
    Cal,
    Brian,
    DreQuan,
}

impl Body {
    pub const ALL: [Body; 9] =
        [Body::Lucia, Body::Jason, Body::Mandy, Body::MonaLisa, Body::Vicki, Body::Stefanie, Body::Cal, Body::Brian, Body::DreQuan];

    /// Its model's name (`crate::models::STORY_MODELS`).
    pub fn model(self) -> &'static str {
        match self {
            Body::Lucia => "player_story000_00",
            Body::Jason => "player_story000_01",
            Body::Mandy => "cs_mandy",
            Body::MonaLisa => "cs_monalisa",
            Body::Vicki => "cs_vicki",
            Body::Stefanie => "cs_stefanie",
            Body::Cal => "cs_cal",
            Body::Brian => "cs_brian_heder",
            Body::DreQuan => "cs_drequan",
        }
    }

    /// Its id after `body_`.
    fn id(self) -> &'static str {
        match self {
            Body::Lucia => "lucia",
            Body::Jason => "jason",
            Body::Mandy => "mandy",
            Body::MonaLisa => "monalisa",
            Body::Vicki => "vicki",
            Body::Stefanie => "stefanie",
            Body::Cal => "cal",
            Body::Brian => "brian",
            Body::DreQuan => "drequan",
        }
    }

    /// The body of the model `name`, if the swap offers it.
    pub fn of_model(name: &str) -> Option<Body> {
        Body::ALL.into_iter().find(|b| b.model() == name)
    }
}

/// Something the trainer does when asked: a menu row's Enter or a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    ClearWanted,
    /// A vehicle made in front of the player: one of the cheat list, or
    /// any model by its hash (a row of the game's own list).
    Spawn(CheatVehicle),
    /// Health to its most.
    Heal,
    /// God mode on, or off when it is on.
    GodMode,
    /// The player into the driver's seat of the vehicle the trainer spawned last.
    Seat,
    /// Whether each spawn puts the player into the driver's seat at once:
    /// on, or off when it is on.
    SeatAfterSpawn,
    /// Everything the player wears taken off, and remembered.
    ClothesOff,
    /// What the trainer took off put back on.
    ClothesOn,
    /// One piece taken off when it is worn, put back when the trainer took it off.
    Piece(Piece),
    /// The game's list of vehicles read again for the vehicle page.
    RefreshVehicles,
    /// Lucia in the look's first outfit, or in its next one when she wears
    /// that look already.
    Look(Look),
    /// The look taken off: what Lucia wore before put back.
    LookUndo,
    /// The player becomes a new ped of the body's model in the same place (a
    /// true change of the model), and a ped of that model nearby gets the
    /// player's former model.
    Body(Body),
    /// The player's own model back after a body swap, the same way.
    BodyUndo,
    /// [`Action::Look`] with the own outfits of a story character the
    /// game's files named that is not one of [`Look`]: its model's hash.
    /// Only the character page's bridge asks it, for a model it offered; it
    /// is no slot's (its id is not parsed back).
    LookModel(u64),
    /// [`Action::Body`] for a story character the game's files named that
    /// is not one of [`Body`]: its model's hash. As [`Action::LookModel`],
    /// only the bridge asks it.
    BodyModel(u64),
}

impl Action {
    /// Its id, as a slot names it after `palmline:`: `clear_wanted`,
    /// `spawn_<name>` (or `spawn_<hash>` for a vehicle without a name),
    /// `heal`, `god_mode`, `seat`, `seat_after_spawn`, `clothes_off`,
    /// `clothes_on`, `item_<hash>`, `outfit_<hash>`, `refresh_vehicles`,
    /// `look_<who>` (`mandy`, `monalisa`, `vicki`, `stefanie`), `look_undo`,
    /// `body_<who>` (`lucia`, `jason`, those four, `cal`, `brian`, `drequan`), `body_undo`.
    pub fn id(&self) -> String {
        match self {
            Action::Spawn(v) => format!("spawn_{}", v.id()),
            Action::Piece(p) => p.id(),
            Action::Look(l) => format!("look_{}", l.id()),
            Action::Body(b) => format!("body_{}", b.id()),
            Action::LookModel(m) => format!("look_{m:016x}"),
            Action::BodyModel(m) => format!("body_{m:016x}"),
            plain => plain.plain_id().unwrap_or_default().to_owned(),
        }
    }

    /// The id of an action without a payload.
    fn plain_id(&self) -> Option<&'static str> {
        Some(match self {
            Action::ClearWanted => "clear_wanted",
            Action::Heal => "heal",
            Action::GodMode => "god_mode",
            Action::Seat => "seat",
            Action::SeatAfterSpawn => "seat_after_spawn",
            Action::ClothesOff => "clothes_off",
            Action::ClothesOn => "clothes_on",
            Action::RefreshVehicles => "refresh_vehicles",
            Action::LookUndo => "look_undo",
            Action::BodyUndo => "body_undo",
            Action::Spawn(_) | Action::Piece(_) | Action::Look(_) | Action::Body(_) | Action::LookModel(_) | Action::BodyModel(_) => return None,
        })
    }

    /// The actions without a payload.
    const PLAIN: [Action; 10] = [
        Action::ClearWanted,
        Action::Heal,
        Action::GodMode,
        Action::Seat,
        Action::SeatAfterSpawn,
        Action::ClothesOff,
        Action::ClothesOn,
        Action::RefreshVehicles,
        Action::LookUndo,
        Action::BodyUndo,
    ];

    /// The action an id names; `None` for an id that names none. A spawn
    /// names a cheat vehicle by its id, or any model by its hash in 16
    /// lowercase hex digits (as a row of the game's own list does).
    pub fn parse(id: &str) -> Option<Action> {
        if let Some(a) = Action::PLAIN.iter().find(|a| a.plain_id() == Some(id)) {
            return Some(*a);
        }
        if let Some(p) = Piece::parse(id) {
            return Some(Action::Piece(p));
        }
        if let Some(look) = id.strip_prefix("look_") {
            return Look::ALL.into_iter().find(|l| l.id() == look).map(Action::Look);
        }
        if let Some(body) = id.strip_prefix("body_") {
            return Body::ALL.into_iter().find(|b| b.id() == body).map(Action::Body);
        }
        let vehicle = id.strip_prefix("spawn_")?;
        if let Some(&v) = CHEAT_VEHICLES.iter().find(|v| v.id() == vehicle) {
            return Some(Action::Spawn(v));
        }
        let hex = vehicle.len() == 16 && vehicle.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        let hash = u64::from_str_radix(vehicle, 16).ok().filter(|&h| hex && h != 0)?;
        Some(Action::Spawn(CheatVehicle { name: None, hash }))
    }

    pub fn feature(&self) -> Feature {
        match self {
            Action::ClearWanted => Feature::ClearWanted,
            Action::Spawn(_) | Action::RefreshVehicles => Feature::Spawn,
            Action::Heal => Feature::Heal,
            Action::GodMode => Feature::GodMode,
            Action::Seat | Action::SeatAfterSpawn => Feature::SeatInVehicle,
            Action::ClothesOff => Feature::ClothesOff,
            Action::ClothesOn => Feature::ClothesOn,
            Action::Piece(_) => Feature::ClothesPiece,
            Action::Look(_) | Action::LookModel(_) => Feature::ModelSwap,
            Action::LookUndo => Feature::ModelUndo,
            Action::Body(_) | Action::BodyModel(_) => Feature::BodySwap,
            Action::BodyUndo => Feature::BodyUndo,
        }
    }

    /// Every action a hotkey slot can name, the vehicles in the cheat list's
    /// order, then the player's, then the looks, then the bodies (a piece of
    /// clothing is the player's own and changes: only the menu offers it).
    pub fn all() -> Vec<Action> {
        CHEAT_VEHICLES
            .iter()
            .map(|&v| Action::Spawn(v))
            .chain(Action::PLAIN)
            .chain(Look::ALL.map(Action::Look))
            .chain(Body::ALL.map(Action::Body))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VERIFIED: &[u64] = &[
        c::PLAYER_PED_ID,
        c::IS_MODEL_A_VEHICLE,
        c::REQUEST_MODEL,
        c::SET_MODEL_AS_NO_LONGER_NEEDED,
        c::SET_WANTED_LEVEL,
        c::GET_WANTED_LEVEL,
        c::GET_ENTITY_COORDS,
        c::GET_ENTITY_HEADING,
    ];
    const CANDIDATES: &[u64] = &[c::CHANGE_PLAYER_PED, c::RESET_ENTITY_ALPHA, c::DELETE_ENTITY];

    /// Every function and stretch of code of build 1.0.2.1.
    fn every_function() -> Vec<&'static str> {
        let code = t::build("b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93").unwrap().code;
        code.iter().map(|x| x.name).chain([c::SPAWN_VEHICLE_HELPER]).collect()
    }

    #[test]
    fn a_feature_runs_only_with_all_it_calls_checked() {
        let functions = every_function();
        let all = Support { tick: true, table: true, commands: VERIFIED, candidates: CANDIDATES, functions: &functions };
        for f in [
            Feature::Spawn,
            Feature::ClearWanted,
            Feature::Heal,
            Feature::GodMode,
            Feature::SeatInVehicle,
            Feature::ClothesOff,
            Feature::VehicleCatalog,
            Feature::ModelSwap,
            Feature::ModelUndo,
            Feature::BodySwap,
            Feature::BodyUndo,
        ] {
            assert_eq!(f.missing(&all), None, "{f:?}");
        }
        // The swap needs its candidates and its code; nothing else does.
        let no_change = Support { candidates: &CANDIDATES[1..], ..all };
        assert_eq!(Feature::BodySwap.missing(&no_change), Some(Missing::Failed("CHANGE_PLAYER_PED")));
        assert_eq!(Feature::ModelSwap.missing(&no_change), None);
        let no_manager: Vec<&str> = functions.iter().copied().filter(|n| *n != t::SWITCH_MANAGER).collect();
        assert_eq!(Feature::BodyUndo.missing(&Support { functions: &no_manager, ..all }), Some(Missing::Failed(t::SWITCH_MANAGER)));
        // The look needs its own two functions beside the clothes'.
        let no_table: Vec<&str> = functions.iter().copied().filter(|n| *n != t::MODEL_OUTFIT_TABLE).collect();
        let no_look = Support { functions: &no_table, ..all };
        assert_eq!(Feature::ModelSwap.missing(&no_look), Some(Missing::Failed(t::MODEL_OUTFIT_TABLE)));
        assert_eq!(Feature::ClothesOff.missing(&no_look), None);
        let no_helper = Support { functions: &[], ..all };
        assert_eq!(Feature::Spawn.missing(&no_helper), Some(Missing::Failed(c::SPAWN_VEHICLE_HELPER)));
        assert_eq!(Feature::ClearWanted.missing(&no_helper), None);
        assert_eq!(Feature::Heal.missing(&no_helper), Some(Missing::Failed(t::TASK_QUEUE)));
        let no_get = Support { commands: &VERIFIED[..5], ..all };
        assert_eq!(Feature::BodySwap.missing(&no_get), Some(Missing::Failed("GET_ENTITY_COORDS")));
        assert_eq!(Feature::ClearWanted.missing(&no_get), Some(Missing::Failed("GET_WANTED_LEVEL")));
        assert_eq!(Feature::Spawn.missing(&Support { table: false, ..all }), Some(Missing::NoTable));
        assert_eq!(Feature::Spawn.missing(&Support { tick: false, ..all }), Some(Missing::NoTick));
        assert_eq!(Feature::ClearWanted.missing(&Support::default()), Some(Missing::NoTick));
        // One stretch of the clothing's code differs: the clothes stay greyed, health runs.
        let no_worn: Vec<&str> = functions.iter().copied().filter(|n| *n != t::WORN_ITEM_SEARCH).collect();
        let some = Support { functions: &no_worn, ..all };
        for f in [Feature::ClothesOff, Feature::ClothesOn, Feature::ClothesPiece] {
            assert_eq!(f.missing(&some), Some(Missing::Failed(t::WORN_ITEM_SEARCH)), "{f:?}");
        }
        assert_eq!(Feature::Heal.missing(&some), None);
        // The vehicle list needs no command, only its code.
        let no_text: Vec<&str> = functions.iter().copied().filter(|n| *n != t::LOCALIZED_TEXT).collect();
        let no_commands = Support { commands: &[], ..all };
        assert_eq!(Feature::VehicleCatalog.missing(&Support { functions: &no_text, ..no_commands }), Some(Missing::Failed(t::LOCALIZED_TEXT)));
        assert_eq!(Feature::VehicleCatalog.missing(&no_commands), None);
    }

    #[test]
    fn each_feature_needs_the_queue_and_its_group() {
        let with = |list: &[&str], groups: &[&[&str]]| {
            let want: std::collections::BTreeSet<&str> = groups.iter().flat_map(|g| g.iter().copied()).collect();
            let got: std::collections::BTreeSet<&str> = list.iter().copied().collect();
            assert_eq!(got, want);
            assert_eq!(got.len(), list.len(), "a name twice");
        };
        with(HEALTH_CODE, &[t::ALWAYS, t::HEALTH]);
        with(SEAT_CODE, &[t::ALWAYS, t::SPAWN_AND_SEAT]);
        with(CLOTHES_CODE, &[t::ALWAYS, t::CLOTHES]);
        with(VEHICLE_LIST_CODE, &[t::ALWAYS, t::VEHICLE_LIST]);
        with(LOOK_CODE, &[t::ALWAYS, t::CLOTHES, t::LOOK]);
        with(BODY_CODE, &[t::BODY_READS, t::PED_QUEUE, t::BODY]);
    }

    #[test]
    fn what_nothing_verified_supports_is_greyed_whatever_the_build() {
        let functions = every_function();
        let all = Support { tick: true, table: true, commands: VERIFIED, candidates: CANDIDATES, functions: &functions };
        assert_eq!(Feature::TeleportToWaypoint.missing(&all), Some(Missing::Unknown));
        assert_eq!(Feature::ALL.iter().filter(|f| f.needs().is_none()).count(), 1);
    }

    #[test]
    fn every_command_and_function_a_feature_calls_is_in_the_checked_lists() {
        let table = c::commands("b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93").expect("1.0.2.1");
        let functions = every_function();
        for f in Feature::ALL {
            let Some((commands, names)) = f.needs() else { continue };
            for (hash, name) in commands {
                let found = table.list.iter().find(|x| x.hash == *hash).unwrap_or_else(|| panic!("{name} not in the list"));
                assert_eq!(found.name, *name);
            }
            for name in names {
                assert!(functions.contains(name), "{f:?}: {name}");
            }
            for (hash, name) in f.candidates() {
                let found = table.candidates.iter().find(|x| x.hash == *hash).unwrap_or_else(|| panic!("{name} not a candidate"));
                assert_eq!(found.name, *name);
            }
        }
    }

    #[test]
    fn action_ids_go_both_ways_and_fit_a_slot() {
        let all = Action::all();
        assert_eq!(all.len(), CHEAT_VEHICLES.len() + 10 + Look::ALL.len() + Body::ALL.len());
        assert_eq!(all.len(), CHEAT_VEHICLES.len() + 23);
        let piece = Action::Piece(Piece { hash: 0x0012_ABCD, outfit: false });
        let outfit = Action::Piece(Piece { hash: 0xFFFF_0001, outfit: true });
        for a in all.iter().chain([&piece, &outfit]) {
            let id = a.id();
            assert_eq!(Action::parse(&id), Some(*a), "{id}");
            assert!((1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'), "{id}");
        }
        assert_eq!(piece.id(), "item_0012abcd");
        assert_eq!(outfit.id(), "outfit_ffff0001");
        assert_eq!(Action::parse("spawn_comet").map(|a| a.feature()), Some(Feature::Spawn));
        assert_eq!(Action::parse("spawn_3b9b283a5603d341").map(|a| a.id()).as_deref(), Some("spawn_3b9b283a5603d341"));
        assert_eq!(Action::parse("spawn_adder"), None, "the cheat list's names, or a hash");
        // Any model by its hash, as a row of the game's own list names it.
        let any = Action::parse("spawn_0123456789abcdef").unwrap();
        assert_eq!(any, Action::Spawn(CheatVehicle { name: None, hash: 0x0123_4567_89AB_CDEF }));
        assert_eq!(any.id(), "spawn_0123456789abcdef");
        assert_eq!(any.feature(), Feature::Spawn);
        let comet_by_hash = Action::Spawn(CheatVehicle { name: None, hash: 0xC39F_87F8_ECBD_A3FB });
        assert_eq!(Action::parse("spawn_c39f87f8ecbda3fb"), Some(comet_by_hash));
        for bad in ["spawn_0123456789ABCDEF", "spawn_123", "spawn_0000000000000000", "spawn_0123456789abcdef0", "spawn_+123456789abcdef"] {
            assert_eq!(Action::parse(bad), None, "{bad}");
        }
        assert_eq!(Action::parse("refresh_vehicles").map(|a| a.feature()), Some(Feature::Spawn));
        assert_eq!(Action::parse("god_mode").map(|a| a.feature()), Some(Feature::GodMode));
        assert_eq!(Action::parse("seat_after_spawn").map(|a| a.feature()), Some(Feature::SeatInVehicle));
        assert_eq!(Action::parse("item_12"), None, "eight digits");
        assert_eq!(Action::parse("item_0012ABCD"), None, "lower case");
        assert_eq!(Action::parse("hat_0012abcd"), None);
        assert_eq!(Action::parse("fly"), None);
        assert_eq!(Action::parse(""), None);
        assert!(!all.iter().any(|a| matches!(a, Action::Piece(_))), "pieces are the menu's");
        assert_eq!(Action::Look(Look::Mandy).id(), "look_mandy");
        assert_eq!(Action::parse("look_monalisa"), Some(Action::Look(Look::MonaLisa)));
        assert_eq!(Action::parse("look_undo").map(|a| a.feature()), Some(Feature::ModelUndo));
        assert_eq!(Action::parse("look_mandy").map(|a| a.feature()), Some(Feature::ModelSwap));
        assert_eq!(Action::parse("look_jason"), None);
        for l in Look::ALL {
            assert!(crate::models::STORY_MODELS.iter().any(|m| m.model == l.model() && !m.player), "{l:?}");
            assert_eq!(Look::of_model(l.model()), Some(l));
        }
        assert!(crate::models::STORY_MODELS.iter().any(|m| m.model == LOOK_BODY && m.who == "Lucia"));
        assert_eq!(Action::Body(Body::Mandy).id(), "body_mandy");
        assert_eq!(Action::parse("body_lucia"), Some(Action::Body(Body::Lucia)));
        assert_eq!(Action::parse("body_undo").map(|a| a.feature()), Some(Feature::BodyUndo));
        assert_eq!(Action::parse("body_monalisa").map(|a| a.feature()), Some(Feature::BodySwap));
        assert_eq!(Action::parse("body_jason"), Some(Action::Body(Body::Jason)), "Lucia swaps with Jason too");
        assert_eq!(Action::parse("body_nobody"), None);
        for b in Body::ALL {
            assert!(crate::models::STORY_MODELS.iter().any(|m| m.model == b.model()), "{b:?}");
            assert_eq!(Body::of_model(b.model()), Some(b));
        }
        assert_eq!(Body::ALL.len(), crate::models::STORY_MODELS.len(), "every story model is a body");
    }

    #[test]
    fn a_found_character_s_action_is_the_bridge_s_only() {
        let bert = crate::models::model_hash("cs_bert");
        let (look, body) = (Action::LookModel(bert), Action::BodyModel(bert));
        assert_eq!((look.feature(), body.feature()), (Feature::ModelSwap, Feature::BodySwap));
        assert_eq!(body.id(), format!("body_{bert:016x}"));
        assert_eq!(look.id(), format!("look_{bert:016x}"));
        assert_eq!((Action::parse(&look.id()), Action::parse(&body.id())), (None, None), "no slot names one");
        assert!(!Action::all().iter().any(|a| matches!(a, Action::LookModel(_) | Action::BodyModel(_))));
    }
}
