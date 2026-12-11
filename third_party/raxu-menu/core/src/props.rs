// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md. Changed for palmline integration (the palmline runtime's built-in menu): see UPSTREAM.md.

use crate::game::{player_ped, world_position};
use crate::locate::Game;
use crate::log;
use crate::mem::read;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

struct State {
    props: Vec<(String, u64)>,
    at: usize,
    spawned: Vec<u64>,
}

static STATE: Mutex<State> = Mutex::new(State { props: Vec::new(), at: 0, spawned: Vec::new() });

pub fn data_file(name: &str) -> Option<PathBuf> {
    // The palmline runtime names the folder where it makes the lists from the game on the player's PC.
    if let Some(p) = std::env::var_os("PALMLINE_RAXU_DATA").filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join(name)).filter(|p| p.is_file()) {
        return Some(p);
    }
    let beside = crate::log::beside(name)?;
    if beside.exists() {
        return Some(beside);
    }
    // The palmline runtime names the menu's package folder (where its DLLs are), which may hold the lists.
    if let Some(p) = std::env::var_os("RAXU_MENU_LISTS_DIR").map(|d| PathBuf::from(d).join(name)).filter(|p| p.is_file()) {
        return Some(p);
    }
    let dev = std::fs::read_to_string(crate::log::beside(&format!("{}.dev", crate::brand::FILE))?).ok()?;
    let ws = PathBuf::from(dev.trim()).ancestors().nth(4)?.to_path_buf();
    Some(ws.join("research").join(name)).filter(|p| p.exists())
}

/// A data list the user supplies (made from their own copy of the game): never built into the DLL.
pub fn data_text(name: &str) -> Option<String> {
    data_file(name).and_then(|p| std::fs::read_to_string(p).ok())
}

/// Whether one of `names` can be read now. A file that is missing is looked for again at most
/// every few seconds, since the palmline runtime may write it once the world is loaded.
fn has_data(names: &[&str]) -> bool {
    static SEEN: Mutex<Vec<(String, bool, Option<Instant>)>> = Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap();
    names.iter().any(|&name| {
        let at = seen.iter().position(|(n, ..)| n == name).unwrap_or_else(|| {
            seen.push((name.to_string(), false, None));
            seen.len() - 1
        });
        let (_, found, last) = &mut seen[at];
        if !*found && last.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
            *last = Some(Instant::now());
            *found = data_file(name).is_some();
        }
        *found
    })
}

/// `cell`, filled by `make` once one of `files` is there; `None` before (a list read while its
/// files were missing would stay empty).
pub fn cached<T>(cell: &'static OnceLock<T>, files: &[&str], make: impl FnOnce() -> T) -> Option<&'static T> {
    if let Some(v) = cell.get() {
        return Some(v);
    }
    has_data(files).then(|| cell.get_or_init(make))
}

pub fn list() -> Vec<(String, u64)> {
    STATE.lock().unwrap().props.clone()
}

pub fn remember(o: u64) {
    STATE.lock().unwrap().spawned.push(o);
}

fn parse(text: &str) -> Vec<(String, u64)> {
    text.lines()
        .filter_map(|l| {
            let (name, hash) = l.split('#').next()?.split_once('=')?;
            let h = u64::from_str_radix(hash.trim().trim_start_matches("0x"), 16).ok()?;
            Some((name.trim().to_string(), h))
        })
        .collect()
}

pub fn load() {
    let Some(text) = data_text("props.txt") else { return log!("props: no props.txt; F11 copies the nearest prop") };
    let props = parse(&text);
    log!("props: {} props", props.len());
    let mut s = STATE.lock().unwrap();
    s.at = s.at.min(props.len().saturating_sub(1));
    s.props = props;
}

pub fn step(by: isize) {
    let mut s = STATE.lock().unwrap();
    if s.props.is_empty() {
        return;
    }
    let n = s.props.len() as isize;
    s.at = ((s.at as isize + by).rem_euclid(n)) as usize;
    log!("props: {}/{}: {}", s.at + 1, n, s.props[s.at].0);
}

pub fn spawn(g: &Game) {
    let Some((name, hash)) = ({ let s = STATE.lock().unwrap(); s.props.get(s.at).cloned() }) else {
        if let Some(o) = crate::spawn::spawn_ahead(g, 3.0) {
            STATE.lock().unwrap().spawned.push(o);
        }
        return;
    };
    let Some(model) = crate::spawn::model_by_hash(g, hash) else { return log!("props: {name}: model {hash:#x} not in this build") };
    let (Ok(ped), Some(mi)) = (player_ped(g), crate::spawn::model_info(g, model)) else { return };
    let (Some(me), Some(rot)) = (world_position(ped), read::<[[f32; 4]; 3]>(ped + 0x40)) else { return };
    let r = read::<f32>(mi + 0x2c).unwrap_or(1.0).clamp(0.3, 10.0);
    let bottom = read::<f32>(mi + 0x38).unwrap_or(0.0);
    let ahead = 1.0 + r;
    let at = [me[0] + rot[1][0] * ahead, me[1] + rot[1][1] * ahead, me[2] - 1.0 - bottom];
    match crate::spawn::spawn_model(g, model, at, [-rot[1][0], -rot[1][1]]) {
        Some(o) => {
            log!("props: spawned {name} ({o:#x}) {ahead:.1} m ahead; textures may take a few seconds");
            STATE.lock().unwrap().spawned.push(o);
        }
        None => log!("props: {name}: spawn failed"),
    }
}

pub fn remove_last() {
    if let Some(o) = STATE.lock().unwrap().spawned.pop() {
        crate::spawn::release(o);
        log!("props: removed {o:#x}");
    }
}
