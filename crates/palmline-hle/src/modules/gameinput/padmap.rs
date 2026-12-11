//! The pad's button remap: the `[pad]` section of the controls file
//! (`controls.ini`, or the file `PALMLINE_CONTROLS_INI` names; `mouse`
//! finds and reads it). Each line names a button of the pad in the
//! player's hands and what the title sees for it: one of its buttons, a
//! list of them, or `none`.
//!
//! ```ini
//! [pad]
//! a = b              ; A (cross) is read as B (circle)
//! circle = cross     ; the same names, PlayStation's
//! lt = none          ; the left trigger does nothing
//! swap_sticks = 1
//! invert_right_y = 1
//! ```
//!
//! A button not named keeps its place. The remap is applied once, to every
//! pad of the host (XInput's, SDL3's, the PlayStation pads read over HID:
//! all come out of `super::host()`), by [`wrap`] around that source: before
//! `PALMLINE_INPUT_SCRIPT`'s presses and a route's recording, which stay in
//! the title's buttons, and before the title reads anything. The runtime's
//! own uses of the pad (the settings menu's View + Menu and its navigation,
//! the trainer page) read the pad as held ([`super::Source::unmapped`]), so
//! no remap takes them away.

use std::sync::OnceLock;

use palmline_core::pad::PadControl;

use super::{
    A, B, DOWN, KeyState, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PADS, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, Rumbler, Source, UP, VIEW, X, Y,
};

/// The section of the controls file.
pub(crate) const SECTION: &str = "pad";

/// Where a pad button sits for the host's APIs.
#[derive(Clone, Copy, Debug)]
pub(crate) enum HostCode {
    /// An `XINPUT_GAMEPAD_*` bit and an `SDL_GamepadButton`.
    Button { xinput: u16, sdl: u8 },
    /// A trigger: the XInput field (`bLeftTrigger`, `bRightTrigger`) and the
    /// `SDL_GamepadAxis`.
    Trigger { xinput: &'static str, sdl: u8 },
}

/// One button of the pad.
pub(crate) struct Button {
    /// The stable id: written in the file, listed by `palmline controls --list`.
    pub(crate) id: &'static str,
    /// Other names read for it, PlayStation's among them.
    pub(crate) aliases: &'static [&'static str],
    /// The title's bit for it; 0 for the triggers, which are analog.
    pub(crate) bit: u32,
    pub(crate) host: HostCode,
    /// Its name on an Xbox pad and on a PlayStation pad.
    pub(crate) xbox: &'static str,
    pub(crate) playstation: &'static str,
}

const fn button(id: &'static str, aliases: &'static [&'static str], bit: u32, xinput: u16, sdl: u8, xbox: &'static str, playstation: &'static str) -> Button {
    Button { id, aliases, bit, host: HostCode::Button { xinput, sdl }, xbox, playstation }
}

/// Every pad button, in the order the list gives them. An index into this
/// is a button in [`PadMap`].
pub(crate) const BUTTONS: [Button; 16] = [
    button("a", &["cross"], A, 0x1000, 0, "A", "Cross"),
    button("b", &["circle"], B, 0x2000, 1, "B", "Circle"),
    button("x", &["square"], X, 0x4000, 2, "X", "Square"),
    button("y", &["triangle"], Y, 0x8000, 3, "Y", "Triangle"),
    button("lb", &["l1", "left_shoulder", "left_bumper"], LEFT_SHOULDER, 0x0100, 9, "LB", "L1"),
    button("rb", &["r1", "right_shoulder", "right_bumper"], RIGHT_SHOULDER, 0x0200, 10, "RB", "R1"),
    Button {
        id: "lt",
        aliases: &["l2", "left_trigger"],
        bit: 0,
        host: HostCode::Trigger { xinput: "bLeftTrigger", sdl: 4 },
        xbox: "LT",
        playstation: "L2",
    },
    Button {
        id: "rt",
        aliases: &["r2", "right_trigger"],
        bit: 0,
        host: HostCode::Trigger { xinput: "bRightTrigger", sdl: 5 },
        xbox: "RT",
        playstation: "R2",
    },
    button("ls", &["l3", "left_stick", "left_thumb"], LEFT_STICK, 0x0040, 7, "LS", "L3"),
    button("rs", &["r3", "right_stick", "right_thumb"], RIGHT_STICK, 0x0080, 8, "RS", "R3"),
    button("view", &["share", "create", "back", "select"], VIEW, 0x0020, 4, "View", "Create"),
    button("menu", &["options", "start"], MENU, 0x0010, 6, "Menu", "Options"),
    button("dpad_up", &["up"], UP, 0x0001, 11, "Up", "Up"),
    button("dpad_down", &["down"], DOWN, 0x0002, 12, "Down", "Down"),
    button("dpad_left", &["left"], LEFT, 0x0004, 13, "Left", "Left"),
    button("dpad_right", &["right"], RIGHT, 0x0008, 14, "Right", "Right"),
];

const LT: usize = 6;
const RT: usize = 7;
/// The bits of the buttons that are not triggers.
const DIGITAL: u32 = A | B | X | Y | LEFT_SHOULDER | RIGHT_SHOULDER | LEFT_STICK | RIGHT_STICK | VIEW | MENU | UP | DOWN | LEFT | RIGHT;
/// A trigger read as a button is down from here (of 1).
const TRIGGER_AS_BUTTON: f32 = 0.25;

/// Values that unbind a button.
pub(crate) const NONE_WORDS: [&str; 2] = ["none", "unbound"];

/// The section's switches: id and default.
pub(crate) const OPTIONS: [(&str, bool); 3] = [("swap_sticks", false), ("invert_left_y", false), ("invert_right_y", false)];

/// A name as compared: any case, with or without `_`, `-` or spaces.
fn normal(name: &str) -> String {
    name.trim().to_ascii_lowercase().replace(['_', '-', ' '], "")
}

/// The button a name means, by id or alias.
pub(crate) fn find(name: &str) -> Option<usize> {
    let name = normal(name);
    BUTTONS.iter().position(|b| normal(b.id) == name || b.aliases.iter().any(|a| normal(a) == name))
}

/// What the title sees for each button of the pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PadMap {
    /// Per button held: the buttons the title sees pressed for it, a bit per
    /// index into [`BUTTONS`].
    targets: [u16; BUTTONS.len()],
    pub(crate) swap_sticks: bool,
    pub(crate) invert_left_y: bool,
    pub(crate) invert_right_y: bool,
}

impl Default for PadMap {
    fn default() -> Self {
        PadMap::IDENTITY
    }
}

impl PadMap {
    /// Every button where it is, sticks as they are.
    pub(crate) const IDENTITY: PadMap = {
        let mut targets = [0; BUTTONS.len()];
        let mut i = 0;
        while i < BUTTONS.len() {
            targets[i] = 1 << i;
            i += 1;
        }
        PadMap { targets, swap_sticks: false, invert_left_y: false, invert_right_y: false }
    };

    pub(crate) fn is_identity(&self) -> bool {
        *self == PadMap::IDENTITY
    }

    /// How many buttons are not where they are.
    pub(crate) fn remaps(&self) -> usize {
        (0..BUTTONS.len()).filter(|&i| self.targets[i] != 1 << i).count()
    }

    /// The title's bits for the buttons that are not triggers among
    /// `targets`.
    fn bits(targets: u16) -> u32 {
        (0..BUTTONS.len()).filter(|&i| targets & 1 << i != 0).fold(0, |all, i| all | BUTTONS[i].bit)
    }

    /// The title's bits that the held buttons `held` (title bits, as the
    /// host gives them) press, triggers left out.
    pub(crate) fn title_bits(&self, held: u32) -> u32 {
        (0..BUTTONS.len())
            .filter(|&i| BUTTONS[i].bit != 0 && held & BUTTONS[i].bit != 0)
            .fold(0, |all, i| all | Self::bits(self.targets[i]))
    }

    /// The pad as held, as the title is to see it.
    pub(crate) fn apply(&self, pad: PadState) -> PadState {
        if self.is_identity() {
            return pad;
        }
        let mut out = PadState {
            // Bits no button here has stay as they are.
            buttons: pad.buttons & !DIGITAL,
            ..PadState::default()
        };
        for (i, b) in BUTTONS.iter().enumerate() {
            let (down, level) = match i {
                LT => (pad.left_trigger >= TRIGGER_AS_BUTTON, pad.left_trigger),
                RT => (pad.right_trigger >= TRIGGER_AS_BUTTON, pad.right_trigger),
                _ => {
                    let down = pad.buttons & b.bit != 0;
                    (down, if down { 1.0 } else { 0.0 })
                }
            };
            let targets = self.targets[i];
            if down {
                out.buttons |= Self::bits(targets);
            }
            // A trigger the title sees takes the deepest press among the
            // buttons on it: a trigger's own level, 1 for a button.
            if targets & 1 << LT != 0 {
                out.left_trigger = out.left_trigger.max(level);
            }
            if targets & 1 << RT != 0 {
                out.right_trigger = out.right_trigger.max(level);
            }
        }
        let ((lx, ly), (rx, ry)) = if self.swap_sticks {
            ((pad.right_x, pad.right_y), (pad.left_x, pad.left_y))
        } else {
            ((pad.left_x, pad.left_y), (pad.right_x, pad.right_y))
        };
        out.left_x = lx;
        out.left_y = if self.invert_left_y { -ly } else { ly };
        out.right_x = rx;
        out.right_y = if self.invert_right_y { -ry } else { ry };
        out
    }
}

/// The prompts' names of [`BUTTONS`], in its order.
const CONTROLS: [PadControl; BUTTONS.len()] = {
    use PadControl as C;
    [
        C::A,
        C::B,
        C::X,
        C::Y,
        C::LeftShoulder,
        C::RightShoulder,
        C::LeftTrigger,
        C::RightTrigger,
        C::LeftStick,
        C::RightStick,
        C::View,
        C::Menu,
        C::Up,
        C::Down,
        C::Left,
        C::Right,
    ]
};

impl PadMap {
    /// For the prompts (`palmline_game::prompts::use_pad_remap`): each of the
    /// title's controls this remap gives from another control, and the
    /// control of the pad the player presses for it, the first in
    /// [`BUTTONS`]' order when several give it, `None` when none does. A
    /// stick's directions come from the stick `swap_sticks` reads, up and
    /// down swapped where its axis is inverted.
    pub(crate) fn prompt_sources(&self) -> Vec<(PadControl, Option<PadControl>)> {
        use PadControl as C;
        let mut sources = Vec::new();
        for (index, &title) in CONTROLS.iter().enumerate() {
            let given = (0..BUTTONS.len())
                .find(|&held| self.targets[held] & 1 << index != 0)
                .map(|held| CONTROLS[held]);
            if given != Some(title) {
                sources.push((title, given));
            }
        }
        // Up, down, left, right of each stick.
        let sticks = [
            [C::LeftStickUp, C::LeftStickDown, C::LeftStickLeft, C::LeftStickRight],
            [C::RightStickUp, C::RightStickDown, C::RightStickLeft, C::RightStickRight],
        ];
        for (side, inverted) in [self.invert_left_y, self.invert_right_y].into_iter().enumerate() {
            let read = if self.swap_sticks { 1 - side } else { side };
            for direction in 0..4 {
                let held = if inverted && direction < 2 { 1 - direction } else { direction };
                let (title, given) = (sticks[side][direction], sticks[read][held]);
                if title != given {
                    sources.push((title, Some(given)));
                }
            }
        }
        sources
    }
}

/// The lines of the `[pad]` section of a controls file that are not blank
/// or a comment: line number (from 1), key, value (comment cut off); a line
/// that is not `key = value` comes whole, with no value.
fn entries(text: &str) -> Vec<(usize, String, Option<String>)> {
    let mut out = Vec::new();
    let mut inside = false;
    for (n, line) in text.trim_start_matches('\u{FEFF}').lines().enumerate() {
        let t = line.trim();
        if let Some(name) = t.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            inside = name.trim().eq_ignore_ascii_case(SECTION);
            continue;
        }
        let code = t.split([';', '#']).next().unwrap_or("").trim();
        if !inside || code.is_empty() {
            continue;
        }
        out.push(match code.split_once('=') {
            Some((key, value)) => (n + 1, key.trim().to_owned(), Some(value.trim().to_owned())),
            None => (n + 1, code.to_owned(), None),
        });
    }
    out
}

fn switch(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

/// The remap a controls file's text asks for, and what in it was not
/// understood (a warning a line; such a line changes nothing).
pub(crate) fn parse(text: &str) -> (PadMap, Vec<String>) {
    let mut warnings = Vec::new();
    let mut map = PadMap::IDENTITY;
    // Per button, then per switch: the line that set it.
    let mut set: [Option<usize>; BUTTONS.len() + OPTIONS.len()] = [None; BUTTONS.len() + OPTIONS.len()];
    for (line, key, value) in entries(text) {
        let Some(value) = value else {
            warnings.push(format!("line {line}: `{key}` is not `button = button`, ignored"));
            continue;
        };
        let option = OPTIONS.iter().position(|(id, _)| normal(id) == normal(&key));
        let Some(index) = find(&key).or(option.map(|o| BUTTONS.len() + o)) else {
            warnings.push(format!("line {line}: `{key}` is no pad button or pad option, ignored"));
            continue;
        };
        if value.is_empty() {
            warnings.push(format!("line {line}: `{key}` has no value, ignored"));
            continue;
        }
        let understood = if let Some(o) = option {
            match switch(&value) {
                Some(on) => {
                    match o {
                        0 => map.swap_sticks = on,
                        1 => map.invert_left_y = on,
                        _ => map.invert_right_y = on,
                    }
                    true
                }
                None => {
                    warnings.push(format!("line {line}: `{key} = {value}`: 0 or 1 is read, ignored"));
                    false
                }
            }
        } else if NONE_WORDS.iter().any(|w| value.eq_ignore_ascii_case(w)) {
            map.targets[index] = 0;
            true
        } else {
            let mut targets = 0u16;
            for word in value.split(',').map(str::trim).filter(|w| !w.is_empty()) {
                match find(word) {
                    Some(t) => targets |= 1 << t,
                    None => warnings.push(format!("line {line}: `{word}` is no pad button, left out")),
                }
            }
            if targets == 0 {
                warnings.push(format!("line {line}: `{key}` keeps its own place"));
                false
            } else {
                map.targets[index] = targets;
                true
            }
        };
        if understood {
            if let Some(before) = set[index].replace(line) {
                warnings.push(format!("line {line}: `{key}` was set on line {before} already; the later line is used"));
            }
        }
    }
    (map, warnings)
}

/// The `[pad]` section's lines in a controls file's text, header first, if
/// it has one: kept when the menu writes the file's other keys anew.
pub(crate) fn section_text(text: &str) -> Option<String> {
    let mut lines = Vec::new();
    let mut inside = false;
    for line in text.trim_start_matches('\u{FEFF}').lines() {
        let t = line.trim();
        if let Some(name) = t.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            inside = name.trim().eq_ignore_ascii_case(SECTION);
        }
        if inside {
            lines.push(line);
        }
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

static MAP: OnceLock<PadMap> = OnceLock::new();

/// Set once, by the controls file's reader.
pub(crate) fn set(map: PadMap) {
    let _ = MAP.set(map);
}

/// The remap in effect: the controls file's, read at the start.
pub(crate) fn current() -> PadMap {
    if let Some(map) = MAP.get() {
        return *map;
    }
    super::mouse::load();
    *MAP.get_or_init(PadMap::default)
}

/// The host's pads, remapped.
struct Remapped {
    host: Box<dyn Source>,
    map: PadMap,
    /// Per slot: the pad as last read, as held and as remapped.
    last: [Option<(PadState, PadState)>; PADS],
}

impl Source for Remapped {
    fn pad(&mut self, slot: usize) -> Option<PadState> {
        let held = self.host.pad(slot);
        let mapped = held.map(|p| self.map.apply(p));
        self.last[slot] = held.zip(mapped);
        mapped
    }

    fn unmapped(&self, slot: usize, pad: PadState) -> PadState {
        match self.last[slot] {
            // Buttons pressed above us (a script's) are added.
            Some((held, mapped)) => PadState {
                buttons: held.buttons | (pad.buttons & !mapped.buttons),
                ..held
            },
            None => pad,
        }
    }

    fn keys(&mut self) -> Vec<KeyState> {
        self.host.keys()
    }

    fn rumbler(&self) -> Rumbler {
        self.host.rumbler()
    }
}

/// The host's input with the controls file's remap on its pads; as it is
/// with none.
pub(super) fn wrap(host: Box<dyn Source>) -> Box<dyn Source> {
    let map = current();
    if map.is_identity() {
        return host;
    }
    Box::new(Remapped { host, map, last: [None; PADS] })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(text: &str) -> PadMap {
        parse(text).0
    }

    #[test]
    fn xbox_and_playstation_names_mean_the_same_buttons() {
        let pairs = [
            ("a", "cross"),
            ("b", "circle"),
            ("x", "square"),
            ("y", "triangle"),
            ("lb", "l1"),
            ("rb", "r1"),
            ("lt", "l2"),
            ("rt", "r2"),
            ("ls", "l3"),
            ("rs", "r3"),
            ("view", "share"),
            ("view", "create"),
            ("menu", "options"),
            ("menu", "start"),
            ("dpad_up", "D-Pad Up"),
            ("dpad_left", "dpadleft"),
            ("lb", "Left-Shoulder"),
        ];
        for (xbox, ps) in pairs {
            assert_eq!(find(xbox), find(ps), "{xbox} / {ps}");
            assert!(find(xbox).is_some(), "{xbox}");
        }
        assert_eq!(
            map("[pad]\ncross = circle\nl1 = R2\noptions = share\n"),
            map("[pad]\na = b\nlb = rt\nmenu = view\n")
        );
        // Every id and alias names one button only.
        let mut names: Vec<String> = BUTTONS.iter().flat_map(|b| std::iter::once(b.id).chain(b.aliases.iter().copied())).map(normal).collect();
        let all = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), all);
    }

    #[test]
    fn unnamed_buttons_keep_their_place_and_none_unbinds() {
        let (m, warnings) = parse("a = x ; jump instead\n[pad]\n; comment\na = b\nlt = none\nview = unbound\n[other]\nb = y\n");
        assert!(warnings.is_empty(), "{warnings:?}");
        // Only the `[pad]` section counts: `a = x` above it and `b = y`
        // below are the keyboard's.
        assert_eq!(m.remaps(), 3);
        let pad = PadState { buttons: A | B | VIEW | UP, left_trigger: 0.8, right_trigger: 0.4, ..Default::default() };
        let out = m.apply(pad);
        assert_eq!(out.buttons, B | UP);
        assert_eq!(out.left_trigger, 0.0);
        assert_eq!(out.right_trigger, 0.4);
    }

    #[test]
    fn identity_changes_nothing() {
        let (m, warnings) = parse("[pad]\na = a\ncross = a\n");
        assert!(m.is_identity());
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        let pad = PadState { buttons: A | 0x4000_0000, left_trigger: 0.1, right_trigger: 0.9, left_x: 0.3, left_y: -0.2, right_x: -1.0, right_y: 0.5 };
        assert_eq!(m.apply(pad), pad);
        assert!(map("").is_identity());
    }

    #[test]
    fn buttons_swap_and_a_list_presses_several() {
        let m = map("[PAD]\na = b\nb = a\nrb = ls, rs\n");
        assert_eq!(m.apply(PadState { buttons: A, ..Default::default() }).buttons, B);
        assert_eq!(m.apply(PadState { buttons: B, ..Default::default() }).buttons, A);
        assert_eq!(m.apply(PadState { buttons: A | B, ..Default::default() }).buttons, A | B);
        assert_eq!(m.apply(PadState { buttons: RIGHT_SHOULDER, ..Default::default() }).buttons, LEFT_STICK | RIGHT_STICK);
        assert_eq!(m.title_bits(A | RIGHT_SHOULDER), B | LEFT_STICK | RIGHT_STICK);
    }

    #[test]
    fn triggers_and_buttons_cross_over() {
        let m = map("[pad]\nlt = a\nrb = rt\nlb = lt\nrt = lt\n");
        // A trigger as a button: down from a quarter.
        assert_eq!(m.apply(PadState { left_trigger: 0.2, ..Default::default() }).buttons, 0);
        assert_eq!(m.apply(PadState { left_trigger: 0.3, ..Default::default() }).buttons, A);
        // A button as a trigger: all the way.
        let out = m.apply(PadState { buttons: RIGHT_SHOULDER, ..Default::default() });
        assert_eq!((out.buttons, out.right_trigger), (0, 1.0));
        // A trigger on another keeps its level; the deepest press counts.
        assert_eq!(m.apply(PadState { right_trigger: 0.4, ..Default::default() }).left_trigger, 0.4);
        assert_eq!(m.apply(PadState { buttons: LEFT_SHOULDER, right_trigger: 0.4, ..Default::default() }).left_trigger, 1.0);
    }

    #[test]
    fn sticks_swap_and_invert() {
        let pad = PadState { left_x: 0.1, left_y: 0.2, right_x: 0.3, right_y: 0.4, ..Default::default() };
        let out = map("[pad]\ninvert_right_y = 1\n").apply(pad);
        assert_eq!((out.left_x, out.left_y, out.right_x, out.right_y), (0.1, 0.2, 0.3, -0.4));
        let out = map("[pad]\nswap_sticks = yes\ninvert_right_y = on\ninvert_left_y = true\n").apply(pad);
        assert_eq!((out.left_x, out.left_y, out.right_x, out.right_y), (0.3, -0.4, 0.1, -0.2));
        assert_eq!(map("[pad]\nswap_sticks = 1\n").remaps(), 0);
        assert!(!map("[pad]\nswap_sticks = 1\n").is_identity());
    }

    #[test]
    fn bad_lines_warn_and_change_nothing() {
        let (m, warnings) = parse(
            "\u{FEFF}[pad]\nturbo = a\na = jump\nb =\nswap_sticks = maybe\njust words\nx = y, nonsense\n",
        );
        let lines: Vec<&str> = warnings.iter().map(|w| w.split(':').next().unwrap()).collect();
        assert_eq!(lines, ["line 2", "line 3", "line 3", "line 4", "line 5", "line 6", "line 7"], "{warnings:?}");
        // `x = y, nonsense` keeps its good part.
        let mut want = PadMap::IDENTITY;
        want.targets[2] = 1 << 3;
        assert_eq!(m, want);
    }

    #[test]
    fn a_button_set_twice_takes_the_later_line_with_a_warning() {
        let (m, warnings) = parse("[pad]\na = b\ncross = x\nswap_sticks = 1\nswap_sticks = 0\n");
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].starts_with("line 3:") && warnings[0].contains("line 2"));
        assert_eq!(m.apply(PadState { buttons: A, ..Default::default() }).buttons, X);
        assert!(!m.swap_sticks);
    }

    #[test]
    fn the_section_is_kept_whole() {
        let text = "sprint = Shift\n[pad]\na = b\n; note\n\n[other]\nk = v\n";
        assert_eq!(section_text(text).as_deref(), Some("[pad]\na = b\n; note"));
        assert_eq!(section_text("sprint = Shift\n"), None);
    }

    #[test]
    fn prompts_name_the_button_pressed_for_each_control() {
        use PadControl as C;
        assert!(PadMap::IDENTITY.prompt_sources().is_empty());
        // Cross read as Circle: Circle's prompts show Cross; nothing gives
        // Cross any more.
        assert_eq!(map("[pad]\ncross = circle\n").prompt_sources(), [(C::A, None), (C::B, Some(C::A))]);
        // A swap shows each on the other.
        assert_eq!(
            map("[pad]\na = b\nb = a\nl2 = r2\nr2 = l2\n").prompt_sources(),
            [(C::A, Some(C::B)), (C::B, Some(C::A)), (C::LeftTrigger, Some(C::RightTrigger)), (C::RightTrigger, Some(C::LeftTrigger))]
        );
        // Given by two buttons: the first in the list's order. `a` still
        // gives A, so A's prompt stays; Y's comes from the bumper, which is
        // before the view button. RB, LB and View are given by nothing.
        assert_eq!(
            map("[pad]\nrb = a\nview = y\nlb = y\ny = none\n").prompt_sources(),
            [(C::Y, Some(C::LeftShoulder)), (C::LeftShoulder, None), (C::RightShoulder, None), (C::View, None)]
        );
        // A list gives each of its buttons from the one button.
        assert_eq!(
            map("[pad]\nrs = ls, rs\nls = none\n").prompt_sources(),
            [(C::LeftStick, Some(C::RightStick))]
        );
    }

    #[test]
    fn prompts_follow_swapped_and_inverted_sticks() {
        use PadControl as C;
        let swapped = map("[pad]\nswap_sticks = 1\n").prompt_sources();
        assert_eq!(swapped.len(), 8);
        assert!(swapped.contains(&(C::LeftStickUp, Some(C::RightStickUp))));
        assert!(swapped.contains(&(C::RightStickLeft, Some(C::LeftStickLeft))));
        // The clicks are buttons: the sticks' swap leaves them.
        assert!(!swapped.iter().any(|(c, _)| matches!(c, C::LeftStick | C::RightStick)));
        assert_eq!(
            map("[pad]\ninvert_right_y = 1\n").prompt_sources(),
            [(C::RightStickUp, Some(C::RightStickDown)), (C::RightStickDown, Some(C::RightStickUp))]
        );
        // Swapped and the (new) left one inverted: its up is the right
        // stick pulled down.
        let both = map("[pad]\nswap_sticks = 1\ninvert_left_y = 1\n").prompt_sources();
        assert!(both.contains(&(C::LeftStickUp, Some(C::RightStickDown))));
        assert!(both.contains(&(C::LeftStickLeft, Some(C::RightStickLeft))));
        assert!(both.contains(&(C::RightStickUp, Some(C::LeftStickUp))));
    }

    /// A source with a fixed pad in slot 0.
    struct Fixed(PadState);
    impl Source for Fixed {
        fn pad(&mut self, slot: usize) -> Option<PadState> {
            (slot == 0).then_some(self.0)
        }
        fn keys(&mut self) -> Vec<KeyState> {
            Vec::new()
        }
        fn rumbler(&self) -> Rumbler {
            Box::new(|_, _, _| {})
        }
    }

    #[test]
    fn the_runtime_reads_the_pad_as_held() {
        let held = PadState { buttons: VIEW | MENU, left_y: 0.9, ..Default::default() };
        let mut source = Remapped { host: Box::new(Fixed(held)), map: map("[pad]\nview = none\nmenu = a\nswap_sticks = 1\n"), last: [None; PADS] };
        let title = source.pad(0).unwrap();
        assert_eq!((title.buttons, title.left_y, title.right_y), (A, 0.0, 0.9));
        // The settings menu's View + Menu still opens it; a press a script
        // adds on top is seen too.
        let shortcuts = source.unmapped(0, PadState { buttons: title.buttons | X, ..title });
        assert_eq!((shortcuts.buttons, shortcuts.left_y), (VIEW | MENU | X, 0.9));
        assert_eq!(source.pad(1), None);
        let scripted = PadState { buttons: Y, ..Default::default() };
        assert_eq!(source.unmapped(1, scripted), scripted);
    }
}
