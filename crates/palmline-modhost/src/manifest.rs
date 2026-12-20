// SPDX-License-Identifier: GPL-3.0-or-later
//! `mod.toml`: reading and checking a mod's manifest (docs/modding.md,
//! "The manifest").

use crate::{Problem, license};
use toml::{Table, Value};

/// The largest `mod.toml` read.
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

/// One action a mod declares, for the hotkey list before the game runs.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionDef {
    pub id: String,
    pub label: String,
}

/// One setting a mod declares (`[settings.<key>]`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SettingDef {
    pub key: String,
    /// `string`, `int`, `float`, `bool` or `choice`.
    pub kind: String,
    pub default: Option<Value>,
    pub label: String,
    /// The values of a `choice`.
    pub choices: Vec<String>,
    /// What it does, in a line (Palmline's own settings on the page; a
    /// mod's manifest gives none).
    pub about: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// A manifest, with what could be read of it. Its problems are beside it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub authors: Vec<String>,
    pub license: String,
    pub source: Option<String>,
    /// `native` or `lua` as written.
    pub kind: String,
    pub entry: Option<String>,
    pub abi: Option<String>,
    pub game: Vec<String>,
    pub update_url: Option<String>,
    pub after: Vec<String>,
    pub before: Vec<String>,
    /// Mods it needs: each loads before it, and without one it does not load.
    pub requires: Vec<String>,
    pub conflicts: Vec<String>,
    pub actions: Vec<ActionDef>,
    pub settings: Vec<SettingDef>,
    /// `[files]`: file name and SHA-256 (lower-case hex).
    pub files: Vec<(String, String)>,
}

/// Whether `id` is a valid mod id: 1 to 64 of `a-z 0-9`, single `-` between.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('-')
        && !id.ends_with('-')
        && !id.contains("--")
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Whether `v` is a semantic version: `MAJOR.MINOR.PATCH`, optionally
/// followed by `-pre` and `+build` parts of `0-9 A-Z a-z . -`.
pub fn valid_version(v: &str) -> bool {
    if v.is_empty() || v.len() > 64 {
        return false;
    }
    let core_end = v.find(['-', '+']).unwrap_or(v.len());
    let (core, rest) = v.split_at(core_end);
    let parts: Vec<&str> = core.split('.').collect();
    let numbers_ok = parts.len() == 3
        && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && (p.len() == 1 || !p.starts_with('0')));
    let rest_ok = rest.is_empty()
        || (rest.len() > 1 && rest[1..].bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+')));
    numbers_ok && rest_ok
}

/// Whether `name` is a plain file name inside the mod's folder.
pub fn valid_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':', '\0'])
        && !name.starts_with(' ')
        && !name.ends_with([' ', '.'])
}

fn url_ok(url: &str, https_only: bool) -> bool {
    let rest = if let Some(r) = url.strip_prefix("https://") {
        r
    } else if let Some(r) = url.strip_prefix("http://").filter(|_| !https_only) {
        r
    } else {
        return false;
    };
    url.len() <= 512 && !rest.is_empty() && !rest.starts_with('/') && !url.chars().any(char::is_whitespace)
}

/// The known keys of each table, for the warning about unknown ones.
const MOD_KEYS: &[&str] = &[
    "id",
    "name",
    "version",
    "description",
    "authors",
    "license",
    "source",
    "kind",
    "entry",
    "abi",
    "game",
    "update_url",
];
const TOP_KEYS: &[&str] = &["mod", "load", "actions", "settings", "files"];
const LOAD_KEYS: &[&str] = &["after", "before", "requires", "conflicts"];
const SETTING_KEYS: &[&str] = &["type", "default", "label", "choices", "min", "max"];
const SETTING_KINDS: &[&str] = &["string", "int", "float", "bool", "choice"];

struct Reader<'a> {
    problems: &'a mut Vec<Problem>,
}

impl Reader<'_> {
    fn bad(&mut self, field: &str, why: &str) {
        self.problems.push(Problem::error("manifest-field", format!("{field}: {why}")));
    }

    fn unknown(&mut self, table: &str, t: &Table, known: &[&str]) {
        for key in t.keys().filter(|k| !known.contains(&k.as_str())) {
            let at = if table.is_empty() { key.clone() } else { format!("{table}.{key}") };
            self.problems.push(Problem::warning("unknown-key", format!("{at} is not a manifest key; it is ignored")));
        }
    }

    /// A string field: `None` when absent or wrong (the latter reported).
    fn string(&mut self, t: &Table, table: &str, key: &str, max: usize) -> Option<String> {
        match t.get(key) {
            None => None,
            Some(Value::String(s)) if s.len() <= max && !s.chars().any(char::is_control) => Some(s.clone()),
            Some(Value::String(_)) => {
                self.bad(&format!("{table}.{key}"), &format!("at most {max} bytes, no control characters"));
                None
            }
            Some(_) => {
                self.bad(&format!("{table}.{key}"), "must be a string");
                None
            }
        }
    }

    fn required(&mut self, t: &Table, table: &str, key: &str, max: usize) -> String {
        let value = self.string(t, table, key, max);
        if value.is_none() && !t.contains_key(key) {
            self.problems.push(Problem::error("manifest-field", format!("{table}.{key} is missing")));
        }
        value.unwrap_or_default()
    }

    fn strings(&mut self, t: &Table, table: &str, key: &str, max_items: usize, max_len: usize) -> Vec<String> {
        match t.get(key) {
            None => Vec::new(),
            Some(Value::Array(items)) if items.len() <= max_items => {
                let mut out = Vec::new();
                for item in items {
                    match item {
                        Value::String(s) if s.len() <= max_len && !s.chars().any(char::is_control) => out.push(s.clone()),
                        _ => {
                            self.bad(&format!("{table}.{key}"), &format!("every entry must be a string of at most {max_len} bytes"));
                            return Vec::new();
                        }
                    }
                }
                out
            }
            Some(Value::Array(_)) => {
                self.bad(&format!("{table}.{key}"), &format!("at most {max_items} entries"));
                Vec::new()
            }
            Some(_) => {
                self.bad(&format!("{table}.{key}"), "must be a list of strings");
                Vec::new()
            }
        }
    }

    fn table<'t>(&mut self, t: &'t Table, key: &str) -> Option<&'t Table> {
        match t.get(key) {
            None => None,
            Some(Value::Table(inner)) => Some(inner),
            Some(_) => {
                self.bad(key, "must be a table");
                None
            }
        }
    }

    fn ids(&mut self, t: &Table, key: &str) -> Vec<String> {
        let ids = self.strings(t, "load", key, 64, 64);
        let (good, bad): (Vec<String>, Vec<String>) = ids.into_iter().partition(|id| valid_id(id));
        if !bad.is_empty() {
            self.bad(&format!("load.{key}"), &format!("not mod ids: {}", bad.join(", ")));
        }
        good
    }
}

/// Reads a manifest. `None` when it is not TOML at all; the problems say
/// what is wrong either way. `folder` is the name of the mod's folder, which
/// the id must equal.
pub fn parse(text: &str, folder: Option<&str>) -> (Option<Manifest>, Vec<Problem>) {
    let mut problems = Vec::new();
    let root: Table = match text.parse() {
        Ok(root) => root,
        Err(e) => {
            let why = e.to_string().lines().next().unwrap_or("").to_owned();
            problems.push(Problem::error("manifest-syntax", format!("mod.toml is not valid TOML: {}", why.trim())));
            return (None, problems);
        }
    };
    let mut r = Reader { problems: &mut problems };
    r.unknown("", &root, TOP_KEYS);
    let mut m = Manifest::default();

    let Some(table) = r.table(&root, "mod") else {
        problems.push(Problem::error("manifest-field", "the [mod] table is missing"));
        return (Some(m), problems);
    };
    r.unknown("mod", table, MOD_KEYS);
    m.id = r.required(table, "mod", "id", 64);
    if !m.id.is_empty() && !valid_id(&m.id) {
        r.bad("mod.id", "1 to 64 of a-z 0-9, words joined by single '-'");
    }
    if let Some(folder) = folder
        && !m.id.is_empty()
        && m.id != folder
    {
        r.problems.push(Problem::error("id-not-folder", format!("mod.id is {:?} but the folder is {folder:?}; they must be equal", m.id)));
    }
    m.name = r.required(table, "mod", "name", 100);
    if table.contains_key("name") && m.name.trim().is_empty() {
        r.bad("mod.name", "must not be empty");
    }
    m.version = r.required(table, "mod", "version", 64);
    if !m.version.is_empty() && !valid_version(&m.version) {
        r.bad("mod.version", "a semantic version such as 1.0.0");
    }
    m.description = r.string(table, "mod", "description", 500);
    m.authors = r.strings(table, "mod", "authors", 16, 100);

    // The licence and source rule.
    m.license = r.string(table, "mod", "license", 200).unwrap_or_default();
    if let Err(e) = license::check(&m.license) {
        let code = match e {
            license::LicenseError::Empty => "license-missing",
            license::LicenseError::Syntax(_) => "license-invalid",
            license::LicenseError::NotCompatible(_) => "license-not-compatible",
        };
        r.problems.push(Problem::error(code, format!("mod.license: {e}")));
    }
    m.source = r.string(table, "mod", "source", 512);
    if let Some(source) = &m.source
        && !url_ok(source, false)
    {
        r.problems.push(Problem::error("source-url-invalid", format!("mod.source {source:?} is not an http(s) address")));
        m.source = None;
    }

    m.kind = r.string(table, "mod", "kind", 16).unwrap_or_else(|| "native".to_owned());
    match m.kind.as_str() {
        "native" => {}
        "lua" => r.problems.push(Problem::error(
            "kind-not-supported-yet",
            format!("mod.kind {:?} is planned but not supported by this Palmline yet", m.kind),
        )),
        other => r.bad("mod.kind", &format!("{other:?} is not native or lua")),
    }
    m.entry = r.string(table, "mod", "entry", 128);
    match &m.entry {
        Some(entry) if !valid_file_name(entry) || !entry.to_ascii_lowercase().ends_with(".dll") => {
            r.problems.push(Problem::error("entry-invalid", format!("mod.entry {entry:?} must be the name of a .dll in the mod's folder")));
        }
        None if m.kind == "native" => r.problems.push(Problem::error("manifest-field", "mod.entry is missing")),
        _ => {}
    }
    m.abi = r.string(table, "mod", "abi", 16);
    match m.abi.as_deref().map(parse_abi) {
        None if m.kind == "native" => r.problems.push(Problem::error("manifest-field", "mod.abi is missing")),
        Some(None) => r.problems.push(Problem::error("abi-invalid", "mod.abi must be MAJOR.MINOR, such as \"1.0\"")),
        Some(Some((major, minor))) => {
            if major != palmline_mod_abi::ABI_MAJOR {
                r.problems.push(Problem::error(
                    "abi-major-unsupported",
                    format!("the mod needs ABI {major}.x; this Palmline offers {}.{}", palmline_mod_abi::ABI_MAJOR, palmline_mod_abi::ABI_MINOR),
                ));
            } else if minor > palmline_mod_abi::ABI_MINOR {
                r.problems.push(Problem::error(
                    "abi-minor-too-new",
                    format!(
                        "the mod needs ABI {major}.{minor}; this Palmline offers {}.{}: update Palmline",
                        palmline_mod_abi::ABI_MAJOR,
                        palmline_mod_abi::ABI_MINOR
                    ),
                ));
            }
        }
        None => {}
    }
    m.game = r.strings(table, "mod", "game", 32, 32);
    m.update_url = r.string(table, "mod", "update_url", 512);
    if let Some(url) = &m.update_url
        && !url_ok(url, true)
    {
        r.bad("mod.update_url", "must be an https address");
        m.update_url = None;
    }

    if let Some(load) = r.table(&root, "load") {
        r.unknown("load", load, LOAD_KEYS);
        m.after = r.ids(load, "after");
        m.before = r.ids(load, "before");
        m.requires = r.ids(load, "requires");
        m.conflicts = r.ids(load, "conflicts");
    }

    if let Some(actions) = r.table(&root, "actions") {
        if actions.len() > 64 {
            r.bad("actions", "at most 64 actions");
        }
        for (id, label) in actions.iter().take(64) {
            match label {
                Value::String(label) if !label.trim().is_empty() && label.len() <= 100 && palmline_sdk_action_id(id) => {
                    m.actions.push(ActionDef { id: id.clone(), label: label.clone() });
                }
                _ => r.bad(&format!("actions.{id}"), "an id of a-z 0-9 _ and a label of 1 to 100 bytes"),
            }
        }
    }

    if let Some(settings) = r.table(&root, "settings") {
        if settings.len() > 128 {
            r.bad("settings", "at most 128 settings");
        }
        for (key, def) in settings.iter().take(128) {
            if let Some(def) = setting(&mut r, key, def) {
                m.settings.push(def);
            }
        }
    }

    if let Some(files) = r.table(&root, "files") {
        for (name, hash) in files.iter().take(256) {
            match hash {
                Value::String(h) if valid_file_name(name) && h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()) => {
                    m.files.push((name.clone(), h.to_ascii_lowercase()));
                }
                _ => r.bad(&format!("files.{name}"), "a file name in the folder and its SHA-256 as 64 hex digits"),
            }
        }
    }
    (Some(m), problems)
}

/// The rule of `palmline_sdk::valid_action_id`: 1 to 64 of `a-z 0-9 _`.
fn palmline_sdk_action_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn setting(r: &mut Reader<'_>, key: &str, def: &Value) -> Option<SettingDef> {
    let field = format!("settings.{key}");
    let Value::Table(def) = def else {
        r.bad(&field, "must be a table");
        return None;
    };
    if !(1..=64).contains(&key.len())
        || !key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.'))
    {
        r.bad(&field, "the key must be 1 to 64 of a-z 0-9 _ - .");
        return None;
    }
    r.unknown(&field, def, SETTING_KEYS);
    let kind = r.string(def, &field, "type", 16).unwrap_or_default();
    if !SETTING_KINDS.contains(&kind.as_str()) {
        r.bad(&format!("{field}.type"), "string, int, float, bool or choice");
        return None;
    }
    let label = r.string(def, &field, "label", 100).unwrap_or_else(|| key.to_owned());
    let choices = r.strings(def, &field, "choices", 64, 100);
    if kind == "choice" && choices.is_empty() {
        r.bad(&format!("{field}.choices"), "a choice needs its values");
        return None;
    }
    let number = |r: &mut Reader<'_>, name: &str| match def.get(name) {
        None => None,
        Some(Value::Integer(i)) => Some(*i as f64),
        Some(Value::Float(f)) if f.is_finite() => Some(*f),
        Some(_) => {
            r.bad(&format!("{field}.{name}"), "must be a number");
            None
        }
    };
    let (min, max) = (number(r, "min"), number(r, "max"));
    let default = def.get("default").cloned();
    let fits = match (&default, kind.as_str()) {
        (None, _) => true,
        (Some(Value::String(_)), "string") => true,
        (Some(Value::String(s)), "choice") => choices.contains(s),
        (Some(Value::Integer(_)), "int" | "float") => true,
        (Some(Value::Float(f)), "float") => f.is_finite(),
        (Some(Value::Boolean(_)), "bool") => true,
        _ => false,
    };
    if !fits {
        r.bad(&format!("{field}.default"), &format!("does not fit the type {kind}"));
        return None;
    }
    Some(SettingDef { key: key.to_owned(), kind, default, label, choices, about: String::new(), min, max })
}

/// `"MAJOR.MINOR"` as numbers.
pub fn parse_abi(abi: &str) -> Option<(u16, u16)> {
    let (major, minor) = abi.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every mod shipped in the repository's `mods` folder passes the same
    /// checks the mod host makes before it loads one (a label over 100 bytes
    /// had the driving dashboard refused in the game).
    #[test]
    fn built_in_mods_pass_the_checks() {
        let mods = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mods");
        let mut seen = 0;
        for entry in std::fs::read_dir(&mods).expect("the mods folder") {
            let folder = entry.expect("an entry").path();
            let file = folder.join("mod.toml");
            if !file.is_file() {
                continue;
            }
            let text = std::fs::read_to_string(&file).expect("mod.toml");
            let name = folder.file_name().and_then(|n| n.to_str()).map(str::to_owned);
            let (manifest, problems) = parse(&text, name.as_deref());
            assert!(manifest.is_some() && problems.is_empty(), "{}: {problems:?}", file.display());
            seen += 1;
        }
        assert!(seen > 0, "no built-in mod found in {}", mods.display());
    }

    const GOOD: &str = r#"
[mod]
id = "palmline-trainer"
name = "Palmline Trainer"
version = "1.0.0"
authors = ["A", "B"]
license = "GPL-3.0-or-later"
source = "https://example.org/trainer"
kind = "native"
entry = "palmline_trainer.dll"
abi = "1.0"
game = ["1.0.2.1"]

[load]
after = ["base-lib"]
requires = ["menu-lib"]
conflicts = ["other-trainer"]

[actions]
spawn_vehicle = "Spawn vehicle"

[settings.vehicle]
type = "string"
default = ""
label = "Vehicle to spawn"

[settings.speed]
type = "choice"
choices = ["slow", "fast"]
default = "fast"
"#;

    fn codes(problems: &[Problem]) -> Vec<&'static str> {
        problems.iter().map(|p| p.code).collect()
    }

    #[test]
    fn a_complete_manifest_reads_without_problems() {
        let (m, problems) = parse(GOOD, Some("palmline-trainer"));
        assert!(problems.is_empty(), "{problems:?}");
        let m = m.unwrap();
        assert_eq!(m.id, "palmline-trainer");
        assert_eq!(m.entry.as_deref(), Some("palmline_trainer.dll"));
        assert_eq!(m.after, ["base-lib"]);
        assert_eq!(m.requires, ["menu-lib"]);
        assert_eq!(m.conflicts, ["other-trainer"]);
        assert_eq!(m.actions, [ActionDef { id: "spawn_vehicle".into(), label: "Spawn vehicle".into() }]);
        assert_eq!(m.settings.len(), 2);
    }

    #[test]
    fn the_id_must_equal_the_folder() {
        let (_, problems) = parse(GOOD, Some("trainer"));
        assert_eq!(codes(&problems), ["id-not-folder"]);
    }

    #[test]
    fn a_missing_or_incompatible_licence_is_an_error() {
        let no_licence = GOOD.replace("license = \"GPL-3.0-or-later\"\n", "");
        assert_eq!(codes(&parse(&no_licence, None).1), ["license-missing"]);
        let gpl2 = GOOD.replace("GPL-3.0-or-later", "GPL-2.0-only");
        assert_eq!(codes(&parse(&gpl2, None).1), ["license-not-compatible"]);
        let junk = GOOD.replace("GPL-3.0-or-later", "GPL-3.0-or-later /");
        assert_eq!(codes(&parse(&junk, None).1), ["license-invalid"]);
    }

    #[test]
    fn a_source_that_is_not_an_address_is_an_error() {
        let ftp = GOOD.replace("https://example.org/trainer", "ftp://example.org/x");
        assert_eq!(codes(&parse(&ftp, None).1), ["source-url-invalid"]);
    }

    #[test]
    fn abi_versions_beyond_the_host_are_refused() {
        let minor = GOOD.replace("abi = \"1.0\"", "abi = \"1.99\"");
        assert_eq!(codes(&parse(&minor, None).1), ["abi-minor-too-new"]);
        let major = GOOD.replace("abi = \"1.0\"", "abi = \"2.0\"");
        assert_eq!(codes(&parse(&major, None).1), ["abi-major-unsupported"]);
        let junk = GOOD.replace("abi = \"1.0\"", "abi = \"one\"");
        assert_eq!(codes(&parse(&junk, None).1), ["abi-invalid"]);
    }

    #[test]
    fn planned_kinds_are_refused_for_now() {
        let lua = GOOD.replace("kind = \"native\"", "kind = \"lua\"");
        assert_eq!(codes(&parse(&lua, None).1), ["kind-not-supported-yet"]);
    }

    #[test]
    fn an_entry_outside_the_folder_is_refused() {
        for entry in ["..\\\\evil.dll", "sub/x.dll", "C:x.dll", "trainer.exe"] {
            let text = GOOD.replace("palmline_trainer.dll", entry);
            assert_eq!(codes(&parse(&text, None).1), ["entry-invalid"], "{entry}");
        }
    }

    #[test]
    fn unknown_keys_are_warnings_only() {
        let text = GOOD.replace("[load]", "[load]\nsoon = true").replace("[mod]", "[mod]\nhomepage = \"x\"");
        let (m, problems) = parse(&text, None);
        assert!(m.is_some());
        assert_eq!(codes(&problems), ["unknown-key", "unknown-key"]);
        assert!(problems.iter().all(|p| p.severity == crate::Severity::Warning));
    }

    #[test]
    fn not_toml_and_no_mod_table_are_errors() {
        assert_eq!(codes(&parse("[mod\nid=", None).1), ["manifest-syntax"]);
        assert_eq!(codes(&parse("[load]\nafter = []", None).1), ["manifest-field"]);
    }

    #[test]
    fn missing_required_fields_are_each_named() {
        let (_, problems) = parse("[mod]\nlicense = \"MIT\"\nsource = \"https://x.org\"", None);
        let text: Vec<&str> = problems.iter().map(|p| p.message.as_str()).collect();
        for field in ["mod.id is missing", "mod.name is missing", "mod.version is missing", "mod.entry is missing", "mod.abi is missing"] {
            assert!(text.contains(&field), "{field}: {text:?}");
        }
    }

    #[test]
    fn settings_defaults_must_fit_their_type() {
        let text = GOOD.replace("default = \"fast\"", "default = \"warp\"");
        let (m, problems) = parse(&text, None);
        assert_eq!(codes(&problems), ["manifest-field"]);
        assert_eq!(m.unwrap().settings.len(), 1);
    }

    #[test]
    fn ids_and_versions() {
        for ok in ["a", "palmline-trainer", "x9-y8"] {
            assert!(valid_id(ok), "{ok}");
        }
        for bad in ["", "-a", "a-", "a--b", "A", "a_b", "a b", &"a".repeat(65)] {
            assert!(!valid_id(bad), "{bad}");
        }
        for ok in ["1.0.0", "0.1.0", "10.20.30", "1.0.0-beta.1", "1.0.0+build.5"] {
            assert!(valid_version(ok), "{ok}");
        }
        for bad in ["1.0", "1", "01.0.0", "1.0.0-", "v1.0.0", "1.0.x"] {
            assert!(!valid_version(bad), "{bad}");
        }
    }
}
