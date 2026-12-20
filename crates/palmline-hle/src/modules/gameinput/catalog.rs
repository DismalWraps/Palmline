//! What can be bound in the controls file, for a launcher's editor:
//! `palmline controls --list` prints [`list`], `palmline controls` prints
//! [`check`]. The format is `docs/controls-list.md`'s; it changes only with
//! its version number.

use std::fmt::Write;

use super::mouse;
use super::padmap::{self, BUTTONS, HostCode};

/// The list's format version (`palmline-controls <version>`).
pub(crate) const FORMAT: u32 = 1;

/// The groups an editor shows actions in, in order.
pub(super) const GROUPS: [&str; 6] = ["movement", "combat", "vehicle", "flight", "menu_map", "dpad"];

/// One action of the keyboard and mouse.
pub(super) struct Action {
    /// Its key in the controls file.
    pub(super) id: &'static str,
    pub(super) group: &'static str,
    /// The key it has by default (as the file writes it), or `-`: none.
    pub(super) key: &'static str,
    /// The mouse button that does it too by default (until that button is
    /// bound to another action).
    pub(super) mouse: Option<&'static str>,
    /// The pad buttons it presses (`+` between buttons pressed together),
    /// or none (a stick, or the runtime's own).
    pub(super) pad: Option<&'static str>,
    /// Other keys the file reads for it. One of these in the file wins over
    /// the id: an editor writes the id and takes these out.
    pub(super) aliases: &'static [&'static str],
}

const fn action(
    id: &'static str,
    group: &'static str,
    key: &'static str,
    mouse: Option<&'static str>,
    pad: Option<&'static str>,
    aliases: &'static [&'static str],
) -> Action {
    Action { id, group, key, mouse, pad, aliases }
}

/// Every action, by group, in the order an editor shows them.
pub(super) const ACTIONS: [Action; 49] = [
    action("move_up", "movement", "W", None, None, &["moveup"]),
    action("move_down", "movement", "S", None, None, &["movedown"]),
    action("move_left", "movement", "A", None, None, &["moveleft"]),
    action("move_right", "movement", "D", None, None, &["moveright"]),
    action("sprint", "movement", "Shift", None, Some("a"), &["a"]),
    action("jump", "movement", "Space", None, Some("x"), &["x", "melee"]),
    action("crouch", "movement", "Ctrl", None, Some("ls"), &["ls"]),
    action("interact", "movement", "E", None, Some("dpad_right"), &[]),
    action("view", "movement", "V", None, Some("view"), &["back", "select"]),
    action("look_behind", "movement", "C", Some("Mouse3"), Some("rs"), &["rs"]),
    action("right_stick_mouse", "movement", "Alt", None, None, &["rightstickmouse"]),
    // No key by default: the mouse turns the camera.
    action("right_stick_up", "movement", "-", None, None, &["rightstickup"]),
    action("right_stick_down", "movement", "-", None, None, &["rightstickdown"]),
    action("right_stick_left", "movement", "-", None, None, &["rightstickleft"]),
    action("right_stick_right", "movement", "-", None, None, &["rightstickright"]),
    action("walk", "movement", "-", None, None, &[]),
    action("soft_trigger", "movement", "-", None, None, &["softtrigger"]),
    action("left_stick_drag", "movement", "-", Some("Mouse4"), None, &[]),
    action("right_stick_drag", "movement", "T", Some("Mouse5"), None, &[]),
    action("aim_key", "combat", "Z", Some("Mouse2"), Some("lt"), &["lt"]),
    action("shoot_key", "combat", "X", Some("Mouse1"), Some("rt"), &["rt"]),
    action("reload", "combat", "R", None, Some("b"), &["b"]),
    // Mouse4 and Mouse5 drag the sticks by default (above): these keep the keys.
    action("weapon_wheel", "combat", "Tab", None, Some("lb"), &["lb"]),
    action("cover", "combat", "Q", None, Some("rb"), &["rb"]),
    action("focus", "combat", "CapsLock", None, Some("ls+rs"), &[]),
    action("enter_vehicle", "vehicle", "F", None, Some("y"), &["y"]),
    action("handbrake", "vehicle", "Space", None, Some("a"), &[]),
    action("horn", "vehicle", "-", None, Some("ls"), &[]),
    action("radio_wheel", "vehicle", "-", None, Some("dpad_left"), &[]),
    action("headlights", "vehicle", "-", None, Some("x"), &[]),
    action("flight_throttle_up", "flight", "-", None, Some("rt"), &["flightthrottleup"]),
    action("flight_throttle_down", "flight", "-", None, Some("lt"), &["flightthrottledown"]),
    action("flight_yaw_left", "flight", "-", None, Some("x"), &["flightyawleft"]),
    action("flight_yaw_right", "flight", "-", None, Some("b"), &["flightyawright"]),
    action("flight_pitch_down", "flight", "-", None, None, &["flightpitchdown"]),
    action("flight_pitch_up", "flight", "-", None, None, &["flightpitchup"]),
    action("flight_roll_left", "flight", "-", None, None, &["flightrollleft"]),
    action("flight_roll_right", "flight", "-", None, None, &["flightrollright"]),
    action("flight_fire", "flight", "-", None, Some("rb"), &["flightfire"]),
    action("flight_gear", "flight", "-", None, Some("ls"), &["flightgear"]),
    action("menu", "menu_map", "Esc", None, Some("menu"), &["start"]),
    action("pause", "menu_map", "P", None, Some("menu"), &[]),
    action("map", "menu_map", "M", None, Some("menu"), &[]),
    action("confirm", "menu_map", "Enter", None, Some("a"), &[]),
    action("cancel", "menu_map", "Backspace", None, Some("b"), &[]),
    action("dpad_up", "dpad", "Up", None, Some("dpad_up"), &["dpadup"]),
    action("dpad_down", "dpad", "Down", None, Some("dpad_down"), &["dpaddown"]),
    action("dpad_left", "dpad", "Left", None, Some("dpad_left"), &["dpadleft"]),
    action("dpad_right", "dpad", "Right", None, Some("dpad_right"), &["dpadright"]),
];

/// Actions whose default mouse button is part of their binding: a line in
/// the file for the action replaces it, as it replaces the key. Every other
/// action's mouse button does it only while no binding takes the button.
#[cfg(test)]
pub(super) const MOUSE_BOUND: [&str; 2] = ["left_stick_drag", "right_stick_drag"];

/// What an action is bound to by default, as the file writes it: its key,
/// then its mouse button where that is part of the binding ([`MOUSE_BOUND`]).
#[cfg(test)]
pub(super) fn default_keys(a: &Action) -> Vec<&'static str> {
    let key = (a.key != "-").then_some(a.key);
    let mouse = a.mouse.filter(|_| MOUSE_BOUND.contains(&a.id));
    key.into_iter().chain(mouse).collect()
}

/// Defaults that collide within a group: a key or mouse button that two
/// actions of one group have by default (key or mouse button), as `group:
/// name: first, second`. A player sees a group's actions together, so one
/// key there doing two of them is a mistake; across groups a key may do
/// different things (on foot, in a vehicle, in a menu). Empty for the list
/// as it is (a test keeps it so).
#[cfg(test)]
pub(super) fn group_collisions() -> Vec<String> {
    collisions_in(&ACTIONS)
}

#[cfg(test)]
fn collisions_in(actions: &[Action]) -> Vec<String> {
    let mut found = Vec::new();
    for group in GROUPS {
        let mut taken: Vec<(String, &str)> = Vec::new();
        for a in actions.iter().filter(|a| a.group == group) {
            for name in [Some(a.key).filter(|k| *k != "-"), a.mouse].into_iter().flatten() {
                let name = name.to_ascii_lowercase();
                if let Some((_, first)) = taken.iter().find(|(n, _)| *n == name) {
                    found.push(format!("{group}: {name}: {first}, {}", a.id));
                } else {
                    taken.push((name, a.id));
                }
            }
        }
    }
    found
}

/// The file's switches and values: id, section (`main`: before any
/// section header; `pad`: under `[pad]`), kind, default.
const OPTIONS: [(&str, &str, &str, &str); 9] = [
    ("enabled", "main", "bool", "1"),
    ("sensitivity", "main", "number:0.05:10", "1.0"),
    ("invert_y", "main", "bool", "0"),
    ("wheel_invert", "main", "bool", "0"),
    ("vehicle_auto_center", "main", "choice:1,0,auto", "auto"),
    ("keyboard_driving", "main", "bool", "0"),
    ("swap_sticks", "pad", "bool", "0"),
    ("invert_left_y", "pad", "bool", "0"),
    ("invert_right_y", "pad", "bool", "0"),
];

/// A label in English and German; `-` where there is none.
fn labels(key: &str) -> (&'static str, &'static str) {
    let one = |tag| palmline_core::i18n::lookup_exact(tag, key).unwrap_or("-");
    (one("en"), one("de"))
}

fn or_dash(value: Option<&str>) -> &str {
    value.filter(|v| !v.is_empty()).unwrap_or("-")
}

fn words(list: &[&str]) -> String {
    if list.is_empty() { "-".to_owned() } else { list.join(" ") }
}

/// The list: a record a line, fields split by one tab.
pub(super) fn list() -> String {
    let mut out = String::new();
    let mut line = |fields: &[&str]| {
        out.push_str(&fields.join("\t"));
        out.push('\n');
    };
    line(&["palmline-controls", &FORMAT.to_string()]);
    for (order, group) in GROUPS.iter().enumerate() {
        let (en, de) = labels(&format!("controls.group.{group}"));
        line(&["group", group, &(order + 1).to_string(), en, de]);
    }
    for group in GROUPS {
        for (order, a) in ACTIONS.iter().filter(|a| a.group == group).enumerate() {
            let (en, de) = labels(&format!("controls.action.{}", a.id));
            line(&[
                "action",
                a.id,
                a.group,
                &(order + 1).to_string(),
                en,
                de,
                a.key,
                or_dash(a.mouse),
                or_dash(a.pad),
                &words(a.aliases),
            ]);
        }
    }
    for (vk, name, aliases) in mouse::key_names() {
        let kind = if (0x01..=0x06).contains(&vk) { "mouse" } else { "key" };
        line(&[kind, &name, &format!("0x{vk:02X}"), &words(&aliases)]);
    }
    for (order, b) in BUTTONS.iter().enumerate() {
        let (en, de) = labels(&format!("controls.pad.{}", b.id));
        let (gameinput, xinput, sdl) = match b.host {
            HostCode::Button { xinput, sdl } => {
                (format!("button:0x{:04X}", b.bit), format!("button:0x{xinput:04X}"), format!("button:{sdl}"))
            }
            HostCode::Trigger { xinput, sdl } => {
                let side = if b.id == "lt" { "left" } else { "right" };
                (format!("trigger:{side}"), format!("trigger:{xinput}"), format!("axis:{sdl}"))
            }
        };
        line(&[
            "pad",
            b.id,
            &(order + 1).to_string(),
            b.xbox,
            b.playstation,
            en,
            de,
            &gameinput,
            &xinput,
            &sdl,
            &words(b.aliases),
        ]);
    }
    for (id, section, kind, default) in OPTIONS {
        let (en, de) = labels(&format!("controls.option.{id}"));
        line(&["option", id, section, kind, default, en, de]);
    }
    line(&["unbind", padmap::NONE_WORDS[0], &words(&padmap::NONE_WORDS[1..])]);
    line(&["end"]);
    out
}

/// Values the keyboard's side of the file reads that the list does not
/// offer (the F1 menu's profile, and the extras of
/// `docs/controls.example.ini`).
const EXTRA_KEYS: [&str; 9] = [
    "mouse_sensitivity",
    "profile",
    "lmb_melee",
    "ads_sensitivity",
    "walk_scale",
    "flight_mouse",
    "stick_drag_range",
    "puzzle_auto",
    "wheel_phone_back",
];

/// Whether the keyboard's side of the file knows `key`.
fn known_key(key: &str) -> bool {
    ACTIONS.iter().any(|a| a.id == key || a.aliases.contains(&key))
        || OPTIONS.iter().any(|&(id, section, _, _)| section == "main" && id == key)
        || EXTRA_KEYS.contains(&key)
}

/// What the keyboard's side of a controls file's text has that is not
/// understood: a warning a line.
fn key_warnings(text: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut in_pad = false;
    for (n, raw) in text.trim_start_matches('\u{FEFF}').lines().enumerate() {
        let t = raw.trim();
        if let Some(name) = t.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            in_pad = name.trim().eq_ignore_ascii_case(padmap::SECTION);
            continue;
        }
        let code = t.split([';', '#']).next().unwrap_or("").trim();
        if in_pad || code.is_empty() {
            continue;
        }
        let line = n + 1;
        let Some((key, value)) = code.split_once('=') else {
            warnings.push(format!("line {line}: `{code}` is not `key = value`, ignored"));
            continue;
        };
        let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
        if !known_key(&key) {
            warnings.push(format!("line {line}: `{key}` is no action or option, ignored"));
        } else if ACTIONS.iter().any(|a| a.id == key || a.aliases.contains(&key.as_str()))
            && !padmap::NONE_WORDS.iter().any(|w| value.eq_ignore_ascii_case(w))
        {
            for word in value.split(',').map(str::trim).filter(|w| !w.is_empty() && !mouse::names_a_key(w)) {
                warnings.push(format!("line {line}: `{word}` is no key or mouse button, left out"));
            }
        }
    }
    warnings
}

/// The controls file as a run would read it now, a record a line as in
/// the list: `file`, `read`, `explicit`, `entries`, `pad_remaps`, the
/// pad's switches, a `warning` per thing not understood, `end`.
pub(super) fn check() -> String {
    let file = mouse::read_controls_file();
    let (map, mut warnings) = padmap::parse(&file.text);
    warnings.extend(key_warnings(&file.text));
    if let Some(error) = &file.error {
        warnings.insert(0, format!("not read: {error}"));
    }
    let entries = mouse::entry_count(&file.text);
    let yes = |b: bool| if b { "1" } else { "0" };
    let mut out = String::new();
    let _ = writeln!(out, "palmline-controls-check\t{FORMAT}");
    let _ = writeln!(out, "file\t{}", file.save.display());
    let _ = writeln!(out, "read\t{}", yes(file.read.is_some()));
    let _ = writeln!(out, "explicit\t{}", yes(file.explicit));
    let _ = writeln!(out, "entries\t{entries}");
    let _ = writeln!(out, "pad_remaps\t{}", map.remaps());
    let _ = writeln!(out, "swap_sticks\t{}", yes(map.swap_sticks));
    let _ = writeln!(out, "invert_left_y\t{}", yes(map.invert_left_y));
    let _ = writeln!(out, "invert_right_y\t{}", yes(map.invert_right_y));
    for w in warnings {
        let _ = writeln!(out, "warning\t{}", w.replace(['\t', '\n', '\r'], " "));
    }
    out.push_str("end\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn records(text: &str) -> Vec<Vec<&str>> {
        text.lines().map(|l| l.split('\t').collect()).collect()
    }

    #[test]
    fn the_list_matches_its_documented_copy() {
        // `docs/controls-list.txt` is the list as this build prints it: a
        // change to the list shows there, and is a change for launchers.
        let documented = include_str!("../../../../../docs/controls-list.txt").replace("\r\n", "\n");
        let printed = list();
        assert!(printed == documented, "docs/controls-list.txt is not what `palmline controls --list` prints:\n{printed}");
        assert_eq!(list(), printed);
    }

    #[test]
    fn every_record_is_whole() {
        let text = list();
        let all = records(&text);
        assert_eq!(all.first().unwrap(), &["palmline-controls", "1"]);
        assert_eq!(all.last().unwrap(), &["end"]);
        let fields = |kind: &str| match kind {
            "palmline-controls" => 2,
            "group" => 5,
            "action" => 10,
            "key" | "mouse" => 4,
            "pad" => 11,
            "option" => 7,
            "unbind" => 3,
            "end" => 1,
            other => panic!("record {other}"),
        };
        let mut ids = std::collections::HashSet::new();
        for r in &all {
            assert_eq!(r.len(), fields(r[0]), "{r:?}");
            assert!(r.iter().all(|f| !f.is_empty() && f.trim() == *f), "{r:?}");
            assert!(ids.insert((r[0], r.get(1).copied())), "{r:?} twice");
            // Every label is there in both languages, and is not the id.
            let label = match r[0] {
                "group" => Some((r[3], r[4])),
                "action" => Some((r[4], r[5])),
                "pad" | "option" => Some((r[5], r[6])),
                _ => None,
            };
            if let Some((en, de)) = label {
                assert!(en != "-" && de != "-" && en != r[1], "{r:?}");
            }
        }
    }

    #[test]
    fn every_action_names_a_group_and_buttons_that_exist() {
        let keys: Vec<String> = mouse::key_names().into_iter().map(|(_, name, _)| name).collect();
        for a in &ACTIONS {
            assert!(GROUPS.contains(&a.group), "{}", a.id);
            assert!(a.key == "-" || keys.iter().any(|k| k == a.key), "{}: {}", a.id, a.key);
            if let Some(m) = a.mouse {
                assert!(keys.iter().any(|k| k == m), "{}: {m}", a.id);
            }
            for p in a.pad.into_iter().flat_map(|p| p.split('+')) {
                assert!(BUTTONS.iter().any(|b| b.id == p), "{}: {p}", a.id);
            }
        }
        // The F1 menu's controls are all listed, with the same default
        // (`-` where the menu says `none`).
        for c in mouse::CONTROLS {
            let a = ACTIONS.iter().find(|a| a.id == c.key).unwrap_or_else(|| panic!("{} not listed", c.key));
            let listed = default_keys(a).join(", ");
            let listed = if listed.is_empty() { "none" } else { listed.as_str() };
            assert_eq!(listed, c.default_text, "{}", c.key);
            for alias in c.aliases {
                assert!(a.aliases.contains(alias), "{}: {alias}", c.key);
            }
        }
    }

    #[test]
    fn no_default_collides_within_its_group() {
        assert_eq!(group_collisions(), Vec::<String>::new());
        // What the check finds: a key or a mouse button twice in one group,
        // in any case; across groups it is no collision.
        let clash = [
            action("look_behind", "movement", "C", Some("Mouse3"), None, &[]),
            action("right_stick_drag", "movement", "c", None, None, &[]),
            action("walk", "movement", "-", Some("Mouse3"), None, &[]),
            action("cover", "combat", "C", None, None, &[]),
        ];
        assert_eq!(
            collisions_in(&clash),
            ["movement: c: look_behind, right_stick_drag", "movement: mouse3: look_behind, walk"]
        );
        // The drags: Mouse4 (left), T and Mouse5 (right), by default in every
        // profile without a line of its own; the keyboard's T is in no group
        // anything else's default.
        let drag = |id: &str| ACTIONS.iter().find(|a| a.id == id).unwrap();
        assert_eq!(default_keys(drag("left_stick_drag")), ["Mouse4"]);
        assert_eq!(default_keys(drag("right_stick_drag")), ["T", "Mouse5"]);
        let elsewhere: Vec<&str> =
            ACTIONS.iter().filter(|a| a.id != "right_stick_drag" && (a.key == "T" || a.mouse == Some("T"))).map(|a| a.id).collect();
        assert!(elsewhere.is_empty(), "{elsewhere:?}");
        // The side buttons are the drags', not LB / RB's, by default.
        assert!(ACTIONS.iter().all(|a| MOUSE_BOUND.contains(&a.id) || !matches!(a.mouse, Some("Mouse4" | "Mouse5"))));
        // The arrow keys are the D-pad's alone by default (Classic PC's flight
        // mirror is the profile's, not a default); the camera has no key (the
        // mouse turns it), and no action has the camera's keys of earlier
        // builds, I J K L.
        for (dpad, key) in [("dpad_up", "Up"), ("dpad_down", "Down"), ("dpad_left", "Left"), ("dpad_right", "Right")] {
            let with: Vec<&str> = ACTIONS.iter().filter(|a| a.key == key || a.mouse == Some(key)).map(|a| a.id).collect();
            assert_eq!(with, [dpad], "{key}");
        }
        for camera in ["right_stick_up", "right_stick_down", "right_stick_left", "right_stick_right"] {
            assert!(default_keys(drag(camera)).is_empty(), "{camera}");
        }
        for key in ["I", "J", "K", "L"] {
            assert!(ACTIONS.iter().all(|a| a.key != key && a.mouse != Some(key)), "{key} is a default key");
        }
    }

    #[test]
    fn the_check_names_what_it_does_not_understand() {
        let text = "sprint = Shift, Nothing\nturbo = T\njump = none\n[pad]\ncross = circle\nfoo = a\n";
        let warnings = key_warnings(text);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].starts_with("line 1:") && warnings[0].contains("Nothing"));
        assert!(warnings[1].starts_with("line 2:"));
        assert_eq!(padmap::parse(text).1.len(), 1);
        // The extras the file reads are understood.
        assert!(key_warnings("puzzle_auto = 1\nstick_drag_range = 300\nprofile = modern\nflight_mouse = 0\n").is_empty());
    }
}
