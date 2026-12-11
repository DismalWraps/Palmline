//! The ped-creation candidates (`palmline_game::commands`
//! `CREATE_PED_CANDIDATES`, none confirmed): which one a run uses
//! (`PALMLINE_MP_CREATE`, one per run), the slots each is given, and how
//! what it returns is tried as an entity.
//!
//! Shapes (own reading of the executable, low confidence):
//! - `key` (ranks 1, 1b, 1c): slot 0 a u32 model key of the game's u32 to
//!   u64 model map, slots 1-2 the place, slot 3 a float (the heading?),
//!   slots 4-11 zero (five flags, a float, a u64, a u32) -> one qword.
//! - `desc` (rank 2): a 0x30-byte description `{u32, u32, vec @+0x10, vec
//!   @+0x20}` in slots 0-5, then a u64 and a u32 -> one qword. The two u32
//!   are taken as the u64 model hash's halves (slot 0 the hash).
//! - `queue` (`PALMLINE_MP_CREATE=queue`): no command and no script; the
//!   game's spawn queue asked directly (`super::queue`, "Route B").
//! - `direct` (`PALMLINE_MP_CREATE=direct`): no command, no script, no
//!   queue; the game's own direct creation done by us (`super::direct`).
//!
//! What comes back is tried as a script handle (`GET_ENTITY_COORDS`), as an
//! entity's address (its model read, then its handle), and as an entity id
//! (resolved by reads, then its handle); the player's own ped is never
//! taken.

use palmline_game::commands as c;
use palmline_game::models::model_hash;
use palmline_modhost::command;

use super::game::Game;
use super::local;

/// How a candidate is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    Key,
    Desc,
    /// No script command: the game's spawn queue asked directly
    /// (`super::queue`, "Route B").
    Queue,
    /// No script command and no queue: the ped made at once
    /// (`super::direct`).
    Direct,
}

/// One ped-creation candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Creator {
    /// The research's rank: `1`, `1b`, `1c`, `2`.
    pub rank: &'static str,
    pub hash: u64,
    pub shape: Shape,
}

pub(crate) const CREATORS: [Creator; 4] = [
    Creator { rank: "1", hash: c::CREATE_PED_CANDIDATES[0], shape: Shape::Key },
    Creator { rank: "1b", hash: c::CREATE_PED_CANDIDATES[1], shape: Shape::Key },
    Creator { rank: "1c", hash: c::CREATE_PED_CANDIDATES[2], shape: Shape::Key },
    Creator { rank: "2", hash: c::CREATE_PED_CANDIDATES[3], shape: Shape::Desc },
];

/// `PALMLINE_MP_CREATE=queue`: no candidate command; a ped asked of the
/// game's spawn queue without a script (`super::queue`).
pub(crate) const QUEUE: Creator = Creator { rank: "queue", hash: 0, shape: Shape::Queue };

/// `PALMLINE_MP_CREATE=direct`: no candidate command; a ped made at once
/// without a script (`super::direct`).
pub(crate) const DIRECT: Creator = Creator { rank: "direct", hash: 0, shape: Shape::Direct };

impl Creator {
    /// `rank 1b (0x0565f19b487129c6)`, as the log names it.
    pub(crate) fn label(&self) -> String {
        match self.shape {
            Shape::Queue => "queue (the game's spawn queue, no script: Route B)".to_owned(),
            Shape::Direct => "direct (made at once, no script, no queue)".to_owned(),
            _ => format!("rank {} ({:#018x})", self.rank, self.hash),
        }
    }
}

/// The candidate `value` names: its rank (`1`, `1b`, `1c`, `2`), its
/// number in the list (`#1`..`#4`), or its hash in hex (all of it, or the
/// first eight digits, as the table's names carry them); `queue` the
/// spawn queue ([`QUEUE`]); `direct` made at once ([`DIRECT`]).
pub(crate) fn parse_creator(value: &str) -> Result<&'static Creator, String> {
    let v = value.trim().to_ascii_lowercase();
    if v == QUEUE.rank {
        return Ok(&QUEUE);
    }
    if v == DIRECT.rank {
        return Ok(&DIRECT);
    }
    let v = v.strip_prefix("create_ped_").unwrap_or(&v);
    let hex = v.strip_prefix("0x").unwrap_or(v);
    CREATORS
        .iter()
        .find(|cr| cr.rank == v)
        .or_else(|| v.strip_prefix('#').and_then(|n| n.parse::<usize>().ok()).and_then(|n| CREATORS.get(n.checked_sub(1)?)))
        .or_else(|| {
            let full = |cr: &&Creator| format!("{:016x}", cr.hash);
            (hex.len() >= 8 && hex.chars().all(|ch| ch.is_ascii_hexdigit())).then(|| CREATORS.iter().find(|cr| full(cr).starts_with(hex)))?
        })
        .ok_or_else(|| {
            format!(
                "{value:?} names no ped-creation candidate: use {}, queue or direct",
                CREATORS.iter().map(|cr| format!("{} ({:08x})", cr.rank, cr.hash >> 32)).collect::<Vec<_>>().join(", ")
            )
        })
}

/// Lucia's model's u32 key (research, the u32 to u64 map): the joaat of
/// her model's name, so Jason's is taken the same way.
pub(crate) const LUCIA_KEY: u32 = 0xE472_B687;
/// Jason's model's u32 key: the joaat of `player_story000_01`.
pub(crate) const JASON_KEY: u32 = 0xAE24_49EF;

/// The u32 key of `model` for the `key` shape: the two story models' are
/// known; another from `PALMLINE_MP_KEY` (`override_key`); else none.
pub(crate) fn key_for(model: u64, override_key: Option<u32>) -> Option<u32> {
    override_key.or_else(|| {
        [("player_story000_00", LUCIA_KEY), ("player_story000_01", JASON_KEY)]
            .into_iter()
            .find(|&(name, _)| model == model_hash(name))
            .map(|(_, key)| key)
    })
}

/// The slots for `creator` making `model` (key `key`) at `at` facing `heading`.
pub(crate) fn args(creator: &Creator, model: u64, key: Option<u32>, at: [f32; 3], heading: f32) -> Option<Vec<u64>> {
    let [xy, z] = command::vec_slots(at);
    match creator.shape {
        Shape::Key => {
            let mut a = vec![0u64; 12];
            a[0] = u64::from(key?);
            a[1] = xy;
            a[2] = z;
            a[3] = command::float(heading);
            Some(a)
        }
        Shape::Desc => {
            let mut a = vec![0u64; 8];
            a[0] = model;
            a[2] = xy;
            a[3] = z;
            Some(a)
        }
        Shape::Queue | Shape::Direct => None,
    }
}

/// A place `metres` to the right of `at` facing `heading` (forward is
/// `(-sin h, cos h)`, the game's way: the trainer probe's reading).
pub(crate) fn beside(at: [f32; 3], heading: f32, metres: f32) -> [f32; 3] {
    [at[0] + metres * heading.cos(), at[1] + metres * heading.sin(), at[2]]
}

/// How a returned value was found to be an entity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Found {
    pub how: &'static str,
    pub handle: [u64; 2],
    pub at: [f32; 3],
}

fn near(a: [f32; 3], b: [f32; 3], metres: f32) -> bool {
    a.iter().zip(&b).map(|(p, q)| (p - q) * (p - q)).sum::<f32>() <= metres * metres
}

/// Tries `result` (the call's first two slots) as an entity of `model`
/// near `want`: a handle, an address, an id. Each try said to `say`
/// (`quiet` says only what is found). The player's ped never counts.
pub(crate) fn resolve(
    game: &mut dyn Game,
    result: [u64; 2],
    model: u64,
    want: [f32; 3],
    quiet: bool,
    say: &mut dyn FnMut(String),
) -> Option<Found> {
    let player = local::player_ped(game);
    let player_entity = game.player_entity();
    let mut tries: Vec<(&'static str, [u64; 2])> = Vec::new();
    if result != [0, 0] {
        tries.push(("as a handle", result));
        if result[1] != 0 {
            tries.push(("its first slot as a handle", [result[0], 0]));
        }
    }
    let as_entity = |game: &mut dyn Game, entity: usize, how: &'static str, say: &mut dyn FnMut(String)| -> Option<[u64; 2]> {
        if entity == 0 || Some(entity) == player_entity {
            return None;
        }
        let m = game.entity_model(entity);
        if !quiet {
            say(format!("{how}: entity {entity:#x} reads model {m:?}"));
        }
        if m != Some(model) {
            return None;
        }
        game.handle_of(entity)
    };
    if let Some(h) = as_entity(game, result[0] as usize, "as an address", say) {
        tries.push(("as an address", h));
    }
    let id = result[0] as u32;
    if let Some(e) = game.entity_by_id(id)
        && let Some(h) = as_entity(game, e, "as an entity id", say)
    {
        tries.push(("as an entity id", h));
    }
    for (how, handle) in tries {
        if Some(handle) == player || handle == [0, 0] {
            continue;
        }
        let at = local::coords(game, handle);
        if !quiet {
            say(format!("{how}: handle {:#x}:{:#x} is at {at:?}", handle[0], handle[1]));
        }
        if let Some(at) = at.filter(|p| *p != [0.0; 3] && near(*p, want, 10.0)) {
            return Some(Found { how, handle, at });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp::game::tests::Fake;

    #[test]
    fn a_candidate_is_named_by_rank_number_or_hash() {
        assert_eq!(parse_creator("1").unwrap().hash, c::CREATE_PED_CANDIDATES[0]);
        assert_eq!(parse_creator("1B").unwrap().rank, "1b");
        assert_eq!(parse_creator("#4").unwrap().rank, "2");
        assert_eq!(parse_creator("0565f19b").unwrap().rank, "1b");
        assert_eq!(parse_creator("CREATE_PED_DE519674").unwrap().rank, "2");
        assert_eq!(parse_creator("0x2871a7b6560a108e").unwrap().rank, "1c");
        assert_eq!(parse_creator(" Queue ").unwrap().shape, Shape::Queue);
        assert!(args(&QUEUE, 0x55, Some(1), [0.0; 3], 0.0).is_none(), "the queue takes no slots");
        assert_eq!(parse_creator("Direct ").unwrap().shape, Shape::Direct);
        assert!(args(&DIRECT, 0x55, Some(1), [0.0; 3], 0.0).is_none(), "direct takes no slots");
        for bad in ["", "3", "#0", "#5", "cf90", "zzzzzzzz"] {
            assert!(parse_creator(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_slots_follow_each_shape() {
        let at = [1.0, 2.0, 3.0];
        let key = args(&CREATORS[0], 0x55, Some(0xE472_B687), at, 0.5).unwrap();
        assert_eq!(key.len(), 12);
        assert_eq!(key[0], 0xE472_B687);
        assert_eq!(command::vec3(&key[1..3]), at);
        assert_eq!(key[3], command::float(0.5));
        assert!(key[4..].iter().all(|&s| s == 0));
        assert!(args(&CREATORS[1], 0x55, None, at, 0.5).is_none(), "no key, no call");
        let desc = args(&CREATORS[3], 0x1122_3344_5566_7788, None, at, 0.5).unwrap();
        assert_eq!(desc.len(), 8);
        assert_eq!(desc[0], 0x1122_3344_5566_7788);
        assert_eq!(command::vec3(&desc[2..4]), at);
        assert!(desc[1] == 0 && desc[4..].iter().all(|&s| s == 0));
    }

    #[test]
    fn the_story_models_keys_are_known() {
        assert_eq!(key_for(model_hash("player_story000_00"), None), Some(LUCIA_KEY));
        assert_eq!(key_for(model_hash("player_story000_01"), None), Some(JASON_KEY));
        assert_eq!(key_for(model_hash("player_story000_01"), Some(7)), Some(7));
        assert_eq!(key_for(model_hash("a_m_y_beach_01"), None), None);
        // Both are the joaat of the model's name.
        assert_eq!(crate::trainer::catalog::joaat("player_story000_00"), LUCIA_KEY);
        assert_eq!(crate::trainer::catalog::joaat("player_story000_01"), JASON_KEY);
    }

    #[test]
    fn beside_is_to_the_right() {
        // Heading 0 faces +y: the right is +x.
        let p = beside([0.0, 0.0, 1.0], 0.0, 3.0);
        assert!((p[0] - 3.0).abs() < 1e-5 && p[1].abs() < 1e-5 && p[2] == 1.0);
    }

    #[test]
    fn a_result_is_tried_as_handle_address_and_id_but_never_as_the_player() {
        let mut game = Fake::with_player();
        let model = model_hash("player_story000_00");
        let want = [13.0, 20.0, 5.0];
        // The player's own handle near the place: not taken.
        let mut lines = Vec::new();
        assert_eq!(resolve(&mut game, [0xAAAA, 0x0001_0002], model, [10.0, 20.0, 5.0], false, &mut |l| lines.push(l)), None);
        // An address of an entity of the model, with a handle near the place.
        game.models.insert(0x2000, model);
        game.handles.insert(0x2000, [0xB, 0xC]);
        game.coords.insert([0xB, 0xC], want);
        let f = resolve(&mut game, [0x2000, 0], model, want, true, &mut |l| lines.push(l)).unwrap();
        assert_eq!((f.how, f.handle), ("as an address", [0xB, 0xC]));
        // An id that resolves to it.
        game.ids.insert(0x77, 0x2000);
        let f = resolve(&mut game, [0x77, 0], model, want, true, &mut |l| lines.push(l)).unwrap();
        assert_eq!(f.how, "as an entity id");
        // A handle itself.
        game.coords.insert([0x9, 0x1], want);
        let f = resolve(&mut game, [0x9, 0x1], model, want, true, &mut |l| lines.push(l)).unwrap();
        assert_eq!(f.how, "as a handle");
        // Far from the place: nothing.
        assert!(resolve(&mut game, [0x9, 0x1], model, [500.0, 0.0, 0.0], true, &mut |l| lines.push(l)).is_none());
        // The player's entity as an address: not taken.
        game.handles.insert(0x1000, [0xAAAA, 0x0001_0002]);
        assert!(resolve(&mut game, [0x1000, 0], model, [10.0, 20.0, 5.0], true, &mut |l| lines.push(l)).is_none());
    }
}
