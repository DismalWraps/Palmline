// SPDX-License-Identifier: GPL-3.0-or-later
//! The settings of mods of the BBC mod ABI (DLLs that export `bbc_mod_init`, started by
//! palmline.exe) on F1 > Mod settings: one section for each such DLL that loads. Such a mod has a
//! settings screen of its own that does not come up under Palmline; it reads its settings from
//! files in its data folder ([`crate::BBC_DATA_DIR`]), and the page reads and writes those files:
//!
//! - **Switches**, `<key> = 1` or `0` in [`SWITCHES_FILE`]. The mod reads them as it starts: a
//!   change takes effect at the next start ([`Applies::NextStart`], the row is marked). Their keys,
//!   labels and help lines are the mod's own, read from its DLL ([`named_after`]); nothing of their
//!   wording is written down here. A switch the file does not name is on: the mod's switches start
//!   on, and its main switch ([`MAIN_SWITCH`], shown as "Enabled") is turned on by palmline.exe when
//!   the file does not name it. A 0 in the file stays off.
//! - **Keyboard preset** and **controller preset**, `preset = <id>` and
//!   `controller_swap_modifiers = 1` or `0` in [`KEYS_FILE`]. The mod looks at that file every
//!   1.5 s or so and takes a change at once ([`Applies::AtOnce`]). A preset stands for all the keys
//!   it covers, so their own lines in the file are dropped with the change (the mod then uses the
//!   preset's); "custom" keeps the file's keys.
//! - Not on the page: the mod's choice of animation set (kept in its memory only, in no file) and
//!   one key per action (the keys it offers for each are lists in its code).
//!
//! [`setting_items`] makes the rows from the files' texts, [`written`] the new text of a file for a
//! change; reading and writing the files is the caller's (`apps/palmline/src/bbc_mods.rs`).

use std::path::Path;

use palmline_core::i18n::{format as tf, text as t};
use toml::Value;

use crate::manifest::SettingDef;
use crate::menu::{Applies, SettingItem, own_info};

/// The mod's main switch in [`SWITCHES_FILE`]; its other switches share the part before the dot.
pub const MAIN_SWITCH: &str = "intimacy.enabled";
/// The file of the switches, in the data folder.
pub const SWITCHES_FILE: &str = "mods.ini";
/// The file of the keys, in the data folder.
pub const KEYS_FILE: &str = "intimacy-keys.ini";
/// What the mod ids of the rows begin with (then the DLL's file name).
const ID: &str = "bbc:";
/// The keyboard preset's key in [`KEYS_FILE`].
const PRESET: &str = "preset";
/// The controller preset's key in [`KEYS_FILE`].
const SWAP: &str = "controller_swap_modifiers";
/// The controller keys' lines in [`KEYS_FILE`] begin so.
const PAD: &str = "pad_";
/// The keyboard presets: the id the mod writes, the other ids it reads as it, and the words.
const PRESETS: [(&str, &[&str], &str); 5] = [
    ("default", &[], "modmenu.bbc.preset.full"),
    ("tkl", &["60", "no_numpad"], "modmenu.bbc.preset.no_numpad"),
    ("vodka_safe", &["vodka", "vodka-safe"], "modmenu.bbc.preset.vodka"),
    ("vodka_tkl", &["vodka-tkl"], "modmenu.bbc.preset.vodka_no_numpad"),
    ("custom", &[], "modmenu.bbc.preset.custom"),
];
/// The controller presets, by the value of [`SWAP`]: 0, then 1.
const PADS: [&str; 2] = ["modmenu.bbc.controller.standard", "modmenu.bbc.controller.swapped"];
/// The most bytes a label and its help line take together in the DLL.
const MOST_TEXT: usize = 1024;

/// A switch or row the mod names in its DLL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    /// Its key, `<group>.<name>`.
    pub key: String,
    pub label: String,
    /// Its help line.
    pub about: String,
}

/// Whether a mod id on the page is one of these sections'.
pub fn owns(mod_id: &str) -> bool {
    mod_id.starts_with(ID)
}

/// The rows the mod names in `dll` (the DLL's bytes), from the one whose key is `first` on. The
/// mod's text lies there as one run per row, without anything between: the key (the part of
/// `first` up to its dot, then `a`-`z`, `0`-`9` and `_`), the label (from a capital letter up to
/// the next capital letter that follows a small one or a `)` directly), the help line (up to the
/// next key). Empty when `first` does not begin such a run anywhere.
pub fn named_after(dll: &[u8], first: &str) -> Vec<Named> {
    let Some(dot) = first.find('.') else { return Vec::new() };
    let prefix = &first.as_bytes()[..=dot];
    let mut from = 0;
    while let Some(at) = find(&dll[from..], first.as_bytes()).map(|i| i + from) {
        let mut found = Vec::new();
        let mut next = Some(at);
        while let Some((named, after)) = next.and_then(|p| record(dll, p, prefix)) {
            found.push(named);
            next = after;
        }
        if found.first().is_some_and(|n| n.key == first) {
            return found;
        }
        from = at + 1;
    }
    Vec::new()
}

/// Whether a DLL (its bytes) is a mod with these files: it names [`MAIN_SWITCH`].
pub fn knows(dll: &[u8]) -> bool {
    find(dll, MAIN_SWITCH.as_bytes()).is_some()
}

/// Where `what` first is in `bytes`.
fn find(bytes: &[u8], what: &[u8]) -> Option<usize> {
    if what.is_empty() || bytes.len() < what.len() {
        return None;
    }
    bytes.windows(what.len()).position(|w| w == what)
}

/// The row at `at` (see [`named_after`]) and where the next one begins, if one follows at once.
fn record(dll: &[u8], at: usize, prefix: &[u8]) -> Option<(Named, Option<usize>)> {
    let rest = dll.get(at..)?;
    if !rest.starts_with(prefix) {
        return None;
    }
    let name = rest[prefix.len()..].iter().take_while(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || **b == b'_').count();
    let key_end = prefix.len() + name;
    if name == 0 {
        return None;
    }
    let text = &rest[key_end..];
    // Text only: no control byte (UTF-8 beyond ASCII is text).
    let run = text.iter().take(MOST_TEXT).take_while(|&&b| b >= 0x20 && b != 0x7f).count();
    let text = &text[..run];
    if !text.first()?.is_ascii_uppercase() {
        return None;
    }
    let split = (1..text.len()).find(|&i| text[i].is_ascii_uppercase() && (text[i - 1].is_ascii_lowercase() || text[i - 1] == b')'))?;
    let next = find(&text[split..], prefix).map(|i| split + i);
    let words = |b: &[u8]| String::from_utf8_lossy(b).trim().to_owned();
    let named = Named {
        key: words(&rest[..key_end]),
        label: words(&text[..split]),
        about: words(&text[split..next.unwrap_or(text.len())]),
    };
    Some((named, next.map(|n| at + key_end + n)))
}

/// The part of a key before its dot.
fn group(key: &str) -> Option<&str> {
    key.split_once('.').map(|(g, _)| g)
}

/// Whether a row the mod names is a switch of [`SWITCHES_FILE`] (its others are choices it keeps
/// elsewhere: the animation set, the presets, a key per action).
fn is_switch(key: &str) -> bool {
    let Some((_, name)) = key.split_once('.') else { return false };
    !(name == "pack" || name == "controller_swap" || name.starts_with("key_") || name.starts_with(PAD))
}

/// The value of `key` in an ini text as the mod reads it: the first line `key = value` that is no
/// remark (`;` or `#`), the key matched exactly or, with `any_case`, in any case.
pub fn ini_value<'a>(text: &'a str, key: &str, any_case: bool) -> Option<&'a str> {
    text.lines().map(str::trim).filter(|l| !l.starts_with(';') && !l.starts_with('#')).find_map(|l| {
        let (k, v) = l.split_once('=')?;
        let k = k.trim();
        (k == key || (any_case && k.eq_ignore_ascii_case(key))).then(|| v.trim())
    })
}

/// Whether a switch's value says on, as the mod reads it.
fn on(v: &str) -> bool {
    v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true")
}

/// The line break a text uses: `\r\n` if it has one, else `\n`.
fn line_break(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// `text` with `key = value`: its first line for the key (not a remark) replaced, else the line
/// added at the end. The rest is kept as it is.
pub fn ini_set(text: &str, key: &str, value: &str) -> String {
    let nl = line_break(text);
    let mut done = false;
    let mut lines: Vec<String> = text
        .lines()
        .map(|l| {
            if !done && ini_value(l, key, true).is_some() {
                done = true;
                format!("{key} = {value}")
            } else {
                l.to_owned()
            }
        })
        .collect();
    if !done {
        lines.push(format!("{key} = {value}"));
    }
    let mut out = lines.join(nl);
    out.push_str(nl);
    out
}

/// `text` without its `key = value` lines whose key `drop` says to drop; remarks and the rest
/// are kept.
pub fn ini_drop(text: &str, drop: impl Fn(&str) -> bool) -> String {
    let nl = line_break(text);
    let mut out = String::new();
    for l in text.lines() {
        let t = l.trim();
        let gone = !t.starts_with(';') && !t.starts_with('#') && t.split_once('=').is_some_and(|(k, _)| drop(k.trim()));
        if !gone {
            out.push_str(l);
            out.push_str(nl);
        }
    }
    out
}

/// The keyboard presets' words, in their order.
fn preset_words() -> Vec<String> {
    PRESETS.iter().map(|(_, _, w)| t(w).to_owned()).collect()
}

/// The controller presets' words, in their order.
fn pad_words() -> Vec<String> {
    PADS.iter().map(|w| t(w).to_owned()).collect()
}

/// The section of the DLL `file` (its file name; the heading) with the data folder `data`: the rows
/// the DLL names (`named`, [`named_after`] with [`MAIN_SWITCH`]) that are switches, then the two
/// presets, each with the value of its file's text (`switches`, `keys`; empty when a file is
/// missing). `known`: whether the DLL is a mod with these files at all (it names
/// [`MAIN_SWITCH`]); if not, one line says that its settings are not known here. With `known` and
/// no row named (another build of the mod), the main switch and the presets are still offered.
pub fn setting_items(file: &str, data: &Path, known: bool, named: &[Named], switches: &str, keys: &str) -> Vec<SettingItem> {
    let id = format!("{ID}{file}");
    let heading = tf("modmenu.bbc.heading", &[&file]);
    if !known {
        let about = t("modmenu.bbc.unknown.about").to_owned();
        return vec![own_info(&id, &heading, "settings", t("modmenu.bbc.unknown").into(), about, t("modmenu.bbc.unknown.text").into())];
    }
    let item = |def: SettingDef, value: Option<Value>, applies: Applies| SettingItem {
        mod_id: id.clone(),
        mod_name: heading.clone(),
        dir: data.to_path_buf(),
        def,
        value,
        applies,
        read: None,
    };
    let switch = |key: &str, label: String, about: String| {
        let value = ini_value(switches, key, false).map(|v| Value::Boolean(on(v)));
        let def = SettingDef { key: key.into(), kind: "bool".into(), default: Some(Value::Boolean(true)), label, about, ..SettingDef::default() };
        item(def, value, Applies::NextStart)
    };
    let main = (t("modmenu.bbc.enabled").to_owned(), t("modmenu.bbc.enabled.about").to_owned());
    let mut out = vec![switch(MAIN_SWITCH, main.0, main.1)];
    for n in named.iter().filter(|n| n.key != MAIN_SWITCH && is_switch(&n.key)) {
        out.push(switch(&n.key, n.label.clone(), n.about.clone()));
    }
    let words = preset_words();
    let preset = ini_value(keys, PRESET, true).map(str::to_ascii_lowercase).and_then(|v| {
        PRESETS.iter().position(|(id, also, _)| *id == v || also.contains(&v.as_str())).map(|i| Value::String(words[i].clone()))
    });
    let choice = |key: &str, words: Vec<String>, label: &str, about: &str| SettingDef {
        key: key.into(),
        kind: "choice".into(),
        default: words.first().cloned().map(Value::String),
        label: t(label).into(),
        about: t(about).into(),
        choices: words,
        ..SettingDef::default()
    };
    out.push(item(choice(PRESET, words, "modmenu.bbc.keyboard", "modmenu.bbc.keyboard.about"), preset, Applies::AtOnce));
    let pads = pad_words();
    let swap = ini_value(keys, SWAP, true).map(|v| Value::String(pads[usize::from(on(v))].clone()));
    out.push(item(choice(SWAP, pads, "modmenu.bbc.controller", "modmenu.bbc.controller.about"), swap, Applies::AtOnce));
    for i in &mut out {
        i.read = i.value.clone();
    }
    out
}

/// What a change of the row `key` to `value` writes: the file (in the data folder) and its new
/// text, from its text now (`now`, given the file's name; empty when it is missing). `None` for a
/// key or value the sections do not have.
pub fn written(key: &str, value: &Value, now: impl Fn(&str) -> String) -> Option<(&'static str, String)> {
    match key {
        PRESET => {
            let at = preset_words().iter().position(|w| Some(w.as_str()) == value.as_str())?;
            let id = PRESETS[at].0;
            let text = ini_set(&now(KEYS_FILE), PRESET, id);
            // A preset's keys come from the preset: the file's own keyboard lines go ("custom"
            // keeps them).
            let text = if id == "custom" { text } else { ini_drop(&text, |k| !(k.eq_ignore_ascii_case(PRESET) || k.eq_ignore_ascii_case(SWAP) || k.starts_with(PAD))) };
            Some((KEYS_FILE, text))
        }
        SWAP => {
            let at = pad_words().iter().position(|w| Some(w.as_str()) == value.as_str())?;
            let text = ini_set(&now(KEYS_FILE), SWAP, if at == 1 { "1" } else { "0" });
            Some((KEYS_FILE, ini_drop(&text, |k| k.starts_with(PAD))))
        }
        k if group(k).is_some() && group(k) == group(MAIN_SWITCH) && is_switch(k) => {
            let on = value.as_bool()?;
            Some((SWITCHES_FILE, ini_set(&now(SWITCHES_FILE), k, if on { "1" } else { "0" })))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A DLL's text as the mod's rows lie in it: a decoy first (the key inside other text), then
    /// the run of rows, then other bytes.
    fn dll() -> Vec<u8> {
        let mut b = b"\0\0log: intimacy.enabled = %d\0".to_vec();
        b.extend_from_slice(
            b"intimacy.enabledMain FrameworkEnable the framework (F7 starts, F10 ends).\
intimacy.phone_contactPhone Contact (Calls)Add a contact to the phone after the job.\
intimacy.scene_cameraScene Orbit & POV CameraAllow F6 to cycle the camera angles.\
intimacy.packAnimation SetChoose which set from mods/intimacy/packs/ plays.\
intimacy.key_presetKB+M PresetSwitch all keys at once.",
        );
        b.extend_from_slice(b"\0\x01other");
        b
    }

    #[test]
    fn the_rows_are_read_from_the_dll_text_after_the_main_switch() {
        let named = named_after(&dll(), MAIN_SWITCH);
        let keys: Vec<&str> = named.iter().map(|n| n.key.as_str()).collect();
        assert_eq!(keys, ["intimacy.enabled", "intimacy.phone_contact", "intimacy.scene_camera", "intimacy.pack", "intimacy.key_preset"]);
        assert_eq!(named[0].label, "Main Framework");
        assert_eq!(named[0].about, "Enable the framework (F7 starts, F10 ends).");
        assert_eq!(named[1].label, "Phone Contact (Calls)", "a label may end in a bracket");
        assert_eq!(named[2].label, "Scene Orbit & POV Camera", "capitals after capitals stay in the label");
        assert_eq!(named[3].about, "Choose which set from mods/intimacy/packs/ plays.");
        assert_eq!(named[4].about, "Switch all keys at once.", "the last row ends at the run's end");
        assert!(knows(&dll()) && !knows(b"nothing here"));
        assert!(named_after(b"nothing here", MAIN_SWITCH).is_empty());
        assert!(named_after(b"intimacy.enabled = 1", MAIN_SWITCH).is_empty(), "no label: no row");
    }

    #[test]
    fn only_the_switches_of_the_switches_file_are_switches() {
        assert!(is_switch("intimacy.scene_camera"));
        assert!(!is_switch("intimacy.pack"));
        assert!(!is_switch("intimacy.key_preset"));
        assert!(!is_switch("intimacy.controller_swap"));
        assert!(!is_switch("intimacy.pad_end_scene"));
        assert!(!is_switch("nodot"));
    }

    #[test]
    fn ini_values_are_read_and_set_as_the_mod_reads_them() {
        let text = "; switches\r\n#intimacy.enabled = 1\r\nintimacy.enabled = 0\r\nother = 1\r\nintimacy.enabled = 1\r\n";
        assert_eq!(ini_value(text, "intimacy.enabled", false), Some("0"), "the first line that is no remark");
        assert_eq!(ini_value(text, "INTIMACY.ENABLED", false), None);
        assert_eq!(ini_value(text, "INTIMACY.ENABLED", true), Some("0"));
        let set = ini_set(text, "intimacy.enabled", "1");
        assert_eq!(set, "; switches\r\n#intimacy.enabled = 1\r\nintimacy.enabled = 1\r\nother = 1\r\nintimacy.enabled = 1\r\n");
        assert_eq!(ini_set("", "a.b", "0"), "a.b = 0\n");
        assert_eq!(ini_set("x = 1\n", "a.b", "0"), "x = 1\na.b = 0\n");
        assert_eq!(ini_drop("; keep\r\nk = 1\r\npad_a = B\r\n", |k| k == "k"), "; keep\r\npad_a = B\r\n");
        assert!(on("1") && on("On") && on("TRUE") && !on("0") && !on("yes"));
    }

    fn keys_file() -> String {
        "; keys\r\npreset = tkl\r\ncontroller_swap_modifiers = 1\r\n\r\nquick_start = F8\r\nend_scene = F10\r\n\r\n; Controller bindings\r\npad_end_scene = LB+B\r\n".into()
    }

    #[test]
    fn the_rows_are_the_switches_named_then_the_presets_with_the_files_values() {
        let named = named_after(&dll(), MAIN_SWITCH);
        let items = setting_items("bbc_mods.dll", Path::new(r"C:\P\mods\bbc"), true, &named, "intimacy.scene_camera = 0\n", &keys_file());
        let rows: Vec<(&str, &str, Option<Value>, Applies)> =
            items.iter().map(|i| (i.def.key.as_str(), i.def.label.as_str(), i.value.clone(), i.applies)).collect();
        assert_eq!(
            rows,
            [
                ("intimacy.enabled", "Enabled", None, Applies::NextStart),
                ("intimacy.phone_contact", "Phone Contact (Calls)", None, Applies::NextStart),
                ("intimacy.scene_camera", "Scene Orbit & POV Camera", Some(Value::Boolean(false)), Applies::NextStart),
                ("preset", "Keyboard preset", Some(Value::String(t("modmenu.bbc.preset.no_numpad").into())), Applies::AtOnce),
                ("controller_swap_modifiers", "Controller preset", Some(Value::String(t("modmenu.bbc.controller.swapped").into())), Applies::AtOnce),
            ]
        );
        assert!(items.iter().all(|i| i.mod_id == "bbc:bbc_mods.dll" && owns(&i.mod_id) && i.dir == Path::new(r"C:\P\mods\bbc")));
        assert!(items.iter().all(|i| i.read == i.value));
        assert_eq!(items[0].def.default, Some(Value::Boolean(true)), "a switch the file does not name is on");
        assert_eq!(items[1].def.about, "Add a contact to the phone after the job.");
        assert_eq!(items[3].def.choices.len(), 5);
        // Another build of the mod, its rows not found: the main switch and the presets.
        let few = setting_items("bbc_mods.dll", Path::new("bbc"), true, &[], "", "");
        assert_eq!(few.iter().map(|i| i.def.key.as_str()).collect::<Vec<_>>(), ["intimacy.enabled", "preset", "controller_swap_modifiers"]);
        assert!(few.iter().all(|i| i.value.is_none()));
        // A mod of the ABI that is not known: one line says so.
        let other = setting_items("other.dll", Path::new("bbc"), false, &[], "", "");
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].def.kind, "info");
        assert_eq!(other[0].mod_name, "other.dll (BBC mod ABI)");
    }

    #[test]
    fn a_change_writes_its_file() {
        let files = |name: &str| if name == KEYS_FILE { keys_file() } else { "; mine\nintimacy.enabled = 0\n".to_owned() };
        assert_eq!(
            written(MAIN_SWITCH, &Value::Boolean(true), files),
            Some((SWITCHES_FILE, "; mine\nintimacy.enabled = 1\n".to_owned()))
        );
        assert_eq!(
            written("intimacy.scene_camera", &Value::Boolean(false), files),
            Some((SWITCHES_FILE, "; mine\nintimacy.enabled = 0\nintimacy.scene_camera = 0\n".to_owned()))
        );
        // A full keyboard: the preset's own keys, the file's keyboard lines dropped; the
        // controller's stay.
        let full = Value::String(t("modmenu.bbc.preset.full").into());
        assert_eq!(
            written(PRESET, &full, files),
            Some((KEYS_FILE, "; keys\r\npreset = default\r\ncontroller_swap_modifiers = 1\r\n\r\n\r\n; Controller bindings\r\npad_end_scene = LB+B\r\n".to_owned()))
        );
        let custom = Value::String(t("modmenu.bbc.preset.custom").into());
        assert_eq!(written(PRESET, &custom, files).unwrap().1, keys_file().replace("preset = tkl", "preset = custom"));
        let standard = Value::String(t("modmenu.bbc.controller.standard").into());
        assert_eq!(
            written(SWAP, &standard, files),
            Some((KEYS_FILE, "; keys\r\npreset = tkl\r\ncontroller_swap_modifiers = 0\r\n\r\nquick_start = F8\r\nend_scene = F10\r\n\r\n; Controller bindings\r\n".to_owned()))
        );
        assert_eq!(written(PRESET, &Value::String("nonsense".into()), files), None);
        assert_eq!(written("intimacy.pack", &Value::Boolean(true), files), None, "not a switch of the file");
        assert_eq!(written("elsewhere.thing", &Value::Boolean(true), files), None);
    }
}
