// SPDX-License-Identifier: GPL-3.0-or-later
//! The loader side of Palmline's mods: finding them, reading and checking
//! their manifests, the licence and source rule, the load order, and the
//! legacy flat `.dll`/`.asi` files with the player's one-time confirmation.
//!
//! [`scan`] looks at the mods folders and says, for every mod, what it is,
//! whether it may load and why not; `palmline.exe mods list --json` prints
//! it ([`Scan::to_json`], format in docs/modding.md) and `palmline.exe run`
//! loads the legacy files it allows ([`Scan::legacy_load_lists`]).
//!
//! [`runtime`] runs SDK mods: the ABI's host table, the calls into the
//! mods, and what guards against their faults ([`quarantine`]).
//! [`command`] calls the title's script commands for it.
//! [`bbc`] puts the settings of mods of the BBC mod ABI on the menu's
//! settings page.

pub mod bbc;
pub mod command;
pub mod draw;
pub mod hotkeys;
pub mod hud;
pub mod json;
pub mod license;
pub mod manifest;
pub mod menu;
pub mod order;
pub mod overrides;
pub mod quarantine;
pub mod runtime;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use json::Json;
pub use manifest::Manifest;
/// The mod ABI the host offers, for callers that send its events.
pub use palmline_mod_abi as abi;
/// A setting's value, as the menu and the host pass it.
pub use toml::Value as SettingValue;

/// The format version of `mods list --json`. Fields are only added within
/// a version; a change to existing ones raises it.
pub const LIST_FORMAT: u32 = 1;

/// Plugin hosts that load every `.asi` in their own folder themselves (lower
/// case). ViceHook loads each `*.asi` beside `ViceHook.dll`.
pub const ASI_HOSTS: &[&str] = &["vicehook.dll"];

/// The confirmations of legacy mods, written by the launcher.
pub const CONFIRMATIONS_FILE: &str = "legacy-confirmed.toml";
/// The player's load order, written by the launcher.
pub const ORDER_FILE: &str = "order.toml";
/// Mods moved here are not loaded.
pub const DISABLED_DIR: &str = ".disabled";
/// A mod's manifest.
pub const MANIFEST_FILE: &str = "mod.toml";
/// The data folder of third-party mods of the BBC mod ABI (`bbc_mod_init`),
/// beside their DLL in a mods folder: no mount of file overrides.
pub const BBC_DATA_DIR: &str = "bbc";

/// How bad a problem is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// The mod does not load.
    Error,
    /// Said, but the mod loads.
    Warning,
}

/// One thing wrong with a mod (or with the folders): a stable code for the
/// launchers, and a message in English for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: &'static str,
    pub severity: Severity,
    pub message: String,
}

impl Problem {
    pub fn error(code: &'static str, message: impl Into<String>) -> Problem {
        Problem { code, severity: Severity::Error, message: message.into() }
    }

    pub fn warning(code: &'static str, message: impl Into<String>) -> Problem {
        Problem { code, severity: Severity::Warning, message: message.into() }
    }

    fn to_json(&self) -> Json {
        Json::obj([
            ("code", Json::str(self.code)),
            ("severity", Json::str(match self.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
            })),
            ("message", Json::str(&self.message)),
        ])
    }
}

/// Where a mods folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The package's, the one the launcher manages: `Palmline\mods\`, the
    /// folder above `bin\` when palmline.exe is in `bin\`, else the one
    /// beside palmline.exe.
    Package,
    /// `Palmline\bin\mods\`, beside palmline.exe when it is in `bin\`.
    Exe,
    /// `%LOCALAPPDATA%\palmline\mods\`: outside the package.
    User,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Package => "package",
            Role::Exe => "exe",
            Role::User => "user",
        }
    }
}

/// A mods folder to look in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub path: PathBuf,
    pub role: Role,
}

/// The folders palmline.exe loads mods from, in order. When palmline.exe is
/// in a folder named `bin` (any case): `<root>\mods` (`root` = the folder
/// above `bin\`, the package's), then `<root>\bin\mods`. Otherwise
/// palmline.exe is at the package's root and `<exe-dir>\mods` is the
/// package's folder alone (never the folder above the package). Then
/// `%LOCALAPPDATA%\palmline\mods`. A folder that is the same as an earlier
/// one is left out. The first is where `hotkeys.toml` is read and written.
pub fn default_folders(exe: Option<&Path>, local_app_data: Option<&Path>) -> Vec<Folder> {
    let mut folders = Vec::new();
    if let Some(dir) = exe.and_then(Path::parent) {
        let in_bin = dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bin"));
        match dir.parent().filter(|_| in_bin) {
            Some(root) => {
                folders.push(Folder { path: root.join("mods"), role: Role::Package });
                folders.push(Folder { path: dir.join("mods"), role: Role::Exe });
            }
            None => folders.push(Folder { path: dir.join("mods"), role: Role::Package }),
        }
    }
    if let Some(local) = local_app_data {
        folders.push(Folder { path: local.join("palmline").join("mods"), role: Role::User });
    }
    let mut seen = HashSet::new();
    folders.retain(|f| seen.insert(f.path.to_string_lossy().to_ascii_lowercase()));
    folders
}

/// What kind of mod.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An SDK mod (`kind = "native"`).
    Native,
    /// A manifest with `kind = "lua"` (planned).
    Lua,
    /// A manifest whose kind could not be read.
    Unknown,
    /// A flat `.dll` without manifest.
    LegacyDll,
    /// A flat `.asi` without manifest.
    LegacyAsi,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Native => "native",
            Kind::Lua => "lua",
            Kind::Unknown => "unknown",
            Kind::LegacyDll => "legacy-dll",
            Kind::LegacyAsi => "legacy-asi",
        }
    }

    pub fn is_legacy(self) -> bool {
        matches!(self, Kind::LegacyDll | Kind::LegacyAsi)
    }
}

/// What becomes of a mod.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// It loads (an SDK mod: it passed every check and has its place).
    Ready,
    /// A legacy `.asi` that its plugin host (ViceHook) loads.
    LeftToHost,
    /// A legacy file without the player's confirmation: not loaded.
    NeedsConfirmation,
    /// A plugin host not loaded because an unconfirmed `.asi` lies beside
    /// it, which it would load.
    HeldBack,
    /// The manifest, licence, source or entry is not acceptable.
    Refused,
    /// Left out for a `conflicts` entry.
    Conflict,
    /// Left out: in a cycle of `after`/`before`/`requires`.
    Cycle,
    /// Left out: it requires a mod that does not load.
    Missing,
    /// Left out: it faulted, crashed or hung last time (`quarantine.toml`).
    Quarantined,
    /// The same id or file name was found in an earlier folder.
    Duplicate,
    /// In `mods\.disabled\`.
    Disabled,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Ready => "ready",
            State::LeftToHost => "left-to-host",
            State::NeedsConfirmation => "needs-confirmation",
            State::HeldBack => "held-back",
            State::Refused => "refused",
            State::Conflict => "conflict",
            State::Cycle => "cycle",
            State::Missing => "missing-requirement",
            State::Quarantined => "quarantined",
            State::Duplicate => "duplicate",
            State::Disabled => "disabled",
        }
    }

    /// Whether the mod's code runs (by palmline or by its plugin host).
    pub fn loads(self) -> bool {
        matches!(self, State::Ready | State::LeftToHost)
    }
}

/// One mod found.
#[derive(Debug, Clone)]
pub struct ModEntry {
    /// The manifest's id (an SDK mod's folder name when the manifest has
    /// none), or a legacy file's name.
    pub id: String,
    pub kind: Kind,
    pub state: State,
    /// 1-based, legacy files first, then SDK mods; `None` when not loaded
    /// (or loaded by a plugin host).
    pub load_position: Option<usize>,
    /// The mods folder it was found in.
    pub folder: PathBuf,
    pub role: Role,
    /// The mod's folder, or the legacy file.
    pub path: PathBuf,
    /// The entry DLL or the legacy file's SHA-256.
    pub sha256: Option<String>,
    pub manifest: Option<Manifest>,
    /// The mod ships its source (`src\`, `source\` or a `source.*` archive).
    pub source_in_folder: bool,
    /// The plugin host that loads this `.asi`.
    pub host: Option<String>,
    /// The loaded mod this one conflicts with.
    pub conflicts_with: Option<String>,
    /// The mods of its load cycle.
    pub cycle: Vec<String>,
    /// The required mod that does not load.
    pub missing: Option<String>,
    pub problems: Vec<Problem>,
}

impl ModEntry {
    fn new(id: String, kind: Kind, folder: &Folder, path: PathBuf) -> ModEntry {
        ModEntry {
            id,
            kind,
            state: State::Ready,
            load_position: None,
            folder: folder.path.clone(),
            role: folder.role,
            path,
            sha256: None,
            manifest: None,
            source_in_folder: false,
            host: None,
            conflicts_with: None,
            cycle: Vec::new(),
            missing: None,
            problems: Vec::new(),
        }
    }

    /// Whether anything about the mod is an error.
    pub fn has_errors(&self) -> bool {
        self.problems.iter().any(|p| p.severity == Severity::Error)
    }

    /// Whether its source is known: a manifest naming a `source` address,
    /// or the source in its folder. Never for legacy files.
    pub fn source_known(&self) -> bool {
        self.source_in_folder || self.manifest.as_ref().is_some_and(|m| m.source.is_some())
    }

    /// The file palmline loads: the entry DLL or the legacy file.
    pub fn file_name(&self) -> Option<String> {
        if self.kind.is_legacy() {
            self.path.file_name().map(|n| n.to_string_lossy().into_owned())
        } else {
            self.manifest.as_ref().and_then(|m| m.entry.clone())
        }
    }

    /// What the mod host needs to start this SDK mod: `None` for a legacy
    /// file or a mod without manifest or entry.
    pub fn spec(&self) -> Option<runtime::Spec> {
        let manifest = self.manifest.as_ref().filter(|_| !self.kind.is_legacy())?;
        let entry = manifest.entry.as_ref()?;
        Some(runtime::Spec {
            id: self.id.clone(),
            version: manifest.version.clone(),
            dir: self.path.clone(),
            mods_folder: self.folder.clone(),
            entry: self.path.join(entry),
            sha256: self.sha256.clone().unwrap_or_default(),
        })
    }

    /// One line for the log: what it is and why it does not load.
    pub fn summary(&self) -> String {
        let what = match &self.manifest {
            Some(m) if !m.version.is_empty() => format!("{} {}", self.id, m.version),
            _ => self.id.clone(),
        };
        let why: Vec<&str> =
            self.problems.iter().filter(|p| p.severity == Severity::Error).map(|p| p.message.as_str()).collect();
        let state = match self.state {
            State::NeedsConfirmation => "not loaded: a legacy mod without manifest, its source unknown; confirm it once in the \
                                         launcher's Mods tab"
                .to_owned(),
            State::HeldBack => "not loaded: an unconfirmed .asi lies beside it, which it would load".to_owned(),
            State::LeftToHost => format!("loaded by {}", self.host.as_deref().unwrap_or("its plugin host")),
            other => other.as_str().replace('-', " "),
        };
        if why.is_empty() || matches!(self.state, State::NeedsConfirmation | State::HeldBack) {
            format!("{what} ({}): {state}", self.path.display())
        } else {
            format!("{what} ({}): {state}: {}", self.path.display(), why.join("; "))
        }
    }
}

/// A mods folder as `mods list` reports it.
#[derive(Debug, Clone)]
pub struct FolderInfo {
    pub path: PathBuf,
    pub role: Role,
    pub exists: bool,
}

/// Every mod found, and what becomes of it.
#[derive(Debug, Clone, Default)]
pub struct Scan {
    pub folders: Vec<FolderInfo>,
    /// Legacy files in load order (by folder, then name), then SDK mods in
    /// load order, then those that do not load, then disabled ones.
    pub mods: Vec<ModEntry>,
    /// Problems of no one mod (an unreadable confirmations file, unknown
    /// ids in `order.toml`).
    pub problems: Vec<Problem>,
    /// The confirmation files read.
    pub confirmations: Vec<PathBuf>,
    /// The `order.toml` followed.
    pub order_file: Option<PathBuf>,
}

fn has_ext(path: &Path, ext: &str) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn lower_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The SHA-256 of a file, lower-case hex.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(hex(&hasher.finalize()))
}

/// What is directly in a folder: subfolders and files, sorted by name.
fn listing(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(t) if t.is_dir() => dirs.push(path),
                Ok(_) if path.is_file() => files.push(path),
                _ => {}
            }
        }
    }
    dirs.sort();
    files.sort();
    (dirs, files)
}

fn is_mod_file(path: &Path) -> bool {
    has_ext(path, "dll") || has_ext(path, "asi")
}

/// Whether a mod folder ships its source: a non-empty `src\` or `source\`,
/// or a `source.zip`/`.7z`/`.tar.gz`/`.tar.xz`/`.tar.zst` archive.
pub fn source_in_folder(dir: &Path) -> bool {
    let non_empty = |d: &Path| std::fs::read_dir(d).is_ok_and(|mut e| e.next().is_some());
    ["src", "source"].iter().any(|d| non_empty(&dir.join(d)))
        || ["source.zip", "source.7z", "source.tar.gz", "source.tar.xz", "source.tar.zst"].iter().any(|f| dir.join(f).is_file())
}

/// Whether a DLL's bytes are an x86-64 PE that exports `palmline_mod_v1`.
pub fn exports_entry(data: &[u8]) -> Result<bool, String> {
    use object::Object;
    let file = object::File::parse(data).map_err(|e| format!("not a DLL Palmline can read: {e}"))?;
    if file.format() != object::BinaryFormat::Pe || file.architecture() != object::Architecture::X86_64 {
        return Err("not a 64-bit Windows DLL".to_owned());
    }
    for export in file.exports().map_err(|e| format!("its export table cannot be read: {e}"))? {
        let export = export.map_err(|e| format!("its export table cannot be read: {e}"))?;
        if export.name() == object::NameOrOrdinal::Name(palmline_mod_abi::ENTRY_V1.as_bytes()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The SHA-256s the player confirmed, from one `legacy-confirmed.toml`.
fn read_confirmations(path: &Path, into: &mut BTreeSet<String>, problems: &mut Vec<Problem>) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    let bad = |why: String| Problem::warning("confirmations-unreadable", format!("{}: {why}", path.display()));
    let table: toml::Table = match text.parse() {
        Ok(t) => t,
        Err(e) => {
            problems.push(bad(format!("not valid TOML: {}", e.to_string().lines().next().unwrap_or("").trim())));
            return true;
        }
    };
    match table.get("confirmed") {
        None => {}
        Some(toml::Value::Array(items)) => {
            for item in items {
                let hash = item.get("sha256").and_then(toml::Value::as_str).filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()));
                match hash {
                    Some(h) => {
                        into.insert(h.to_ascii_lowercase());
                    }
                    None => problems.push(bad("an entry of [[confirmed]] has no valid sha256; it is ignored".to_owned())),
                }
            }
        }
        Some(_) => problems.push(bad("confirmed must be an array of tables ([[confirmed]])".to_owned())),
    }
    true
}

/// The player's order, from `order.toml` (`order = ["id", …]`).
fn read_order(path: &Path, problems: &mut Vec<Problem>) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(path).ok()?;
    let order = text.parse::<toml::Table>().ok().and_then(|t| match t.get("order") {
        Some(toml::Value::Array(items)) => items.iter().map(|v| v.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>(),
        _ => None,
    });
    if order.is_none() {
        problems.push(Problem::warning(
            "order-unreadable",
            format!("{}: not order = [\"id\", ...]; the order of the mods' own rules is used", path.display()),
        ));
    }
    order
}

/// Reads and checks one SDK mod folder (one with a `mod.toml`). `folder`
/// is the mods folder it is in.
fn read_sdk_mod(folder: &Folder, dir: &Path) -> ModEntry {
    let folder_name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut entry = ModEntry::new(folder_name.clone(), Kind::Unknown, folder, dir.to_path_buf());
    entry.source_in_folder = source_in_folder(dir);
    let manifest_path = dir.join(MANIFEST_FILE);
    let text = match std::fs::metadata(&manifest_path) {
        Ok(meta) if meta.len() > manifest::MAX_MANIFEST_BYTES => {
            entry.problems.push(Problem::error("manifest-unreadable", "mod.toml is larger than 64 KiB"));
            None
        }
        Ok(_) => match std::fs::read_to_string(&manifest_path) {
            Ok(text) => Some(text),
            Err(e) => {
                entry.problems.push(Problem::error("manifest-unreadable", format!("mod.toml cannot be read: {e}")));
                None
            }
        },
        Err(e) => {
            entry.problems.push(Problem::error("manifest-unreadable", format!("mod.toml cannot be read: {e}")));
            None
        }
    };
    let Some(text) = text else {
        entry.state = State::Refused;
        return entry;
    };
    let (manifest, problems) = manifest::parse(&text, Some(&folder_name));
    entry.problems.extend(problems);
    if let Some(m) = manifest {
        if !m.id.is_empty() {
            entry.id = m.id.clone();
        }
        entry.kind = match m.kind.as_str() {
            "native" => Kind::Native,
            "lua" => Kind::Lua,
            _ => Kind::Unknown,
        };
        // The source rule: an address, or the source beside the mod.
        if m.source.is_none() && !entry.source_in_folder && !entry.problems.iter().any(|p| p.code == "source-url-invalid") {
            entry.problems.push(Problem::error(
                "source-missing",
                "the mod names no source address (mod.source) and ships no source (src\\, source\\ or source.zip); \
                 Palmline loads no mod without its source",
            ));
        }
        if let Some(name) = m.entry.as_deref().filter(|e| manifest::valid_file_name(e)) {
            let path = dir.join(name);
            match std::fs::read(&path) {
                Ok(data) => {
                    use sha2::{Digest, Sha256};
                    entry.sha256 = Some(hex(&Sha256::digest(&data)));
                    match exports_entry(&data) {
                        Ok(true) => {}
                        Ok(false) => entry.problems.push(Problem::error(
                            "entry-no-export",
                            format!("{name} does not export {}; is it built with palmline-sdk's register! or PLM_EXPORT?", palmline_mod_abi::ENTRY_V1),
                        )),
                        Err(why) => entry.problems.push(Problem::error("entry-invalid", format!("{name}: {why}"))),
                    }
                }
                Err(e) => entry.problems.push(Problem::error("entry-not-found", format!("{name} cannot be read: {e}"))),
            }
        }
        for (name, want) in &m.files {
            match sha256_file(&dir.join(name)) {
                Ok(have) if &have == want => {}
                Ok(_) => entry.problems.push(Problem::error("file-hash-mismatch", format!("{name} is not the file mod.toml's [files] pins"))),
                Err(_) => entry.problems.push(Problem::error("file-hash-mismatch", format!("{name}, pinned in [files], is missing"))),
            }
        }
        entry.manifest = Some(m);
    }
    if entry.has_errors() {
        entry.state = State::Refused;
    }
    entry
}

/// Where a mod at `path` in the mods folder `folder` lies once turned off
/// (`disabled`: in `.disabled\`) or on (beside the others).
pub fn disabled_path(path: &Path, folder: &Path, disabled: bool) -> PathBuf {
    let name = path.file_name().map(PathBuf::from).unwrap_or_default();
    if disabled { folder.join(DISABLED_DIR).join(name) } else { folder.join(name) }
}

/// Turns a mod off or on for the next start: moves its folder or file into
/// `<folder>\.disabled\` or back. Nothing is overwritten: a mod of the same
/// name already where it would go is an error. Where it lies now.
pub fn set_disabled(path: &Path, folder: &Path, disabled: bool) -> std::io::Result<PathBuf> {
    let to = disabled_path(path, folder, disabled);
    if to == path {
        return Ok(to);
    }
    let inside = path.parent().is_some_and(|p| p == folder || p == folder.join(DISABLED_DIR));
    if !inside {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} is not in {}", path.display(), folder.display())));
    }
    if to.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("{} is there already", to.display())));
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(path, &to)?;
    Ok(to)
}

/// Checks one mod folder on its own (`palmline.exe mods check <folder>`).
pub fn check_folder(dir: &Path) -> ModEntry {
    let parent = Folder { path: dir.parent().map(Path::to_path_buf).unwrap_or_default(), role: Role::Package };
    if dir.join(MANIFEST_FILE).is_file() {
        return read_sdk_mod(&parent, dir);
    }
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut entry = ModEntry::new(name, Kind::Unknown, &parent, dir.to_path_buf());
    entry.state = State::Refused;
    entry.problems.push(Problem::error("manifest-unreadable", format!("{} has no mod.toml", dir.display())));
    entry
}

/// Looks at `folders` and decides what becomes of every mod in them.
pub fn scan(folders: &[Folder]) -> Scan {
    let mut out = Scan::default();
    let mut confirmed = BTreeSet::new();
    let mut user_order = None;
    for folder in folders {
        out.folders.push(FolderInfo { path: folder.path.clone(), role: folder.role, exists: folder.path.is_dir() });
        let confirmations = folder.path.join(CONFIRMATIONS_FILE);
        if read_confirmations(&confirmations, &mut confirmed, &mut out.problems) {
            out.confirmations.push(confirmations);
        }
        if user_order.is_none() {
            let path = folder.path.join(ORDER_FILE);
            if path.is_file() {
                user_order = Some(read_order(&path, &mut out.problems).unwrap_or_default());
                out.order_file = Some(path);
            }
        }
    }

    // Legacy flat files, the way the loader goes through them.
    let mut legacy = Vec::new();
    let mut seen_files: HashSet<String> = HashSet::new();
    let mut sdk = Vec::new();
    let mut disabled = Vec::new();
    for folder in folders {
        let (dirs, files) = listing(&folder.path);
        let files: Vec<PathBuf> = files.into_iter().filter(|f| is_mod_file(f)).collect();
        legacy.extend(legacy_folder(folder, &files, &mut seen_files, &confirmed));
        for dir in dirs {
            let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if name == DISABLED_DIR {
                disabled.extend(disabled_folder(folder, &dir));
            } else if !name.starts_with('.') && dir.join(MANIFEST_FILE).is_file() {
                sdk.push(read_sdk_mod(folder, &dir));
            }
        }
    }

    // Mods held since they faulted, crashed or hung.
    let held: BTreeMap<PathBuf, Vec<quarantine::Entry>> = folders.iter().map(|f| (f.path.clone(), quarantine::read(&f.path))).collect();
    for entry in sdk.iter_mut().filter(|e| e.state == State::Ready && !e.has_errors()) {
        if let Some(q) = held.get(&entry.folder).and_then(|list| quarantine::holds(list, &entry.id, entry.sha256.as_deref())) {
            entry.state = State::Quarantined;
            let why = if q.reason.is_empty() { String::new() } else { format!(" ({})", q.reason) };
            entry.problems.push(Problem::error(
                "quarantined",
                format!("it faulted, crashed or hung last time{why}; let it load again in the launcher's Mods tab or F1 > Mods"),
            ));
        }
    }

    // Duplicate ids: the first folder's wins.
    let mut seen_ids: BTreeMap<String, PathBuf> = BTreeMap::new();
    for entry in &mut sdk {
        if let Some(first) = seen_ids.get(&entry.id) {
            entry.state = State::Duplicate;
            entry.problems.push(Problem::error("duplicate-id", format!("a mod with the id {} in {} is used instead", entry.id, first.display())));
        } else if entry.state != State::Refused {
            seen_ids.insert(entry.id.clone(), entry.path.clone());
        }
    }

    // The order of the SDK mods that may load.
    let eligible: Vec<&ModEntry> = sdk.iter().filter(|e| e.state == State::Ready).collect();
    let rules: Vec<order::Rules<'_>> = eligible
        .iter()
        .map(|e| {
            let m = e.manifest.as_ref().expect("a ready SDK mod has a manifest");
            order::Rules { id: &e.id, after: &m.after, before: &m.before, requires: &m.requires, conflicts: &m.conflicts }
        })
        .collect();
    let ordered = order::order(&rules, user_order.as_deref().unwrap_or(&[]));
    for id in &ordered.unknown {
        out.problems.push(Problem::warning("order-unknown-id", format!("order.toml names {id}, which is no mod that can load")));
    }
    for entry in &mut sdk {
        match ordered.outcome.get(&entry.id) {
            Some(order::Outcome::Cycle(ids)) if entry.state == State::Ready => {
                entry.state = State::Cycle;
                entry.cycle = ids.clone();
                entry.problems.push(Problem::error("load-cycle", format!("its after/before rules form a cycle with {}", ids.join(", "))));
            }
            Some(order::Outcome::Missing(other)) if entry.state == State::Ready => {
                entry.state = State::Missing;
                entry.missing = Some(other.clone());
                entry.problems.push(Problem::error("missing-requirement", format!("it requires {other}, which does not load")));
            }
            Some(order::Outcome::Conflict(other)) if entry.state == State::Ready => {
                entry.state = State::Conflict;
                entry.conflicts_with = Some(other.clone());
                entry.problems.push(Problem::error("conflict", format!("it conflicts with {other}, which loads before it")));
            }
            _ => {}
        }
        if let Some((_, before)) = ordered.overruled.iter().find(|(id, _)| *id == entry.id) {
            entry.problems.push(Problem::warning(
                "order-overruled",
                format!("order.toml puts it after {before}, but the mods' after/before rules do not allow that"),
            ));
        }
    }

    let mut position = 0;
    for entry in &mut legacy {
        if entry.state == State::Ready {
            position += 1;
            entry.load_position = Some(position);
        }
    }
    let rank: BTreeMap<&str, usize> = ordered.loaded.iter().enumerate().map(|(i, id)| (id.as_str(), i)).collect();
    sdk.sort_by(|a, b| {
        let key = |e: &ModEntry| (e.state != State::Ready, if e.state == State::Ready { rank.get(e.id.as_str()).copied() } else { None }, e.id.clone());
        key(a).cmp(&key(b))
    });
    for entry in &mut sdk {
        if entry.state == State::Ready {
            position += 1;
            entry.load_position = Some(position);
        }
    }
    out.mods = legacy;
    out.mods.extend(sdk);
    out.mods.extend(disabled);
    out
}

/// The legacy files of one folder, as the loader goes through them: by name,
/// a name already seen in an earlier folder skipped, a plugin host's `.asi`
/// left to it.
fn legacy_folder(folder: &Folder, files: &[PathBuf], seen: &mut HashSet<String>, confirmed: &BTreeSet<String>) -> Vec<ModEntry> {
    let host = files.iter().find(|p| ASI_HOSTS.contains(&lower_name(p).as_str()) && !seen.contains(&lower_name(p))).cloned();
    let mut entries: Vec<ModEntry> = Vec::new();
    for path in files {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let kind = if has_ext(path, "asi") { Kind::LegacyAsi } else { Kind::LegacyDll };
        let mut entry = ModEntry::new(name.clone(), kind, folder, path.clone());
        if !seen.insert(lower_name(path)) {
            entry.state = State::Duplicate;
            entry.problems.push(Problem::warning("duplicate-file", format!("a file named {name} in an earlier mods folder is used instead")));
            entries.push(entry);
            continue;
        }
        match sha256_file(path) {
            Ok(hash) => {
                if !confirmed.contains(&hash) {
                    entry.state = State::NeedsConfirmation;
                    entry.problems.push(Problem::error(
                        "legacy-not-confirmed",
                        "a mod without manifest, its source unknown: it loads only after the player confirms it once in the launcher",
                    ));
                }
                entry.sha256 = Some(hash);
            }
            Err(e) => {
                entry.state = State::Refused;
                entry.problems.push(Problem::error("file-unreadable", format!("{name} cannot be read: {e}")));
            }
        }
        entries.push(entry);
    }
    let Some(host) = host else { return entries };
    let unconfirmed: Vec<String> = entries
        .iter()
        .filter(|e| e.kind == Kind::LegacyAsi && matches!(e.state, State::NeedsConfirmation | State::Refused))
        .map(|e| e.id.clone())
        .collect();
    let host_index = entries.iter().position(|e| e.path == host).expect("the host is among the files");
    let host_name = entries[host_index].id.clone();
    if entries[host_index].state != State::Ready {
        return entries;
    }
    if !unconfirmed.is_empty() {
        let host_entry = &mut entries[host_index];
        host_entry.state = State::HeldBack;
        host_entry.problems.push(Problem::error(
            "legacy-host-held",
            format!("{host_name} would load {} beside it, which the player has not confirmed", unconfirmed.join(", ")),
        ));
        return entries;
    }
    for entry in entries.iter_mut().filter(|e| e.kind == Kind::LegacyAsi && e.state == State::Ready) {
        entry.state = State::LeftToHost;
        entry.host = Some(host_name.clone());
    }
    entries
}

/// What lies in `mods\.disabled\`: listed, never loaded.
fn disabled_folder(folder: &Folder, dir: &Path) -> Vec<ModEntry> {
    let (dirs, files) = listing(dir);
    let mut out = Vec::new();
    for sub in dirs.into_iter().filter(|d| d.join(MANIFEST_FILE).is_file()) {
        let mut entry = read_sdk_mod(&Folder { path: dir.to_path_buf(), role: folder.role }, &sub);
        entry.folder = folder.path.clone();
        entry.state = State::Disabled;
        out.push(entry);
    }
    for file in files.into_iter().filter(|f| is_mod_file(f)) {
        let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let kind = if has_ext(&file, "asi") { Kind::LegacyAsi } else { Kind::LegacyDll };
        let mut entry = ModEntry::new(name, kind, folder, file.clone());
        entry.sha256 = sha256_file(&file).ok();
        entry.state = State::Disabled;
        out.push(entry);
    }
    out
}

impl Scan {
    /// The legacy files palmline loads, per folder in search order: the
    /// files that are ready and the `.asi` left to their plugin host (which
    /// palmline loads itself should the host fail), for the loader's
    /// `load_folders`.
    pub fn legacy_load_lists(&self) -> Vec<Vec<PathBuf>> {
        self.folders
            .iter()
            .map(|f| {
                self.mods
                    .iter()
                    .filter(|m| m.kind.is_legacy() && m.folder == f.path && m.state.loads())
                    .map(|m| m.path.clone())
                    .collect()
            })
            .collect()
    }

    /// The mods that do not load, and are not disabled or duplicates.
    pub fn held(&self) -> impl Iterator<Item = &ModEntry> {
        self.mods.iter().filter(|m| !m.state.loads() && !matches!(m.state, State::Disabled | State::Duplicate))
    }

    /// The SDK mods that are ready, in load order: what the mod host starts.
    pub fn sdk_ready(&self) -> impl Iterator<Item = &ModEntry> {
        self.mods.iter().filter(|m| m.kind == Kind::Native && m.state == State::Ready)
    }

    /// The `mods list --json` document (docs/modding.md). `sdk_mods_run`:
    /// whether the next start runs the SDK mods that are ready.
    pub fn to_json(&self, palmline_version: &str, no_mods: bool, sdk_mods_run: bool) -> String {
        let doc = Json::obj([
            ("format", Json::Int(i64::from(LIST_FORMAT))),
            ("palmline_version", Json::str(palmline_version)),
            ("abi", Json::str(&format!("{}.{}", palmline_mod_abi::ABI_MAJOR, palmline_mod_abi::ABI_MINOR))),
            ("sdk_mods_run", Json::Bool(sdk_mods_run)),
            ("no_mods", Json::Bool(no_mods)),
            (
                "folders",
                Json::Arr(
                    self.folders
                        .iter()
                        .map(|f| {
                            Json::obj([
                                ("path", Json::path(&f.path)),
                                ("role", Json::str(f.role.as_str())),
                                ("exists", Json::Bool(f.exists)),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("confirmations", Json::Arr(self.confirmations.iter().map(|p| Json::path(p)).collect())),
            ("order_file", self.order_file.as_deref().map_or(Json::Null, Json::path)),
            ("problems", Json::Arr(self.problems.iter().map(Problem::to_json).collect())),
            ("mods", Json::Arr(self.mods.iter().map(ModEntry::to_json).collect())),
        ]);
        let mut text = doc.render();
        text.push('\n');
        text
    }

    /// The list for a console.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str("Mods folders:\n");
        for f in &self.folders {
            let note = if f.exists { "" } else { "  (not there)" };
            out.push_str(&format!("  {:<8} {}{note}\n", f.role.as_str(), f.path.display()));
        }
        for p in &self.problems {
            out.push_str(&format!("  note: {}\n", p.message));
        }
        if self.mods.is_empty() {
            out.push_str("No mods found.\n");
        }
        for m in &self.mods {
            let position = m.load_position.map_or_else(|| "  ".to_owned(), |p| format!("{p:>2}"));
            let version = m.manifest.as_ref().map(|x| x.version.as_str()).unwrap_or("");
            out.push_str(&format!("{position}  {:<28} {:<10} {:<10} {}\n", m.id, m.kind.as_str(), version, m.state.as_str()));
            if let Some(host) = &m.host {
                out.push_str(&format!("      loaded by {host}\n"));
            }
            for p in &m.problems {
                let tag = if p.severity == Severity::Error { "error" } else { "warning" };
                out.push_str(&format!("      {tag} {}: {}\n", p.code, p.message));
            }
        }
        out
    }
}

impl ModEntry {
    /// The entry of `mods list --json` (docs/modding.md).
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("id", Json::str(&self.id)),
            ("kind", Json::str(self.kind.as_str())),
            ("state", Json::str(self.state.as_str())),
            ("load_position", self.load_position.map_or(Json::Null, |p| Json::Int(p as i64))),
            ("folder", Json::path(&self.folder)),
            ("folder_role", Json::str(self.role.as_str())),
            ("path", Json::path(&self.path)),
            ("file", self.file_name().map_or(Json::Null, |f| Json::str(&f))),
            ("sha256", self.sha256.as_deref().map_or(Json::Null, Json::str)),
            ("source_known", Json::Bool(self.source_known())),
            ("source_in_folder", Json::Bool(self.source_in_folder)),
            ("host", self.host.as_deref().map_or(Json::Null, Json::str)),
            ("conflicts_with", self.conflicts_with.as_deref().map_or(Json::Null, Json::str)),
            ("cycle", Json::Arr(self.cycle.iter().map(|s| Json::str(s)).collect())),
            ("missing", self.missing.as_deref().map_or(Json::Null, Json::str)),
            ("manifest", self.manifest.as_ref().map_or(Json::Null, manifest_json)),
            ("problems", Json::Arr(self.problems.iter().map(Problem::to_json).collect())),
        ])
    }
}

fn strings(list: &[String]) -> Json {
    Json::Arr(list.iter().map(|s| Json::str(s)).collect())
}

fn opt(value: &Option<String>) -> Json {
    value.as_deref().map_or(Json::Null, Json::str)
}

fn manifest_json(m: &Manifest) -> Json {
    Json::obj([
        ("name", Json::str(&m.name)),
        ("version", Json::str(&m.version)),
        ("description", opt(&m.description)),
        ("authors", strings(&m.authors)),
        ("license", Json::str(&m.license)),
        ("source", opt(&m.source)),
        ("kind", Json::str(&m.kind)),
        ("entry", opt(&m.entry)),
        ("abi", opt(&m.abi)),
        ("game", strings(&m.game)),
        ("update_url", opt(&m.update_url)),
        ("after", strings(&m.after)),
        ("before", strings(&m.before)),
        ("requires", strings(&m.requires)),
        ("conflicts", strings(&m.conflicts)),
        (
            "actions",
            Json::Arr(m.actions.iter().map(|a| Json::obj([("id", Json::str(&a.id)), ("label", Json::str(&a.label))])).collect()),
        ),
        (
            "settings",
            Json::Arr(
                m.settings
                    .iter()
                    .map(|s| {
                        Json::obj([
                            ("key", Json::str(&s.key)),
                            ("type", Json::str(&s.kind)),
                            ("default", s.default.as_ref().map_or(Json::Null, Json::from_toml)),
                            ("label", Json::str(&s.label)),
                            ("choices", strings(&s.choices)),
                            ("min", s.min.map_or(Json::Null, Json::Float)),
                            ("max", s.max.map_or(Json::Null, Json::Float)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

#[cfg(test)]
mod tests;
