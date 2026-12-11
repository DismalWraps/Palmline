//! The Raxu F8 menu's data files (model names, vehicles, peds, weapons,
//! animals), made once per game build on the player's PC from the game
//! itself: nobody ships them, as they are derived from the game. The
//! formats are the menus' own (Raxu's palmline, a fork of "worldsmith by
//! worldsmithh", GPL-3.0-or-later); docs/modding.md, "The Raxu menu's data
//! files", says which file holds what.
//!
//! A thread of its own (background priority: low CPU and disk priority)
//! waits until the world is there (the player's ped for
//! [`SETTLE`]), reads the game's model store (every model's key, type and
//! size, by reads that cannot fault), reads the names the game's files hold
//! ([`rd::SOURCES`]: their zlib streams, every token tried as a model name
//! and its parts and with the peds' and animals' prefixes, kept where a
//! model of that key exists), and writes the files whole into
//! `PALMLINE_RAXU_DATA` (default `PALMLINE_CACHE_DIR\raxu-data`), the stamp
//! last. Nothing of the title is called and nothing of it is changed.
//!
//! Build 1.0.2.1 only (its offsets, checked before anything is read).
//! `PALMLINE_RAXU_DATA_MAKE=0` turns it off, `force` makes the files again
//! although this build's are there.
//!
//! The story characters (`cs_`) among the ped models' names are the
//! character page's too ([`story_names`]: what the generator found in this
//! session, else its `ped-models.tsv` of an earlier one), for the bridge's
//! swap and look (`crate::trainer`).

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use palmline_game::raxu_data::{self as rd, Model, Namer, Stamp};
use palmline_game::title_code as tc;

/// The switch: `0` off, `force` made again, else on.
const MODE_VAR: &str = "PALMLINE_RAXU_DATA_MAKE";
/// The folder the menu reads its files from.
const FOLDER_VAR: &str = "PALMLINE_RAXU_DATA";
/// The folder's name under the cache when `PALMLINE_RAXU_DATA` is not set.
const FOLDER_NAME: &str = "raxu-data";
/// How long the player's ped must be there before the store is read: the
/// world's first streaming has settled by then.
const SETTLE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Off,
    On,
    Force,
}

fn mode(value: Option<&str>) -> Mode {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "no" | "false") => Mode::Off,
        Some("force" | "again") => Mode::Force,
        _ => Mode::On,
    }
}

/// The folder the files go to: `PALMLINE_RAXU_DATA`, else `raxu-data` in the cache.
fn folder(env: Option<std::ffi::OsString>, cache_dir: &Path) -> PathBuf {
    env.filter(|v| !v.is_empty()).map_or_else(|| cache_dir.join(FOLDER_NAME), PathBuf::from)
}

/// The folder of the lists ([`start`] sets it), for [`story_names`].
static DIR: OnceLock<PathBuf> = OnceLock::new();
/// The story characters' model names the generator found in this session.
static MADE: Mutex<Option<Vec<String>>> = Mutex::new(None);
/// `ped-models.tsv` as last read: when it was changed, its length, and the
/// story characters' names in it.
static READ: Mutex<Option<(Option<SystemTime>, u64, Vec<String>)>> = Mutex::new(None);

/// How many of the story characters `names` the character page offers
/// (`palmline_game::models::offered_story_model`: no child, no placeholder).
fn offered(names: &[String]) -> usize {
    names.iter().filter(|n| palmline_game::models::offered_story_model(n)).count()
}

/// The story characters' (`cs_`) model names among `names`, once each.
fn story_only<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = names.into_iter().filter(|n| n.starts_with("cs_")).map(str::to_owned).collect();
    out.sort();
    out.dedup();
    out
}

/// From any thread: the story characters' (`cs_`) model names the ped
/// models of the game's store have: those the generator found in this
/// session once it ran, else those of `ped-models.tsv` in the lists'
/// folder (read again only when it changed); none where neither is there.
/// Minors and chance matches are left out later
/// (`palmline_game::models::characters`).
pub(crate) fn story_names() -> Vec<String> {
    if let Some(made) = MADE.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
        return made.clone();
    }
    let Some(dir) = DIR.get() else { return Vec::new() };
    let path = dir.join(rd::FILES[4]);
    let Ok(meta) = std::fs::metadata(&path) else { return Vec::new() };
    let (changed, len) = (meta.modified().ok(), meta.len());
    let mut read = READ.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((c, l, names)) = read.as_ref()
        && *c == changed
        && *l == len
    {
        return names.clone();
    }
    let names = std::fs::read_to_string(&path).map(|t| story_only(rd::ped_names(&t))).unwrap_or_default();
    tracing::info!(
        "raxu data: {} story characters (cs_) in {}, {} of them on the character page (children and placeholders left out)",
        names.len(),
        path.display(),
        offered(&names)
    );
    *read = Some((changed, len, names.clone()));
    names
}

/// Checks the build and the files, and starts the thread that makes them
/// when this build's are not there. Call once before the title runs, after
/// [`crate::trainer::start`] (whose check of the title's code it takes).
pub fn start(blake3_hex: &str, base: usize, size: usize, title_dir: &Path, cache_dir: &Path) {
    let mode = mode(std::env::var(MODE_VAR).ok().as_deref());
    let env = std::env::var_os(FOLDER_VAR);
    let dir = folder(env.clone(), cache_dir);
    // The character page reads the lists made before, made now or not.
    let _ = DIR.set(dir.clone());
    if mode == Mode::Off {
        tracing::info!("raxu data: off ({MODE_VAR}=0): the Raxu menu's lists are not made");
        return;
    }
    if env.is_none_or(|v| v.is_empty()) {
        // SAFETY: at the start of the run, before the title's threads, as
        // `run::switches` sets its variables; the menu reads it later.
        unsafe { std::env::set_var(FOLDER_VAR, &dir) };
    }
    if palmline_game::identify(blake3_hex).is_none() {
        tracing::info!("raxu data: not made: not a build whose model store is known");
        return;
    }
    // The store's slot lookup and the player's ped, as the trainer checked
    // them, and the store's count by its increment.
    let checked = crate::trainer::armed_code().is_some_and(|(_, code)| {
        [tc::MODEL_SLOT, tc::PLAYER_PED].iter().all(|name| code.iter().any(|(n, _)| n == name))
    });
    let inc = rd::MODEL_STORE_COUNT_INC;
    // SAFETY: the mapped image, `size` bytes from `base`; the title does not run yet.
    let count_ok = inc + 7 <= size && rd::count_inc_is_there(unsafe { std::slice::from_raw_parts((base + inc) as *const u8, 7) });
    if !checked || !count_ok {
        tracing::warn!(
            "raxu data: not made: the game's code is not as expected ({})",
            if checked { "the model store's count" } else { "the model store's lookup or the player's ped" }
        );
        return;
    }
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!("raxu data: not made: {} cannot be made ({e})", dir.display());
        return;
    }
    let previous = std::fs::read_to_string(dir.join(rd::STAMP_FILE)).ok().and_then(|t| Stamp::parse(&t));
    if mode == Mode::On && previous.as_ref().is_some_and(|s| s.current(blake3_hex, |f| dir.join(f).is_file())) {
        tracing::info!(
            "raxu data: the lists for this game build are in {} ({MODE_VAR}=force makes them again)",
            dir.display()
        );
        return;
    }
    let build = blake3_hex.to_owned();
    let title_dir = title_dir.to_owned();
    let spawned = std::thread::Builder::new()
        .name("palmline raxu data".to_owned())
        .spawn(move || make(base, &build, &title_dir, &dir, previous.as_ref(), mode == Mode::Force));
    if let Err(e) = spawned {
        tracing::warn!("raxu data: not made: no thread ({e})");
    }
}

#[cfg(windows)]
fn background() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
    // SAFETY: this thread's own pseudo-handle; low CPU and disk priority.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
}

#[cfg(not(windows))]
fn background() {}

fn make(base: usize, build: &str, title_dir: &Path, dir: &Path, previous: Option<&Stamp>, forced: bool) {
    background();
    tracing::info!(
        "raxu data: the Raxu menu's lists are made once for this game build{} after the world is there; {MODE_VAR}=0 turns it off",
        if forced { " (again: force)" } else { "" }
    );
    wait_for_world(base);
    let t = Instant::now();
    let store = match read_store(base) {
        Ok(s) => s,
        Err(e) => return tracing::warn!("raxu data: not made: {e}"),
    };
    let mut kinds = [0usize; 8];
    for m in &store.models {
        kinds[usize::from(m.kind & 7)] += 1;
    }
    let kinds_text: Vec<String> = kinds.iter().enumerate().filter(|(_, n)| **n > 0).map(|(k, n)| format!("type {k}: {n}")).collect();
    let mandy = palmline_game::models::model_hash("cs_mandy");
    tracing::info!(
        "raxu data: {} models in the game's model store ({} slots taken, {} unreadable; {}; cs_mandy {}) read in {} ms",
        store.models.len(),
        store.taken,
        store.unreadable,
        kinds_text.join(", "),
        match store.models.iter().find(|m| m.key == mandy) {
            Some(m) => format!("is model {} of type {}", m.index, m.kind),
            None => "not among them".to_owned(),
        },
        t.elapsed().as_millis()
    );
    let t = Instant::now();
    let mut namer = Namer::new(store.models.iter().map(|m| m.key));
    for s in palmline_game::models::STORY_MODELS {
        namer.known(s.model);
    }
    for v in palmline_game::models::CHEAT_VEHICLES {
        if let Some(n) = v.name {
            namer.known(n);
        }
    }
    let mut read = Vec::new();
    for (file, most) in rd::SOURCES {
        let path = title_dir.join(file);
        let before = namer.names().len();
        match rd::walk_streams(&path, most, |b| namer.text(b)) {
            Ok(w) => read.push(format!("{file} ({} streams, {} MB, {} names)", w.streams, w.read >> 20, namer.names().len() - before)),
            Err(e) => read.push(format!("{file} (not read: {e})")),
        }
    }
    let names = namer.names().len();
    tracing::info!(
        "raxu data: {names} of {} models named from {} tokens ({} names tried) of {} in {:.1} s",
        store.models.len(),
        namer.tokens,
        namer.tried,
        read.join(", "),
        t.elapsed().as_secs_f32()
    );
    let names = namer.into_names();
    // The character page offers them from now on (its next reading).
    let story = story_only(store.models.iter().filter(|m| m.kind == rd::TYPE_PED).filter_map(|m| names.get(&m.key)).map(String::as_str));
    tracing::info!(
        "raxu data: the character page offers {} of the {} story characters (cs_) found from now on (children and placeholders left out)",
        offered(&story),
        story.len()
    );
    *MADE.lock().unwrap_or_else(PoisonError::into_inner) = Some(story);
    let files = rd::make_files(&store.models, &names);
    let mut wrote = Vec::new();
    let mut said = Vec::new();
    for f in &files {
        let exists = dir.join(f.file).exists();
        if !Stamp::may_write(previous, f.file, exists) {
            tracing::info!("raxu data: {} is left as it is: it was not made here (delete it to have it made)", dir.join(f.file).display());
            continue;
        }
        match rd::write_atomic(dir, f.file, &f.text) {
            Ok(()) => {
                wrote.push(f.file.to_owned());
                said.push(format!("{} {}", f.file, f.rows));
            }
            Err(e) => tracing::warn!("raxu data: {} not written ({e})", dir.join(f.file).display()),
        }
    }
    // A list made before that has no rows now goes, so no old one stays.
    for old in previous.map_or(&[][..], |s| s.files.as_slice()) {
        if !wrote.contains(old) && rd::FILES.contains(&old.as_str()) {
            let _ = std::fs::remove_file(dir.join(old));
        }
    }
    let stamp = Stamp { version: rd::VERSION, build: build.to_owned(), files: wrote };
    if let Err(e) = rd::write_atomic(dir, rd::STAMP_FILE, &stamp.text()) {
        tracing::warn!("raxu data: the stamp is not written ({e}): the lists are made again next start");
    }
    let peds = store.models.iter().filter(|m| m.kind == rd::TYPE_PED).count();
    let story = names.values().filter(|n| n.starts_with("cs_")).count();
    tracing::info!(
        "raxu data: wrote {} to {}; {story} story characters (cs_) named, {} of {peds} ped models; the menu reads them at its next start",
        if said.is_empty() { "nothing".to_owned() } else { said.join(", ") },
        dir.display(),
        store.models.iter().filter(|m| m.kind == rd::TYPE_PED && names.contains_key(&m.key)).count()
    );
}

/// Until the player's ped has been there for [`SETTLE`] and the store
/// holds models.
fn wait_for_world(base: usize) {
    let peek = crate::trainer::peek;
    let mut there = Duration::ZERO;
    while there < SETTLE {
        std::thread::sleep(POLL);
        let player = peek(base + tc::PLAYER_PED_GLOBAL, 8).is_some_and(|p| p != 0);
        let models = peek(base + rd::MODEL_STORE_COUNT_GLOBAL, 4).is_some_and(|n| n > 0);
        there = if player && models { there + POLL } else { Duration::ZERO };
    }
}

/// The game's model store as read.
struct Store {
    models: Vec<Model>,
    /// Slots marked taken.
    taken: u32,
    /// Taken slots whose model could not be read.
    unreadable: u32,
}

/// Every model of the game's store: the slots whose bit is set in its
/// bitmap (`title_code::MODEL_SLOT`'s reading), as many as its count says,
/// each slot's model info read for its key, type and box.
fn read_store(base: usize) -> Result<Store, String> {
    let peek = crate::trainer::peek;
    let table = peek(base + tc::MODEL_SLOT_TABLE_GLOBAL, 8).filter(|&p| p != 0).ok_or("the model store is not there")? as usize;
    let bitmap = peek(base + tc::MODEL_SLOT_BITMAP_GLOBAL, 8).filter(|&p| p != 0).ok_or("the model store's bitmap is not there")? as usize;
    let stride = peek(base + tc::MODEL_SLOT_STRIDE_GLOBAL, 4).ok_or("the model store's stride cannot be read")? as usize;
    let count = peek(base + rd::MODEL_STORE_COUNT_GLOBAL, 4).ok_or("the model store's count cannot be read")? as u32;
    if !(8..=0x1000).contains(&stride) || !stride.is_multiple_of(8) {
        return Err(format!("the model store's stride is {stride} (8 to 4096 are read)"));
    }
    if count == 0 || count > rd::MODEL_INDEX_MOST {
        return Err(format!("the model store says {count} models"));
    }
    let mut store = Store { models: Vec::with_capacity(count as usize), taken: 0, unreadable: 0 };
    let mut bits = vec![0u8; 4096];
    let mut info = [0u8; rd::INFO_READ];
    let mut index = 0u32;
    'store: while store.taken < count && index <= rd::MODEL_INDEX_MOST {
        // The bitmap a page at a time; at its end byte by byte, until it ends.
        let n = if crate::trainer::peek_into(bitmap + (index >> 3) as usize, &mut bits) {
            bits.len()
        } else if crate::trainer::peek_into(bitmap + (index >> 3) as usize, &mut bits[..1]) {
            1
        } else {
            break;
        };
        for &byte in &bits[..n] {
            for bit in 0..8 {
                let i = index + bit;
                // No bit past the count is taken: the bitmap may end there.
                if store.taken >= count || i > rd::MODEL_INDEX_MOST {
                    break 'store;
                }
                if byte & (1 << bit) == 0 {
                    continue;
                }
                store.taken += 1;
                let model = peek(table + i as usize * stride, 8)
                    .filter(|&p| p != 0)
                    .and_then(|p| crate::trainer::peek_into(p as usize, &mut info).then(|| rd::model_of(i, &info)))
                    .flatten();
                match model {
                    Some(m) => store.models.push(m),
                    None => store.unreadable += 1,
                }
            }
            index += 8;
        }
    }
    if store.models.is_empty() {
        return Err("no model of the store could be read".to_owned());
    }
    Ok(store)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_reads_off_force_and_on() {
        assert_eq!(mode(None), Mode::On);
        assert_eq!(mode(Some("1")), Mode::On);
        assert_eq!(mode(Some(" 0 ")), Mode::Off);
        assert_eq!(mode(Some("OFF")), Mode::Off);
        assert_eq!(mode(Some("Force")), Mode::Force);
    }

    #[test]
    fn only_the_story_characters_once_each() {
        assert_eq!(story_only(["cs_wyman", "a_m_y_beach_01", "cs_bert", "cs_wyman", "crr_alligator", "player_story000_00"]), ["cs_bert", "cs_wyman"]);
    }

    #[test]
    fn the_folder_is_the_variable_s_else_the_cache_s() {
        let cache = Path::new("E:/cache");
        assert_eq!(folder(None, cache), Path::new("E:/cache").join("raxu-data"));
        assert_eq!(folder(Some("".into()), cache), Path::new("E:/cache").join("raxu-data"));
        assert_eq!(folder(Some("D:/lists".into()), cache), PathBuf::from("D:/lists"));
    }
}
