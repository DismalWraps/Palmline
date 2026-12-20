// SPDX-License-Identifier: GPL-3.0-or-later
//! A host in plain Rust, for testing a mod without the game (feature `mock`).
//!
//! [`MockHost`] builds a real [`PlmHostV1`] table whose entries keep their
//! state in memory, loads a mod through its `palmline_mod_v1` entry, and
//! drives it: ticks, events, actions, queued tasks, unload. It follows the
//! host's rules where a mod can notice them:
//!
//! - game calls outside a tick, event, action or task give
//!   [`Error::WrongThread`](crate::Error::WrongThread); without the game API
//!   ([`MockHost::without_game_api`]) they give `Unsupported`;
//! - a command hash nobody registered with [`MockHost::on_command`] gives
//!   `Unsupported`, as a hash outside the host's verified table does;
//! - after a fault (a panic the SDK caught) the mod is off: nothing of it is
//!   called again;
//! - setting and storage keys are 1 to 64 of `a-z 0-9 _ - .`; action ids
//!   1 to 64 of `a-z 0-9 _`, each once;
//! - a draw list is taken only on the game thread and within the caps, with
//!   known kinds, finite numbers and texts in their buffer; the last one is
//!   kept ([`MockHost::drawn`]).
//!
//! ```ignore
//! let mut host = palmline_sdk::mock::MockHost::new();
//! host.load(crate::palmline_mod_v1).unwrap();
//! host.run_action("greet").unwrap();
//! assert!(host.log_text().contains("Hello"));
//! ```

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{c_char, c_void};
use std::sync::Mutex;

use crate::Level;
use crate::abi::{
    self, PlmDrawCmd, PlmEntity, PlmEventData, PlmHostV1, PlmModEntryV1, PlmModHandle, PlmModV1, PlmResult, PlmVec3,
};

type RawFn = unsafe extern "C" fn(*mut c_void);
type RawEventFn = unsafe extern "C" fn(*mut c_void, *const PlmEventData);
type CommandFn = Box<dyn FnMut(&[u64]) -> Vec<u64>>;

struct MockAction {
    id: String,
    label: String,
    run: RawFn,
    user: *mut c_void,
}

#[derive(Default)]
struct State {
    game_api: Cell<bool>,
    on_game_thread: Cell<bool>,
    disabled: Cell<bool>,
    frame: Cell<u64>,
    logs: RefCell<Vec<(Level, String)>>,
    faults: RefCell<Vec<String>>,
    settings: RefCell<BTreeMap<String, String>>,
    store: RefCell<BTreeMap<String, Vec<u8>>>,
    actions: RefCell<Vec<MockAction>>,
    subscriptions: RefCell<Vec<(u32, RawEventFn, *mut c_void)>>,
    /// Queued tasks: the only state the `queue` entry touches, as it may
    /// be called from any thread. The user pointer is kept as an integer.
    tasks: Mutex<Vec<(RawFn, usize)>>,
    player: Cell<PlmEntity>,
    positions: RefCell<HashMap<PlmEntity, PlmVec3>>,
    keys: RefCell<HashSet<u32>>,
    commands: RefCell<HashMap<u64, CommandFn>>,
    /// Messages for the game's notice; any thread may send them.
    phone: Mutex<Vec<(String, String, Option<u64>)>>,
    /// The last draw list taken: its commands and text, and how many lists.
    drawn: RefCell<(Vec<PlmDrawCmd>, Vec<u8>)>,
    draws: Cell<usize>,
    /// The wheels `vehicle_wheels` gives, by the vehicle's two slots.
    wheels: RefCell<HashMap<[u64; 2], [abi::PlmWheel; abi::PLM_WHEELS_MAX]>>,
    /// What `hud_hidden` gives.
    hud: Cell<u32>,
    /// The gears `vehicle_gears` gives, by the vehicle's two slots.
    gears: RefCell<HashMap<[u64; 2], abi::PlmGears>>,
}

/// The mock's state behind a handle.
///
/// # Safety
///
/// `handle` is the one a [`MockHost`] gave its mod, and that host lives.
unsafe fn state<'a>(handle: PlmModHandle) -> &'a State {
    // SAFETY: the handle is a pointer to the host's boxed state.
    unsafe { &*handle.cast::<State>() }
}

/// A string the mod passed, `None` when it is not UTF-8.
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

fn valid_key(key: &str) -> bool {
    (1..=64).contains(&key.len())
        && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.'))
}

/// Copies `value` into the mod's buffer, the host's way: `TOO_SMALL` with
/// the length needed when it does not fit.
///
/// # Safety
///
/// `out` has room for `cap` bytes (or `cap` is 0); `out_len` is writable.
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
        // SAFETY: `out` has room for `cap >= value.len()` bytes.
        unsafe { std::ptr::copy_nonoverlapping(value.as_ptr(), out, value.len()) };
    }
    abi::PLM_OK
}

unsafe extern "C" fn host_log(this: PlmModHandle, level: i32, ptr: *const c_char, len: usize) {
    // SAFETY: the mock's own handle; the mod's string.
    let (s, line) = unsafe { (state(this), text(ptr, len)) };
    let line = line.map_or_else(|| "(not UTF-8)".to_owned(), str::to_owned);
    if let Ok(mut logs) = s.logs.try_borrow_mut() {
        logs.push((Level::from_code(level), line));
    }
}

unsafe extern "C" fn host_report_fault(this: PlmModHandle, ptr: *const c_char, len: usize) {
    // SAFETY: the mock's own handle; the mod's string.
    let (s, line) = unsafe { (state(this), text(ptr, len)) };
    s.disabled.set(true);
    if let Ok(mut faults) = s.faults.try_borrow_mut() {
        faults.push(line.unwrap_or("(not UTF-8)").to_owned());
    }
}

unsafe extern "C" fn host_setting_get(
    this: PlmModHandle,
    key: *const c_char,
    key_len: usize,
    out: *mut c_char,
    cap: usize,
    out_len: *mut usize,
) -> PlmResult {
    // SAFETY: the mock's own handle; the mod's string.
    let (s, key) = unsafe { (state(this), text(key, key_len)) };
    let Some(key) = key.filter(|k| valid_key(k)) else { return abi::PLM_E_ARGS };
    let Ok(settings) = s.settings.try_borrow() else { return abi::PLM_E_BUSY };
    match settings.get(key) {
        // SAFETY: the mod's buffer and length.
        Some(value) => unsafe { copy_out(value.as_bytes(), out.cast(), cap, out_len) },
        None => abi::PLM_E_NOT_FOUND,
    }
}

unsafe extern "C" fn host_setting_set(
    this: PlmModHandle,
    key: *const c_char,
    key_len: usize,
    value: *const c_char,
    value_len: usize,
) -> PlmResult {
    // SAFETY: the mock's own handle; the mod's strings.
    let (s, key, value) = unsafe { (state(this), text(key, key_len), text(value, value_len)) };
    let (Some(key), Some(value)) = (key.filter(|k| valid_key(k)), value) else { return abi::PLM_E_ARGS };
    let Ok(mut settings) = s.settings.try_borrow_mut() else { return abi::PLM_E_BUSY };
    settings.insert(key.to_owned(), value.to_owned());
    abi::PLM_OK
}

unsafe extern "C" fn host_store_get(
    this: PlmModHandle,
    key: *const c_char,
    key_len: usize,
    out: *mut u8,
    cap: usize,
    out_len: *mut usize,
) -> PlmResult {
    // SAFETY: the mock's own handle; the mod's string.
    let (s, key) = unsafe { (state(this), text(key, key_len)) };
    let Some(key) = key.filter(|k| valid_key(k)) else { return abi::PLM_E_ARGS };
    let Ok(store) = s.store.try_borrow() else { return abi::PLM_E_BUSY };
    match store.get(key) {
        // SAFETY: the mod's buffer and length.
        Some(value) => unsafe { copy_out(value, out, cap, out_len) },
        None => abi::PLM_E_NOT_FOUND,
    }
}

unsafe extern "C" fn host_store_put(
    this: PlmModHandle,
    key: *const c_char,
    key_len: usize,
    data: *const u8,
    len: usize,
) -> PlmResult {
    // SAFETY: the mock's own handle; the mod's string.
    let (s, key) = unsafe { (state(this), text(key, key_len)) };
    let Some(key) = key.filter(|k| valid_key(k)) else { return abi::PLM_E_ARGS };
    if len > crate::MAX_VALUE_BYTES || (len > 0 && data.is_null()) {
        return abi::PLM_E_ARGS;
    }
    let bytes = if len == 0 {
        Vec::new()
    } else {
        // SAFETY: the mod's buffer of `len` bytes.
        unsafe { std::slice::from_raw_parts(data, len) }.to_vec()
    };
    let Ok(mut store) = s.store.try_borrow_mut() else { return abi::PLM_E_BUSY };
    store.insert(key.to_owned(), bytes);
    abi::PLM_OK
}

unsafe extern "C" fn host_store_remove(this: PlmModHandle, key: *const c_char, key_len: usize) -> PlmResult {
    // SAFETY: the mock's own handle; the mod's string.
    let (s, key) = unsafe { (state(this), text(key, key_len)) };
    let Some(key) = key.filter(|k| valid_key(k)) else { return abi::PLM_E_ARGS };
    let Ok(mut store) = s.store.try_borrow_mut() else { return abi::PLM_E_BUSY };
    if store.remove(key).is_some() { abi::PLM_OK } else { abi::PLM_E_NOT_FOUND }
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
    // SAFETY: the mock's own handle; the mod's strings.
    let (s, id, label) = unsafe { (state(this), text(id, id_len), text(label, label_len)) };
    let (Some(id), Some(label), Some(run)) = (id, label, func) else { return abi::PLM_E_ARGS };
    if !crate::valid_action_id(id) || label.is_empty() || label.len() > 100 {
        return abi::PLM_E_ARGS;
    }
    let Ok(mut actions) = s.actions.try_borrow_mut() else { return abi::PLM_E_BUSY };
    if actions.iter().any(|a| a.id == id) {
        return abi::PLM_E_ARGS;
    }
    actions.push(MockAction { id: id.to_owned(), label: label.to_owned(), run, user });
    abi::PLM_OK
}

unsafe extern "C" fn host_subscribe(this: PlmModHandle, event: u32, func: abi::PlmEventFn, user: *mut c_void) -> PlmResult {
    // SAFETY: the mock's own handle.
    let s = unsafe { state(this) };
    let Some(run) = func else { return abi::PLM_E_ARGS };
    if crate::Event::from_id(event).is_none() {
        return abi::PLM_E_UNSUPPORTED;
    }
    let Ok(mut subscriptions) = s.subscriptions.try_borrow_mut() else { return abi::PLM_E_BUSY };
    subscriptions.push((event, run, user));
    abi::PLM_OK
}

unsafe extern "C" fn host_queue(this: PlmModHandle, func: abi::PlmTaskFn, user: *mut c_void) -> PlmResult {
    // SAFETY: the mock's own handle; only its `tasks` mutex is touched.
    let s = unsafe { state(this) };
    let Some(run) = func else { return abi::PLM_E_ARGS };
    match s.tasks.lock() {
        Ok(mut tasks) => {
            tasks.push((run, user as usize));
            abi::PLM_OK
        }
        Err(_) => abi::PLM_E_BUSY,
    }
}

/// The checks of every game call: the game API, then the thread.
fn game_call(s: &State) -> Result<(), PlmResult> {
    if !s.game_api.get() {
        return Err(abi::PLM_E_UNSUPPORTED);
    }
    if !s.on_game_thread.get() {
        return Err(abi::PLM_E_WRONG_THREAD);
    }
    Ok(())
}

unsafe extern "C" fn host_cmd_call(
    this: PlmModHandle,
    hash: u64,
    args: *const u64,
    n_args: usize,
    out: *mut u64,
    n_out: usize,
) -> PlmResult {
    // SAFETY: the mock's own handle.
    let s = unsafe { state(this) };
    if let Err(code) = game_call(s) {
        return code;
    }
    if n_args > abi::CMD_MAX_ARGS || n_out > abi::CMD_MAX_RESULTS || (n_args > 0 && args.is_null()) || (n_out > 0 && out.is_null())
    {
        return abi::PLM_E_ARGS;
    }
    let args = if n_args == 0 {
        &[][..]
    } else {
        // SAFETY: the mod's buffer of `n_args` values.
        unsafe { std::slice::from_raw_parts(args, n_args) }
    };
    let Ok(mut commands) = s.commands.try_borrow_mut() else { return abi::PLM_E_BUSY };
    let Some(command) = commands.get_mut(&hash) else { return abi::PLM_E_UNSUPPORTED };
    let results = command(args);
    for (i, value) in results.iter().take(n_out).enumerate() {
        // SAFETY: the mod's buffer of `n_out` values.
        unsafe { *out.add(i) = *value };
    }
    abi::PLM_OK
}

unsafe extern "C" fn host_player_ped(this: PlmModHandle, out: *mut PlmEntity) -> PlmResult {
    // SAFETY: the mock's own handle.
    let s = unsafe { state(this) };
    if let Err(code) = game_call(s) {
        return code;
    }
    if out.is_null() {
        return abi::PLM_E_ARGS;
    }
    if s.player.get() == 0 {
        return abi::PLM_E_GONE;
    }
    // SAFETY: the mod's out pointer.
    unsafe { *out = s.player.get() };
    abi::PLM_OK
}

unsafe extern "C" fn host_entity_position(this: PlmModHandle, entity: PlmEntity, out: *mut PlmVec3) -> PlmResult {
    // SAFETY: the mock's own handle.
    let s = unsafe { state(this) };
    if let Err(code) = game_call(s) {
        return code;
    }
    if out.is_null() {
        return abi::PLM_E_ARGS;
    }
    let Ok(positions) = s.positions.try_borrow() else { return abi::PLM_E_BUSY };
    match positions.get(&entity) {
        Some(pos) => {
            // SAFETY: the mod's out pointer.
            unsafe { *out = *pos };
            abi::PLM_OK
        }
        None => abi::PLM_E_GONE,
    }
}

unsafe extern "C" fn host_entity_set_position(this: PlmModHandle, entity: PlmEntity, pos: *const PlmVec3) -> PlmResult {
    // SAFETY: the mock's own handle.
    let s = unsafe { state(this) };
    if let Err(code) = game_call(s) {
        return code;
    }
    if pos.is_null() {
        return abi::PLM_E_ARGS;
    }
    // SAFETY: the mod's pointer.
    let pos = unsafe { *pos };
    if !(pos.x.is_finite() && pos.y.is_finite() && pos.z.is_finite()) {
        return abi::PLM_E_ARGS;
    }
    let Ok(mut positions) = s.positions.try_borrow_mut() else { return abi::PLM_E_BUSY };
    match positions.get_mut(&entity) {
        Some(slot) => {
            *slot = pos;
            abi::PLM_OK
        }
        None => abi::PLM_E_GONE,
    }
}

unsafe extern "C" fn host_key_down(this: PlmModHandle, vk: u32, out: *mut u8) -> PlmResult {
    // SAFETY: the mock's own handle.
    let s = unsafe { state(this) };
    if let Err(code) = game_call(s) {
        return code;
    }
    if out.is_null() {
        return abi::PLM_E_ARGS;
    }
    // SAFETY: the mod's out pointer.
    unsafe { *out = u8::from(s.keys.try_borrow().is_ok_and(|k| k.contains(&vk))) };
    abi::PLM_OK
}

unsafe extern "C" fn host_phone_message(
    this: PlmModHandle,
    from: *const c_char,
    from_len: usize,
    body: *const c_char,
    body_len: usize,
    picture: u64,
) -> PlmResult {
    // SAFETY: the mock's own handle.
    let s = unsafe { state(this) };
    // SAFETY: the mod's strings.
    let (Some(from), Some(body)) = (unsafe { text(from, from_len) }, unsafe { text(body, body_len) }) else {
        return abi::PLM_E_ARGS;
    };
    let Ok(mut phone) = s.phone.lock() else { return abi::PLM_E_BUSY };
    if phone.len() >= 16 {
        return abi::PLM_E_BUSY;
    }
    phone.push((from.to_owned(), body.to_owned(), (picture != 0).then_some(picture)));
    abi::PLM_OK
}

unsafe extern "C" fn host_draw(this: PlmModHandle, cmds: *const PlmDrawCmd, n: usize, text: *const c_char, text_len: usize) -> PlmResult {
    // SAFETY: the mock's own handle.
    let s = unsafe { state(this) };
    if !s.on_game_thread.get() {
        return abi::PLM_E_WRONG_THREAD;
    }
    if n > abi::PLM_DRAW_MAX_CMDS
        || text_len > abi::PLM_DRAW_MAX_TEXT
        || (n > 0 && cmds.is_null())
        || (text_len > 0 && text.is_null())
    {
        return abi::PLM_E_ARGS;
    }
    // SAFETY: the mod's buffers of `n` commands and `text_len` bytes.
    let cmds = if n == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(cmds, n) }.to_vec() };
    // SAFETY: as above.
    let text = if text_len == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(text.cast::<u8>(), text_len) }.to_vec() };
    let good = |c: &PlmDrawCmd| {
        let numbers = [c.x, c.y, c.w, c.h, c.a, c.b];
        let in_buffer = c.kind != abi::PLM_DRAW_TEXT
            || ((1..=abi::PLM_DRAW_MAX_TEXT_LEN).contains(&(c.text_len as usize))
                && (c.text as usize)
                    .checked_add(c.text_len as usize)
                    .and_then(|end| text.get(c.text as usize..end))
                    .is_some_and(|b| std::str::from_utf8(b).is_ok()));
        (abi::PLM_DRAW_RECT..=abi::PLM_DRAW_ANCHOR).contains(&c.kind) && numbers.iter().all(|v| v.is_finite()) && in_buffer
    };
    if !cmds.iter().all(good) {
        return abi::PLM_E_ARGS;
    }
    let Ok(mut drawn) = s.drawn.try_borrow_mut() else { return abi::PLM_E_BUSY };
    *drawn = (cmds, text);
    s.draws.set(s.draws.get() + 1);
    abi::PLM_OK
}

unsafe extern "C" fn host_vehicle_wheels(this: PlmModHandle, vehicle: *const u64, out: *mut abi::PlmWheels) -> PlmResult {
    // SAFETY: the mock's own handle.
    let s = unsafe { state(this) };
    if !s.on_game_thread.get() {
        return abi::PLM_E_WRONG_THREAD;
    }
    if !s.game_api.get() {
        return abi::PLM_E_UNSUPPORTED;
    }
    if vehicle.is_null() || out.is_null() {
        return abi::PLM_E_ARGS;
    }
    // SAFETY: the mod's handle of two slots and its struct, whose size it says first.
    let (handle, size) = unsafe { ([*vehicle, *vehicle.add(1)], (*out).size as usize) };
    if size < size_of::<abi::PlmWheels>() {
        return abi::PLM_E_ARGS;
    }
    let Some(wheels) = s.wheels.borrow().get(&handle).copied() else { return abi::PLM_E_GONE };
    // SAFETY: as above.
    unsafe {
        (*out).count = abi::PLM_WHEELS_MAX as u32;
        (*out).wheel = wheels;
    }
    abi::PLM_OK
}

unsafe extern "C" fn host_vehicle_gears(this: PlmModHandle, vehicle: *const u64, out: *mut abi::PlmGears) -> PlmResult {
    // SAFETY: the mock's own handle.
    let s = unsafe { state(this) };
    if !s.on_game_thread.get() {
        return abi::PLM_E_WRONG_THREAD;
    }
    if !s.game_api.get() {
        return abi::PLM_E_UNSUPPORTED;
    }
    if vehicle.is_null() || out.is_null() {
        return abi::PLM_E_ARGS;
    }
    // SAFETY: the mod's handle of two slots and its struct, whose size it says first.
    let (handle, size) = unsafe { ([*vehicle, *vehicle.add(1)], (*out).size as usize) };
    if size < size_of::<abi::PlmGears>() {
        return abi::PLM_E_ARGS;
    }
    let Some(gears) = s.gears.borrow().get(&handle).copied() else { return abi::PLM_E_UNSUPPORTED };
    // SAFETY: as above; the mod's size stays.
    unsafe {
        (*out).gear = gears.gear;
        (*out).next = gears.next;
        (*out).gears = gears.gears;
    }
    abi::PLM_OK
}

unsafe extern "C" fn host_hud_hidden(this: PlmModHandle, out: *mut u32) -> PlmResult {
    // SAFETY: the mock's own handle.
    let s = unsafe { state(this) };
    if !s.on_game_thread.get() {
        return abi::PLM_E_WRONG_THREAD;
    }
    if out.is_null() {
        return abi::PLM_E_ARGS;
    }
    // SAFETY: the mod's output.
    unsafe { *out = s.hud.get() };
    abi::PLM_OK
}

/// What the mod said about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModInfo {
    pub id: String,
    pub version: String,
    pub abi_major: u16,
    pub abi_minor: u16,
}

/// A host for tests. See the module's description.
pub struct MockHost {
    state: Box<State>,
    table: Box<PlmHostV1>,
    loaded: Option<*const PlmModV1>,
}

const MOCK_VERSION: &str = "0.0.0-mock";

impl Default for MockHost {
    fn default() -> Self {
        MockHost::new()
    }
}

impl MockHost {
    /// A host with the game API on, a player ped (entity `1`) at the origin,
    /// and no commands.
    pub fn new() -> MockHost {
        let state = Box::new(State::default());
        state.game_api.set(true);
        state.player.set(1);
        state.positions.borrow_mut().insert(1, PlmVec3::default());
        let table = Box::new(PlmHostV1 {
            size: abi::HOST_V1_4_SIZE as u32,
            abi_major: abi::ABI_MAJOR,
            abi_minor: abi::ABI_MINOR,
            flags: abi::PLM_HOST_GAME_API,
            reserved0: 0,
            palmline_version: MOCK_VERSION.as_ptr().cast(),
            palmline_version_len: MOCK_VERSION.len(),
            game_blake3: [0; 32],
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
        MockHost { state, table, loaded: None }
    }

    /// The game build is unknown: every game call gives `Unsupported`.
    pub fn without_game_api(mut self) -> MockHost {
        self.state.game_api.set(false);
        self.table.flags &= !abi::PLM_HOST_GAME_API;
        self
    }

    /// The table of an older host: `size` bytes long, so entries past it
    /// count as missing.
    pub fn with_table_size(mut self, size: usize) -> MockHost {
        self.table.size = size as u32;
        self
    }

    /// The table of a host of another major or minor version.
    pub fn with_abi(mut self, major: u16, minor: u16) -> MockHost {
        self.table.abi_major = major;
        self.table.abi_minor = minor;
        self
    }

    fn handle(&self) -> PlmModHandle {
        std::ptr::from_ref::<State>(&self.state).cast_mut().cast()
    }

    /// Calls the mod's entry: what it said about itself, or why not.
    pub fn load(&mut self, entry: PlmModEntryV1) -> Result<ModInfo, String> {
        if self.loaded.is_some() {
            return Err("a mod is loaded already".to_owned());
        }
        // The entry runs at load time, not on the game thread.
        self.state.on_game_thread.set(false);
        // SAFETY: our table and handle; both live as long as `self`.
        let info = unsafe { entry(&*self.table, self.handle()) };
        if info.is_null() {
            self.state.actions.borrow_mut().clear();
            self.state.subscriptions.borrow_mut().clear();
            return Err("the mod declined to start".to_owned());
        }
        // SAFETY: the mod's info, valid until its on_unload.
        let raw = unsafe { *info };
        // SAFETY: the mod's strings, valid as the info is.
        let (id, version) = unsafe { (text(raw.id, raw.id_len), text(raw.version, raw.version_len)) };
        self.loaded = Some(info);
        Ok(ModInfo {
            id: id.unwrap_or_default().to_owned(),
            version: version.unwrap_or_default().to_owned(),
            abi_major: raw.abi_major,
            abi_minor: raw.abi_minor,
        })
    }

    fn on_game_thread<R>(&self, f: impl FnOnce() -> R) -> R {
        self.state.on_game_thread.set(true);
        let r = f();
        self.state.on_game_thread.set(false);
        r
    }

    fn live(&self) -> bool {
        self.loaded.is_some() && !self.state.disabled.get()
    }

    /// Sends `event` to its subscribers, as on the game thread.
    pub fn fire(&mut self, event: u32, a: u64, b: u64) {
        self.dispatch(event, 0.0, a, b);
    }

    fn dispatch(&mut self, event: u32, dt: f32, a: u64, b: u64) {
        if !self.live() {
            return;
        }
        let data = PlmEventData {
            size: std::mem::size_of::<PlmEventData>() as u32,
            event,
            frame: self.state.frame.get(),
            dt,
            reserved: 0,
            a,
            b,
        };
        let targets: Vec<(RawEventFn, *mut c_void)> = self
            .state
            .subscriptions
            .borrow()
            .iter()
            .filter(|(e, ..)| *e == event)
            .map(|(_, run, user)| (*run, *user))
            .collect();
        self.on_game_thread(|| {
            for (run, user) in targets {
                if self.state.disabled.get() {
                    break;
                }
                // SAFETY: the mod's callback and its own pointer.
                unsafe { run(user, &data) };
            }
        });
    }

    /// One in-game frame: the tick handlers, then the queued tasks.
    pub fn tick(&mut self, dt: f32) {
        self.state.frame.set(self.state.frame.get() + 1);
        self.dispatch(abi::PLM_EVENT_TICK, dt, 0, 0);
        let tasks = std::mem::take(&mut *self.state.tasks.lock().unwrap_or_else(|e| e.into_inner()));
        if !self.live() {
            return;
        }
        self.on_game_thread(|| {
            for (run, user) in tasks {
                if self.state.disabled.get() {
                    break;
                }
                // SAFETY: the mod's task and its own pointer.
                unsafe { run(user as *mut c_void) };
            }
        });
    }

    /// `n` frames of `dt` seconds.
    pub fn ticks(&mut self, n: usize, dt: f32) {
        for _ in 0..n {
            self.tick(dt);
        }
    }

    /// Runs an action, as a hotkey slot or the menu would.
    pub fn run_action(&mut self, id: &str) -> Result<(), String> {
        if self.loaded.is_none() {
            return Err("no mod is loaded".to_owned());
        }
        if self.state.disabled.get() {
            return Err("the mod is off after a fault".to_owned());
        }
        let found = self.state.actions.borrow().iter().find(|a| a.id == id).map(|a| (a.run, a.user));
        let (run, user) = found.ok_or_else(|| format!("no action {id}"))?;
        // SAFETY: the mod's callback and its own pointer.
        self.on_game_thread(|| unsafe { run(user) });
        Ok(())
    }

    /// The registered actions: id and label.
    pub fn actions(&self) -> Vec<(String, String)> {
        self.state.actions.borrow().iter().map(|a| (a.id.clone(), a.label.clone())).collect()
    }

    /// Every log line, with its level.
    pub fn logs(&self) -> Vec<(Level, String)> {
        self.state.logs.borrow().clone()
    }

    /// Every log line, one per line.
    pub fn log_text(&self) -> String {
        self.state.logs.borrow().iter().map(|(_, l)| format!("{l}\n")).collect()
    }

    /// The messages the mod sent for the game's notice: from, text, picture.
    pub fn phone_messages(&self) -> Vec<(String, String, Option<u64>)> {
        self.state.phone.lock().map(|p| p.clone()).unwrap_or_default()
    }

    /// The commands of the last draw list the mod handed over (empty before
    /// any, or after an empty one).
    pub fn drawn(&self) -> Vec<PlmDrawCmd> {
        self.state.drawn.borrow().0.clone()
    }

    /// The texts of the last draw list, in order.
    pub fn drawn_texts(&self) -> Vec<String> {
        let drawn = self.state.drawn.borrow();
        let (cmds, text) = &*drawn;
        cmds.iter()
            .filter(|c| c.kind == abi::PLM_DRAW_TEXT)
            .map(|c| String::from_utf8_lossy(&text[c.text as usize..(c.text + c.text_len) as usize]).into_owned())
            .collect()
    }

    /// How many draw lists the mod handed over.
    pub fn draw_count(&self) -> usize {
        self.state.draws.get()
    }

    /// The faults the mod reported.
    pub fn faults(&self) -> Vec<String> {
        self.state.faults.borrow().clone()
    }

    /// Whether the mod is off after a fault.
    pub fn is_disabled(&self) -> bool {
        self.state.disabled.get()
    }

    pub fn setting(&self, key: &str) -> Option<String> {
        self.state.settings.borrow().get(key).cloned()
    }

    /// Sets a setting, as the launcher or the menu would.
    pub fn set_setting(&mut self, key: &str, value: &str) {
        self.state.settings.borrow_mut().insert(key.to_owned(), value.to_owned());
    }

    pub fn stored(&self, key: &str) -> Option<Vec<u8>> {
        self.state.store.borrow().get(key).cloned()
    }

    /// Places an entity (made if new).
    pub fn place(&mut self, entity: u64, pos: [f32; 3]) {
        self.state.positions.borrow_mut().insert(entity, PlmVec3 { x: pos[0], y: pos[1], z: pos[2] });
    }

    /// Removes an entity: calls with its handle give `Gone`.
    pub fn remove(&mut self, entity: u64) {
        self.state.positions.borrow_mut().remove(&entity);
    }

    /// Makes `entity` the player's ped (0: no player).
    pub fn set_player(&mut self, entity: u64) {
        self.state.player.set(entity);
    }

    pub fn position(&self, entity: u64) -> Option<[f32; 3]> {
        self.state.positions.borrow().get(&entity).map(|p| [p.x, p.y, p.z])
    }

    pub fn press(&mut self, vk: u32) {
        self.state.keys.borrow_mut().insert(vk);
    }

    pub fn release(&mut self, vk: u32) {
        self.state.keys.borrow_mut().remove(&vk);
    }

    /// Answers the command `hash` with `run` (arguments in, results out).
    pub fn on_command(&mut self, hash: u64, run: impl FnMut(&[u64]) -> Vec<u64> + 'static) {
        self.state.commands.borrow_mut().insert(hash, Box::new(run));
    }

    /// The wheels `vehicle_wheels` gives for `vehicle` from now on; any
    /// other handle is gone.
    pub fn set_wheels(&mut self, vehicle: [u64; 2], wheels: [abi::PlmWheel; abi::PLM_WHEELS_MAX]) {
        self.state.wheels.borrow_mut().insert(vehicle, wheels);
    }

    /// `vehicle` names no vehicle from now on.
    pub fn remove_wheels(&mut self, vehicle: [u64; 2]) {
        self.state.wheels.borrow_mut().remove(&vehicle);
    }

    /// The gear `vehicle_gears` gives for `vehicle` from now on (`gear`,
    /// `next`, `gears`); a vehicle without one has no gearbox
    /// (`PLM_E_UNSUPPORTED`).
    pub fn set_gears(&mut self, vehicle: [u64; 2], gear: i32, next: i32, gears: u32) {
        self.state.gears.borrow_mut().insert(vehicle, abi::PlmGears { size: 0, gear, next, gears });
    }

    /// `vehicle` has no gearbox from now on.
    pub fn remove_gears(&mut self, vehicle: [u64; 2]) {
        self.state.gears.borrow_mut().remove(&vehicle);
    }

    /// What `hud_hidden` gives from now on (`PLM_HUD_*`).
    pub fn set_hud_hidden(&mut self, bits: u32) {
        self.state.hud.set(bits);
    }

    /// Unloads the mod: its unload handler runs, and nothing of it after.
    /// A mod that is off after a fault is not called at all, its unload
    /// handler included (the host's rule).
    pub fn unload(&mut self) {
        let Some(info) = self.loaded.take() else { return };
        // SAFETY: the mod's info, valid until on_unload returns.
        let raw = unsafe { *info };
        self.state.actions.borrow_mut().clear();
        self.state.subscriptions.borrow_mut().clear();
        if let Ok(mut tasks) = self.state.tasks.lock() {
            tasks.clear();
        }
        if self.state.disabled.get() {
            return;
        }
        if let Some(on_unload) = raw.on_unload {
            // SAFETY: the mod's callback and its own pointer, called once.
            unsafe { on_unload(raw.user) };
        }
    }

    /// Whether a mod is loaded.
    pub fn is_loaded(&self) -> bool {
        self.loaded.is_some()
    }
}

impl Drop for MockHost {
    fn drop(&mut self) {
        self.unload();
    }
}
