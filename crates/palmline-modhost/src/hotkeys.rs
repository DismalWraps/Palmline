// SPDX-License-Identifier: GPL-3.0-or-later
//! The mod menu's nine hotkey slots: `mods\hotkeys.toml`, what each slot
//! runs and which key fires it, and the warning when a key is bound twice.
//!
//! A slot runs one action of one mod (`<mod id>:<action id>`, as the
//! manifests' `[actions]` and the running mods name them) or nothing. Its
//! key is Alt+Num<n> unless the player bound another one; the player may
//! bind any key with any of Alt, Ctrl and Shift. A key bound twice (to two
//! slots, to a slot and one of Palmline's own keys, or to a slot and a game
//! control) is allowed, and said ([`collisions`]): F1 > Mod hotkeys and the
//! launcher show it beside the slot.
//!
//! The file, written by Palmline's F1 > Mod hotkeys and by the launcher:
//!
//! ```toml
//! format = 1
//!
//! [slots]
//! 1 = "palmline-trainer:spawn_vehicle"
//!
//! [keys]                 # only the slots whose key is not the default
//! 2 = "Ctrl+K"
//! ```

use std::path::Path;

use palmline_core::i18n::{format as tf, text as t};

/// The file, in the package's mods folder.
pub const FILE: &str = "hotkeys.toml";
/// How many slots there are.
pub const SLOTS: usize = 9;

/// A key with the modifiers held with it, by Windows virtual-key code. A
/// numpad digit (0x61..=0x69) means that numpad key in either NumLock state.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash, PartialOrd, Ord)]
pub struct Chord {
    /// 0: no key.
    pub vk: u8,
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
}

impl Chord {
    pub const NONE: Chord = Chord { vk: 0, alt: false, ctrl: false, shift: false };

    /// Alt with the numpad's digit `n`: slot `n`'s key by default.
    pub const fn alt_num(n: u8) -> Chord {
        Chord { vk: 0x60 + n, alt: true, ctrl: false, shift: false }
    }

    /// A key without modifiers.
    pub const fn key(vk: u8) -> Chord {
        Chord { vk, alt: false, ctrl: false, shift: false }
    }

    pub fn is_none(&self) -> bool {
        self.vk == 0
    }

    pub fn has_modifier(&self) -> bool {
        self.alt || self.ctrl || self.shift
    }
}

/// Names of the keys that are not a letter, a digit or a function key.
const NAMES: &[(u8, &str)] = &[
    (0x08, "Backspace"),
    (0x09, "Tab"),
    (0x0C, "Clear"),
    (0x0D, "Enter"),
    (0x13, "Pause"),
    (0x14, "CapsLock"),
    (0x1B, "Esc"),
    (0x20, "Space"),
    (0x21, "PageUp"),
    (0x22, "PageDown"),
    (0x23, "End"),
    (0x24, "Home"),
    (0x25, "Left"),
    (0x26, "Up"),
    (0x27, "Right"),
    (0x28, "Down"),
    (0x2C, "PrintScreen"),
    (0x2D, "Insert"),
    (0x2E, "Delete"),
    (0x6A, "Num*"),
    (0x6B, "Num+"),
    (0x6D, "Num-"),
    (0x6E, "Num."),
    (0x6F, "Num/"),
    (0x90, "NumLock"),
    (0x91, "ScrollLock"),
    (0xBA, ";"),
    (0xBB, "="),
    (0xBC, ","),
    (0xBD, "-"),
    (0xBE, "."),
    (0xBF, "/"),
    (0xC0, "`"),
    (0xDB, "["),
    (0xDC, "\\"),
    (0xDD, "]"),
    (0xDE, "'"),
];

/// A key's name, as `hotkeys.toml` and the menu write it.
pub fn key_name(vk: u8) -> String {
    match vk {
        0 => "none".into(),
        0x30..=0x39 | 0x41..=0x5A => char::from(vk).to_string(),
        0x60..=0x69 => format!("Num{}", vk - 0x60),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        _ => NAMES.iter().find(|(v, _)| *v == vk).map_or_else(|| format!("Key{vk:02X}"), |(_, n)| (*n).to_owned()),
    }
}

/// The key a name names, without regard to case.
pub fn key_of(name: &str) -> Option<u8> {
    let n = name.trim();
    if n.len() == 1 {
        let c = n.as_bytes()[0].to_ascii_uppercase();
        if c.is_ascii_alphanumeric() {
            return Some(c);
        }
    }
    let lower = n.to_ascii_lowercase();
    if let Some(d) = lower.strip_prefix("num").and_then(|d| d.parse::<u8>().ok()).filter(|d| *d <= 9) {
        return Some(0x60 + d);
    }
    if let Some(f) = lower.strip_prefix('f').and_then(|f| f.parse::<u8>().ok()).filter(|f| (1..=24).contains(f)) {
        return Some(0x6F + f);
    }
    if let Some(hex) = lower.strip_prefix("key").and_then(|h| u8::from_str_radix(h, 16).ok()) {
        return Some(hex);
    }
    NAMES.iter().find(|(_, name)| name.eq_ignore_ascii_case(n)).map(|(vk, _)| *vk)
}

impl std::fmt::Display for Chord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_none() {
            return f.write_str("none");
        }
        if self.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.shift {
            f.write_str("Shift+")?;
        }
        if self.alt {
            f.write_str("Alt+")?;
        }
        f.write_str(&key_name(self.vk))
    }
}

impl std::str::FromStr for Chord {
    type Err = String;

    /// `Alt+Num1`, `ctrl+shift+K`, `F5`, `none`.
    fn from_str(s: &str) -> Result<Chord, String> {
        let s = s.trim();
        if s.eq_ignore_ascii_case("none") || s.is_empty() {
            return Ok(Chord::NONE);
        }
        // A trailing "+" is the key Num+ (or "=" written as "+"): split before the key.
        let (mods, key) = match s.rfind('+') {
            Some(i) if i + 1 == s.len() => match s[..i].rfind('+') {
                Some(j) => (&s[..j], &s[j + 1..]),
                None => ("", s),
            },
            Some(i) => (&s[..i], &s[i + 1..]),
            None => ("", s),
        };
        let mut chord = Chord { vk: key_of(key).ok_or_else(|| format!("{key:?} is no key name"))?, ..Chord::NONE };
        for m in mods.split('+').filter(|m| !m.trim().is_empty()) {
            match m.trim().to_ascii_lowercase().as_str() {
                "alt" => chord.alt = true,
                "ctrl" | "control" => chord.ctrl = true,
                "shift" => chord.shift = true,
                other => return Err(format!("{other:?} is no modifier (Alt, Ctrl, Shift)")),
            }
        }
        Ok(chord)
    }
}

/// The nine slots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hotkeys {
    /// What each slot runs: `<mod id>:<action id>`, or `None`.
    pub actions: [Option<String>; SLOTS],
    /// Each slot's key.
    pub keys: [Chord; SLOTS],
}

impl Default for Hotkeys {
    fn default() -> Hotkeys {
        Hotkeys { actions: Default::default(), keys: std::array::from_fn(|i| Chord::alt_num(i as u8 + 1)) }
    }
}

/// Whether `s` names an action: `<mod id>:<action id>`.
pub fn valid_action(s: &str) -> bool {
    s.split_once(':').is_some_and(|(m, a)| {
        crate::manifest::valid_id(m)
            && (1..=64).contains(&a.len())
            && a.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    })
}

fn slot_index(key: &str) -> Option<usize> {
    key.trim().parse::<usize>().ok().filter(|n| (1..=SLOTS).contains(n)).map(|n| n - 1)
}

impl Hotkeys {
    /// Reads `text`; what cannot be read is left at its default and said.
    pub fn parse(text: &str) -> (Hotkeys, Vec<String>) {
        let mut out = Hotkeys::default();
        let mut problems = Vec::new();
        let doc: toml::Table = match text.parse() {
            Ok(doc) => doc,
            Err(e) => return (out, vec![tf("modmenu.file.unreadable", &[&FILE, &e.message()])]),
        };
        if let Some(slots) = doc.get("slots").and_then(toml::Value::as_table) {
            for (k, v) in slots {
                match (slot_index(k), v.as_str()) {
                    (Some(i), Some("")) => out.actions[i] = None,
                    (Some(i), Some(a)) if valid_action(a) => out.actions[i] = Some(a.to_owned()),
                    (Some(_), _) => problems.push(tf("modmenu.file.not_action", &[k])),
                    (None, _) => problems.push(tf("modmenu.file.no_slot", &[&"slots", k])),
                }
            }
        }
        if let Some(keys) = doc.get("keys").and_then(toml::Value::as_table) {
            for (k, v) in keys {
                match (slot_index(k), v.as_str().map(str::parse::<Chord>)) {
                    (Some(i), Some(Ok(chord))) => out.keys[i] = chord,
                    (Some(_), Some(Err(e))) => problems.push(format!("[keys] {k}: {e}")),
                    (Some(_), None) => problems.push(tf("modmenu.file.not_key", &[k])),
                    (None, _) => problems.push(tf("modmenu.file.no_slot", &[&"keys", k])),
                }
            }
        }
        (out, problems)
    }

    /// The file's text.
    pub fn render(&self) -> String {
        let mut out = String::from(
            "# The mod menu's nine hotkey slots (F1 -> Mod hotkeys), written by Palmline and\n\
             # the launcher. [slots]: \"<mod id>:<action id>\" each slot runs. [keys]: a\n\
             # slot's key where it is not Alt+Num<slot>, e.g. \"Ctrl+K\" or \"none\".\n\
             format = 1\n\n[slots]\n",
        );
        for (i, a) in self.actions.iter().enumerate() {
            if let Some(a) = a {
                out.push_str(&format!("{} = \"{a}\"\n", i + 1));
            }
        }
        out.push_str("\n[keys]\n");
        for (i, k) in self.keys.iter().enumerate() {
            if *k != Chord::alt_num(i as u8 + 1) {
                out.push_str(&format!("{} = \"{}\"\n", i + 1, k.to_string().replace('\\', "\\\\").replace('"', "\\\"")));
            }
        }
        out
    }

    /// Reads the folder's file; the defaults when there is none.
    pub fn read(folder: &Path) -> (Hotkeys, Vec<String>) {
        match std::fs::read_to_string(folder.join(FILE)) {
            Ok(text) => Hotkeys::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Hotkeys::default(), Vec::new()),
            Err(e) => (Hotkeys::default(), vec![tf("modmenu.file.unreadable", &[&FILE, &e])]),
        }
    }

    /// Writes the folder's file (beside, then renamed over).
    pub fn write(&self, folder: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(folder)?;
        let new = folder.join(format!("{FILE}.new"));
        std::fs::write(&new, self.render())?;
        std::fs::rename(&new, folder.join(FILE))
    }
}

/// A key someone else has: Palmline's own keys, the game's controls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Taken {
    pub chord: Chord,
    /// Who has it, for the warning ("the settings menu", "the game's Jump").
    pub by: String,
    /// A game control: only a slot's key without modifiers collides with
    /// it (with Alt, Ctrl or Shift held the game still gets its key alone).
    pub game: bool,
}

/// Palmline's own keys, never a mod's to have: what each does.
pub fn palmline_keys() -> Vec<Taken> {
    let own = |vk: u8, by: String| Taken { chord: Chord::key(vk), by, game: false };
    let key = |vk: u8, by: &str| own(vk, t(by).to_owned());
    vec![
        key(0x70, "modmenu.taken.f1"),
        key(0x71, "modmenu.taken.f2"),
        key(0x72, "modmenu.taken.f3"),
        key(0x74, "modmenu.taken.f5"),
        key(0x75, "modmenu.taken.f6"),
        key(0x76, "modmenu.taken.f7"),
        key(0x77, "modmenu.taken.f8"),
        key(0x78, "modmenu.taken.f9"),
        own(0xDB, tf("modmenu.taken.sensitivity", &[&"["])),
        own(0xDD, tf("modmenu.taken.sensitivity", &[&"]"])),
        Taken { chord: Chord { vk: 0x0D, alt: true, ..Chord::NONE }, by: t("modmenu.taken.alt_enter").into(), game: false },
    ]
}

/// Why a slot's key is a problem: each slot's warnings (empty: none).
pub fn collisions(keys: &[Chord; SLOTS], taken: &[Taken]) -> [Vec<String>; SLOTS] {
    std::array::from_fn(|i| {
        let k = keys[i];
        if k.is_none() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (j, other) in keys.iter().enumerate() {
            if j != i && *other == k {
                out.push(tf("modmenu.taken.also_slot", &[&k, &(j + 1)]));
            }
        }
        for t in taken {
            let hit = if t.game { !k.has_modifier() && t.chord.vk == k.vk } else { t.chord == k };
            if hit {
                out.push(tf("modmenu.taken.also", &[&k, &t.by]));
            }
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_read_and_write_as_the_file_has_them() {
        for (text, chord) in [
            ("Alt+Num1", Chord::alt_num(1)),
            ("alt+num9", Chord::alt_num(9)),
            ("Ctrl+Shift+K", Chord { vk: b'K', ctrl: true, shift: true, ..Chord::NONE }),
            ("F5", Chord::key(0x74)),
            ("Num+", Chord::key(0x6B)),
            ("Alt+Num+", Chord { vk: 0x6B, alt: true, ..Chord::NONE }),
            ("[", Chord::key(0xDB)),
            ("none", Chord::NONE),
        ] {
            assert_eq!(text.parse::<Chord>(), Ok(chord), "{text}");
            assert_eq!(chord.to_string().parse::<Chord>(), Ok(chord), "{text}");
        }
        assert_eq!(Chord::alt_num(3).to_string(), "Alt+Num3");
        assert_eq!(Chord { vk: b'K', ctrl: true, alt: true, shift: true }.to_string(), "Ctrl+Shift+Alt+K");
        assert!("Hyper+K".parse::<Chord>().is_err());
        assert!("Alt+Nonsense".parse::<Chord>().is_err());
        assert_eq!(key_of("f24"), Some(0x87));
        assert_eq!(key_name(0xE2), "KeyE2");
        assert_eq!(key_of("KeyE2"), Some(0xE2));
    }

    #[test]
    fn the_file_round_trips_and_keeps_default_keys_out() {
        let mut h = Hotkeys::default();
        h.actions[0] = Some("palmline-trainer:spawn_vehicle".into());
        h.actions[8] = Some("hello:greet".into());
        h.keys[1] = "Ctrl+K".parse().unwrap();
        h.keys[2] = Chord::NONE;
        let text = h.render();
        assert!(!text.contains("Alt+Num1"), "{text}");
        assert!(text.contains("2 = \"Ctrl+K\""), "{text}");
        assert!(text.contains("3 = \"none\""), "{text}");
        let (back, problems) = Hotkeys::parse(&text);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(back, h);
    }

    #[test]
    fn what_cannot_be_read_is_said_and_left_at_its_default() {
        let (h, problems) =
            Hotkeys::parse("[slots]\n1 = \"no colon\"\n12 = \"a:b\"\n2 = \"hello:greet\"\n[keys]\n4 = \"Meta+X\"\n5 = 7\n");
        assert_eq!(h.actions[1].as_deref(), Some("hello:greet"));
        assert_eq!(h.actions[0], None);
        assert_eq!(h.keys[3], Chord::alt_num(4));
        assert_eq!(problems.len(), 4, "{problems:?}");
        let (h, problems) = Hotkeys::parse("not [ toml");
        assert_eq!(h, Hotkeys::default());
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn a_key_bound_twice_is_said_for_each_slot_that_has_it() {
        let mut keys = Hotkeys::default().keys;
        assert!(collisions(&keys, &palmline_keys()).iter().all(Vec::is_empty), "the defaults collide with nothing");
        keys[0] = Chord::alt_num(2);
        keys[4] = Chord::key(0x72);
        keys[5] = Chord::key(b'W');
        keys[6] = Chord { vk: b'W', alt: true, ..Chord::NONE };
        let mut taken = palmline_keys();
        taken.push(Taken { chord: Chord::key(b'W'), by: "the game's Move forward".into(), game: true });
        let warn = collisions(&keys, &taken);
        assert_eq!(warn[0], ["Alt+Num2 is also slot 2's key"]);
        assert_eq!(warn[1], ["Alt+Num2 is also slot 1's key"]);
        assert_eq!(warn[4], ["F3 is also the performance panel (F3)"]);
        assert_eq!(warn[5], ["W is also the game's Move forward"]);
        assert!(warn[6].is_empty(), "with Alt the game still gets W alone");
        // Two unbound slots do not collide.
        keys[7] = Chord::NONE;
        keys[8] = Chord::NONE;
        assert!(collisions(&keys, &taken)[8].is_empty());
    }

    #[test]
    fn the_file_is_written_and_read_back() {
        let exe = std::env::current_exe().unwrap();
        let dir = exe.parent().unwrap().parent().unwrap().join("palmline-modhost-tests").join(format!("hotkeys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(Hotkeys::read(&dir), (Hotkeys::default(), Vec::new()));
        let mut h = Hotkeys::default();
        h.actions[3] = Some("hello:lift".into());
        h.write(&dir).unwrap();
        assert_eq!(Hotkeys::read(&dir).0, h);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
