//! The trainer's pages in the F2 menu (`palmline_modhost::menu`'s play
//! pages: the small panel at the top left), its words from the locale
//! catalogs (`trainer.*`), and the actions it offers the hotkey slots.
//!
//! A row runs only when its feature runs in this session
//! (`super::missing`); every other row is greyed with "not available in
//! this build yet" and the reason, in its detail and on Enter. While "no
//! nudity" is on (`PALMLINE_NO_NUDITY`), the rows that would take clothes
//! off are greyed with that reason instead. The vehicle page lists the
//! game's own vehicles under their classes (`super::catalog`). The
//! character page offers each player a true change of the model with each
//! other story character (`super::body`: a swap both ways, nothing left
//! standing) and Lucia the looks of the story's women (their own outfits on
//! her body, `super::clothes::Look`); a player's rows run while the player
//! plays that character. The bridge (`crate::bridge`) gets the same page as
//! a row per player with the models to pick ([`bridge_rows`]): the story
//! characters above, then every other one the game's files named
//! (`palmline_game::models::characters`).

use palmline_core::i18n::{format as fmt, text as t};
use palmline_game::models::{CHEAT_VEHICLES, Character, CheatVehicle, STORY_MODELS, StoryModel, model_hash};
use palmline_game::trainer::{Action, Body, Feature, LOOK_BODY, Look, Missing, Piece, SLOT_PREFIX};
use palmline_modhost::menu::{Choice, Page, PlayPage, PlayRow};

use super::catalog::List;

/// What the rows show beside what runs: the toggles, the switch, and the
/// pieces of the last reading of what the player wears (worn or taken off
/// by the trainer; `None` before a reading).
#[derive(Clone, Debug, Default)]
pub(crate) struct Now {
    pub god: bool,
    pub seat_after: bool,
    pub no_nudity: bool,
    pub pieces: Option<Vec<(Piece, bool)>>,
    /// The vehicle page's list; `None` before one was read.
    pub vehicles: Option<List>,
    /// The look on the player: its model, its outfit's place among those
    /// it steps through (from 0) and their number.
    pub look: Option<(u64, usize, usize)>,
    /// The model of the body the player plays by a true swap, while one is played.
    pub body: Option<u64>,
    /// The character the player plays at heart: the own model while a swap
    /// is played, else the player's model; `None` before a reading.
    pub player: Option<u64>,
    /// The models a look found no outfits of in this session: the bridge's
    /// look row no longer offers them.
    pub no_outfits: Vec<u64>,
}

/// Why `feature` does not run, in the player's language.
pub(crate) fn why(feature: Feature, m: &Missing) -> String {
    match m {
        Missing::NoTick => t("trainer.why.no_tick").to_owned(),
        Missing::NoTable => t("trainer.why.no_table").to_owned(),
        Missing::Failed(name) => fmt("trainer.why.failed", &[name]),
        Missing::Unknown => t(match feature {
            Feature::TeleportToWaypoint => "trainer.why.unknown_waypoint",
            Feature::ModelSwap | Feature::ModelUndo | Feature::BodySwap | Feature::BodyUndo => "trainer.why.unknown_model",
            _ => "trainer.why.no_table",
        })
        .to_owned(),
    }
}

/// A vehicle's name as a row shows it: its model's name with a capital
/// (short names in capitals), or "Unnamed vehicle <hash>".
pub(crate) fn vehicle_label(v: &CheatVehicle) -> String {
    match v.name {
        Some(n) if n.len() <= 3 => n.to_ascii_uppercase(),
        Some(n) => {
            let mut c = n.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        }
        None => fmt("trainer.row.unnamed_vehicle", &[&format!("{:08x}", v.hash >> 32)]),
    }
}

/// A piece's name as a row shows it: "Item 1a2b3c4d" or "Outfit 1a2b3c4d".
fn piece_label(p: Piece) -> String {
    fmt(if p.outfit { "trainer.row.outfit" } else { "trainer.row.item" }, &[&format!("{:08x}", p.hash)])
}

/// A greyed row: `title` and `reason` first in its detail, then `about`.
fn greyed(label: String, title: &str, reason: String, about: Vec<String>) -> PlayRow {
    PlayRow {
        label,
        value: t("trainer.value.unavailable").to_owned(),
        action: None,
        note: format!("{title} {reason}"),
        detail: [title.to_owned(), reason].into_iter().chain(about).collect(),
    }
}

/// A row greyed by "no nudity".
fn refused(label: String, about: Vec<String>) -> PlayRow {
    greyed(label, t("trainer.why.no_nudity_title"), t("trainer.why.no_nudity").to_owned(), about)
}

/// A row for `feature`: it runs `action` when the feature runs, else it is greyed with why.
fn row(
    label: String,
    feature: Feature,
    action: Option<Action>,
    about: Vec<String>,
    missing: &dyn Fn(Feature) -> Option<Missing>,
) -> PlayRow {
    match (missing(feature), action) {
        (None, Some(a)) => {
            let id = a.id();
            let mut detail = about;
            detail.push(fmt("trainer.detail.hotkey", &[&format!("{SLOT_PREFIX}:{id}")]));
            PlayRow { note: fmt("trainer.note.queued", &[&label]), label, value: String::new(), action: Some(id), detail }
        }
        (m, _) => greyed(label, t("trainer.why.title"), why(feature, &m.unwrap_or(Missing::Unknown)), about),
    }
}

/// A toggle's row: as [`row`], its value on or off while it runs.
fn toggle(label: String, feature: Feature, action: Action, on: bool, about: Vec<String>, missing: &dyn Fn(Feature) -> Option<Missing>) -> PlayRow {
    let mut r = row(label, feature, Some(action), about, missing);
    if r.action.is_some() {
        r.value = t(if on { "trainer.value.on" } else { "trainer.value.off" }).to_owned();
    }
    r
}

fn about(key: &str) -> Vec<String> {
    vec![t(key).to_owned()]
}

/// The panel's title, its closing words and the four play pages, as the
/// session's features allow. Asks for a new reading of what the player
/// wears, for the next time.
pub(crate) fn play_pages() -> (String, String, Vec<(Page, PlayPage)>) {
    super::ask_for_a_reading();
    build(&super::missing, &super::now_state())
}

fn build(missing: &dyn Fn(Feature) -> Option<Missing>, now: &Now) -> (String, String, Vec<(Page, PlayPage)>) {
    let legend = t("trainer.legend").to_owned();
    let page = |name: &str, action: &str| PlayPage {
        name: t(name).to_owned(),
        action_word: t(action).to_owned(),
        legend: legend.clone(),
        ..PlayPage::default()
    };

    let mut vehicles = page("trainer.page.vehicles", "trainer.action.spawn");
    vehicle_rows(&mut vehicles, missing, now);
    vehicles.headings.push((vehicles.rows.len(), t("trainer.heading.options").to_owned()));
    let seat_after = about("trainer.detail.seat_after");
    vehicles.rows.push(toggle(t("trainer.row.seat").to_owned(), Feature::SeatInVehicle, Action::SeatAfterSpawn, now.seat_after, seat_after, missing));
    vehicles.rows.push(row(t("trainer.row.seat_last").to_owned(), Feature::SeatInVehicle, Some(Action::Seat), about("trainer.detail.seat_last"), missing));
    let refresh = about("trainer.detail.refresh_vehicles");
    vehicles.rows.push(row(t("trainer.row.refresh_vehicles").to_owned(), Feature::Spawn, Some(Action::RefreshVehicles), refresh, missing));

    let mut player = page("trainer.page.player", "trainer.action.run");
    player.rows.push(toggle(t("trainer.row.god_mode").to_owned(), Feature::GodMode, Action::GodMode, now.god, about("trainer.detail.god_mode"), missing));
    let wanted = about("trainer.detail.clear_wanted");
    player.rows.push(row(t("trainer.row.clear_wanted").to_owned(), Feature::ClearWanted, Some(Action::ClearWanted), wanted, missing));
    player.rows.push(row(t("trainer.row.heal").to_owned(), Feature::Heal, Some(Action::Heal), about("trainer.detail.heal"), missing));
    player.rows.push(row(t("trainer.row.waypoint").to_owned(), Feature::TeleportToWaypoint, None, Vec::new(), missing));

    let mut clothing = page("trainer.page.clothing", "trainer.action.run");
    clothing.headings.push((0, t("trainer.heading.all_at_once").to_owned()));
    let off = t("trainer.row.clothes_off").to_owned();
    // "Clothes off" keeps the underwear on, so it runs with "no nudity" on too.
    clothing.rows.push(row(off, Feature::ClothesOff, Some(Action::ClothesOff), about("trainer.detail.clothes_off"), missing));
    clothing.rows.push(row(t("trainer.row.clothes_on").to_owned(), Feature::ClothesOn, Some(Action::ClothesOn), about("trainer.detail.clothes_on"), missing));
    clothing.headings.push((2, t("trainer.heading.piece_by_piece").to_owned()));
    clothing.rows.extend(piece_rows(missing, now));

    let mut character = page("trainer.page.character", "trainer.action.run");
    character.headings.push((0, t("trainer.heading.models").to_owned()));
    character.rows.extend(character_rows(missing, now));

    let pages =
        vec![(Page::Vehicles, vehicles), (Page::Player, player), (Page::Clothing, clothing), (Page::Character, character)];
    (t("trainer.title").to_owned(), t("trainer.closes").to_owned(), pages)
}

/// Whether the player plays `model` at heart (the own model while a swap
/// is played), or that is not read yet.
fn plays(now: &Now, model: &str) -> bool {
    now.player.is_none_or(|p| p == model_hash(model))
}

/// The story character of `model`.
fn story(model: &str) -> Option<&'static StoryModel> {
    STORY_MODELS.iter().find(|m| m.model == model)
}

/// The players' names, for what any of them does ("Lucia/Jason").
fn players_who() -> String {
    STORY_MODELS.iter().filter(|m| m.player).map(|m| m.who).collect::<Vec<_>>().join("/")
}

/// As [`row`], for a row of `who`: greyed with why while the player plays another character.
fn row_of(
    who: &StoryModel,
    label: String,
    feature: Feature,
    action: Action,
    about: Vec<String>,
    missing: &dyn Fn(Feature) -> Option<Missing>,
    now: &Now,
) -> PlayRow {
    if missing(feature).is_none() && !plays(now, who.model) {
        return greyed(label, t("trainer.why.title"), fmt("trainer.why.other_body", &[&who.who]), about);
    }
    row(label, feature, Some(action), about, missing)
}

/// The character rows: each player swapped with each other story model (a
/// true change of the model both ways, [`Body`]), Lucia in the looks of the
/// story's women (their own outfits on her body; Enter again: the next
/// outfit), then the undos. A player's rows run while the player plays that
/// character at heart; the other's are greyed with why.
pub(crate) fn character_rows(missing: &dyn Fn(Feature) -> Option<Missing>, now: &Now) -> Vec<PlayRow> {
    let mut rows = Vec::new();
    for who in STORY_MODELS.iter().filter(|m| m.player) {
        for other in STORY_MODELS.iter().filter(|m| m.who != who.who) {
            let Some(body) = Body::of_model(other.model) else { continue };
            let about = vec![t("trainer.detail.body").to_owned(), fmt("trainer.detail.model", &[&other.model])];
            let label = fmt("trainer.row.model_of", &[&who.who, &other.who]);
            let mut r = row_of(who, label, Feature::BodySwap, Action::Body(body), about, missing, now);
            if r.action.is_some() && now.body == Some(model_hash(other.model)) {
                r.value = t("trainer.value.on").to_owned();
            }
            rows.push(r);
        }
        if who.model != LOOK_BODY {
            continue;
        }
        for look in Look::ALL {
            let other = story(look.model()).map_or(look.model(), |m| m.who);
            let about = vec![fmt("trainer.detail.look", &[&other]), fmt("trainer.detail.model", &[&look.model()])];
            let label = fmt("trainer.row.look_of", &[&who.who, &other]);
            let mut r = row_of(who, label, Feature::ModelSwap, Action::Look(look), about, missing, now);
            if let Some((_, i, n)) = now.look.filter(|&(m, i, n)| r.action.is_some() && m == model_hash(look.model()) && i < n) {
                r.value = fmt("trainer.value.look_outfit", &[&(i + 1), &n]);
            }
            rows.push(r);
        }
    }
    for who in STORY_MODELS.iter().filter(|m| m.player) {
        let model = fmt("trainer.detail.model", &[&who.model]);
        if who.model == LOOK_BODY {
            let about = vec![t("trainer.detail.look_undo").to_owned(), model.clone()];
            rows.push(row_of(who, fmt("trainer.row.look_undo", &[&who.who]), Feature::ModelUndo, Action::LookUndo, about, missing, now));
        }
        let about = vec![t("trainer.detail.body_undo").to_owned(), model];
        rows.push(row_of(who, fmt("trainer.row.model_undo", &[&who.who]), Feature::BodyUndo, Action::BodyUndo, about, missing, now));
    }
    rows
}

/// A row of the character page as the bridge gives it (`crate::bridge`):
/// one per player's swap and for the looks, each with the models to pick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BridgeRow {
    /// What runs it: `swap_<player>`, `look_lucia`, `look_undo`,
    /// `body_undo`; `None`: greyed, its detail starts with why.
    pub id: Option<String>,
    /// Its label; `{0}` stands for the character picked (in the detail too).
    pub label: String,
    /// What it shows beside the label when no model is picked ("unavailable").
    pub value: String,
    pub detail: Vec<String>,
    /// The models to pick from: model name, character's name, and what the
    /// row shows while that one is picked ("on", the look's outfit; often empty).
    pub choices: Vec<(String, String, String)>,
}

/// A bridge row: runs as `id` when `feature` runs and the player plays
/// `who` (any character for `None`), else greyed with why.
#[allow(clippy::too_many_arguments)]
fn bridge_row(
    id: String,
    label: String,
    feature: Feature,
    who: Option<&StoryModel>,
    about: Vec<String>,
    choices: Vec<(String, String, String)>,
    missing: &dyn Fn(Feature) -> Option<Missing>,
    now: &Now,
) -> BridgeRow {
    let reason = match missing(feature) {
        Some(m) => Some(why(feature, &m)),
        None => who.filter(|w| !plays(now, w.model)).map(|w| fmt("trainer.why.other_body", &[&w.who])),
    };
    match reason {
        Some(reason) => BridgeRow {
            id: None,
            label,
            value: t("trainer.value.unavailable").to_owned(),
            detail: [t("trainer.why.title").to_owned(), reason].into_iter().chain(about).collect(),
            choices,
        },
        None => BridgeRow { id: Some(id), label, value: String::new(), detail: about, choices },
    }
}

/// The character page for the bridge: "<player>: swap with <model>" per
/// player, "Lucia looks like <model>", each with its models to pick, then
/// the look's and the swap's undo; once the character played is read, only
/// the rows of that one (and the swap's undo). The models: `list`
/// (`palmline_game::models::characters`), the story characters named by
/// hand first. A swap offers every one but the player; the look its women
/// ([`Look`]), then every character found in the game's files whose
/// outfits no look of this session missed (`now.no_outfits`): whether a
/// model has outfits only the game says, when the look runs.
pub(crate) fn bridge_rows(missing: &dyn Fn(Feature) -> Option<Missing>, now: &Now, list: &[Character]) -> Vec<BridgeRow> {
    let mut out = Vec::new();
    // Once the character played is read, only its rows: a tester found the other
    // player's rows, greyed with "unavailable", confusing ("often it only says not
    // available"). Before that, every player's row, as they all run then.
    let shown = |who: &StoryModel| now.player.is_none() || plays(now, who.model);
    for who in STORY_MODELS.iter().filter(|m| m.player && shown(m)) {
        let Some(me) = Body::of_model(who.model) else { continue };
        let choices = list
            .iter()
            .filter(|o| o.model != who.model && (!o.known || Body::of_model(&o.model).is_some()))
            .map(|o| {
                let on = plays(now, who.model) && now.body == Some(model_hash(&o.model));
                (o.model.clone(), o.who.clone(), if on { t("trainer.value.on").to_owned() } else { String::new() })
            })
            .collect();
        let id = Action::Body(me).id().replacen("body_", "swap_", 1);
        let label = fmt("trainer.row.model_of", &[&who.who, &"{0}"]);
        out.push(bridge_row(id, label, Feature::BodySwap, Some(who), about("trainer.detail.body"), choices, missing, now));
    }
    if let Some(lucia) = story(LOOK_BODY).filter(|l| shown(l)) {
        let value = |model: &str| match now.look {
            Some((m, i, n)) if m == model_hash(model) && i < n => fmt("trainer.value.look_outfit", &[&(i + 1), &n]),
            _ => String::new(),
        };
        let mut choices: Vec<(String, String, String)> =
            Look::ALL.iter().map(|l| (l.model().to_owned(), story(l.model()).map_or(l.model(), |m| m.who).to_owned(), value(l.model()))).collect();
        choices.extend(
            list.iter()
                .filter(|c| !c.known && !c.player && !now.no_outfits.contains(&model_hash(&c.model)))
                .map(|c| (c.model.clone(), c.who.clone(), value(&c.model))),
        );
        let label = fmt("trainer.row.look_of", &[&lucia.who, &"{0}"]);
        out.push(bridge_row("look_lucia".into(), label, Feature::ModelSwap, Some(lucia), vec![fmt("trainer.detail.look", &[&"{0}"])], choices, missing, now));
        let label = fmt("trainer.row.look_undo", &[&lucia.who]);
        out.push(bridge_row("look_undo".into(), label, Feature::ModelUndo, Some(lucia), about("trainer.detail.look_undo"), Vec::new(), missing, now));
    }
    let base = now.player.and_then(|p| STORY_MODELS.iter().find(|m| m.player && model_hash(m.model) == p)).map_or_else(players_who, |m| m.who.to_owned());
    let label = fmt("trainer.row.model_undo", &[&base]);
    out.push(bridge_row("body_undo".into(), label, Feature::BodyUndo, None, about("trainer.detail.body_undo"), Vec::new(), missing, now));
    out
}

/// The vehicle rows: the game's own list under its classes' headings, or
/// the cheat vehicles the game knows now where that list is not read, or
/// one greyed row that says why there are none. Where spawning does not run
/// at all, the cheat vehicles greyed with the reason.
fn vehicle_rows(page: &mut PlayPage, missing: &dyn Fn(Feature) -> Option<Missing>, now: &Now) {
    let cheat_row = |v: &CheatVehicle, extra: Option<&str>| {
        let mut about = vec![t("trainer.detail.spawn").to_owned(), fmt("trainer.detail.model", &[&format!("{:#018x}", v.hash)])];
        about.extend(extra.map(|k| t(k).to_owned()));
        row(vehicle_label(v), Feature::Spawn, Some(Action::Spawn(*v)), about, missing)
    };
    let none = |reason: &str| greyed(t("trainer.row.vehicle_list").to_owned(), t("trainer.why.no_vehicles"), t(reason).to_owned(), Vec::new());
    if missing(Feature::Spawn).is_some() {
        page.headings.push((0, t("trainer.heading.cheat_vehicles").to_owned()));
        page.rows.extend(CHEAT_VEHICLES.iter().map(|v| cheat_row(v, None)));
        return;
    }
    match &now.vehicles {
        None => page.rows.push(none("trainer.why.vehicles_not_read")),
        Some(List::Known(known)) => {
            page.headings.push((0, t("trainer.heading.known_cheat_vehicles").to_owned()));
            if known.is_empty() {
                page.rows.push(none("trainer.why.no_vehicle_known"));
            }
            page.rows.extend(known.iter().map(|v| cheat_row(v, Some("trainer.detail.known_cheat_vehicle"))));
        }
        Some(List::Game(list)) => {
            let mut class = None;
            for e in list {
                let label = e.class_label();
                if class.as_ref() != Some(&label) {
                    page.headings.push((page.rows.len(), label.clone()));
                    class = Some(label.clone());
                }
                let mut about = vec![t("trainer.detail.spawn").to_owned(), fmt("trainer.detail.class", &[&label])];
                about.extend(e.make.as_ref().map(|m| fmt("trainer.detail.make", &[m])));
                about.push(fmt("trainer.detail.model", &[&format!("{:#018x}", e.hash)]));
                about.push(t("trainer.detail.game_list").to_owned());
                page.rows.push(row(e.label(), Feature::Spawn, Some(Action::Spawn(e.spawn())), about, missing));
            }
        }
    }
}

/// The piece-by-piece rows: one per piece of the last reading (Enter takes
/// it off or puts it back), or one greyed row that says why there are none.
fn piece_rows(missing: &dyn Fn(Feature) -> Option<Missing>, now: &Now) -> Vec<PlayRow> {
    let label = t("trainer.row.clothes_piece").to_owned();
    if missing(Feature::ClothesPiece).is_some() {
        return vec![row(label, Feature::ClothesPiece, None, Vec::new(), missing)];
    }
    let none = |reason: &str| vec![greyed(label.clone(), t("trainer.why.no_pieces"), t(reason).to_owned(), Vec::new())];
    let Some(pieces) = now.pieces.as_ref() else { return none("trainer.why.not_read") };
    if pieces.is_empty() {
        return none("trainer.why.nothing_worn");
    }
    pieces
        .iter()
        .map(|&(piece, worn)| {
            let mut about = about("trainer.detail.piece");
            about.push(t(if piece.outfit { "trainer.detail.outfit" } else { "trainer.detail.item" }).to_owned());
            if worn && now.no_nudity {
                return refused(piece_label(piece), about);
            }
            let mut r = row(piece_label(piece), Feature::ClothesPiece, Some(Action::Piece(piece)), about, missing);
            r.value = t(if worn { "trainer.value.worn" } else { "trainer.value.taken_off" }).to_owned();
            r
        })
        .collect()
}

/// The trainer's actions that run in this session, as the hotkey slots offer them.
pub(crate) fn hotkey_choices() -> Vec<Choice> {
    choices(&super::missing)
}

fn choices(missing: &dyn Fn(Feature) -> Option<Missing>) -> Vec<Choice> {
    Action::all()
        .into_iter()
        .filter(|a| missing(a.feature()).is_none())
        .map(|a| {
            let label = match a {
                Action::ClearWanted => t("trainer.row.clear_wanted").to_owned(),
                Action::Spawn(v) => format!("{} {}", t("trainer.action.spawn"), vehicle_label(&v)),
                Action::Heal => t("trainer.row.heal").to_owned(),
                Action::GodMode => t("trainer.row.god_mode").to_owned(),
                Action::Seat => t("trainer.row.seat_last").to_owned(),
                Action::SeatAfterSpawn => t("trainer.row.seat").to_owned(),
                Action::ClothesOff => t("trainer.row.clothes_off").to_owned(),
                Action::ClothesOn => t("trainer.row.clothes_on").to_owned(),
                Action::Piece(p) => piece_label(p),
                Action::RefreshVehicles => t("trainer.row.refresh_vehicles").to_owned(),
                Action::Look(l) => {
                    let who = STORY_MODELS.iter().find(|m| m.model == l.model()).map_or(l.model(), |m| m.who);
                    fmt("trainer.row.look_of", &[&look_body_who(), &who])
                }
                Action::LookUndo => fmt("trainer.row.look_undo", &[&look_body_who()]),
                Action::Body(b) => {
                    let who = STORY_MODELS.iter().find(|m| m.model == b.model()).map_or(b.model(), |m| m.who);
                    fmt("trainer.row.model_of", &[&players_who(), &who])
                }
                Action::BodyUndo => fmt("trainer.row.model_undo", &[&players_who()]),
                // Not slot actions (`Action::all` has none): the bridge's own.
                Action::LookModel(m) => fmt("trainer.row.look_of", &[&look_body_who(), &format!("{m:#018x}")]),
                Action::BodyModel(m) => fmt("trainer.row.model_of", &[&players_who(), &format!("{m:#018x}")]),
            };
            Choice { key: format!("{SLOT_PREFIX}:{}", a.id()), label: fmt("trainer.hotkey.label", &[&label]) }
        })
        .collect()
}

/// The name of the story character whose body the looks fit (Lucia).
fn look_body_who() -> &'static str {
    STORY_MODELS.iter().find(|m| m.model == LOOK_BODY).map_or(LOOK_BODY, |m| m.who)
}

#[cfg(test)]
mod tests {
    use super::super::catalog::VehicleEntry;
    use super::*;
    use palmline_game::models::characters;

    /// As in build 1.0.2.1 with every check passed.
    fn live(f: Feature) -> Option<Missing> {
        match f {
            Feature::TeleportToWaypoint => Some(Missing::Unknown),
            _ => None,
        }
    }

    /// Only the script commands' features, as before the title's code was checked.
    fn commands_only(f: Feature) -> Option<Missing> {
        if matches!(f, Feature::Spawn | Feature::ClearWanted) { None } else { Some(Missing::Failed("task queue")) }
    }

    fn rows(pages: &[(Page, PlayPage)], page: Page) -> &[PlayRow] {
        &pages.iter().find(|(p, _)| *p == page).unwrap().1.rows
    }

    fn live_labels(rows: &[PlayRow]) -> Vec<&str> {
        rows.iter().filter(|r| r.action.is_some()).map(|r| r.label.as_str()).collect()
    }

    const ITEM: Piece = Piece { hash: 0x1A2B_3C4D, outfit: false };
    const OUTFIT: Piece = Piece { hash: 0x99, outfit: true };

    /// The fallback list with every cheat vehicle known.
    fn all_known() -> Now {
        Now { vehicles: Some(List::Known(CHEAT_VEHICLES.to_vec())), ..Now::default() }
    }

    #[test]
    fn the_four_play_pages_are_built_with_only_supported_rows_live() {
        let (title, closes, pages) = build(&live, &all_known());
        assert!(!title.starts_with("trainer.") && !closes.starts_with("trainer."), "words from the catalogs");
        assert_eq!(pages.iter().map(|(p, _)| *p).collect::<Vec<_>>(), [Page::Vehicles, Page::Player, Page::Clothing, Page::Character]);
        for (p, page) in &pages {
            assert!(p.compact());
            assert!(!page.name.starts_with("trainer.") && !page.action_word.is_empty(), "{p:?}");
            for r in &page.rows {
                assert!(!r.label.starts_with("trainer.") && !r.note.is_empty(), "{r:?}");
                assert!(r.detail.iter().all(|d| !d.starts_with("trainer.")), "{r:?}");
                if r.action.is_none() {
                    assert_eq!(r.value, t("trainer.value.unavailable"));
                }
            }
        }
        let vehicles = rows(&pages, Page::Vehicles);
        assert_eq!(vehicles.len(), CHEAT_VEHICLES.len() + 3);
        assert_eq!(vehicles[4].label, "Comet");
        assert_eq!(vehicles[2].label, "FBI");
        assert_eq!(vehicles[4].action.as_deref(), Some("spawn_comet"));
        assert!(vehicles[4].detail.iter().any(|d| d.contains("palmline:spawn_comet")));
        assert!(vehicles[4].detail.iter().any(|d| d == t("trainer.detail.known_cheat_vehicle")));
        let n = vehicles.len();
        assert_eq!(vehicles[n - 3].action.as_deref(), Some("seat_after_spawn"));
        assert_eq!(vehicles[n - 3].value, t("trainer.value.off"));
        assert_eq!(vehicles[n - 2].action.as_deref(), Some("seat"));
        assert_eq!(vehicles[n - 1].action.as_deref(), Some("refresh_vehicles"));
        let headings = &pages[0].1.headings;
        assert_eq!(headings, &[(0, t("trainer.heading.known_cheat_vehicles").to_owned()), (n - 3, t("trainer.heading.options").to_owned())]);
        let player = rows(&pages, Page::Player);
        assert_eq!(live_labels(player), [t("trainer.row.god_mode"), t("trainer.row.clear_wanted"), t("trainer.row.heal")]);
        assert_eq!(player[0].value, t("trainer.value.off"));
        assert_eq!(player[3].detail[0], t("trainer.why.title"), "the waypoint: greyed, why first");
        let clothing = rows(&pages, Page::Clothing);
        assert_eq!(live_labels(clothing), [t("trainer.row.clothes_off"), t("trainer.row.clothes_on")]);
        assert_eq!(clothing.len(), 3, "before a reading: one row that says so");
        assert!(clothing[2].detail.iter().any(|d| d == t("trainer.why.not_read")));
        let character = rows(&pages, Page::Character);
        assert_eq!(character.len(), 2 * 8 + 4 + 3, "two players with eight other models each, Lucia's looks, three undos");
        let model_of = |a: &str, b: &str| fmt("trainer.row.model_of", &[&a, &b]);
        let look_of = |b: &str| fmt("trainer.row.look_of", &[&"Lucia", &b]);
        let mut live_rows: Vec<String> = ["Jason", "Mandy", "Mona Lisa", "Vicki", "Stefanie", "Cal", "Brian", "Dre'Quan"].iter().map(|b| model_of("Lucia", b)).collect();
        live_rows.extend(["Mandy", "Mona Lisa", "Vicki", "Stefanie"].iter().map(|b| look_of(b)));
        live_rows.extend(["Lucia", "Mandy", "Mona Lisa", "Vicki", "Stefanie", "Cal", "Brian", "Dre'Quan"].iter().map(|b| model_of("Jason", b)));
        live_rows.extend([fmt("trainer.row.look_undo", &[&"Lucia"]), fmt("trainer.row.model_undo", &[&"Lucia"]), fmt("trainer.row.model_undo", &[&"Jason"])]);
        assert_eq!(live_labels(character), live_rows, "before the player is read, every row runs");
        let actions: Vec<&str> = character.iter().filter_map(|r| r.action.as_deref()).collect();
        assert_eq!(
            actions,
            [
                "body_jason", "body_mandy", "body_monalisa", "body_vicki", "body_stefanie", "body_cal", "body_brian", "body_drequan",
                "look_mandy", "look_monalisa", "look_vicki", "look_stefanie", "body_lucia", "body_mandy", "body_monalisa", "body_vicki",
                "body_stefanie", "body_cal", "body_brian", "body_drequan", "look_undo", "body_undo", "body_undo"
            ]
        );
        assert!(character.iter().filter(|r| r.action.as_deref().is_some_and(|a| a.starts_with("body_"))).all(|r| r.detail.iter().any(|d| d == t("trainer.detail.body")) || r.detail.iter().any(|d| d == t("trainer.detail.body_undo"))));
        assert!(character.iter().all(|r| r.value != t("trainer.value.on")), "no body played");
        assert!(character.iter().all(|r| r.value != fmt("trainer.value.look_outfit", &[&1, &2])), "no look on");
    }

    #[test]
    fn only_the_character_played_has_its_rows_live() {
        let now = Now { player: Some(model_hash("player_story000_01")), ..Now::default() };
        let character = character_rows(&live, &now);
        let (jason, lucia): (Vec<&PlayRow>, Vec<&PlayRow>) = character.iter().partition(|r| r.label.contains("Jason") && !r.label.starts_with("Lucia"));
        assert_eq!(jason.len(), 8 + 1);
        assert!(jason.iter().all(|r| r.action.is_some()), "{jason:#?}");
        assert_eq!(lucia.len(), 8 + 4 + 2);
        let why = fmt("trainer.why.other_body", &[&"Lucia"]);
        assert!(lucia.iter().all(|r| r.action.is_none() && r.detail[1] == why), "{lucia:#?}");
        // Swapped from Lucia into Mandy: Lucia's rows run, Mandy's shows on.
        let now = Now { player: Some(model_hash("player_story000_00")), body: Some(model_hash("cs_mandy")), ..Now::default() };
        let character = character_rows(&live, &now);
        let mandy = character.iter().find(|r| r.label == fmt("trainer.row.model_of", &[&"Lucia", &"Mandy"])).unwrap();
        assert_eq!((mandy.action.as_deref(), mandy.value.as_str()), (Some("body_mandy"), t("trainer.value.on")));
        assert!(character.iter().filter(|r| r.label.starts_with("Jason")).all(|r| r.action.is_none()));
    }

    #[test]
    fn the_bridge_gets_a_row_per_player_with_the_models_to_pick() {
        let now = Now { player: Some(model_hash("player_story000_00")), look: Some((model_hash("cs_vicki"), 0, 3)), ..Now::default() };
        let page = bridge_rows(&live, &now, &characters([]));
        let ids: Vec<Option<&str>> = page.iter().map(|r| r.id.as_deref()).collect();
        assert_eq!(ids, [Some("swap_lucia"), Some("look_lucia"), Some("look_undo"), Some("body_undo")], "no row of Jason while Lucia plays");
        assert_eq!(page[0].label, fmt("trainer.row.model_of", &[&"Lucia", &"{0}"]));
        assert!(page[0].label.contains("{0}"));
        let names: Vec<&str> = page[0].choices.iter().map(|c| c.1.as_str()).collect();
        assert_eq!(names, ["Jason", "Mandy", "Mona Lisa", "Vicki", "Stefanie", "Cal", "Brian", "Dre'Quan"]);
        assert_eq!(page[0].choices[0].0, "player_story000_01");
        let looks: Vec<(&str, &str)> = page[1].choices.iter().map(|c| (c.0.as_str(), c.2.as_str())).collect();
        assert_eq!(looks, [("cs_mandy", ""), ("cs_monalisa", ""), ("cs_vicki", fmt("trainer.value.look_outfit", &[&1, &3]).as_str()), ("cs_stefanie", "")]);
        assert!(page[1].detail[0].contains("{0}"), "the look's detail names the one picked");
        assert_eq!(page[3].label, fmt("trainer.row.model_undo", &[&"Lucia"]));
        let jason = Now { player: Some(model_hash("player_story000_01")), ..Now::default() };
        let ids: Vec<Option<String>> = bridge_rows(&live, &jason, &characters([])).into_iter().map(|r| r.id).collect();
        assert_eq!(ids, [Some("swap_jason".to_owned()), Some("body_undo".to_owned())], "Jason: his swap and the undo, no look of Lucia");
        let unread = bridge_rows(&live, &Now::default(), &characters([]));
        assert!(unread.iter().all(|r| r.id.is_some()));
        assert_eq!(unread[4].label, fmt("trainer.row.model_undo", &[&"Lucia/Jason"]));
        let none = bridge_rows(&|_| Some(Missing::NoTick), &Now::default(), &characters([]));
        assert!(none.iter().all(|r| r.id.is_none() && r.detail[0] == t("trainer.why.title")));
    }

    #[test]
    fn the_bridge_offers_the_characters_found_after_ours_and_the_looks_without_outfits_go() {
        let found = characters(["cs_wyman", "cs_bert", "cs_null", "cs_teen_01", "cs_mandy"]);
        let lucia = model_hash("player_story000_00");
        let bert = model_hash("cs_bert");
        let now = Now { player: Some(lucia), body: Some(bert), ..Now::default() };
        let page = bridge_rows(&live, &now, &found);
        let names = |r: &BridgeRow| r.choices.iter().map(|c| c.1.clone()).collect::<Vec<_>>();
        assert_eq!(names(&page[0]), ["Jason", "Mandy", "Mona Lisa", "Vicki", "Stefanie", "Cal", "Brian", "Dre'Quan", "Bert", "Wyman"]);
        assert_eq!(page[0].choices[8], ("cs_bert".to_owned(), "Bert".to_owned(), t("trainer.value.on").to_owned()), "the body played shows on");
        assert_eq!(names(&page[1]), ["Mandy", "Mona Lisa", "Vicki", "Stefanie", "Bert", "Wyman"], "the looks: the women, then those found");
        let now = Now { player: Some(lucia), look: Some((model_hash("cs_wyman"), 1, 2)), no_outfits: vec![bert], ..Now::default() };
        let page = bridge_rows(&live, &now, &found);
        let looks: Vec<(&str, &str)> = page[1].choices.iter().map(|c| (c.0.as_str(), c.2.as_str())).collect();
        assert_eq!(&looks[4..], [("cs_wyman", fmt("trainer.value.look_outfit", &[&2, &2]).as_str())], "Bert had no outfits");
        assert_eq!(names(&page[0]).len(), 10, "the swap still offers Bert");
        // Every choice fits the bridge's text: no tab, line break, `;` or `=`.
        for r in &page {
            for (m, n, _) in &r.choices {
                assert!(!format!("{m}{n}").contains(['\t', '\n', ';', '=']), "{m} {n}");
            }
        }
    }

    #[test]
    fn the_look_on_shows_its_outfit_and_without_its_code_the_looks_are_greyed() {
        let now = Now { look: Some((model_hash("cs_mandy"), 1, 9)), ..Now::default() };
        let (_, _, pages) = build(&live, &now);
        let character = rows(&pages, Page::Character);
        let mandy = character.iter().find(|r| r.action.as_deref() == Some("look_mandy")).unwrap();
        assert_eq!(mandy.value, fmt("trainer.value.look_outfit", &[&2, &9]));
        let mona = character.iter().find(|r| r.action.as_deref() == Some("look_monalisa")).unwrap();
        assert_eq!(mona.value, "");
        let no_table = |f: Feature| match f {
            Feature::ModelSwap | Feature::ModelUndo => Some(Missing::Failed("model outfit table")),
            other => live(other),
        };
        let (_, _, pages) = build(&no_table, &now);
        let character = rows(&pages, Page::Character);
        let looks: Vec<&PlayRow> = character.iter().filter(|r| Look::ALL.iter().any(|l| r.label == fmt("trainer.row.look_of", &[&"Lucia", &STORY_MODELS.iter().find(|m| m.model == l.model()).unwrap().who]))).collect();
        assert_eq!(looks.len(), 4);
        assert!(looks.iter().all(|r| r.action.is_none() && r.detail[1].contains("model outfit table")), "{character:#?}");
        assert!(character.iter().any(|r| r.action.as_deref() == Some("body_mandy")), "the true swap does not need the look's code");
    }

    #[test]
    fn the_body_played_shows_on_and_without_its_command_the_bodies_are_greyed() {
        let now = Now { body: Some(model_hash("cs_mandy")), ..Now::default() };
        let (_, _, pages) = build(&live, &now);
        let character = rows(&pages, Page::Character);
        let mandy = character.iter().find(|r| r.action.as_deref() == Some("body_mandy")).unwrap();
        assert_eq!(mandy.value, t("trainer.value.on"));
        let lucia = character.iter().find(|r| r.action.as_deref() == Some("body_lucia")).unwrap();
        assert_eq!(lucia.value, "");
        let no_change = |f: Feature| match f {
            Feature::BodySwap | Feature::BodyUndo => Some(Missing::Failed("CHANGE_PLAYER_PED")),
            other => live(other),
        };
        let (_, _, pages) = build(&no_change, &now);
        let character = rows(&pages, Page::Character);
        let jason: Vec<&PlayRow> = character.iter().filter(|r| r.label.starts_with("Jason") || r.label.contains("Jason:")).collect();
        assert!(!jason.is_empty());
        assert!(character.iter().all(|r| r.action.as_deref().is_none_or(|a| !a.starts_with("body_"))));
        assert!(character.iter().any(|r| r.detail[1].contains("CHANGE_PLAYER_PED")), "{character:#?}");
    }

    #[test]
    fn the_toggles_show_their_state() {
        let now = Now { god: true, seat_after: true, ..Now::default() };
        let (_, _, pages) = build(&live, &now);
        assert_eq!(rows(&pages, Page::Player)[0].value, t("trainer.value.on"));
        let vehicles = rows(&pages, Page::Vehicles);
        assert_eq!(vehicles[vehicles.len() - 3].value, t("trainer.value.on"));
    }

    fn vehicle(hash: u64, name: Option<&str>, make: Option<&str>, class: u8, class_text: Option<&str>) -> VehicleEntry {
        let own = |s: Option<&str>| s.map(str::to_owned);
        VehicleEntry { hash, name: own(name), make: own(make), class, class_text: own(class_text) }
    }

    #[test]
    fn the_games_list_is_listed_under_its_classes_and_spawns_by_hash() {
        let comet = palmline_game::models::model_hash("comet");
        let list = super::super::catalog::sorted(vec![
            vehicle(0xAAAA_0000_0000_0001, Some("Blista"), None, 0, None),
            vehicle(comet, Some("Comet"), Some("Pfister"), 6, Some("Sportwagen")),
            vehicle(0xBBBB_0000_0000_0002, None, None, 6, Some("Sportwagen")),
            vehicle(0xCCCC_0000_0000_0003, Some("Seashark"), None, 14, None),
        ]);
        let now = Now { vehicles: Some(List::Game(list)), ..Now::default() };
        let (_, _, pages) = build(&live, &now);
        let page = &pages[0].1;
        let labels: Vec<&str> = page.rows.iter().map(|r| r.label.as_str()).collect();
        let unnamed = fmt("trainer.row.unnamed_vehicle", &[&"bbbb0000"]);
        assert_eq!(labels[..4], ["Blista", "Pfister Comet", unnamed.as_str(), "Seashark"]);
        assert_eq!(page.rows.len(), 4 + 3, "the options stay");
        let heads: Vec<(usize, &str)> = page.headings.iter().map(|(i, h)| (*i, h.as_str())).collect();
        assert_eq!(heads, [(0, t("trainer.class.0")), (1, "Sportwagen"), (3, t("trainer.class.14")), (4, t("trainer.heading.options"))]);
        assert_eq!(page.rows[0].action.as_deref(), Some("spawn_aaaa000000000001"));
        assert_eq!(page.rows[1].action.as_deref(), Some("spawn_comet"), "a cheat vehicle by its name");
        assert!(page.rows[1].detail.iter().any(|d| d == &fmt("trainer.detail.make", &[&"Pfister"])));
        assert!(page.rows[1].detail.iter().any(|d| d == &fmt("trainer.detail.class", &[&"Sportwagen"])));
        for r in &page.rows[..4] {
            assert_eq!(Action::parse(r.action.as_deref().unwrap()).map(|a| a.feature()), Some(Feature::Spawn), "{r:?}");
        }
    }

    #[test]
    fn before_a_list_or_with_none_known_one_row_says_why() {
        let (_, _, pages) = build(&live, &Now::default());
        let page = &pages[0].1;
        assert_eq!(page.rows.len(), 1 + 3);
        assert_eq!(page.rows[0].action, None);
        assert_eq!(page.rows[0].detail, [t("trainer.why.no_vehicles"), t("trainer.why.vehicles_not_read")]);
        let none = Now { vehicles: Some(List::Known(Vec::new())), ..Now::default() };
        let (_, _, pages) = build(&live, &none);
        assert_eq!(pages[0].1.rows[0].detail[1], t("trainer.why.no_vehicle_known"));
        assert_eq!(pages[0].1.rows.len(), 1 + 3);
    }

    #[test]
    fn the_pieces_of_the_last_reading_are_rows() {
        let now = Now { pieces: Some(vec![(OUTFIT, true), (ITEM, false)]), ..Now::default() };
        let (_, _, pages) = build(&live, &now);
        let clothing = rows(&pages, Page::Clothing);
        assert_eq!(clothing.len(), 4);
        assert_eq!(clothing[2].label, fmt("trainer.row.outfit", &[&"00000099"]));
        assert_eq!(clothing[2].action.as_deref(), Some("outfit_00000099"));
        assert_eq!(clothing[2].value, t("trainer.value.worn"));
        assert_eq!(clothing[3].action.as_deref(), Some("item_1a2b3c4d"));
        assert_eq!(clothing[3].value, t("trainer.value.taken_off"));
        let bare = Now { pieces: Some(Vec::new()), ..Now::default() };
        let clothing = build(&live, &bare).2;
        assert!(rows(&clothing, Page::Clothing)[2].detail.iter().any(|d| d == t("trainer.why.nothing_worn")));
    }

    #[test]
    fn no_nudity_greys_a_worn_piece_and_leaves_clothes_off_and_putting_back() {
        let now = Now { no_nudity: true, pieces: Some(vec![(OUTFIT, true), (ITEM, false)]), ..Now::default() };
        let (_, _, pages) = build(&live, &now);
        let clothing = rows(&pages, Page::Clothing);
        let labels = [t("trainer.row.clothes_off").to_owned(), t("trainer.row.clothes_on").to_owned(), fmt("trainer.row.item", &[&"1a2b3c4d"])];
        assert_eq!(live_labels(clothing), labels, "clothes off keeps the underwear on");
        assert_eq!(clothing[2].action, None, "a worn piece is not taken off");
        assert_eq!(clothing[2].detail[0], t("trainer.why.no_nudity_title"));
        assert_eq!(clothing[2].detail[1], t("trainer.why.no_nudity"));
    }

    #[test]
    fn without_support_every_row_is_greyed_with_its_reason() {
        let (_, _, pages) = build(&|_| Some(Missing::NoTable), &Now::default());
        assert!(pages.iter().flat_map(|(_, p)| &p.rows).all(|r| r.action.is_none()));
        assert!(pages.iter().flat_map(|(_, p)| &p.rows).all(|r| r.detail[0] == t("trainer.why.title")));
        assert!(rows(&pages, Page::Vehicles)[0].note.contains(t("trainer.why.no_table")));
        let failed = build(&|_| Some(Missing::Failed("SPAWN_VEHICLE_HELPER")), &Now::default()).2;
        assert!(rows(&failed, Page::Vehicles)[0].detail[1].contains("SPAWN_VEHICLE_HELPER"));
        assert!(choices(&|_| Some(Missing::NoTick)).is_empty());
        let old = build(&commands_only, &Now { no_nudity: true, ..Now::default() }).2;
        assert_eq!(live_labels(rows(&old, Page::Player)), [t("trainer.row.clear_wanted")]);
        let clothing = rows(&old, Page::Clothing);
        assert!(clothing.iter().all(|r| r.detail[0] == t("trainer.why.title") && r.detail[1].contains("task queue")), "{clothing:?}");
    }

    #[test]
    fn the_slots_are_offered_the_live_actions_as_palmline_actions() {
        let c = choices(&live);
        // The ten actions without a payload, the looks and the bodies.
        assert_eq!(c.len(), CHEAT_VEHICLES.len() + 10 + Look::ALL.len() + Body::ALL.len());
        assert_eq!(c.len(), CHEAT_VEHICLES.len() + 23);
        for choice in &c {
            assert!(palmline_modhost::hotkeys::valid_action(&choice.key), "{}", choice.key);
            assert!(choice.key.starts_with("palmline:"));
            assert!(!choice.label.contains("trainer."), "{}", choice.label);
        }
        assert!(c.iter().any(|x| x.key == "palmline:clear_wanted"));
        assert!(c.iter().any(|x| x.key == "palmline:spawn_comet" && x.label.contains("Comet")));
        assert!(c.iter().any(|x| x.key == "palmline:god_mode"));
        assert!(c.iter().any(|x| x.key == "palmline:refresh_vehicles"));
        assert!(c.iter().any(|x| x.key == "palmline:look_mandy" && x.label.contains("Mandy")));
        assert!(c.iter().any(|x| x.key == "palmline:look_undo"));
        assert!(c.iter().any(|x| x.key == "palmline:body_mandy" && x.label.contains("Jason") && x.label.contains("Mandy")));
        assert!(c.iter().any(|x| x.key == "palmline:body_undo" && x.label.contains("Jason")));
        assert_eq!(choices(&commands_only).len(), CHEAT_VEHICLES.len() + 2, "the vehicles, clear wanted, the list read again");
    }

    #[test]
    fn unnamed_vehicles_are_shown_by_their_hash() {
        let v = CHEAT_VEHICLES.iter().find(|v| v.name.is_none()).unwrap();
        assert!(vehicle_label(v).contains("3b9b283a"), "{}", vehicle_label(v));
    }
}
