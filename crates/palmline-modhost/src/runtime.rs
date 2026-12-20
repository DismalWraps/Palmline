// SPDX-License-Identifier: GPL-3.0-or-later
//! The running side of the mod host: the ABI's host table (`PlmHostV1`,
//! version 1.0) for real, the mods it loaded, and the calls into them.
//!
//! [`Host`] loads an SDK mod's DLL (or, for tests, takes its entry
//! function), calls its `palmline_mod_v1` with the table and a handle of
//! its own, and keeps what the mod registered: actions, event callbacks,
//! queued tasks. The game thread drives it: [`Host::tick`] once per in-game
//! frame runs the queued tasks and the tick callbacks, [`Host::fire`] sends
//! the other events, [`Host::run_action`] runs an action (a hotkey slot).
//!
//! What it guards against, since native mods run in the game's process and
//! cannot be isolated:
//!
//! - **Panics at the boundary.** Every entry of the host table runs inside
//!   `catch_unwind`: a fault of the host's own never unwinds into a mod.
//!   A mod's own panics are the SDK's to catch; it reports them with
//!   `report_fault`, and the host then turns the mod off for the session
//!   and puts it in quarantine ([`crate::quarantine`]) for the next start.
//! - **Slow callbacks.** Each call into a mod is timed. One over
//!   [`Config::slow`] is logged (the first few of each mod); one over
//!   [`Config::hang`] turns the mod off and quarantines it.
//! - **Hangs.** The watchdog ([`Host::start_watchdog`]) looks at the call in
//!   progress from its own thread. A call past [`Config::hang`] is logged and
//!   the mod quarantined while it still runs, so if the game has to be ended
//!   the next start leaves the mod out. The game thread is never interrupted.
//! - **Crashes.** [`Host::crashed_at`], for the process's crash filter, puts
//!   the mod whose code faulted, or whose callback was running, in
//!   quarantine.
//! - **Threads.** Game calls (`cmd_call` and the like) answer only inside a
//!   callback the host runs on the game thread; elsewhere they return
//!   `PLM_E_WRONG_THREAD`, as the ABI says.
//!
//! Drawing (1.2): a mod's `draw` in a game-thread callback hands its shapes
//! over, checked ([`crate::draw`]); after the tick callbacks [`Host::tick`]
//! gives the shapes of every mod that drew at this tick or the one before to
//! [`Config::draw`], in load order, and an empty list once none does (a mod
//! that stops sending, that is turned off or unloaded is taken away within
//! two ticks). Nothing is called while no mod draws.
//!
//! The game API of v1.0 here is `cmd_call` over the commands the caller
//! verified against the image ([`Config::commands`]), `player_ped`,
//! `entity_position` and `entity_set_position` through the commands
//! [`Config::roles`] names, and `key_down` through the caller's key state.
//! The game's entity handles are 16 bytes, the ABI's 8 (a slot and a
//! generation), so the host keeps a small table between them
//! ([`Entities`]).
//!
//! Other threads reach a running host through a [`Remote`]: the mods'
//! state for the menu, actions and events queued for the next tick, and
//! the crash filter's question whose fault a crash was.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use palmline_core::moddraw::{Layer, Placed};
use palmline_mod_abi as abi;
use palmline_mod_abi::{PlmDrawCmd, PlmEntity, PlmEventData, PlmHostV1, PlmModEntryV1, PlmModHandle, PlmModV1, PlmResult, PlmVec3};

use crate::quarantine;

/// Largest setting value or stored value, in bytes.
pub const MAX_VALUE_BYTES: usize = 1 << 20;
/// How many slow calls of one mod are logged before the host stops saying so.
const SLOW_SAID: u32 = 5;
/// How many game entities the host names at once; past it the oldest name
/// is given to the next one.
pub const ENTITY_SLOTS: usize = 256;
/// How many actions and events wait for the next tick at most; more are
/// refused (the game does not tick: a loading screen, a pause).
pub const PENDING_MAX: usize = 32;

/// A log level, as the ABI numbers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl Level {
    fn from_code(code: i32) -> Level {
        match code {
            abi::PLM_LOG_ERROR => Level::Error,
            abi::PLM_LOG_WARN => Level::Warn,
            abi::PLM_LOG_INFO => Level::Info,
            abi::PLM_LOG_DEBUG => Level::Debug,
            _ => Level::Trace,
        }
    }
}

/// Where the host's and the mods' lines go: the mod's id (empty for the
/// host's own lines), the level, the text.
pub type LogFn = Arc<dyn Fn(&str, Level, &str) + Send + Sync>;

/// How the host is set up.
#[derive(Clone)]
pub struct Config {
    pub palmline_version: String,
    /// BLAKE3 of the game executable; all zero when unknown.
    pub game_blake3: [u8; 32],
    /// The script commands checked against the image: hash and address.
    /// Empty: no game API, and the table's `PLM_HOST_GAME_API` flag is clear.
    pub commands: Vec<(u64, usize)>,
    /// Which of [`Config::commands`] the host's own entries call.
    pub roles: Roles,
    /// Whether a key (virtual-key code) is down, from the host's input.
    pub key_down: Option<fn(u32) -> bool>,
    /// A message for the game's own notice (who from, the text, the game's
    /// picture hash): queued by the caller, an ABI result.
    pub phone_message: Option<fn(&str, &str, Option<u64>) -> abi::PlmResult>,
    /// Where the mods' shapes go after each tick that has any, and an empty
    /// list once none has ([`Host::tick`]). `None`: nothing can be drawn,
    /// and `draw` answers `PLM_E_UNSUPPORTED`.
    pub draw: Option<fn(Layer)>,
    /// A vehicle's wheels as the title holds them (ABI 1.3 `vehicle_wheels`):
    /// the game's two-slot handle in, `Err(PLM_E_GONE)` when it names no
    /// vehicle now. Called on the game thread inside a mod's callback.
    /// `None`: not verified on this build (`PLM_E_UNSUPPORTED`).
    pub vehicle_wheels: Option<fn([u64; 2]) -> Result<[abi::PlmWheel; abi::PLM_WHEELS_MAX], abi::PlmResult>>,
    /// A vehicle's gear as its gearbox holds it (ABI 1.4 `vehicle_gears`):
    /// the game's two-slot handle in, `gear`, `next` and `gears` of
    /// [`abi::PlmGears`] out (its `size` is the host's), `Err(PLM_E_GONE)`
    /// when it names no vehicle now. On the game thread inside a mod's
    /// callback. `None`: not verified on this build (`PLM_E_UNSUPPORTED`).
    pub vehicle_gears: Option<fn([u64; 2]) -> Result<abi::PlmGears, abi::PlmResult>>,
    /// Whether a menu of Palmline's is open over the game (ABI 1.3
    /// `hud_hidden`, `PLM_HUD_MENU`).
    pub menu_open: Option<fn() -> bool>,
    /// A call into a mod longer than this is logged.
    pub slow: Duration,
    /// A call into a mod longer than this turns it off and quarantines it.
    pub hang: Duration,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            palmline_version: String::new(),
            game_blake3: [0; 32],
            commands: Vec::new(),
            roles: Roles::default(),
            key_down: None,
            phone_message: None,
            draw: None,
            vehicle_wheels: None,
            vehicle_gears: None,
            menu_open: None,
            slow: Duration::from_millis(2),
            hang: Duration::from_secs(5),
        }
    }
}

/// The hashes of the commands behind the host's own entries. A role whose
/// hash is not among [`Config::commands`] is as none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Roles {
    /// `() -> handle`: the local player's ped, its 16-byte handle in two
    /// result slots, both zero while there is none. It also tells the host
    /// that the game is ready (`PLM_EVENT_GAME_READY`).
    pub player_ped: Option<u64>,
    /// `(handle, bool) -> vec3`: an entity's position, `x, y` in the first
    /// result slot and `z` in the second; the flag passed is false.
    pub entity_coords: Option<u64>,
    /// `(handle, vec3, bool, bool, bool, f32)`: moves an entity, the place
    /// `x, y` in the third argument slot and `z` in the fourth; the flags
    /// and the float passed are zero.
    pub entity_set_coords: Option<u64>,
}

/// The game's 16-byte entity handles behind the ABI's 8-byte ones
/// (`PlmEntity`): the slot + 1 in the low 32 bits, the slot's generation in
/// the high 32. A handle seen again gets the name it had; past
/// [`ENTITY_SLOTS`] the oldest slot is given anew with its generation
/// raised, so a mod still holding the old name gets `PLM_E_GONE`, never
/// another entity.
#[derive(Debug, Default)]
pub struct Entities {
    slots: Vec<([u64; 2], u32)>,
    /// The slot given anew next once all are taken.
    next: usize,
}

impl Entities {
    /// The name of a game handle, given now if it has none.
    pub fn name(&mut self, handle: [u64; 2]) -> PlmEntity {
        let id = |slot: usize, generation: u32| (slot as u64 + 1) | (u64::from(generation) << 32);
        if let Some(slot) = self.slots.iter().position(|s| s.0 == handle) {
            return id(slot, self.slots[slot].1);
        }
        if self.slots.len() < ENTITY_SLOTS {
            self.slots.push((handle, 1));
            return id(self.slots.len() - 1, 1);
        }
        let slot = self.next;
        self.next = (self.next + 1) % ENTITY_SLOTS;
        let generation = self.slots[slot].1.checked_add(1).unwrap_or(1);
        self.slots[slot] = (handle, generation);
        id(slot, generation)
    }

    /// The game handle a name stands for; `None` for no entity, a name never
    /// given, or one whose slot was given anew since.
    pub fn handle(&self, entity: PlmEntity) -> Option<[u64; 2]> {
        let slot = (entity as u32 as usize).checked_sub(1)?;
        let (handle, generation) = *self.slots.get(slot)?;
        (generation == (entity >> 32) as u32).then_some(handle)
    }
}

/// What waits for the next tick.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Action { mod_id: String, action: String },
    Event { event: u32, a: u64, b: u64 },
}

/// Where a mod lies and what it is, for loading it.
#[derive(Debug, Clone)]
pub struct Spec {
    /// The manifest's id.
    pub id: String,
    /// The manifest's version.
    pub version: String,
    /// The mod's folder (`mods\<id>\`): its `settings.toml` and `store\`.
    pub dir: PathBuf,
    /// The mods folder it lies in, whose `quarantine.toml` holds it after a fault.
    pub mods_folder: PathBuf,
    /// The entry DLL.
    pub entry: PathBuf,
    /// The entry DLL's SHA-256, written into a quarantine entry.
    pub sha256: String,
}

/// What a mod is, for its quarantine and its log lines; shared with the
/// watchdog.
#[derive(Debug)]
struct Meta {
    id: String,
    mods_folder: PathBuf,
    sha256: String,
}

/// An action a mod registered.
#[derive(Clone, Copy)]
struct Action {
    run: unsafe extern "C" fn(*mut c_void),
    user: usize,
}

/// One loaded mod, behind the handle it was given. Boxed: its address is
/// the handle and does not move.
struct ModCtx {
    meta: Arc<Meta>,
    version: String,
    dir: PathBuf,
    shared: Arc<Shared>,
    /// Faulted, declined, unloaded: nothing of it is called again.
    off: AtomicBool,
    /// Why it is off, for the menu.
    off_reason: Mutex<Option<String>>,
    /// While its entry runs: registrations are taken from any thread then.
    starting: AtomicBool,
    actions: Mutex<Vec<(String, String, Action)>>,
    events: Mutex<Vec<(u32, unsafe extern "C" fn(*mut c_void, *const PlmEventData), usize)>>,
    tasks: Mutex<Vec<(unsafe extern "C" fn(*mut c_void), usize)>>,
    settings: Mutex<Option<toml::Table>>,
    unload: Mutex<Option<(unsafe extern "C" fn(*mut c_void), usize)>>,
    /// The mod's module in memory: base and size, to name it in a crash.
    module: Option<(usize, usize)>,
    slow_said: AtomicU32,
    /// The shapes it drew last ([`PlmHostV1::draw`]) and the host's frame then.
    drawn: Mutex<Option<(u64, Arc<Vec<Placed>>)>>,
    /// Refused lists already said in the log.
    draw_said: AtomicU32,
}

/// The call into a mod in progress, for the watchdog.
struct Busy {
    meta: Arc<Meta>,
    what: &'static str,
    since: Instant,
    /// The thread it runs on ([`thread_key`]).
    thread: usize,
    /// The watchdog already said so.
    flagged: bool,
}

/// What the table's entries reach through a handle.
struct Shared {
    config: Config,
    log: LogFn,
    commands: HashMap<u64, usize>,
    /// The handlers of [`Config::roles`] that are among the commands.
    player_ped: Option<usize>,
    entity_coords: Option<usize>,
    entity_set_coords: Option<usize>,
    entities: Mutex<Entities>,
    busy: Mutex<Option<Busy>>,
    /// Actions and events for the next tick, from any thread.
    pending: Mutex<Vec<Pending>>,
    /// The host's in-game frame, for the mods' draw lists.
    frame: std::sync::atomic::AtomicU64,
    /// What the HUD's commands gave this frame ([`crate::hud`]).
    hud: Mutex<crate::hud::Cache>,
}

impl Shared {
    fn say(&self, id: &str, level: Level, text: &str) {
        (self.log)(id, level, text);
    }

    /// Turns the mod off for the session and holds it at the next start.
    fn quarantine(&self, meta: &Meta, reason: &str) {
        let entry = quarantine::Entry { id: meta.id.clone(), sha256: meta.sha256.clone(), reason: reason.to_owned() };
        match quarantine::add(&meta.mods_folder, entry) {
            Ok(()) => self.say(&meta.id, Level::Error, &format!("{reason}: quarantined, it does not load at the next start until let again")),
            Err(e) => self.say(&meta.id, Level::Error, &format!("{reason}; its quarantine could not be written: {e}")),
        }
    }
}

thread_local! {
    /// On this thread a callback the host runs on the game thread is in
    /// progress: game calls are allowed.
    static GAME_CALLBACK: Cell<bool> = const { Cell::new(false) };
    /// Its address names the thread ([`thread_key`]).
    static THREAD_KEY: u8 = const { 0 };
}

/// A number for the calling thread, different from every other live
/// thread's: the address of its own copy of a thread-local. Read in a crash
/// filter too, on the faulting thread, which needs no lock or allocation.
fn thread_key() -> usize {
    THREAD_KEY.with(|k| k as *const u8 as usize)
}

/// The table, with the version string it points to. The pointers in it
/// are to `version`, owned beside it, and to functions.
struct Table {
    table: Box<PlmHostV1>,
    _version: Box<str>,
}

/// A mod as the menu lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModStatus {
    pub id: String,
    pub version: String,
    /// `None` while it runs; why it is off otherwise.
    pub off: Option<String>,
}

/// An action as the menu and the hotkey slots list it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionInfo {
    pub mod_id: String,
    pub id: String,
    pub label: String,
}

/// The host. See the module's description.
pub struct Host {
    shared: Arc<Shared>,
    table: Table,
    // Behind an Arc: a mod's handle is its context's address, which must
    // not move, and a [`Remote`] shares them.
    mods: Vec<Arc<ModCtx>>,
    frame: u64,
    last_tick: Option<Instant>,
    /// `PLM_EVENT_GAME_READY` was sent.
    ready: bool,
    /// The last tick gave [`Config::draw`] shapes.
    drew: bool,
}

/// What other threads may do with a running host without holding it: see
/// the mods' state, queue an action or an event for the next tick, and ask
/// whose fault a crash was. Made by [`Host::remote`] once the mods are
/// started; mods started after it are not in it.
#[derive(Clone)]
pub struct Remote {
    shared: Arc<Shared>,
    mods: Arc<[Arc<ModCtx>]>,
}

// SAFETY: the table's pointers are to functions and to the version string
// the host owns; the mods' state is behind mutexes and atomics. The calls
// into mods that must be on the game thread are the caller's to place
// there (the methods say which).
unsafe impl Send for Host {}

/// The context behind a handle.
///
/// # Safety
///
/// `handle` is one a [`Host`] gave, and that host lives.
unsafe fn ctx<'a>(handle: PlmModHandle) -> Option<&'a ModCtx> {
    // SAFETY: as the caller promises, a pointer to a boxed ModCtx.
    (!handle.is_null()).then(|| unsafe { &*handle.cast::<ModCtx>() })
}

/// A string the mod passed; `None` when it is not UTF-8 or the pointer is null.
///
/// # Safety
///
/// `ptr` points to `len` readable bytes, or `len` is 0.
unsafe fn text<'a>(ptr: *const c_char, len: usize) -> Option<&'a str> {
    if len == 0 {
        return Some("");
    }
    if ptr.is_null() {
        return None;
    }
    // SAFETY: as the caller promises.
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), len) }).ok()
}

/// A setting or storage key: 1 to 64 of `a-z 0-9 _ - .`, not starting with
/// a dot (a storage key is a file name in the mod's `store\`).
fn valid_key(key: &str) -> bool {
    (1..=64).contains(&key.len())
        && !key.starts_with('.')
        && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.'))
}

/// An action id: 1 to 64 of `a-z 0-9 _`.
fn valid_action_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Copies `value` into the mod's buffer: `PLM_E_TOO_SMALL` with the length
/// needed when it does not fit.
///
/// # Safety
///
/// `out` has room for `cap` bytes (or `cap` is 0); `out_len` is null or writable.
unsafe fn copy_out(value: &[u8], out: *mut u8, cap: usize, out_len: *mut usize) -> PlmResult {
    if out_len.is_null() {
        return abi::PLM_E_ARGS;
    }
    // SAFETY: as the caller promises.
    unsafe { *out_len = value.len() };
    if value.len() > cap {
        return abi::PLM_E_TOO_SMALL;
    }
    if !value.is_empty() {
        if out.is_null() {
            return abi::PLM_E_ARGS;
        }
        // SAFETY: `out` has room for `cap >= value.len()` bytes.
        unsafe { std::ptr::copy_nonoverlapping(value.as_ptr(), out, value.len()) };
    }
    abi::PLM_OK
}

/// Runs a table entry's body; a panic of the host's own becomes `fail`
/// rather than unwinding into the mod.
fn guarded<T>(fail: T, body: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(fail)
}

// ------------------------------------------------------------- settings

/// The setting's value as the ABI passes it: a string's text, any other
/// value as TOML writes it.
pub fn setting_text(v: &toml::Value) -> Option<String> {
    match v {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Integer(i) => Some(i.to_string()),
        toml::Value::Float(f) => Some(f.to_string()),
        toml::Value::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}

/// The value to keep for `text`: of the type the key had, when the text
/// reads as that type; a string otherwise.
fn setting_value(old: Option<&toml::Value>, text: &str) -> toml::Value {
    match old {
        Some(toml::Value::Integer(_)) => text.trim().parse().map(toml::Value::Integer).ok(),
        Some(toml::Value::Float(_)) => text.trim().parse().map(toml::Value::Float).ok().filter(|v: &toml::Value| v.as_float().is_some_and(f64::is_finite)),
        Some(toml::Value::Boolean(_)) => text.trim().parse().map(toml::Value::Boolean).ok(),
        _ => None,
    }
    .unwrap_or_else(|| toml::Value::String(text.to_owned()))
}

/// A TOML basic string.
fn toml_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `settings.toml` as written: one quoted key per line (a key may hold a
/// dot), scalar values only.
fn render_settings(t: &toml::Table) -> String {
    let mut out = String::from("# The mod's settings, written by Palmline (the mod, F1 > Mod settings) and the launcher.\n");
    for (k, v) in t {
        let value = match v {
            toml::Value::String(s) => toml_quoted(s),
            toml::Value::Integer(i) => i.to_string(),
            toml::Value::Float(f) if f.is_nan() => "nan".to_owned(),
            toml::Value::Float(f) if f.is_infinite() => if *f > 0.0 { "inf" } else { "-inf" }.to_owned(),
            toml::Value::Float(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{f:.1}"),
            toml::Value::Float(f) => f.to_string(),
            toml::Value::Boolean(b) => b.to_string(),
            _ => continue,
        };
        out.push_str(&format!("{} = {value}\n", toml_quoted(k)));
    }
    out
}

/// The settings file in a mod's folder.
const SETTINGS_FILE: &str = "settings.toml";

/// A mod's `settings.toml` (in its folder `dir`) as read; empty when it is
/// not there or does not read.
pub fn read_settings(dir: &Path) -> toml::Table {
    std::fs::read_to_string(dir.join(SETTINGS_FILE)).ok().and_then(|t| t.parse().ok()).unwrap_or_default()
}

fn write_settings(dir: &Path, t: &toml::Table) -> std::io::Result<()> {
    std::fs::create_dir_all(dir).and_then(|()| std::fs::write(dir.join(SETTINGS_FILE), render_settings(t)))
}

/// Sets one value in the `settings.toml` of a mod that does not run (the
/// rest of the file is kept). For a running one, [`Remote::set_setting`],
/// so that it reads the new value.
pub fn write_setting(dir: &Path, key: &str, value: toml::Value) -> std::io::Result<()> {
    let mut t = read_settings(dir);
    t.insert(key.to_owned(), value);
    write_settings(dir, &t)
}

impl ModCtx {
    fn say(&self, level: Level, text: &str) {
        self.shared.say(&self.meta.id, level, text);
    }

    /// Turns the mod off for the session; `quarantine`: and holds it at the next start.
    fn turn_off(&self, reason: &str, quarantine: bool) {
        if let Ok(mut why) = self.off_reason.lock()
            && why.is_none()
        {
            *why = Some(reason.to_owned());
        }
        if !self.off.swap(true, Ordering::AcqRel) {
            if quarantine {
                self.shared.quarantine(&self.meta, reason);
            } else {
                self.say(Level::Warn, &format!("{reason}: turned off for this session"));
            }
        }
    }

    /// The settings, read from `settings.toml` the first time.
    fn with_settings<T>(&self, f: impl FnOnce(&mut toml::Table) -> T) -> Option<T> {
        let mut guard = self.settings.lock().ok()?;
        let table = guard.get_or_insert_with(|| read_settings(&self.dir));
        Some(f(table))
    }

    /// Sets one setting, as the mod reads it, and writes `settings.toml`.
    fn put_setting(&self, key: &str, value: toml::Value) -> Option<std::io::Result<()>> {
        self.with_settings(|t| {
            t.insert(key.to_owned(), value);
            write_settings(&self.dir, t)
        })
    }

    fn store_path(&self, key: &str) -> PathBuf {
        self.dir.join("store").join(key)
    }

    /// Runs `f` as a call into the mod: on the game thread when `game`,
    /// timed, seen by the watchdog. Nothing when the mod is off.
    fn call(&self, what: &'static str, game: bool, f: impl FnOnce()) {
        if self.off.load(Ordering::Acquire) {
            return;
        }
        let since = Instant::now();
        if let Ok(mut busy) = self.shared.busy.lock() {
            *busy = Some(Busy { meta: self.meta.clone(), what, since, thread: thread_key(), flagged: false });
        }
        let before = GAME_CALLBACK.with(|g| g.replace(game || g.get()));
        f();
        GAME_CALLBACK.with(|g| g.set(before));
        if let Ok(mut busy) = self.shared.busy.lock() {
            *busy = None;
        }
        let took = since.elapsed();
        let config = &self.shared.config;
        if took > config.hang {
            self.turn_off(&format!("its {what} blocked the game for {:.1} s", took.as_secs_f64()), true);
        } else if took > config.slow {
            let n = self.slow_said.fetch_add(1, Ordering::Relaxed);
            if n < SLOW_SAID {
                let more = if n + 1 == SLOW_SAID { " (said no more for this mod)" } else { "" };
                self.say(Level::Warn, &format!("its {what} took {:.2} ms{more}", took.as_secs_f64() * 1000.0));
            }
        }
    }
}

// ------------------------------------------------------ the table's entries

unsafe extern "C" fn host_log(this: PlmModHandle, level: i32, ptr: *const c_char, len: usize) {
    guarded((), || {
        // SAFETY: the host's own handle; the mod's string.
        let (Some(m), line) = (unsafe { ctx(this) }, unsafe { text(ptr, len) }) else { return };
        let line = line.map_or_else(|| String::from_utf8_lossy(b"(not UTF-8)").into_owned(), str::to_owned);
        m.say(Level::from_code(level), &line);
    })
}

unsafe extern "C" fn host_report_fault(this: PlmModHandle, ptr: *const c_char, len: usize) {
    guarded((), || {
        // SAFETY: the host's own handle; the mod's string.
        let (Some(m), line) = (unsafe { ctx(this) }, unsafe { text(ptr, len) }) else { return };
        m.turn_off(&format!("it faulted: {}", line.unwrap_or("(not UTF-8)")), true);
    })
}

unsafe extern "C" fn host_setting_get(
    this: PlmModHandle,
    key: *const c_char,
    key_len: usize,
    out: *mut c_char,
    cap: usize,
    out_len: *mut usize,
) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle; the mod's string.
        let (Some(m), key) = (unsafe { ctx(this) }, unsafe { text(key, key_len) }) else { return abi::PLM_E_ARGS };
        let Some(key) = key.filter(|k| valid_key(k)) else { return abi::PLM_E_ARGS };
        match m.with_settings(|t| t.get(key).and_then(setting_text)) {
            // SAFETY: the mod's buffer and length.
            Some(Some(value)) => unsafe { copy_out(value.as_bytes(), out.cast(), cap, out_len) },
            Some(None) => abi::PLM_E_NOT_FOUND,
            None => abi::PLM_E_BUSY,
        }
    })
}

unsafe extern "C" fn host_setting_set(
    this: PlmModHandle,
    key: *const c_char,
    key_len: usize,
    value: *const c_char,
    value_len: usize,
) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle; the mod's strings.
        let (Some(m), key, value) = (unsafe { ctx(this) }, unsafe { text(key, key_len) }, unsafe { text(value, value_len) }) else {
            return abi::PLM_E_ARGS;
        };
        let (Some(key), Some(value)) = (key.filter(|k| valid_key(k)), value) else { return abi::PLM_E_ARGS };
        if value.len() > MAX_VALUE_BYTES {
            return abi::PLM_E_ARGS;
        }
        let Some(typed) = m.with_settings(|t| setting_value(t.get(key), value)) else { return abi::PLM_E_BUSY };
        let written = m.put_setting(key, typed);
        match written {
            Some(Ok(())) => abi::PLM_OK,
            Some(Err(e)) => {
                m.say(Level::Warn, &format!("settings.toml not written: {e}"));
                abi::PLM_E_BUSY
            }
            None => abi::PLM_E_BUSY,
        }
    })
}

unsafe extern "C" fn host_store_get(
    this: PlmModHandle,
    key: *const c_char,
    key_len: usize,
    out: *mut u8,
    cap: usize,
    out_len: *mut usize,
) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle; the mod's string.
        let (Some(m), key) = (unsafe { ctx(this) }, unsafe { text(key, key_len) }) else { return abi::PLM_E_ARGS };
        let Some(key) = key.filter(|k| valid_key(k)) else { return abi::PLM_E_ARGS };
        match std::fs::read(m.store_path(key)) {
            // SAFETY: the mod's buffer and length.
            Ok(data) => unsafe { copy_out(&data, out, cap, out_len) },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => abi::PLM_E_NOT_FOUND,
            Err(_) => abi::PLM_E_BUSY,
        }
    })
}

unsafe extern "C" fn host_store_put(this: PlmModHandle, key: *const c_char, key_len: usize, data: *const u8, len: usize) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle; the mod's string.
        let (Some(m), key) = (unsafe { ctx(this) }, unsafe { text(key, key_len) }) else { return abi::PLM_E_ARGS };
        let Some(key) = key.filter(|k| valid_key(k)) else { return abi::PLM_E_ARGS };
        if len > MAX_VALUE_BYTES || (len > 0 && data.is_null()) {
            return abi::PLM_E_ARGS;
        }
        let bytes: &[u8] = if len == 0 {
            &[]
        } else {
            // SAFETY: the mod's buffer of `len` bytes.
            unsafe { std::slice::from_raw_parts(data, len) }
        };
        let path = m.store_path(key);
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, bytes));
        match written {
            Ok(()) => abi::PLM_OK,
            Err(e) => {
                m.say(Level::Warn, &format!("store {key} not written: {e}"));
                abi::PLM_E_BUSY
            }
        }
    })
}

unsafe extern "C" fn host_store_remove(this: PlmModHandle, key: *const c_char, key_len: usize) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle; the mod's string.
        let (Some(m), key) = (unsafe { ctx(this) }, unsafe { text(key, key_len) }) else { return abi::PLM_E_ARGS };
        let Some(key) = key.filter(|k| valid_key(k)) else { return abi::PLM_E_ARGS };
        match std::fs::remove_file(m.store_path(key)) {
            Ok(()) => abi::PLM_OK,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => abi::PLM_E_NOT_FOUND,
            Err(_) => abi::PLM_E_BUSY,
        }
    })
}

/// Whether a mod may register now: during its entry, or on the game thread
/// in a callback.
fn may_register(m: &ModCtx) -> bool {
    m.starting.load(Ordering::Acquire) || GAME_CALLBACK.with(Cell::get)
}

unsafe extern "C" fn host_action_register(
    this: PlmModHandle,
    id: *const c_char,
    id_len: usize,
    label: *const c_char,
    label_len: usize,
    func: abi::PlmActionFn,
    user: *mut c_void,
) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle; the mod's strings.
        let (Some(m), id, label) = (unsafe { ctx(this) }, unsafe { text(id, id_len) }, unsafe { text(label, label_len) }) else {
            return abi::PLM_E_ARGS;
        };
        let (Some(id), Some(label), Some(run)) = (id, label, func) else { return abi::PLM_E_ARGS };
        if !valid_action_id(id) || label.is_empty() || label.len() > 100 {
            return abi::PLM_E_ARGS;
        }
        if !may_register(m) {
            return abi::PLM_E_WRONG_THREAD;
        }
        let Ok(mut actions) = m.actions.lock() else { return abi::PLM_E_BUSY };
        if actions.iter().any(|(a, _, _)| a == id) {
            return abi::PLM_E_ARGS;
        }
        actions.push((id.to_owned(), label.to_owned(), Action { run, user: user as usize }));
        abi::PLM_OK
    })
}

unsafe extern "C" fn host_subscribe(this: PlmModHandle, event: u32, func: abi::PlmEventFn, user: *mut c_void) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle.
        let Some(m) = (unsafe { ctx(this) }) else { return abi::PLM_E_ARGS };
        let Some(run) = func else { return abi::PLM_E_ARGS };
        if !(abi::PLM_EVENT_TICK..=abi::PLM_EVENT_CUTSCENE_END).contains(&event) {
            return abi::PLM_E_UNSUPPORTED;
        }
        if !may_register(m) {
            return abi::PLM_E_WRONG_THREAD;
        }
        let Ok(mut events) = m.events.lock() else { return abi::PLM_E_BUSY };
        events.push((event, run, user as usize));
        abi::PLM_OK
    })
}

unsafe extern "C" fn host_queue(this: PlmModHandle, func: abi::PlmTaskFn, user: *mut c_void) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle.
        let Some(m) = (unsafe { ctx(this) }) else { return abi::PLM_E_ARGS };
        let Some(run) = func else { return abi::PLM_E_ARGS };
        let Ok(mut tasks) = m.tasks.lock() else { return abi::PLM_E_BUSY };
        tasks.push((run, user as usize));
        abi::PLM_OK
    })
}

/// The checks of every game call: the game API, then the thread.
fn game_call(m: &ModCtx) -> Result<(), PlmResult> {
    if m.shared.commands.is_empty() {
        return Err(abi::PLM_E_UNSUPPORTED);
    }
    if !GAME_CALLBACK.with(Cell::get) {
        return Err(abi::PLM_E_WRONG_THREAD);
    }
    Ok(())
}

unsafe extern "C" fn host_cmd_call(this: PlmModHandle, hash: u64, args: *const u64, n_args: usize, out: *mut u64, n_out: usize) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle.
        let Some(m) = (unsafe { ctx(this) }) else { return abi::PLM_E_ARGS };
        if let Err(code) = game_call(m) {
            return code;
        }
        if n_args > abi::CMD_MAX_ARGS || n_out > abi::CMD_MAX_RESULTS || (n_args > 0 && args.is_null()) || (n_out > 0 && out.is_null()) {
            return abi::PLM_E_ARGS;
        }
        let Some(&handler) = m.shared.commands.get(&hash) else { return abi::PLM_E_UNSUPPORTED };
        let args: &[u64] = if n_args == 0 {
            &[]
        } else {
            // SAFETY: the mod's buffer of `n_args` values.
            unsafe { std::slice::from_raw_parts(args, n_args) }
        };
        // SAFETY: a handler the caller checked against the image, called on
        // the game thread inside a callback; the arguments are the mod's
        // to get right, as for the title's own scripts.
        match unsafe { crate::command::call(handler, args, n_out) } {
            Ok(results) => {
                // SAFETY: the mod's buffer of `n_out` values.
                unsafe { std::ptr::copy_nonoverlapping(results.as_ptr(), out, n_out) };
                abi::PLM_OK
            }
            Err(_) => abi::PLM_E_ARGS,
        }
    })
}

unsafe extern "C" fn host_vehicle_wheels(this: PlmModHandle, vehicle: *const u64, out: *mut abi::PlmWheels) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle.
        let Some(m) = (unsafe { ctx(this) }) else { return abi::PLM_E_ARGS };
        if let Err(code) = game_call(m) {
            return code;
        }
        let Some(read) = m.shared.config.vehicle_wheels else { return abi::PLM_E_UNSUPPORTED };
        if vehicle.is_null() || out.is_null() {
            return abi::PLM_E_ARGS;
        }
        // SAFETY: the mod's handle of two slots and its struct, whose size it gives first.
        let (handle, size) = unsafe { ([vehicle.read_unaligned(), vehicle.add(1).read_unaligned()], (*out).size as usize) };
        if size < size_of::<abi::PlmWheels>() {
            return abi::PLM_E_ARGS;
        }
        if handle == [0, 0] {
            return abi::PLM_E_GONE;
        }
        match read(handle) {
            Ok(wheels) => {
                // SAFETY: as above.
                unsafe {
                    (*out).count = abi::PLM_WHEELS_MAX as u32;
                    (*out).wheel = wheels;
                }
                abi::PLM_OK
            }
            Err(code) => code,
        }
    })
}

unsafe extern "C" fn host_vehicle_gears(this: PlmModHandle, vehicle: *const u64, out: *mut abi::PlmGears) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle.
        let Some(m) = (unsafe { ctx(this) }) else { return abi::PLM_E_ARGS };
        if let Err(code) = game_call(m) {
            return code;
        }
        let Some(read) = m.shared.config.vehicle_gears else { return abi::PLM_E_UNSUPPORTED };
        if vehicle.is_null() || out.is_null() {
            return abi::PLM_E_ARGS;
        }
        // SAFETY: the mod's handle of two slots and its struct, whose size it gives first.
        let (handle, size) = unsafe { ([vehicle.read_unaligned(), vehicle.add(1).read_unaligned()], (*out).size) };
        if (size as usize) < size_of::<abi::PlmGears>() {
            return abi::PLM_E_ARGS;
        }
        if handle == [0, 0] {
            return abi::PLM_E_GONE;
        }
        match read(handle) {
            Ok(gears) => {
                // SAFETY: as above; the mod's size stays.
                unsafe {
                    (*out).gear = gears.gear;
                    (*out).next = gears.next;
                    (*out).gears = gears.gears;
                }
                abi::PLM_OK
            }
            Err(code) => code,
        }
    })
}

unsafe extern "C" fn host_hud_hidden(this: PlmModHandle, out: *mut u32) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle.
        let Some(m) = (unsafe { ctx(this) }) else { return abi::PLM_E_ARGS };
        if !GAME_CALLBACK.with(Cell::get) {
            return abi::PLM_E_WRONG_THREAD;
        }
        if out.is_null() {
            return abi::PLM_E_ARGS;
        }
        let commands = &m.shared.commands;
        let mut ask = |hash: u64| {
            let handler = *commands.get(&hash)?;
            // SAFETY: a handler the image proves, of a command without
            // arguments that answers in its first slot; on the game thread
            // inside a callback.
            unsafe { crate::command::call(handler, &[], 1) }.ok().map(|r| r[0])
        };
        let frame = m.shared.frame.load(Ordering::Acquire);
        let Ok(mut cache) = m.shared.hud.lock() else { return abi::PLM_E_BUSY };
        let mut bits = cache.at(frame, &mut ask);
        drop(cache);
        if m.shared.config.menu_open.is_some_and(|open| open()) {
            bits |= abi::PLM_HUD_MENU;
        }
        // SAFETY: the mod's output.
        unsafe { out.write_unaligned(bits) };
        abi::PLM_OK
    })
}

/// The player's ped as the game names it: `None` while there is none.
///
/// # Safety
///
/// `handler` is the verified `PLAYER_PED_ID` handler; called on the game
/// thread inside its tick.
unsafe fn player_ped_handle(handler: usize) -> Option<[u64; 2]> {
    // SAFETY: as the caller promises; no arguments, two result slots.
    let r = unsafe { crate::command::call(handler, &[], 2) }.ok()?;
    let handle = [r[0], r[1]];
    (handle != [0, 0]).then_some(handle)
}

unsafe extern "C" fn host_player_ped(this: PlmModHandle, out: *mut PlmEntity) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle.
        let Some(m) = (unsafe { ctx(this) }) else { return abi::PLM_E_ARGS };
        if let Err(code) = game_call(m) {
            return code;
        }
        let Some(handler) = m.shared.player_ped else { return abi::PLM_E_UNSUPPORTED };
        if out.is_null() {
            return abi::PLM_E_ARGS;
        }
        // SAFETY: the verified handler, on the game thread in a callback.
        let Some(handle) = (unsafe { player_ped_handle(handler) }) else { return abi::PLM_E_GONE };
        let Ok(mut entities) = m.shared.entities.lock() else { return abi::PLM_E_BUSY };
        // SAFETY: the mod's out pointer.
        unsafe { *out = entities.name(handle) };
        abi::PLM_OK
    })
}

unsafe extern "C" fn host_entity_position(this: PlmModHandle, entity: PlmEntity, out: *mut PlmVec3) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle.
        let Some(m) = (unsafe { ctx(this) }) else { return abi::PLM_E_ARGS };
        if let Err(code) = game_call(m) {
            return code;
        }
        let Some(handler) = m.shared.entity_coords else { return abi::PLM_E_UNSUPPORTED };
        if out.is_null() {
            return abi::PLM_E_ARGS;
        }
        let Some(handle) = m.shared.entities.lock().ok().and_then(|e| e.handle(entity)) else { return abi::PLM_E_GONE };
        // SAFETY: the verified handler, on the game thread in a callback;
        // the handle in two slots, then the flag (false).
        match unsafe { crate::command::call(handler, &[handle[0], handle[1], 0], 2) } {
            Ok(r) => {
                let [x, y, z] = crate::command::vec3(&r[..2]);
                // SAFETY: the mod's out pointer.
                unsafe { *out = PlmVec3 { x, y, z } };
                abi::PLM_OK
            }
            Err(_) => abi::PLM_E_ARGS,
        }
    })
}

unsafe extern "C" fn host_entity_set_position(this: PlmModHandle, entity: PlmEntity, pos: *const PlmVec3) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle.
        let Some(m) = (unsafe { ctx(this) }) else { return abi::PLM_E_ARGS };
        if let Err(code) = game_call(m) {
            return code;
        }
        let Some(handler) = m.shared.entity_set_coords else { return abi::PLM_E_UNSUPPORTED };
        if pos.is_null() {
            return abi::PLM_E_ARGS;
        }
        // SAFETY: the mod's pointer to a position.
        let PlmVec3 { x, y, z } = unsafe { *pos };
        if !(x.is_finite() && y.is_finite() && z.is_finite()) {
            return abi::PLM_E_ARGS;
        }
        let Some(handle) = m.shared.entities.lock().ok().and_then(|e| e.handle(entity)) else { return abi::PLM_E_GONE };
        let [xy, z] = crate::command::vec_slots([x, y, z]);
        // SAFETY: the verified handler, on the game thread in a callback;
        // the handle in two slots, the place in two, three flags and a
        // float, all zero.
        match unsafe { crate::command::call(handler, &[handle[0], handle[1], xy, z, 0, 0, 0, 0], 0) } {
            Ok(_) => abi::PLM_OK,
            Err(_) => abi::PLM_E_ARGS,
        }
    })
}

unsafe extern "C" fn host_key_down(this: PlmModHandle, vk: u32, out: *mut u8) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle.
        let Some(m) = (unsafe { ctx(this) }) else { return abi::PLM_E_ARGS };
        let Some(key_down) = m.shared.config.key_down else { return abi::PLM_E_UNSUPPORTED };
        if !GAME_CALLBACK.with(Cell::get) {
            return abi::PLM_E_WRONG_THREAD;
        }
        if out.is_null() {
            return abi::PLM_E_ARGS;
        }
        // SAFETY: the mod's out pointer.
        unsafe { *out = u8::from(key_down(vk)) };
        abi::PLM_OK
    })
}

unsafe extern "C" fn host_phone_message(
    this: PlmModHandle,
    from: *const c_char,
    from_len: usize,
    body: *const c_char,
    body_len: usize,
    picture: u64,
) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle.
        let Some(m) = (unsafe { ctx(this) }) else { return abi::PLM_E_ARGS };
        let Some(send) = m.shared.config.phone_message else { return abi::PLM_E_UNSUPPORTED };
        // SAFETY: the mod's strings, copied before this returns.
        let (Some(from), Some(body)) = (unsafe { text(from, from_len) }, unsafe { text(body, body_len) }) else {
            return abi::PLM_E_ARGS;
        };
        send(from, body, (picture != 0).then_some(picture))
    })
}

/// How many refused draw lists of one mod are said in the log.
const DRAW_SAID: u32 = 3;

unsafe extern "C" fn host_draw(this: PlmModHandle, cmds: *const PlmDrawCmd, n: usize, text: *const c_char, text_len: usize) -> PlmResult {
    guarded(abi::PLM_E_BUSY, || {
        // SAFETY: the host's own handle.
        let Some(m) = (unsafe { ctx(this) }) else { return abi::PLM_E_ARGS };
        if m.shared.config.draw.is_none() {
            return abi::PLM_E_UNSUPPORTED;
        }
        if !GAME_CALLBACK.with(Cell::get) {
            return abi::PLM_E_WRONG_THREAD;
        }
        if n > abi::PLM_DRAW_MAX_CMDS || text_len > abi::PLM_DRAW_MAX_TEXT {
            m.said_draw(&format!("{n} shapes and {text_len} bytes of text, more than a list may have"));
            return abi::PLM_E_ARGS;
        }
        if (n > 0 && cmds.is_null()) || (text_len > 0 && text.is_null()) {
            return abi::PLM_E_ARGS;
        }
        let cmds: &[PlmDrawCmd] = if n == 0 {
            &[]
        } else {
            // SAFETY: the mod's buffer of `n` commands (at most PLM_DRAW_MAX_CMDS).
            unsafe { std::slice::from_raw_parts(cmds, n) }
        };
        let text: &[u8] = if text_len == 0 {
            &[]
        } else {
            // SAFETY: the mod's buffer of `text_len` bytes (at most PLM_DRAW_MAX_TEXT).
            unsafe { std::slice::from_raw_parts(text.cast::<u8>(), text_len) }
        };
        match crate::draw::read(cmds, text) {
            Ok(shapes) => {
                let frame = m.shared.frame.load(Ordering::Acquire);
                let Ok(mut drawn) = m.drawn.lock() else { return abi::PLM_E_BUSY };
                *drawn = (!shapes.is_empty()).then(|| (frame, Arc::new(shapes)));
                abi::PLM_OK
            }
            Err(why) => {
                m.said_draw(&why.to_string());
                abi::PLM_E_ARGS
            }
        }
    })
}

impl ModCtx {
    /// A refused draw list, in the log the first few times.
    fn said_draw(&self, why: &str) {
        let n = self.draw_said.fetch_add(1, Ordering::Relaxed);
        if n < DRAW_SAID {
            let more = if n + 1 == DRAW_SAID { " (said no more for this mod)" } else { "" };
            self.say(Level::Warn, &format!("its draw list was refused: {why}{more}"));
        }
    }
}

// ------------------------------------------------------------------ loading

/// Loads a DLL and finds its entry. The module stays loaded for the
/// process's life: a mod's code may still be on a stack or in a
/// callback the game keeps.
#[cfg(windows)]
fn load_library(path: &Path) -> Result<(PlmModEntryV1, (usize, usize)), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: a NUL-terminated path. The altered search path finds the
    // mod's own DLLs beside it.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
    if module.is_null() {
        return Err(format!("{} not loaded: {}", path.display(), std::io::Error::last_os_error()));
    }
    // SAFETY: a module just loaded, and a NUL-terminated name.
    let entry = unsafe { GetProcAddress(module, abi::ENTRY_V1_C.as_ptr().cast()) };
    let Some(entry) = entry else { return Err(format!("{} does not export {}", path.display(), abi::ENTRY_V1)) };
    let base = module as usize;
    // SAFETY: a loaded module's headers are mapped and readable at its base.
    let size = unsafe {
        let pe = (base + 0x3C) as *const u32;
        ((base + pe.read_unaligned() as usize + 24 + 56) as *const u32).read_unaligned() as usize
    };
    // SAFETY: the export the ABI names has the entry's signature.
    Ok((unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, PlmModEntryV1>(entry) }, (base, size)))
}

#[cfg(not(windows))]
fn load_library(path: &Path) -> Result<(PlmModEntryV1, (usize, usize)), String> {
    Err(format!("{}: native mods are loaded on Windows only in this build", path.display()))
}

impl Host {
    /// A host with no mods yet.
    pub fn new(config: Config, log: LogFn) -> Host {
        let version: Box<str> = config.palmline_version.clone().into_boxed_str();
        let commands: HashMap<u64, usize> = config.commands.iter().copied().collect();
        let mut flags = 0;
        if !commands.is_empty() {
            flags |= abi::PLM_HOST_GAME_API;
        }
        let table = Box::new(PlmHostV1 {
            size: abi::HOST_V1_4_SIZE as u32,
            abi_major: abi::ABI_MAJOR,
            abi_minor: abi::ABI_MINOR,
            flags,
            reserved0: 0,
            palmline_version: version.as_ptr().cast(),
            palmline_version_len: version.len(),
            game_blake3: config.game_blake3,
            log: Some(host_log),
            report_fault: Some(host_report_fault),
            setting_get: Some(host_setting_get),
            setting_set: Some(host_setting_set),
            store_get: Some(host_store_get),
            store_put: Some(host_store_put),
            store_remove: Some(host_store_remove),
            action_register: Some(host_action_register),
            subscribe: Some(host_subscribe),
            queue: Some(host_queue),
            cmd_call: Some(host_cmd_call),
            player_ped: Some(host_player_ped),
            entity_position: Some(host_entity_position),
            entity_set_position: Some(host_entity_set_position),
            key_down: Some(host_key_down),
            phone_message: Some(host_phone_message),
            draw: Some(host_draw),
            vehicle_wheels: Some(host_vehicle_wheels),
            hud_hidden: Some(host_hud_hidden),
            vehicle_gears: Some(host_vehicle_gears),
        });
        let role = |hash: Option<u64>| hash.and_then(|h| commands.get(&h).copied());
        let (player_ped, entity_coords) = (role(config.roles.player_ped), role(config.roles.entity_coords));
        let entity_set_coords = role(config.roles.entity_set_coords);
        let shared = Arc::new(Shared {
            config,
            log,
            commands,
            player_ped,
            entity_coords,
            entity_set_coords,
            entities: Mutex::new(Entities::default()),
            busy: Mutex::new(None),
            pending: Mutex::new(Vec::new()),
            frame: std::sync::atomic::AtomicU64::new(0),
            hud: Mutex::new(crate::hud::Cache::default()),
        });
        Host {
            shared,
            table: Table { table, _version: version },
            mods: Vec::new(),
            frame: 0,
            last_tick: None,
            ready: false,
            drew: false,
        }
    }

    /// Loads the mod's DLL and starts it. Call on the game thread or before
    /// the title runs.
    pub fn load(&mut self, spec: &Spec) -> Result<(), String> {
        let (entry, module) = load_library(&spec.entry)?;
        self.start(spec, entry, Some(module))
    }

    /// Starts a mod from its entry function: what [`Host::load`] does after
    /// loading the DLL, and what tests use without one.
    pub fn start(&mut self, spec: &Spec, entry: PlmModEntryV1, module: Option<(usize, usize)>) -> Result<(), String> {
        let shared = self.shared.clone();
        let meta = Arc::new(Meta { id: spec.id.clone(), mods_folder: spec.mods_folder.clone(), sha256: spec.sha256.clone() });
        let ctx = Arc::new(ModCtx {
            meta,
            version: spec.version.clone(),
            dir: spec.dir.clone(),
            shared,
            off: AtomicBool::new(false),
            off_reason: Mutex::new(None),
            starting: AtomicBool::new(true),
            actions: Mutex::new(Vec::new()),
            events: Mutex::new(Vec::new()),
            tasks: Mutex::new(Vec::new()),
            settings: Mutex::new(None),
            unload: Mutex::new(None),
            module,
            slow_said: AtomicU32::new(0),
            drawn: Mutex::new(None),
            draw_said: AtomicU32::new(0),
        });
        let handle: PlmModHandle = Arc::as_ptr(&ctx).cast_mut().cast();
        let table: *const PlmHostV1 = &*self.table.table;
        let mut info: *const PlmModV1 = std::ptr::null();
        // SAFETY: the mod's entry, given our table and its handle, both
        // valid for as long as the host lives.
        ctx.call("start", false, || info = unsafe { entry(table, handle) });
        ctx.starting.store(false, Ordering::Release);
        let declined = |ctx: &ModCtx, why: String| {
            ctx.off.store(true, Ordering::Release);
            if let Ok(mut r) = ctx.off_reason.lock() {
                r.get_or_insert(why.clone());
            }
            why
        };
        if ctx.off.load(Ordering::Acquire) {
            let why = ctx.off_reason.lock().ok().and_then(|r| r.clone()).unwrap_or_else(|| "it faulted while starting".into());
            self.mods.push(ctx);
            return Err(why);
        }
        if info.is_null() {
            let why = declined(&ctx, "it declined to start".to_owned());
            self.mods.push(ctx);
            return Err(why);
        }
        // SAFETY: the mod's info, valid until its unload callback returns.
        let info = unsafe { *info };
        // SAFETY: the mod's strings in its info.
        let (id, version) = unsafe { (text(info.id, info.id_len), text(info.version, info.version_len)) };
        let problem = if info.abi_major != abi::ABI_MAJOR {
            Some(format!("it was built for ABI {}.{}, this host offers {}.{}", info.abi_major, info.abi_minor, abi::ABI_MAJOR, abi::ABI_MINOR))
        } else if info.abi_minor > abi::ABI_MINOR {
            Some(format!("it needs ABI {}.{}, this host offers {}.{}", info.abi_major, info.abi_minor, abi::ABI_MAJOR, abi::ABI_MINOR))
        } else if id != Some(spec.id.as_str()) {
            Some(format!("it calls itself {:?}, its manifest {:?}", id.unwrap_or("(not UTF-8)"), spec.id))
        } else {
            None
        };
        if let Some(why) = problem {
            let why = declined(&ctx, why);
            ctx.say(Level::Error, &format!("not started: {why}"));
            self.mods.push(ctx);
            return Err(why);
        }
        if let Some(run) = info.on_unload
            && let Ok(mut unload) = ctx.unload.lock()
        {
            *unload = Some((run, info.user as usize));
        }
        ctx.say(Level::Info, &format!("started ({})", version.unwrap_or("?")));
        self.mods.push(ctx);
        Ok(())
    }

    /// Once per in-game frame, on the game thread, inside the game's tick:
    /// `PLM_EVENT_GAME_READY` once, at the first tick with a player ped;
    /// then what other threads queued ([`Remote::queue_action`],
    /// [`Remote::queue_event`]) in the order they queued it; then the mods'
    /// queued tasks; then the tick callbacks, mod by mod in load order; then
    /// the mods' shapes to [`Config::draw`].
    pub fn tick(&mut self) {
        let now = Instant::now();
        let dt = self.last_tick.map_or(0.0, |t| now.duration_since(t).as_secs_f32());
        self.last_tick = Some(now);
        self.frame += 1;
        self.shared.frame.store(self.frame, Ordering::Release);
        if !self.ready
            && let Some(handler) = self.shared.player_ped
            // SAFETY: the verified handler, on the game thread in its tick
            // (this method's own condition).
            && unsafe { player_ped_handle(handler) }.is_some()
        {
            self.ready = true;
            self.shared.say("", Level::Info, &format!("the game is ready (a player ped at in-game frame {})", self.frame));
            self.send(abi::PLM_EVENT_GAME_READY, 0.0, 0, 0);
        }
        let pending = self.shared.pending.lock().map(|mut p| std::mem::take(&mut *p)).unwrap_or_default();
        for p in pending {
            match p {
                Pending::Action { mod_id, action } => match self.run_action(&mod_id, &action) {
                    Ok(()) => self.shared.say("", Level::Info, &format!("ran {mod_id}:{action}")),
                    Err(e) => self.shared.say("", Level::Warn, &format!("{mod_id}:{action} not run: {e}")),
                },
                Pending::Event { event, a, b } => self.send(event, 0.0, a, b),
            }
        }
        for m in &self.mods {
            let tasks = m.tasks.lock().map(|mut t| std::mem::take(&mut *t)).unwrap_or_default();
            for (run, user) in tasks {
                // SAFETY: the mod's task and its pointer, run once as it asked.
                m.call("queued task", true, || unsafe { run(user as *mut c_void) });
            }
        }
        self.send(abi::PLM_EVENT_TICK, dt, 0, 0);
        self.publish_drawn();
    }

    /// The shapes of the mods that run and drew at this tick or the one
    /// before, in load order, to [`Config::draw`]; an empty list once, when
    /// none did after some had. Nothing while no mod draws.
    fn publish_drawn(&mut self) {
        let Some(draw) = self.shared.config.draw else { return };
        let mut layer: Layer = Vec::new();
        for m in &self.mods {
            let Ok(mut drawn) = m.drawn.lock() else { continue };
            let fresh = drawn.as_ref().is_some_and(|(frame, _)| frame + 1 >= self.frame);
            if m.off.load(Ordering::Acquire) || !fresh {
                *drawn = None;
                continue;
            }
            if let Some((_, shapes)) = drawn.as_ref() {
                layer.extend(shapes.iter().cloned());
            }
        }
        if !layer.is_empty() || self.drew {
            self.drew = !layer.is_empty();
            draw(layer);
        }
    }

    /// A [`Remote`] over the mods started so far: call once they all are.
    pub fn remote(&self) -> Remote {
        Remote { shared: self.shared.clone(), mods: self.mods.iter().cloned().collect() }
    }

    /// Sends an event other than the tick, on the game thread.
    pub fn fire(&mut self, event: u32, a: u64, b: u64) {
        if event != abi::PLM_EVENT_TICK {
            self.send(event, 0.0, a, b);
        }
    }

    fn send(&self, event: u32, dt: f32, a: u64, b: u64) {
        let data = PlmEventData { size: std::mem::size_of::<PlmEventData>() as u32, event, frame: self.frame, dt, reserved: 0, a, b };
        let what = if event == abi::PLM_EVENT_TICK { "tick" } else { "event" };
        for m in &self.mods {
            // Copied out: a callback may subscribe again.
            let listeners: Vec<_> = m.events.lock().map(|e| e.iter().filter(|x| x.0 == event).copied().collect()).unwrap_or_default();
            for (_, run, user) in listeners {
                // SAFETY: the mod's callback and its pointer.
                m.call(what, true, || unsafe { run(user as *mut c_void, &data) });
            }
        }
    }

    /// Runs one action, on the game thread. An error says why not.
    pub fn run_action(&self, mod_id: &str, action: &str) -> Result<(), String> {
        let m = self.mods.iter().find(|m| m.meta.id == mod_id).ok_or_else(|| format!("no mod {mod_id} is loaded"))?;
        if m.off.load(Ordering::Acquire) {
            return Err(format!("{mod_id} is off"));
        }
        let found = m.actions.lock().ok().and_then(|a| a.iter().find(|(id, _, _)| id == action).map(|x| x.2));
        let Some(a) = found else { return Err(format!("{mod_id} has no action {action}")) };
        // SAFETY: the mod's action and its pointer.
        m.call("action", true, || unsafe { (a.run)(a.user as *mut c_void) });
        Ok(())
    }

    /// Every action of every mod that runs, in load order.
    pub fn actions(&self) -> Vec<ActionInfo> {
        actions_of(&self.mods)
    }

    /// The mods started, in load order, and whether each runs.
    pub fn mods(&self) -> Vec<ModStatus> {
        status_of(&self.mods)
    }

    /// Calls each running mod's unload callback, last loaded first. After
    /// it nothing of them is called again.
    pub fn unload_all(&mut self) {
        for m in self.mods.iter().rev() {
            let unload = m.unload.lock().ok().and_then(|mut u| u.take());
            if let Some((run, user)) = unload {
                // SAFETY: the mod's unload callback and its pointer, once.
                m.call("unload", true, || unsafe { run(user as *mut c_void) });
            }
            m.off.store(true, Ordering::Release);
            if let Ok(mut r) = m.off_reason.lock() {
                r.get_or_insert_with(|| "unloaded".into());
            }
        }
        // Their shapes go with them.
        if std::mem::take(&mut self.drew)
            && let Some(draw) = self.shared.config.draw
        {
            draw(Vec::new());
        }
    }

    /// For the process's crash filter, on the faulting thread: see
    /// [`Remote::crashed`], with the faulting address alone.
    pub fn crashed_at(&self, address: usize) -> Option<String> {
        crashed(&self.shared, &self.mods, &[address])
    }

    /// Starts the watchdog thread: every `every`, a call into a mod running
    /// longer than [`Config::hang`] is logged and the mod quarantined while
    /// it still runs. The thread ends with the host.
    pub fn start_watchdog(&self, every: Duration) -> std::io::Result<()> {
        let weak = Arc::downgrade(&self.shared);
        std::thread::Builder::new().name("palmline mod watchdog".into()).spawn(move || {
            while let Some(shared) = weak.upgrade() {
                let late = shared.busy.lock().ok().and_then(|mut busy| {
                    let b = busy.as_mut()?;
                    let took = b.since.elapsed();
                    (took > shared.config.hang && !std::mem::replace(&mut b.flagged, true)).then(|| (b.meta.clone(), b.what, took))
                });
                if let Some((meta, what, took)) = late {
                    shared.quarantine(&meta, &format!("its {what} has blocked the game for {:.1} s", took.as_secs_f64()));
                }
                drop(shared);
                std::thread::sleep(every);
            }
        })?;
        Ok(())
    }
}

fn actions_of(mods: &[Arc<ModCtx>]) -> Vec<ActionInfo> {
    mods.iter()
        .filter(|m| !m.off.load(Ordering::Acquire))
        .flat_map(|m| {
            let list = m.actions.lock().map(|a| a.iter().map(|(id, label, _)| (id.clone(), label.clone())).collect()).unwrap_or_else(|_| Vec::new());
            list.into_iter().map(|(id, label)| ActionInfo { mod_id: m.meta.id.clone(), id, label })
        })
        .collect()
}

fn status_of(mods: &[Arc<ModCtx>]) -> Vec<ModStatus> {
    mods.iter()
        .map(|m| ModStatus {
            id: m.meta.id.clone(),
            version: m.version.clone(),
            off: m.off.load(Ordering::Acquire).then(|| m.off_reason.lock().ok().and_then(|r| r.clone()).unwrap_or_else(|| "off".into())),
        })
        .collect()
}

/// Whose fault a crash was, on the faulting thread: the mod whose module
/// holds the first of `frames` (the faulting address, then the return
/// addresses up the stack) that lies in any mod's module; else the mod
/// whose callback this thread was running. That mod goes into quarantine.
/// Takes no lock that the faulting thread may hold.
fn crashed(shared: &Shared, mods: &[Arc<ModCtx>], frames: &[usize]) -> Option<String> {
    let at = frames.first().copied().unwrap_or(0);
    let in_module = |pc: usize, m: &ModCtx| m.module.is_some_and(|(base, size)| pc.wrapping_sub(base) < size);
    let found = frames.iter().enumerate().find_map(|(i, &pc)| mods.iter().find(|m| in_module(pc, m)).map(|m| (i, m)));
    let (meta, how) = match found {
        Some((0, m)) => (m.meta.clone(), "in its code".to_owned()),
        Some((_, m)) => (m.meta.clone(), "in a call from its code".to_owned()),
        None => {
            let busy = shared.busy.try_lock().ok()?;
            let b = busy.as_ref().filter(|b| b.thread == thread_key())?;
            (b.meta.clone(), format!("while its {} ran", b.what))
        }
    };
    shared.quarantine(&meta, &format!("the game crashed {how} (at {at:#x})"));
    Some(meta.id.clone())
}

impl Remote {
    /// The mods, in load order, and whether each runs.
    pub fn mods(&self) -> Vec<ModStatus> {
        status_of(&self.mods)
    }

    /// Every action of every mod that runs, in load order.
    pub fn actions(&self) -> Vec<ActionInfo> {
        actions_of(&self.mods)
    }

    fn push(&self, p: Pending) -> Result<(), String> {
        let mut pending = self.shared.pending.lock().map_err(|_| "the host's queue is broken".to_owned())?;
        if pending.len() >= PENDING_MAX {
            return Err(format!("{PENDING_MAX} already wait for the game's next tick"));
        }
        pending.push(p);
        Ok(())
    }

    /// From any thread: runs a mod's action at the next tick, on the game
    /// thread. An error says at once why it will not run (no such mod or
    /// action, the mod is off, too much waits already).
    pub fn queue_action(&self, mod_id: &str, action: &str) -> Result<(), String> {
        let m = self.mods.iter().find(|m| m.meta.id == mod_id).ok_or_else(|| format!("no mod {mod_id} runs"))?;
        if m.off.load(Ordering::Acquire) {
            return Err(format!("{mod_id} is off"));
        }
        let known = m.actions.lock().is_ok_and(|a| a.iter().any(|(id, _, _)| id == action));
        if !known {
            return Err(format!("{mod_id} has no action {action}"));
        }
        self.push(Pending::Action { mod_id: mod_id.to_owned(), action: action.to_owned() })
    }

    /// From any thread: sets a setting of a mod the host started, so that
    /// the mod reads the new value, and writes its `settings.toml`. An error
    /// when the host has no such mod (then [`write_setting`]) or the file is
    /// not written.
    pub fn set_setting(&self, mod_id: &str, key: &str, value: toml::Value) -> Result<(), String> {
        let m = self.mods.iter().find(|m| m.meta.id == mod_id).ok_or_else(|| format!("no mod {mod_id} was started"))?;
        if !valid_key(key) {
            return Err(format!("{key:?} is not a setting's key"));
        }
        match m.put_setting(key, value) {
            Some(Ok(())) => Ok(()),
            Some(Err(e)) => Err(format!("{SETTINGS_FILE} not written: {e}")),
            None => Err("its settings are not to be had".to_owned()),
        }
    }

    /// From any thread: sends an event at the next tick, on the game thread.
    /// The tick and the game's readiness are the host's own to send.
    pub fn queue_event(&self, event: u32, a: u64, b: u64) -> Result<(), String> {
        if matches!(event, abi::PLM_EVENT_TICK | abi::PLM_EVENT_GAME_READY)
            || !(abi::PLM_EVENT_TICK..=abi::PLM_EVENT_CUTSCENE_END).contains(&event)
        {
            return Err(format!("event {event} is not one to queue"));
        }
        self.push(Pending::Event { event, a, b })
    }

    /// For the process's crash filter, on the faulting thread: `frames` are
    /// the faulting address and then the stack's return addresses. The mod
    /// whose code holds the first of them that lies in a mod, or else whose
    /// callback this thread was running, goes into quarantine; its id.
    pub fn crashed(&self, frames: &[usize]) -> Option<String> {
        crashed(&self.shared, &self.mods, frames)
    }
}

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;
