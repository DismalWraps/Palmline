// SPDX-License-Identifier: GPL-3.0-or-later
//! `palmline-sdk`: write a Palmline mod in safe Rust.
//!
//! A mod is a `cdylib` that calls [`register!`] once. The macro exports the
//! ABI's entry (`palmline_mod_v1`, see `palmline-mod-abi`) and hands your
//! start closure a [`Registrar`], on which you register actions, event
//! handlers and an unload handler:
//!
//! ```ignore
//! palmline_sdk::register!(id = "hello", |m| {
//!     m.host().info("hello is here");
//!     m.action("greet", "Say hello", |game| game.info("Hello!"))?;
//!     m.on_tick(|game, tick| { let _ = (game, tick.frame); })?;
//!     m.on_unload(|host| host.info("bye"));
//!     Ok(())
//! });
//! ```
//!
//! - **Game calls** are methods of [`Game`], which the SDK lends to every
//!   callback the host runs on the game thread (ticks, events, actions,
//!   queued tasks). A `Game` cannot be kept, so a game call from the wrong
//!   thread does not compile. From another thread, use [`Host::queue`].
//! - **Panics** never cross into the host. Every callback runs inside
//!   `catch_unwind`; a panic is reported to the host ([`Host::report_fault`]),
//!   which turns the mod off for the session and releases its input holds.
//!   Build mods with `panic = "unwind"` (the default).
//! - **Versions:** the SDK speaks ABI [`abi::ABI_MAJOR`].[`abi::ABI_MINOR`]. It
//!   declines a host of another major version, and returns
//!   [`Error::Unsupported`] for an entry an older host's table lacks.
//! - **Drawing** (ABI 1.2): build a [`DrawList`] in a tick and pass it to
//!   [`Game::draw`]; the overlay draws it over the game ([`draw`]).
//! - **Vehicles and the HUD** (ABI 1.3): [`Game::vehicle_wheels`] gives a
//!   vehicle's wheels as the title holds them ([`Wheel`]), and
//!   [`Game::hud_hidden`] why the game's HUD is away now ([`Hud`]).
//! - **Gears** (ABI 1.4): [`Game::vehicle_gears`] gives a vehicle's gear as
//!   its gearbox holds it ([`Gears`]).
//! - **Tests:** the `mock` feature brings [`mock::MockHost`], a host in
//!   plain Rust that loads your mod's entry and drives it without the game.

use std::any::Any;
use std::cell::RefCell;
use std::ffi::{c_char, c_void};
use std::marker::PhantomData;
use std::mem::{offset_of, size_of};
use std::panic::{AssertUnwindSafe, catch_unwind};

pub use palmline_mod_abi as abi;
use abi::{PlmEventData, PlmHostV1, PlmModHandle, PlmModV1, PlmVec3};

pub mod draw;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
pub use draw::{Color, DrawList, TextStyle};
/// The title's script commands by name (generated: `natives/gen.py`).
pub mod natives;

#[cfg(test)]
mod tests;

/// An error the host returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not offered by this host or game build.
    Unsupported,
    /// A game call outside a game-thread callback.
    WrongThread,
    /// The entity no longer exists.
    Gone,
    /// Try again later.
    Busy,
    /// An argument is invalid.
    Args,
    /// A value was larger than the host or the SDK allows.
    TooSmall,
    /// No such key, action or command.
    NotFound,
    /// A code this SDK does not know.
    Other(i32),
}

impl Error {
    /// The error of a host result, `None` for success.
    pub fn from_code(code: abi::PlmResult) -> Option<Error> {
        Some(match code {
            abi::PLM_OK => return None,
            abi::PLM_E_UNSUPPORTED => Error::Unsupported,
            abi::PLM_E_WRONG_THREAD => Error::WrongThread,
            abi::PLM_E_GONE => Error::Gone,
            abi::PLM_E_BUSY => Error::Busy,
            abi::PLM_E_ARGS => Error::Args,
            abi::PLM_E_TOO_SMALL => Error::TooSmall,
            abi::PLM_E_NOT_FOUND => Error::NotFound,
            other => Error::Other(other),
        })
    }

    /// The ABI code of the error.
    pub fn code(self) -> abi::PlmResult {
        match self {
            Error::Unsupported => abi::PLM_E_UNSUPPORTED,
            Error::WrongThread => abi::PLM_E_WRONG_THREAD,
            Error::Gone => abi::PLM_E_GONE,
            Error::Busy => abi::PLM_E_BUSY,
            Error::Args => abi::PLM_E_ARGS,
            Error::TooSmall => abi::PLM_E_TOO_SMALL,
            Error::NotFound => abi::PLM_E_NOT_FOUND,
            Error::Other(code) => code,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unsupported => f.write_str("not offered by this host or game build"),
            Error::WrongThread => f.write_str("a game call outside a game-thread callback"),
            Error::Gone => f.write_str("the entity no longer exists"),
            Error::Busy => f.write_str("the host is busy"),
            Error::Args => f.write_str("an argument is invalid"),
            Error::TooSmall => f.write_str("the value is too large"),
            Error::NotFound => f.write_str("not found"),
            Error::Other(code) => write!(f, "host error {code}"),
        }
    }
}

impl std::error::Error for Error {}

/// The result of an SDK call.
pub type Result<T, E = Error> = std::result::Result<T, E>;

fn check(code: abi::PlmResult) -> Result<()> {
    Error::from_code(code).map_or(Ok(()), Err)
}

/// A log level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl Level {
    /// The ABI's `PLM_LOG_*`.
    pub fn code(self) -> i32 {
        match self {
            Level::Error => abi::PLM_LOG_ERROR,
            Level::Warn => abi::PLM_LOG_WARN,
            Level::Info => abi::PLM_LOG_INFO,
            Level::Debug => abi::PLM_LOG_DEBUG,
            Level::Trace => abi::PLM_LOG_TRACE,
        }
    }

    /// The level of a `PLM_LOG_*` code; unknown codes are `Info`.
    pub fn from_code(code: i32) -> Level {
        match code {
            abi::PLM_LOG_ERROR => Level::Error,
            abi::PLM_LOG_WARN => Level::Warn,
            abi::PLM_LOG_DEBUG => Level::Debug,
            abi::PLM_LOG_TRACE => Level::Trace,
            _ => Level::Info,
        }
    }
}

/// The most bytes a setting or stored value may have, as the SDK reads it.
pub const MAX_VALUE_BYTES: usize = 1 << 20;

/// The host: what a mod may call from any thread (log, settings, storage,
/// queue). Game calls are on [`Game`].
#[derive(Clone, Copy)]
pub struct Host {
    table: *const PlmHostV1,
    handle: PlmModHandle,
}

// SAFETY: the ABI requires the host's log, report_fault, setting_*, store_*
// and queue entries to be callable from any thread; the game entries check
// the thread themselves and are reached only through `Game`.
unsafe impl Send for Host {}
// SAFETY: as for Send; `Host` holds no state of its own.
unsafe impl Sync for Host {}

/// The entry `$field` of the host's table if its `size` reaches it.
macro_rules! entry {
    ($host:expr, $field:ident) => {{
        let table: &PlmHostV1 = $host.table();
        if table.has(offset_of!(PlmHostV1, $field) + size_of::<usize>()) { table.$field } else { None }
    }};
}

fn text_ptr(s: &str) -> *const c_char {
    s.as_ptr().cast()
}

impl Host {
    /// The host of a table and handle the entry was given: `None` for a
    /// null table, another major version or a table too short for v1.0's
    /// header.
    ///
    /// # Safety
    ///
    /// `table` is null or the host's table, valid until the mod is unloaded;
    /// `handle` is the handle the host passed with it.
    pub unsafe fn from_raw(table: *const PlmHostV1, handle: PlmModHandle) -> Option<Host> {
        if table.is_null() {
            return None;
        }
        // SAFETY: non-null and the host's table, as the caller promises.
        let t = unsafe { &*table };
        if t.abi_major != abi::ABI_MAJOR || (t.size as usize) < offset_of!(PlmHostV1, log) {
            return None;
        }
        Some(Host { table, handle })
    }

    fn table(&self) -> &PlmHostV1 {
        // SAFETY: checked in `from_raw`; the host keeps it valid until unload.
        unsafe { &*self.table }
    }

    /// The host's ABI version, major and minor.
    pub fn abi_version(&self) -> (u16, u16) {
        (self.table().abi_major, self.table().abi_minor)
    }

    /// Whether the game build was verified, so game calls can work.
    pub fn game_api(&self) -> bool {
        self.table().flags & abi::PLM_HOST_GAME_API != 0
    }

    /// Whether developer reload is on.
    pub fn dev_reload(&self) -> bool {
        self.table().flags & abi::PLM_HOST_DEV_RELOAD != 0
    }

    /// Palmline's version.
    pub fn palmline_version(&self) -> String {
        let t = self.table();
        if t.palmline_version.is_null() {
            return String::new();
        }
        // SAFETY: the host gives a pointer and length of its own string.
        let bytes = unsafe { std::slice::from_raw_parts(t.palmline_version.cast::<u8>(), t.palmline_version_len) };
        String::from_utf8_lossy(bytes).into_owned()
    }

    /// BLAKE3 of the game executable, `None` when the host does not know it.
    pub fn game_blake3(&self) -> Option<[u8; 32]> {
        let hash = self.table().game_blake3;
        (hash != [0; 32]).then_some(hash)
    }

    /// Writes `text` to the mod's log (`logs\mods\<id>.log`) and Palmline's.
    pub fn log(&self, level: Level, text: &str) {
        if let Some(log) = entry!(self, log) {
            // SAFETY: the host's entry, our handle, a valid string.
            unsafe { log(self.handle, level.code(), text_ptr(text), text.len()) }
        }
    }

    pub fn error(&self, text: &str) {
        self.log(Level::Error, text);
    }

    pub fn warn(&self, text: &str) {
        self.log(Level::Warn, text);
    }

    pub fn info(&self, text: &str) {
        self.log(Level::Info, text);
    }

    pub fn debug(&self, text: &str) {
        self.log(Level::Debug, text);
    }

    /// Tells the host the mod hit a fault it cannot recover from: the host
    /// logs `text` and calls nothing of the mod again this session. The SDK
    /// does this itself when a callback panics.
    pub fn report_fault(&self, text: &str) {
        if let Some(fault) = entry!(self, report_fault) {
            // SAFETY: the host's entry, our handle, a valid string.
            unsafe { fault(self.handle, text_ptr(text), text.len()) }
        } else {
            self.error(text);
        }
    }

    /// A message in the game's own notice, as the game shows one for a
    /// named player: who it is from (its title, at most 48 characters shown),
    /// the text (at most 240) and the game's 64-bit picture hash (`None`: the
    /// host's default). Queued and shown at a later game tick; any thread.
    /// [`Error::Busy`] while 16 wait; [`Error::Unsupported`] from a host
    /// before ABI 1.1 or on a game build where the notice is not known.
    pub fn phone_message(&self, from: &str, text: &str, picture: Option<u64>) -> Result<()> {
        let send = entry!(self, phone_message).ok_or(Error::Unsupported)?;
        // SAFETY: the host's entry, our handle, valid strings (the host copies them).
        check(unsafe { send(self.handle, text_ptr(from), from.len(), text_ptr(text), text.len(), picture.unwrap_or(0)) })
    }

    /// A setting of `mods\<id>\settings.toml`, `None` when it is not set.
    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        let get = entry!(self, setting_get).ok_or(Error::Unsupported)?;
        let bytes = fetch(|out, cap, len| {
            // SAFETY: the host's entry; `out` has room for `cap` bytes.
            unsafe { get(self.handle, text_ptr(key), key.len(), out.cast(), cap, len) }
        })?;
        bytes.map(|b| String::from_utf8(b).map_err(|_| Error::Args)).transpose()
    }

    /// Sets a setting; the host writes `mods\<id>\settings.toml`.
    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let set = entry!(self, setting_set).ok_or(Error::Unsupported)?;
        // SAFETY: the host's entry, our handle, valid strings.
        check(unsafe { set(self.handle, text_ptr(key), key.len(), text_ptr(value), value.len()) })
    }

    /// A value of the mod's storage (`mods\<id>\store\`), `None` when absent.
    pub fn store_get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let get = entry!(self, store_get).ok_or(Error::Unsupported)?;
        fetch(|out, cap, len| {
            // SAFETY: the host's entry; `out` has room for `cap` bytes.
            unsafe { get(self.handle, text_ptr(key), key.len(), out, cap, len) }
        })
    }

    /// Stores a value (the host copies it).
    pub fn store_put(&self, key: &str, data: &[u8]) -> Result<()> {
        let put = entry!(self, store_put).ok_or(Error::Unsupported)?;
        // SAFETY: the host's entry, our handle, a valid key and buffer.
        check(unsafe { put(self.handle, text_ptr(key), key.len(), data.as_ptr(), data.len()) })
    }

    /// Removes a stored value: `true` if there was one.
    pub fn store_remove(&self, key: &str) -> Result<bool> {
        let remove = entry!(self, store_remove).ok_or(Error::Unsupported)?;
        // SAFETY: the host's entry, our handle, a valid key.
        match check(unsafe { remove(self.handle, text_ptr(key), key.len()) }) {
            Ok(()) => Ok(true),
            Err(Error::NotFound) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Runs `task` once on the game thread at the next tick. Callable from
    /// any thread. A task still waiting when the mod is unloaded is not run.
    pub fn queue(&self, task: impl FnOnce(&mut Game<'_>) + Send + 'static) -> Result<()> {
        let queue = entry!(self, queue).ok_or(Error::Unsupported)?;
        let task = Box::into_raw(Box::new(Task { host: *self, run: Box::new(task) }));
        // SAFETY: the host's entry; `task` is ours until the trampoline takes it back.
        let code = unsafe { queue(self.handle, Some(task_trampoline), task.cast()) };
        if code != abi::PLM_OK {
            // SAFETY: the host refused it, so it will not call the trampoline.
            drop(unsafe { Box::from_raw(task) });
        }
        check(code)
    }
}

/// Reads a value of unknown length through a host entry that fills `out`
/// (capacity `cap`) and writes the full length to `len`: once with room for
/// 256 bytes, and once more with the length the host asks for.
fn fetch(mut call: impl FnMut(*mut u8, usize, *mut usize) -> abi::PlmResult) -> Result<Option<Vec<u8>>> {
    let mut buf = vec![0u8; 256];
    for _ in 0..2 {
        let mut len = 0usize;
        let code = call(buf.as_mut_ptr(), buf.len(), &mut len);
        match code {
            abi::PLM_OK if len <= buf.len() => {
                buf.truncate(len);
                return Ok(Some(buf));
            }
            abi::PLM_OK => return Err(Error::Args),
            abi::PLM_E_NOT_FOUND => return Ok(None),
            abi::PLM_E_TOO_SMALL if len > buf.len() && len <= MAX_VALUE_BYTES => buf.resize(len, 0),
            other => return Err(Error::from_code(other).unwrap_or(Error::TooSmall)),
        }
    }
    Err(Error::TooSmall)
}

/// An entity: pool slot and generation. The host checks the generation on
/// every use, so a handle to an entity that is gone gives [`Error::Gone`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(transparent)]
pub struct Entity(abi::PlmEntity);

impl Entity {
    pub const NONE: Entity = Entity(0);

    pub const fn from_raw(raw: u64) -> Entity {
        Entity(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }

    pub const fn slot(self) -> u32 {
        self.0 as u32
    }

    pub const fn generation(self) -> u32 {
        (self.0 >> 32) as u32
    }

    pub const fn is_none(self) -> bool {
        self.0 == 0
    }
}

/// A position or direction in the game's world, in metres.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const fn new(x: f32, y: f32, z: f32) -> Vec3 {
        Vec3 { x, y, z }
    }
}

impl From<PlmVec3> for Vec3 {
    fn from(v: PlmVec3) -> Vec3 {
        Vec3 { x: v.x, y: v.y, z: v.z }
    }
}

impl From<Vec3> for PlmVec3 {
    fn from(v: Vec3) -> PlmVec3 {
        PlmVec3 { x: v.x, y: v.y, z: v.z }
    }
}

/// A script command of the host's verified table, by its hash. The host
/// refuses any hash it does not know ([`Error::Unsupported`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Command(pub u64);

/// The game, lent to a callback on the game thread. It cannot outlive the
/// callback, which is what keeps game calls on the game thread.
pub struct Game<'a> {
    host: Host,
    _lent: PhantomData<&'a mut ()>,
}

impl std::ops::Deref for Game<'_> {
    type Target = Host;
    fn deref(&self) -> &Host {
        &self.host
    }
}

impl Game<'_> {
    fn lend<R>(host: Host, f: impl FnOnce(&mut Game<'_>) -> R) -> R {
        f(&mut Game { host, _lent: PhantomData })
    }

    /// The host, to keep for calls from other threads.
    pub fn host(&self) -> Host {
        self.host
    }

    /// The player's ped.
    pub fn player_ped(&self) -> Result<Entity> {
        let get = entry!(self.host, player_ped).ok_or(Error::Unsupported)?;
        let mut out = 0;
        // SAFETY: the host's entry, our handle, a valid out pointer.
        check(unsafe { get(self.host.handle, &mut out) })?;
        Ok(Entity(out))
    }

    /// An entity's position.
    pub fn position(&self, entity: Entity) -> Result<Vec3> {
        let get = entry!(self.host, entity_position).ok_or(Error::Unsupported)?;
        let mut out = PlmVec3::default();
        // SAFETY: the host's entry, our handle, a valid out pointer.
        check(unsafe { get(self.host.handle, entity.0, &mut out) })?;
        Ok(out.into())
    }

    /// Moves an entity.
    pub fn set_position(&self, entity: Entity, pos: Vec3) -> Result<()> {
        let set = entry!(self.host, entity_set_position).ok_or(Error::Unsupported)?;
        let pos = PlmVec3::from(pos);
        // SAFETY: the host's entry, our handle, a valid pointer.
        check(unsafe { set(self.host.handle, entity.0, &pos) })
    }

    /// Whether a key (Windows virtual-key code) is down.
    pub fn key_down(&self, vk: u32) -> Result<bool> {
        let get = entry!(self.host, key_down).ok_or(Error::Unsupported)?;
        let mut down = 0u8;
        // SAFETY: the host's entry, our handle, a valid out pointer.
        check(unsafe { get(self.host.handle, vk, &mut down) })?;
        Ok(down != 0)
    }

    /// Calls a script command with up to 32 arguments of 8 bytes and returns
    /// its first `N` (at most 8) results.
    pub fn call<const N: usize>(&self, command: Command, args: &[u64]) -> Result<[u64; N]> {
        if args.len() > abi::CMD_MAX_ARGS || N > abi::CMD_MAX_RESULTS {
            return Err(Error::Args);
        }
        let call = entry!(self.host, cmd_call).ok_or(Error::Unsupported)?;
        let mut out = [0u64; N];
        // SAFETY: the host's entry; the buffers and their lengths are ours.
        check(unsafe { call(self.host.handle, command.0, args.as_ptr(), args.len(), out.as_mut_ptr(), N) })?;
        Ok(out)
    }

    /// The wheels of `vehicle` (the game's two-slot handle) as the title
    /// holds them, by `_IS_VEHICLE_TYRE_BURST`'s numbers (front left, front
    /// right, middle left, middle right, rear left, rear right).
    /// [`Error::Gone`] when the handle names no vehicle now;
    /// [`Error::Unsupported`] from a host before ABI 1.3 or on a game build
    /// where the reads are not verified.
    pub fn vehicle_wheels(&self, vehicle: [u64; 2]) -> Result<[Wheel; abi::PLM_WHEELS_MAX]> {
        let read = entry!(self.host, vehicle_wheels).ok_or(Error::Unsupported)?;
        let mut out = abi::PlmWheels { size: size_of::<abi::PlmWheels>() as u32, ..abi::PlmWheels::default() };
        // SAFETY: the host's entry; the handle's two slots and the struct are ours.
        check(unsafe { read(self.host.handle, vehicle.as_ptr(), &raw mut out) })?;
        let mut wheels = [Wheel::default(); abi::PLM_WHEELS_MAX];
        for (wheel, raw) in wheels.iter_mut().zip(&out.wheel).take(out.count as usize) {
            *wheel = Wheel::from(*raw);
        }
        Ok(wheels)
    }

    /// The gear of `vehicle` (the game's two-slot handle) as its gearbox
    /// holds it. [`Error::Gone`] when the handle names no vehicle now;
    /// [`Error::Unsupported`] from a host before ABI 1.4, on a game build
    /// where the read is not verified, for a vehicle without a gearbox, or
    /// when the gearbox's numbers are not a gearbox's.
    pub fn vehicle_gears(&self, vehicle: [u64; 2]) -> Result<Gears> {
        let read = entry!(self.host, vehicle_gears).ok_or(Error::Unsupported)?;
        let mut out = abi::PlmGears { size: size_of::<abi::PlmGears>() as u32, ..abi::PlmGears::default() };
        // SAFETY: the host's entry; the handle's two slots and the struct are ours.
        check(unsafe { read(self.host.handle, vehicle.as_ptr(), &raw mut out) })?;
        Ok(Gears { gear: out.gear, next: out.next, gears: out.gears })
    }

    /// Why the game's HUD is away now ([`Hud::shown`] when it is not).
    /// [`Error::Unsupported`] from a host before ABI 1.3.
    pub fn hud_hidden(&self) -> Result<Hud> {
        let read = entry!(self.host, hud_hidden).ok_or(Error::Unsupported)?;
        let mut bits = 0u32;
        // SAFETY: the host's entry; the output is ours.
        check(unsafe { read(self.host.handle, &raw mut bits) })?;
        Ok(Hud(bits))
    }

    /// Hands the overlay this tick's shapes ([`draw`]): they replace the
    /// mod's earlier list, and an empty list takes them away. Send it every
    /// tick the shapes should stay. [`Error::Args`] when the host refused the
    /// list (its log says why); [`Error::Unsupported`] from a host before
    /// ABI 1.2 or one that cannot draw.
    pub fn draw(&self, list: &DrawList) -> Result<()> {
        let draw = entry!(self.host, draw).ok_or(Error::Unsupported)?;
        let (cmds, text) = (list.commands(), list.text_bytes());
        // SAFETY: the host's entry; the buffers and their lengths are the list's.
        check(unsafe { draw(self.host.handle, cmds.as_ptr(), cmds.len(), text.as_ptr().cast(), text.len()) })
    }
}

/// One wheel as the title holds it ([`Game::vehicle_wheels`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Wheel {
    /// The title's wheel lookup finds it: it is on the vehicle.
    pub present: bool,
    /// The tyre's health now and when sound, if read.
    pub tyre: Option<(f32, f32)>,
    /// The wheel's own damage, 0 sound to 1 worst (how bent it is or how much
    /// of its health it lost, the larger), if read (ABI 1.4).
    pub damage: Option<f32>,
}

impl Wheel {
    /// The tyre's health as a part of whole (1 sound, 0 flat), if read.
    pub fn tyre_part(&self) -> Option<f32> {
        self.tyre.filter(|(_, max)| *max > 0.0).map(|(now, max)| (now / max).clamp(0.0, 1.0))
    }
}

impl From<abi::PlmWheel> for Wheel {
    fn from(w: abi::PlmWheel) -> Wheel {
        let tyre = (w.flags & abi::PLM_WHEEL_TYRE != 0 && w.tyre_health.is_finite() && w.tyre_max.is_finite())
            .then_some((w.tyre_health, w.tyre_max));
        let damage = (w.flags & abi::PLM_WHEEL_DAMAGE != 0 && w.damage.is_finite()).then(|| w.damage.clamp(0.0, 1.0));
        Wheel { present: w.flags & abi::PLM_WHEEL_PRESENT != 0, tyre, damage }
    }
}

/// A vehicle's gear as its gearbox holds it ([`Game::vehicle_gears`]),
/// numbered as a driver counts it: -1 reverse, 0 neither (no gear of the
/// gearbox's own drives), 1 to [`Gears::gears`] forward.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Gears {
    /// The gear now.
    pub gear: i32,
    /// The gear it shifts to; the gear now when it does not shift.
    pub next: i32,
    /// How many forward gears the gearbox has.
    pub gears: u32,
}

impl Gears {
    /// It shifts now: the gear it goes to is not the gear now.
    pub fn shifting(&self) -> bool {
        self.next != self.gear
    }
}

/// Why the game's HUD is away (`PLM_HUD_*` bits; [`Game::hud_hidden`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hud(pub u32);

impl Hud {
    /// The HUD is shown: nothing hides it.
    pub fn shown(self) -> bool {
        self.0 == 0
    }

    /// Whether one of `bits` (`PLM_HUD_*`) is set.
    pub fn has(self, bits: u32) -> bool {
        self.0 & bits != 0
    }
}

/// An event a mod can subscribe to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Event {
    Tick,
    GameReady,
    SessionStart,
    SessionEnd,
    MenuOpen,
    MenuClose,
    PlayerDied,
    PlayerSpawned,
    VehicleEnter,
    VehicleLeave,
    CutsceneStart,
    CutsceneEnd,
}

impl Event {
    pub const ALL: [Event; 12] = [
        Event::Tick,
        Event::GameReady,
        Event::SessionStart,
        Event::SessionEnd,
        Event::MenuOpen,
        Event::MenuClose,
        Event::PlayerDied,
        Event::PlayerSpawned,
        Event::VehicleEnter,
        Event::VehicleLeave,
        Event::CutsceneStart,
        Event::CutsceneEnd,
    ];

    /// The ABI's `PLM_EVENT_*`.
    pub fn id(self) -> u32 {
        match self {
            Event::Tick => abi::PLM_EVENT_TICK,
            Event::GameReady => abi::PLM_EVENT_GAME_READY,
            Event::SessionStart => abi::PLM_EVENT_SESSION_START,
            Event::SessionEnd => abi::PLM_EVENT_SESSION_END,
            Event::MenuOpen => abi::PLM_EVENT_MENU_OPEN,
            Event::MenuClose => abi::PLM_EVENT_MENU_CLOSE,
            Event::PlayerDied => abi::PLM_EVENT_PLAYER_DIED,
            Event::PlayerSpawned => abi::PLM_EVENT_PLAYER_SPAWNED,
            Event::VehicleEnter => abi::PLM_EVENT_VEHICLE_ENTER,
            Event::VehicleLeave => abi::PLM_EVENT_VEHICLE_LEAVE,
            Event::CutsceneStart => abi::PLM_EVENT_CUTSCENE_START,
            Event::CutsceneEnd => abi::PLM_EVENT_CUTSCENE_END,
        }
    }

    pub fn from_id(id: u32) -> Option<Event> {
        Event::ALL.into_iter().find(|e| e.id() == id)
    }
}

/// What the host says about an event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EventInfo {
    pub event: Event,
    /// The host's in-game frame counter.
    pub frame: u64,
    /// Seconds since the previous tick.
    pub dt: f32,
    /// Event-specific (the vehicle of `VehicleEnter`/`VehicleLeave`).
    pub a: u64,
    pub b: u64,
}

type ActionFn = Box<dyn FnMut(&mut Game<'_>)>;
type EventFn = Box<dyn FnMut(&mut Game<'_>, &EventInfo)>;
type UnloadFn = Box<dyn FnOnce(Host)>;

struct ActionSlot {
    host: Host,
    id: String,
    run: RefCell<ActionFn>,
}

struct EventSlot {
    host: Host,
    event: Event,
    run: RefCell<EventFn>,
}

struct Task {
    host: Host,
    run: Box<dyn FnOnce(&mut Game<'_>) + Send>,
}

// Boxed: each slot's address is the user data the host passes back, so it
// must not move when the Vec grows.
#[allow(clippy::vec_box)]
#[derive(Default)]
struct Slots {
    actions: Vec<Box<ActionSlot>>,
    events: Vec<Box<EventSlot>>,
    unload: Option<UnloadFn>,
}

/// Whether an action id is valid: 1 to 64 of `a-z 0-9 _`.
pub fn valid_action_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// What a mod's start closure registers with.
pub struct Registrar<'a> {
    host: Host,
    slots: &'a mut Slots,
}

impl Registrar<'_> {
    /// The host.
    pub fn host(&self) -> Host {
        self.host
    }

    /// Registers an action: `id` (`a-z 0-9 _`, as in `mod.toml`'s
    /// `[actions]`) and the label the menu and the hotkey list show.
    pub fn action(&mut self, id: &str, label: &str, run: impl FnMut(&mut Game<'_>) + 'static) -> Result<()> {
        if !valid_action_id(id) {
            return Err(Error::Args);
        }
        let register = entry!(self.host, action_register).ok_or(Error::Unsupported)?;
        let slot = Box::new(ActionSlot { host: self.host, id: id.to_owned(), run: RefCell::new(Box::new(run)) });
        let user = std::ptr::from_ref::<ActionSlot>(&slot).cast_mut().cast::<c_void>();
        // SAFETY: the host's entry; `slot` lives in `Slots` until unload.
        check(unsafe {
            register(self.host.handle, text_ptr(id), id.len(), text_ptr(label), label.len(), Some(action_trampoline), user)
        })?;
        self.slots.actions.push(slot);
        Ok(())
    }

    /// Runs `run` on every `event`.
    pub fn on(&mut self, event: Event, run: impl FnMut(&mut Game<'_>, &EventInfo) + 'static) -> Result<()> {
        let subscribe = entry!(self.host, subscribe).ok_or(Error::Unsupported)?;
        let slot = Box::new(EventSlot { host: self.host, event, run: RefCell::new(Box::new(run)) });
        let user = std::ptr::from_ref::<EventSlot>(&slot).cast_mut().cast::<c_void>();
        // SAFETY: the host's entry; `slot` lives in `Slots` until unload.
        check(unsafe { subscribe(self.host.handle, event.id(), Some(event_trampoline), user) })?;
        self.slots.events.push(slot);
        Ok(())
    }

    /// Runs `run` once per in-game frame.
    pub fn on_tick(&mut self, run: impl FnMut(&mut Game<'_>, &EventInfo) + 'static) -> Result<()> {
        self.on(Event::Tick, run)
    }

    /// Runs `run` when the mod is unloaded (game exit, disable, reload).
    /// Release what the mod made: spawned entities, files it holds open.
    pub fn on_unload(&mut self, run: impl FnOnce(Host) + 'static) {
        self.slots.unload = Some(Box::new(run));
    }
}

fn panic_text(payload: &(dyn Any + Send)) -> &str {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s
    } else {
        "a panic without a message"
    }
}

fn fault(host: Host, what: &str, payload: Box<dyn Any + Send>) {
    host.report_fault(&format!("panic in {what}: {}", panic_text(payload.as_ref())));
}

unsafe extern "C" fn action_trampoline(user: *mut c_void) {
    // SAFETY: the pointer we registered; the slot lives until unload.
    let slot = unsafe { &*user.cast::<ActionSlot>() };
    let Ok(mut run) = slot.run.try_borrow_mut() else {
        slot.host.warn(&format!("action {} was started again from inside itself; skipped", slot.id));
        return;
    };
    let outcome = catch_unwind(AssertUnwindSafe(|| Game::lend(slot.host, |game| (*run)(game))));
    if let Err(payload) = outcome {
        fault(slot.host, &format!("action {}", slot.id), payload);
    }
}

unsafe extern "C" fn event_trampoline(user: *mut c_void, data: *const PlmEventData) {
    // SAFETY: the pointer we registered; the slot lives until unload.
    let slot = unsafe { &*user.cast::<EventSlot>() };
    if data.is_null() {
        return;
    }
    // SAFETY: the host's event data, valid for this call.
    let data = unsafe { &*data };
    if (data.size as usize) < size_of::<PlmEventData>() {
        return;
    }
    let info = EventInfo { event: slot.event, frame: data.frame, dt: data.dt, a: data.a, b: data.b };
    let Ok(mut run) = slot.run.try_borrow_mut() else {
        return;
    };
    let outcome = catch_unwind(AssertUnwindSafe(|| Game::lend(slot.host, |game| (*run)(game, &info))));
    if let Err(payload) = outcome {
        fault(slot.host, &format!("{:?} handler", slot.event), payload);
    }
}

unsafe extern "C" fn task_trampoline(user: *mut c_void) {
    // SAFETY: the box `Host::queue` gave the host; it runs each task once.
    let task = unsafe { Box::from_raw(user.cast::<Task>()) };
    let Task { host, run } = *task;
    let outcome = catch_unwind(AssertUnwindSafe(|| Game::lend(host, run)));
    if let Err(payload) = outcome {
        fault(host, "a queued task", payload);
    }
}

/// The mod's state behind the `PlmModV1` it returned: the info first, so a
/// pointer to the state is a pointer to the info.
#[repr(C)]
struct ModState {
    info: PlmModV1,
    host: Host,
    slots: Slots,
}

unsafe extern "C" fn unload_trampoline(user: *mut c_void) {
    // SAFETY: the state `entry` leaked; the host calls on_unload once and
    // nothing of the mod after it.
    let state = unsafe { Box::from_raw(user.cast::<ModState>()) };
    let ModState { host, mut slots, .. } = *state;
    if let Some(run) = slots.unload.take() {
        let outcome = catch_unwind(AssertUnwindSafe(|| run(host)));
        if let Err(payload) = outcome {
            fault(host, "the unload handler", payload);
        }
    }
    drop(slots);
}

#[doc(hidden)]
pub mod __private {
    use super::*;

    /// The body of the `palmline_mod_v1` export that [`register!`] writes.
    ///
    /// # Safety
    ///
    /// `table` and `handle` are what the host passed to the export.
    pub unsafe fn entry<F>(
        table: *const PlmHostV1,
        handle: PlmModHandle,
        id: &'static str,
        version: &'static str,
        init: F,
    ) -> *const PlmModV1
    where
        F: FnOnce(&mut Registrar<'_>) -> Result<()>,
    {
        // SAFETY: as the caller promises.
        let Some(host) = (unsafe { Host::from_raw(table, handle) }) else {
            return std::ptr::null();
        };
        let mut slots = Slots::default();
        let outcome = catch_unwind(AssertUnwindSafe(|| init(&mut Registrar { host, slots: &mut slots })));
        match outcome {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                host.error(&format!("{id} {version} declined to start: {e}"));
                // The host drops what was registered; `slots` goes with it.
                return std::ptr::null();
            }
            Err(payload) => {
                fault(host, "the start of the mod", payload);
                return std::ptr::null();
            }
        }
        let state = Box::into_raw(Box::new(ModState {
            info: PlmModV1 {
                size: size_of::<PlmModV1>() as u32,
                abi_major: abi::ABI_MAJOR,
                abi_minor: abi::ABI_MINOR,
                id: text_ptr(id),
                id_len: id.len(),
                version: text_ptr(version),
                version_len: version.len(),
                on_unload: Some(unload_trampoline),
                user: std::ptr::null_mut(),
            },
            host,
            slots,
        }));
        // SAFETY: just made; the host frees it through on_unload.
        unsafe {
            (*state).info.user = state.cast();
            &raw const (*state).info
        }
    }
}

/// Exports the mod's entry, `palmline_mod_v1`.
///
/// `id` is the mod's id as in `mod.toml`; `version` defaults to the crate's
/// version. The closure registers the mod's actions and handlers and returns
/// `Ok(())`, or an error to decline (the host then loads nothing of it).
#[macro_export]
macro_rules! register {
    (id = $id:literal, version = $version:expr, $init:expr $(,)?) => {
        /// The mod's entry, called by the Palmline host.
        ///
        /// # Safety
        ///
        /// Only the host calls it, with its own table and handle.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn palmline_mod_v1(
            host: *const $crate::abi::PlmHostV1,
            this: $crate::abi::PlmModHandle,
        ) -> *const $crate::abi::PlmModV1 {
            // SAFETY: the host's own table and handle, passed on as given.
            unsafe { $crate::__private::entry(host, this, $id, $version, $init) }
        }
    };
    (id = $id:literal, $init:expr $(,)?) => {
        $crate::register!(id = $id, version = env!("CARGO_PKG_VERSION"), $init);
    };
}
