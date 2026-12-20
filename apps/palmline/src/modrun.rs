//! SDK mods in the running game: the mod host (`palmline_modhost::runtime`)
//! started by `palmline.exe run`, ticked after the title's in-game tick.
//!
//! - [`start`], before the title runs: when at least one SDK mod is ready
//!   (`palmline.exe mods list` says `ready`) and `PALMLINE_NO_MODS` does not
//!   leave them out, a host is made with the script commands verified
//!   against this image (`crate::hooks::verified_commands`, the same check
//!   as the `PALMLINE_MOD_TICK` spike), and every ready mod is loaded and
//!   started in load order. Without a ready SDK mod nothing here runs.
//! - [`tick`], on the title's update thread after each in-game tick
//!   (`hooks::mod_tick::after_tick`): the host's tick, in which the mods'
//!   tick, events, queued tasks and actions run, and game calls answer.
//! - Other threads reach the host through its `Remote`: the F2 menu's
//!   status ([`status`]), a hotkey slot's action and the menu's open and
//!   close ([`queue_slot`], [`menu_event`]), all run at the next tick; and
//!   the crash filter's question whose fault a crash was (the mod is
//!   quarantined, `palmline_loader::blame_crashes_on`).

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use palmline_game::commands as c;
use palmline_modhost::runtime::{self, Config, Host, Level, ModStatus, Remote, Roles};
use palmline_modhost::{SettingValue, abi};

/// The host, used on the update thread (its tick) once started.
static HOST: Mutex<Option<Host>> = Mutex::new(None);
/// Set once the host runs.
static REMOTE: OnceLock<Remote> = OnceLock::new();

/// How often the watchdog looks at a call into a mod.
const WATCHDOG_EVERY: Duration = Duration::from_millis(250);

/// A host's and its mods' lines, into Palmline's log.
fn log(id: &str, level: Level, text: &str) {
    let who = if id.is_empty() { "mod host".to_owned() } else { format!("mod {id}") };
    match level {
        Level::Error => tracing::error!(mod_name = id, "{who}: {text}"),
        Level::Warn => tracing::warn!(mod_name = id, "{who}: {text}"),
        Level::Info => tracing::info!(mod_name = id, "{who}: {text}"),
        Level::Debug => tracing::debug!(mod_name = id, "{who}: {text}"),
        Level::Trace => tracing::trace!(mod_name = id, "{who}: {text}"),
    }
}

/// The executable's BLAKE3 from its hex form; all zero if it is not one.
fn blake3_bytes(hex: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    let digits = hex.as_bytes();
    if digits.len() != 64 {
        return out;
    }
    for (i, pair) in digits.chunks(2).enumerate() {
        match std::str::from_utf8(pair).ok().and_then(|p| u8::from_str_radix(p, 16).ok()) {
            Some(b) => out[i] = b,
            None => return [0; 32],
        }
    }
    out
}

/// Starts the mod host when an SDK mod is ready: see the module's
/// description. Call once, before the title runs, after `load_mods` and the
/// tick's hook (`hooks::reflex`); `base` and `size` are the mapped image's.
pub fn start(blake3_hex: &str, base: usize, size: usize) {
    let ready = crate::mods::sdk_ready();
    if ready.is_empty() {
        return;
    }
    if crate::mods::sdk_mods_off() {
        tracing::info!("mod host: off (PALMLINE_NO_MODS=sdk): {} SDK mods are ready, none runs", ready.len());
        return;
    }
    let (commands, roles, api) = match crate::hooks::verified_commands(blake3_hex, base, size) {
        Ok(list) => (
            list.iter().map(|v| (v.hash, v.address)).collect(),
            Roles {
                player_ped: Some(c::PLAYER_PED_ID),
                entity_coords: Some(c::GET_ENTITY_COORDS),
                entity_set_coords: Some(c::SET_ENTITY_COORDS),
            },
            format!("game API: {} verified script commands ({})", list.len(), list.iter().map(|v| v.name).collect::<Vec<_>>().join(", ")),
        ),
        Err(e) => (Vec::new(), Roles::default(), format!("no game API: {e}")),
    };
    // The native catalog's commands the image proves, beside the hand-proven
    // ones (which keep their place where both name a command).
    let mut commands: Vec<(u64, usize)> = commands;
    let (catalog, left_out) = crate::hooks::catalog_proven(blake3_hex, base, size);
    let before = commands.len();
    for &(hash, address) in catalog {
        if !commands.iter().any(|&(h, _)| h == hash) {
            commands.push((hash, address));
        }
    }
    let api = if catalog.is_empty() {
        api
    } else {
        format!("{api}; native catalog: {} more commands proven by the image, {left_out} left out", commands.len() - before)
    };
    let config = Config {
        palmline_version: env!("CARGO_PKG_VERSION").to_owned(),
        game_blake3: blake3_bytes(blake3_hex),
        commands,
        roles,
        key_down: Some(palmline_hle::modules::gameinput::key_held),
        phone_message: Some(crate::phone::from_mod),
        // The mods' shapes (ABI 1.2), painted over the presented frame.
        draw: Some(palmline_gpu::overlay::mods_layer),
        // A vehicle's wheels (ABI 1.3), where the facts hold for this image.
        vehicle_wheels: match crate::wheels::install(blake3_hex, base, size) {
            Ok(()) => Some(crate::wheels::read),
            Err(why) => {
                tracing::info!("mod host: no wheel reads for mods ({why})");
                None
            }
        },
        // A vehicle's gear (ABI 1.4), where the facts hold (after the wheels').
        vehicle_gears: match crate::wheels::install_gears(blake3_hex, base, size) {
            Ok(()) => Some(crate::wheels::read_gears),
            Err(why) => {
                tracing::info!("mod host: no gear reads for mods ({why})");
                None
            }
        },
        menu_open: Some(palmline_menu_open),
        ..Config::default()
    };
    let mut host = Host::new(config, Arc::new(log));
    let mut running = 0;
    for entry in &ready {
        let Some(spec) = entry.spec() else { continue };
        // The host logs "started"; a failure is said here with the reason.
        match host.load(&spec) {
            Ok(()) => running += 1,
            Err(e) => tracing::warn!(mod_name = %spec.id, "mod host: {} {} does not run: {e}", spec.id, spec.version),
        }
    }
    if let Err(e) = host.start_watchdog(WATCHDOG_EVERY) {
        tracing::warn!("mod host: the watchdog did not start ({e}): a mod that hangs is not quarantined while it hangs");
    }
    let remote = host.remote();
    *HOST.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(host);
    if REMOTE.set(remote).is_ok() {
        palmline_loader::blame_crashes_on(crashed);
    }
    tracing::info!(
        "mod host: {running} of {} SDK mods run, after each in-game tick; {api}",
        ready.len()
    );
}

/// Whether a menu of Palmline's is open over the game (F1, F2, F8 and the
/// like): what the mods' `hud_hidden` calls `PLM_HUD_MENU`.
fn palmline_menu_open() -> bool {
    use palmline_hle::modules::gameinput::modkeys;
    palmline_gpu::overlay::menus_open() || modkeys::menu_open() || modkeys::other_menu_open()
}

/// After each in-game tick, on the title's update thread.
pub fn tick() {
    if REMOTE.get().is_none() {
        return;
    }
    if let Some(host) = HOST.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut() {
        host.tick();
    }
}

/// The mods the host started and whether each runs; `None` without a host.
pub fn status() -> Option<Vec<ModStatus>> {
    REMOTE.get().map(Remote::mods)
}

/// `<mod id>:<action id>`, as a slot names its action.
fn slot_target(action: &str) -> Result<(&str, &str), String> {
    action
        .split_once(':')
        .filter(|(m, a)| !m.is_empty() && !a.is_empty())
        .ok_or_else(|| format!("{action} is not <mod>:<action>"))
}

/// From the input's thread: runs a slot's action (`<mod>:<action>`) at the
/// next in-game tick. An error says at once why it will not run.
pub fn queue_slot(action: &str) -> Result<(), String> {
    // Palmline's own trainer (`palmline:<action>`) runs with or without mods.
    if let Some(id) = action.strip_prefix(palmline_game::trainer::SLOT_PREFIX).and_then(|a| a.strip_prefix(':')) {
        return crate::trainer::queue_action(id);
    }
    let remote = REMOTE.get().ok_or_else(|| "SDK mods do not run in this session".to_owned())?;
    let (mod_id, action) = slot_target(action)?;
    remote.queue_action(mod_id, action)
}

/// From the input's thread: the F2 menu opened or closed; the mods hear it
/// at the next in-game tick.
pub fn menu_event(open: bool) {
    if let Some(remote) = REMOTE.get() {
        let event = if open { abi::PLM_EVENT_MENU_OPEN } else { abi::PLM_EVENT_MENU_CLOSE };
        if let Err(e) = remote.queue_event(event, 0, 0) {
            tracing::debug!("mod host: the menu's event not sent: {e}");
        }
    }
}

/// From the input's thread: a setting changed in the F2 menu. Through the
/// host when it started that mod, so that the mod reads the new value; else
/// into the `settings.toml` in the mod's folder `dir`.
pub fn set_setting(mod_id: &str, dir: &Path, key: &str, value: SettingValue) -> Result<(), String> {
    match REMOTE.get() {
        Some(remote) if remote.mods().iter().any(|m| m.id == mod_id) => remote.set_setting(mod_id, key, value),
        _ => runtime::write_setting(dir, key, value).map_err(|e| format!("settings.toml not written: {e}")),
    }
}

/// For the crash filter, on the faulting thread.
fn crashed(frames: &[usize]) -> Option<String> {
    REMOTE.get()?.crashed(frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_hash_is_read_from_hex_or_left_zero() {
        let hex = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
        let b = blake3_bytes(hex);
        assert_eq!((b[0], b[1], b[31]), (0xb9, 0x9f, 0x93));
        assert_eq!(blake3_bytes(&hex.to_ascii_uppercase()), b);
        assert_eq!(blake3_bytes("b99f"), [0; 32]);
        assert_eq!(blake3_bytes(&hex.replace('b', "x")), [0; 32]);
    }

    #[test]
    fn a_slot_names_a_mod_and_an_action() {
        assert_eq!(slot_target("hello:greet"), Ok(("hello", "greet")));
        assert!(slot_target("hello").is_err());
        assert!(slot_target(":greet").is_err());
        assert!(slot_target("hello:").is_err());
        assert!(queue_slot("hello:greet").unwrap_err().contains("do not run"), "no host in a test");
        // The trainer's actions go to the trainer, which is not armed in a test.
        let trainer = queue_slot("palmline:clear_wanted").unwrap_err();
        assert!(!trainer.contains("do not run"), "{trainer}");
        assert!(queue_slot("palmline:fly").unwrap_err().contains("fly"));
    }
}
