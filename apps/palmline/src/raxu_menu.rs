//! The built-in mod menu by Raxu: Palmline (<https://github.com/Raxu14/palmline>), based on
//! worldsmith by worldsmithh (<https://github.com/worldsmithh/WorldSmithTrainerVI>), GPL-3.0-or-later
//! with the attribution term of its `NOTICE.md`; its source is `third_party/raxu-menu`.
//!
//! Every package ships it in `builtin\raxu-menu\` (`raxu_menu.dll`, the loader, and
//! `raxu_menu_core.dll`, the menu), built from that source by `scripts/build-raxu-menu.ps1`.
//! The runtime loads it itself, from the package's folder and not from a mods folder, so it
//! needs no legacy confirmation: it is part of the package as `palmline.exe` is. Every other
//! flat DLL keeps the confirmation (`palmline_modhost`).
//!
//! On by default. `PALMLINE_RAXU_MENU=0` (or the F1 row *Mod menu by Raxu*, Display > Mods)
//! leaves it out at the next start; `PALMLINE_NO_MODS=1` too. While it runs it has F2 and the
//! pad's RB + D-pad Left, the keys of our own F2 menu, which then stays shut
//! (`crate::modmenu`); the F1 menu's Mods tabs and the Alt+Num slots stay.
//!
//! Before it is loaded the runtime tells it, by variables it reads, where to keep its files
//! (`RAXU_MENU_DATA_DIR`: `raxu-menu\` in palmline's data folder) and the runtime's language
//! (`RAXU_MENU_LANG`, which it takes when the player has not picked one in its own menu), and
//! where its lists of models may lie: first `PALMLINE_RAXU_DATA` (`raxu-data\` in palmline's
//! cache folder, where the runtime makes them from the game on the player's PC), then its data
//! folder, then `RAXU_MENU_LISTS_DIR` (its package folder). The lists are no part of its
//! source, see `docs/modding.md`; the menu reads a list again when its file appears later.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// The package's folder of the menu, under the folder of `palmline.exe` (or the one above
/// `bin\`).
pub const FOLDER: &str = r"builtin\raxu-menu";
/// The loader, which loads [`CORE`] beside it.
pub const LOADER: &str = "raxu_menu.dll";
/// The menu itself.
pub const CORE: &str = "raxu_menu_core.dll";
/// The variable that turns it off.
pub const VARIABLE: &str = "PALMLINE_RAXU_MENU";
/// The folder the menu reads its lists of models from first (set unless set by hand).
pub const DATA_VARIABLE: &str = "PALMLINE_RAXU_DATA";

/// Whether the menu was loaded in this run.
static LOADED: AtomicBool = AtomicBool::new(false);

/// The language picked in F1 (`language` in `settings.ini`), as `crate::run::menu_choices`
/// read it before the title starts.
static LANGUAGE: OnceLock<Option<&'static str>> = OnceLock::new();

/// Whether the menu runs in this process: then F2 and RB + D-pad Left are its keys.
pub fn loaded() -> bool {
    LOADED.load(Ordering::Relaxed)
}

/// Whether it is asked for: unless `PALMLINE_RAXU_MENU` is `0`, `off`, `false` or `no`, or
/// `PALMLINE_NO_MODS` leaves every mod out (`no_mods`).
fn wanted(value: Option<&str>, no_mods: bool) -> bool {
    !no_mods && !matches!(value.map(|v| v.trim().to_ascii_lowercase()).as_deref(), Some("0" | "off" | "false" | "no"))
}

/// Where the package's menu is looked for: beside `palmline.exe`, and with `palmline.exe` in
/// `bin\` in the folder above it too.
fn folders(exe: &Path) -> Vec<PathBuf> {
    let Some(dir) = exe.parent() else { return Vec::new() };
    let mut out = vec![dir.join(FOLDER)];
    if dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bin"))
        && let Some(root) = dir.parent()
    {
        out.push(root.join(FOLDER));
    }
    out
}

/// The first of `folders` that holds both files.
fn find(folders: &[PathBuf]) -> Option<PathBuf> {
    folders.iter().find(|d| d.join(LOADER).is_file() && d.join(CORE).is_file()).cloned()
}

/// Notes the language picked in F1 (`settings.ini`'s `language`, `None` for auto).
pub fn note_language(settings: &Path) {
    let tag = palmline_hle::settings::layer_value(settings, "language").and_then(|t| palmline_core::i18n::language_tag(&t));
    let _ = LANGUAGE.set(tag);
}

/// The language the menu is told: the one picked in F1, else the runtime's own.
fn language() -> &'static str {
    LANGUAGE.get().copied().flatten().unwrap_or_else(palmline_core::i18n::language)
}

/// Sets `var` to `value` unless it is set already (by hand).
fn set_unless_set(var: &str, value: &std::ffi::OsStr) {
    if std::env::var_os(var).is_none_or(|v| v.is_empty()) {
        // SAFETY: at the start, before the title runs and before the menu's loader reads it.
        unsafe { std::env::set_var(var, value) };
    }
}

/// Loads the menu when it is asked for and the package has it. Call once, from
/// `crate::mods::load_all`, before the mods folders' files (of two copies of the menu in one
/// process only the first loaded runs).
pub fn load() {
    let asked = std::env::var(VARIABLE).ok();
    let no_mods = std::env::var("PALMLINE_NO_MODS").is_ok_and(|v| v.trim() == "1");
    if !wanted(asked.as_deref(), no_mods) {
        let why = if no_mods { "PALMLINE_NO_MODS=1" } else { "PALMLINE_RAXU_MENU=0" };
        tracing::info!("raxu menu: off ({why}): not loaded; F2 opens Palmline's own mod menu");
        return;
    }
    let Some(exe) = std::env::current_exe().ok() else { return };
    let searched = folders(&exe);
    let Some(dir) = find(&searched) else {
        let shown: Vec<String> = searched.iter().map(|p| p.display().to_string()).collect();
        tracing::info!("raxu menu: not in this package (no {LOADER} and {CORE} in {}): F2 opens Palmline's own mod menu", shown.join(", "));
        return;
    };
    match palmline_core::Config::load() {
        Ok(cfg) => {
            set_unless_set("RAXU_MENU_DATA_DIR", cfg.data_dir.join("raxu-menu").as_os_str());
            set_unless_set(DATA_VARIABLE, cfg.cache_dir.join("raxu-data").as_os_str());
        }
        Err(e) => tracing::warn!("raxu menu: no data folder ({e:#}); it picks its own"),
    }
    let lang = language();
    set_unless_set("RAXU_MENU_LANG", lang.as_ref());
    // Its lists of models (made from the game, not part of its source) may lie beside its DLLs.
    set_unless_set("RAXU_MENU_LISTS_DIR", dir.as_os_str());
    let loader = dir.join(LOADER);
    match crate::mods::load_library(&loader) {
        Ok(()) => {
            LOADED.store(true, Ordering::Relaxed);
            let data = std::env::var("RAXU_MENU_DATA_DIR").unwrap_or_default();
            let lists = std::env::var(DATA_VARIABLE).unwrap_or_default();
            tracing::info!(
                path = %loader.display(),
                data = %data,
                lists = %lists,
                language = lang,
                "raxu menu: Mod menu by Raxu (Palmline, based on worldsmith by worldsmithh) loaded; F2 or RB + D-pad Left opens it, its log is raxu_menu.log in the data folder"
            );
            println!("mods           Mod menu by Raxu loaded ({}); F2 opens it", loader.display());
        }
        Err(code) => {
            tracing::warn!(path = %loader.display(), error = code, "raxu menu: did not load: F2 opens Palmline's own mod menu");
            eprintln!("The mod menu by Raxu did not load (Windows error {code}): running without it.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_unless_turned_off() {
        assert!(wanted(None, false));
        assert!(wanted(Some("1"), false));
        assert!(wanted(Some(""), false));
        for off in ["0", "off", " OFF ", "false", "no"] {
            assert!(!wanted(Some(off), false), "{off}");
        }
        assert!(!wanted(None, true), "PALMLINE_NO_MODS=1 leaves it out");
    }

    #[test]
    fn looked_for_beside_the_program_and_above_bin() {
        let root = Path::new(r"D:\Palmline");
        assert_eq!(folders(&root.join("palmline.exe")), [root.join(r"builtin\raxu-menu")]);
        assert_eq!(
            folders(&root.join(r"bin\palmline.exe")),
            [root.join(r"bin\builtin\raxu-menu"), root.join(r"builtin\raxu-menu")]
        );
    }

    #[test]
    fn found_only_with_both_files() {
        let dir = std::env::temp_dir().join(format!("raxu-menu-find-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(find(std::slice::from_ref(&dir)), None);
        std::fs::write(dir.join(LOADER), b"x").unwrap();
        assert_eq!(find(std::slice::from_ref(&dir)), None, "the loader alone is not the menu");
        std::fs::write(dir.join(CORE), b"x").unwrap();
        assert_eq!(find(std::slice::from_ref(&dir)), Some(dir.clone()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
