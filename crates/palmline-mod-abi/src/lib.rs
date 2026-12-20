// SPDX-License-Identifier: GPL-3.0-or-later
//! The Palmline mod ABI: the `#[repr(C)]` mirror of `include/palmline_mod.h`.
//!
//! A mod is a DLL with one export, [`ENTRY_V1`] (`palmline_mod_v1`, of type
//! [`PlmModEntryV1`]). The host calls it once with its function table
//! ([`PlmHostV1`]) and a handle naming the mod ([`PlmModHandle`]); the mod
//! returns its info ([`PlmModV1`]) or null to decline. The rules of the
//! boundary (strings, threads, versioning) are written at the top of the C
//! header; they hold for this mirror word for word.
//!
//! This crate holds only types and constants, no code that runs. The safe
//! layer over it is `palmline-sdk`.
//!
//! Versioning: [`ABI_MAJOR`].[`ABI_MINOR`]. A minor version only appends
//! entries to [`PlmHostV1`]; a mod checks [`PlmHostV1::has`] before it
//! calls one its host may lack. A major version is a new export name.
//!
//! 1.1 appended [`PlmHostV1::phone_message`], 1.2 [`PlmHostV1::draw`] (a
//! mod's shapes over the game, [`PlmDrawCmd`]), 1.3
//! [`PlmHostV1::vehicle_wheels`] (a vehicle's wheels as the title holds
//! them, [`PlmWheels`]) and [`PlmHostV1::hud_hidden`] (why the game's HUD is
//! away now, `PLM_HUD_*`), 1.4 [`PlmHostV1::vehicle_gears`] (a vehicle's gear
//! as its gearbox holds it, [`PlmGears`]) and each wheel's own damage
//! ([`PlmWheel::damage`], [`PLM_WHEEL_DAMAGE`]).
#![cfg_attr(not(test), no_std)]

use core::ffi::{c_char, c_void};

/// The major version of this ABI. A change here is a new export name.
pub const ABI_MAJOR: u16 = 1;
/// The minor version of this ABI. Only appended host entries change it.
pub const ABI_MINOR: u16 = 4;

/// The name of the one export, for `GetProcAddress`.
pub const ENTRY_V1: &str = "palmline_mod_v1";
/// [`ENTRY_V1`], NUL-terminated.
pub const ENTRY_V1_C: &core::ffi::CStr = c"palmline_mod_v1";

/// A result: [`PLM_OK`] or a negative `PLM_E_*`.
pub type PlmResult = i32;
pub const PLM_OK: PlmResult = 0;
/// Not offered by this host or game build.
pub const PLM_E_UNSUPPORTED: PlmResult = -1;
/// A game call outside a game-thread callback.
pub const PLM_E_WRONG_THREAD: PlmResult = -2;
/// The entity no longer exists.
pub const PLM_E_GONE: PlmResult = -3;
/// Try again later.
pub const PLM_E_BUSY: PlmResult = -4;
/// An argument is invalid.
pub const PLM_E_ARGS: PlmResult = -5;
/// The output buffer is too small; `*out_len` holds the size needed.
pub const PLM_E_TOO_SMALL: PlmResult = -6;
/// No such key, action or command.
pub const PLM_E_NOT_FOUND: PlmResult = -7;

pub const PLM_LOG_ERROR: i32 = 1;
pub const PLM_LOG_WARN: i32 = 2;
pub const PLM_LOG_INFO: i32 = 3;
pub const PLM_LOG_DEBUG: i32 = 4;
pub const PLM_LOG_TRACE: i32 = 5;

/// Once per in-game frame, on the game thread.
pub const PLM_EVENT_TICK: u32 = 1;
/// The title reached its first in-game frame.
pub const PLM_EVENT_GAME_READY: u32 = 2;
/// A save was loaded or a new game started.
pub const PLM_EVENT_SESSION_START: u32 = 3;
pub const PLM_EVENT_SESSION_END: u32 = 4;
/// The F2 mod menu opened.
pub const PLM_EVENT_MENU_OPEN: u32 = 5;
pub const PLM_EVENT_MENU_CLOSE: u32 = 6;
pub const PLM_EVENT_PLAYER_DIED: u32 = 7;
pub const PLM_EVENT_PLAYER_SPAWNED: u32 = 8;
/// `a`: the vehicle.
pub const PLM_EVENT_VEHICLE_ENTER: u32 = 9;
/// `a`: the vehicle.
pub const PLM_EVENT_VEHICLE_LEAVE: u32 = 10;
pub const PLM_EVENT_CUTSCENE_START: u32 = 11;
pub const PLM_EVENT_CUTSCENE_END: u32 = 12;

/// [`PlmHostV1::flags`]: the game build was verified, game calls can work.
pub const PLM_HOST_GAME_API: u32 = 0x1;
/// [`PlmHostV1::flags`]: developer reload is on.
pub const PLM_HOST_DEV_RELOAD: u32 = 0x2;

/// The opaque target of [`PlmModHandle`].
#[repr(C)]
pub struct PlmModContext {
    _private: [u8; 0],
}

/// The handle that names the mod in every call back. Opaque.
pub type PlmModHandle = *mut PlmModContext;

/// An entity: pool slot in the low 32 bits, generation in the high 32 bits;
/// 0 is no entity.
pub type PlmEntity = u64;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlmVec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlmEventData {
    /// `size_of::<PlmEventData>()` as the host built it.
    pub size: u32,
    /// `PLM_EVENT_*`.
    pub event: u32,
    /// The host's in-game frame counter.
    pub frame: u64,
    /// Seconds since the previous tick.
    pub dt: f32,
    pub reserved: u32,
    /// Event-specific.
    pub a: u64,
    /// Event-specific.
    pub b: u64,
}

/// [`PlmDrawCmd::kind`]: a box, maybe with round corners or as an outline.
pub const PLM_DRAW_RECT: u32 = 1;
/// A ring, a part of one, a disc or a pie.
pub const PLM_DRAW_ARC: u32 = 2;
pub const PLM_DRAW_LINE: u32 = 3;
pub const PLM_DRAW_TRIANGLE: u32 = 4;
pub const PLM_DRAW_TEXT: u32 = 5;
/// Not a shape: `x`, `y` (fractions of the safe area, 0 to 1) become the
/// anchor of the shapes after it.
pub const PLM_DRAW_ANCHOR: u32 = 6;

/// [`PlmDrawCmd::flags`]: text: `x` is its left edge.
pub const PLM_DRAW_ALIGN_LEFT: u32 = 0x0;
/// Text: `x` is its middle.
pub const PLM_DRAW_ALIGN_CENTER: u32 = 0x1;
/// Text: `x` is its right edge.
pub const PLM_DRAW_ALIGN_RIGHT: u32 = 0x2;
/// Text: the narrow heavy face of the game's headings.
pub const PLM_DRAW_BOLD: u32 = 0x4;
/// Arcs and lines: round ends.
pub const PLM_DRAW_ROUND: u32 = 0x8;
/// Text: `y` is its top (else its middle).
pub const PLM_DRAW_TOP: u32 = 0x10;
/// Text: `y` is its bottom.
pub const PLM_DRAW_BOTTOM: u32 = 0x20;

/// The most shapes in one list.
pub const PLM_DRAW_MAX_CMDS: usize = 256;
/// The most bytes of text in one list.
pub const PLM_DRAW_MAX_TEXT: usize = 4096;
/// The most bytes of one text.
pub const PLM_DRAW_MAX_TEXT_LEN: usize = 128;

/// The wheels [`PlmWheels`] has room for, by `_IS_VEHICLE_TYRE_BURST`'s
/// numbers: front left, front right, middle left, middle right, rear left,
/// rear right.
pub const PLM_WHEELS_MAX: usize = 6;
/// [`PlmWheel::flags`]: the title's wheel lookup finds the wheel (it is on
/// the vehicle).
pub const PLM_WHEEL_PRESENT: u32 = 0x1;
/// [`PlmWheel::flags`]: [`PlmWheel::tyre_health`] and [`PlmWheel::tyre_max`]
/// were read.
pub const PLM_WHEEL_TYRE: u32 = 0x2;
/// [`PlmWheel::flags`]: [`PlmWheel::damage`] was read (a 1.4 host; a 1.3
/// host leaves the flag and the field 0).
pub const PLM_WHEEL_DAMAGE: u32 = 0x4;

/// One wheel of [`PlmWheels`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlmWheel {
    /// `PLM_WHEEL_*`.
    pub flags: u32,
    /// The tyre's health now: 0 flat, [`PlmWheel::tyre_max`] sound.
    pub tyre_health: f32,
    /// The tyre's health when sound.
    pub tyre_max: f32,
    /// The wheel's own damage, 0 sound to 1 worst: the larger of how bent it
    /// is and how much of its health it lost (1.4; 0 before).
    pub damage: f32,
}

/// A vehicle's wheels ([`PlmHostV1::vehicle_wheels`]).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlmWheels {
    /// `size_of::<PlmWheels>()` as the mod built it (in).
    pub size: u32,
    /// How many of [`PlmWheels::wheel`] the host filled (out).
    pub count: u32,
    pub wheel: [PlmWheel; PLM_WHEELS_MAX],
}

/// A vehicle's gear as its gearbox holds it ([`PlmHostV1::vehicle_gears`]).
/// A gear is numbered as a driver counts it: -1 reverse, 0 neither (no
/// gear of the gearbox's own drives), 1 to [`PlmGears::gears`] forward.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlmGears {
    /// `size_of::<PlmGears>()` as the mod built it (in).
    pub size: u32,
    /// The gear now (out).
    pub gear: i32,
    /// The gear it shifts to; the gear now when it does not shift (out).
    pub next: i32,
    /// How many forward gears the gearbox has (out).
    pub gears: u32,
}

/// [`PlmHostV1::hud_hidden`]: a menu of Palmline's (F1, F2, F8) is open.
pub const PLM_HUD_MENU: u32 = 0x1;
/// The game's clock stands while the game ticks: its pause menu, its map.
pub const PLM_HUD_PAUSED: u32 = 0x2;
/// The cinematic camera renders.
pub const PLM_HUD_CINEMATIC: u32 = 0x4;
/// The gameplay camera does not render: a cut scene, a scripted camera.
pub const PLM_HUD_CAMERA: u32 = 0x8;
/// The screen is faded out or fading out.
pub const PLM_HUD_FADED: u32 = 0x10;
/// A switch between characters is in progress.
pub const PLM_HUD_SWITCH: u32 = 0x20;
/// A loading screen is up.
pub const PLM_HUD_LOADING: u32 = 0x40;

/// One shape of a mod's list ([`PlmHostV1::draw`]). The place is the game's
/// picture inset by 4 % at each edge (the safe area); every length is in its
/// heights ("u"); a point `x`, `y` is in u from the anchor (a point of the
/// safe area in fractions of it, set by [`PLM_DRAW_ANCHOR`], at first its
/// top left); angles are degrees from straight up, clockwise. What `w`, `h`,
/// `a`, `b` are depends on the kind; the C header says it per kind.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlmDrawCmd {
    /// `PLM_DRAW_RECT` .. `PLM_DRAW_ANCHOR`.
    pub kind: u32,
    /// 0xRRGGBBAA.
    pub rgba: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub a: f32,
    pub b: f32,
    /// Text: the offset of its bytes in the list's text.
    pub text: u32,
    /// Text: how many bytes.
    pub text_len: u32,
    /// `PLM_DRAW_*` flags.
    pub flags: u32,
    pub reserved: u32,
}

pub type PlmEventFn = Option<unsafe extern "C" fn(user: *mut c_void, data: *const PlmEventData)>;
pub type PlmActionFn = Option<unsafe extern "C" fn(user: *mut c_void)>;
pub type PlmTaskFn = Option<unsafe extern "C" fn(user: *mut c_void)>;
pub type PlmUnloadFn = Option<unsafe extern "C" fn(user: *mut c_void)>;

/// What the host offers. Version 1.0 has every entry.
#[repr(C)]
pub struct PlmHostV1 {
    /// `size_of::<PlmHostV1>()` as the host built it.
    pub size: u32,
    pub abi_major: u16,
    pub abi_minor: u16,
    /// `PLM_HOST_*`.
    pub flags: u32,
    pub reserved0: u32,
    pub palmline_version: *const c_char,
    pub palmline_version_len: usize,
    /// BLAKE3 of the game executable; all zero when unknown.
    pub game_blake3: [u8; 32],

    pub log: Option<unsafe extern "C" fn(this: PlmModHandle, level: i32, text: *const c_char, len: usize)>,
    pub report_fault: Option<unsafe extern "C" fn(this: PlmModHandle, text: *const c_char, len: usize)>,

    pub setting_get: Option<
        unsafe extern "C" fn(
            this: PlmModHandle,
            key: *const c_char,
            key_len: usize,
            out: *mut c_char,
            out_cap: usize,
            out_len: *mut usize,
        ) -> PlmResult,
    >,
    pub setting_set: Option<
        unsafe extern "C" fn(
            this: PlmModHandle,
            key: *const c_char,
            key_len: usize,
            value: *const c_char,
            value_len: usize,
        ) -> PlmResult,
    >,

    pub store_get: Option<
        unsafe extern "C" fn(
            this: PlmModHandle,
            key: *const c_char,
            key_len: usize,
            out: *mut u8,
            out_cap: usize,
            out_len: *mut usize,
        ) -> PlmResult,
    >,
    pub store_put: Option<
        unsafe extern "C" fn(this: PlmModHandle, key: *const c_char, key_len: usize, data: *const u8, len: usize) -> PlmResult,
    >,
    pub store_remove: Option<unsafe extern "C" fn(this: PlmModHandle, key: *const c_char, key_len: usize) -> PlmResult>,

    pub action_register: Option<
        unsafe extern "C" fn(
            this: PlmModHandle,
            id: *const c_char,
            id_len: usize,
            label: *const c_char,
            label_len: usize,
            func: PlmActionFn,
            user: *mut c_void,
        ) -> PlmResult,
    >,
    pub subscribe: Option<unsafe extern "C" fn(this: PlmModHandle, event: u32, func: PlmEventFn, user: *mut c_void) -> PlmResult>,
    pub queue: Option<unsafe extern "C" fn(this: PlmModHandle, func: PlmTaskFn, user: *mut c_void) -> PlmResult>,

    pub cmd_call: Option<
        unsafe extern "C" fn(
            this: PlmModHandle,
            hash: u64,
            args: *const u64,
            n_args: usize,
            out: *mut u64,
            n_out: usize,
        ) -> PlmResult,
    >,
    pub player_ped: Option<unsafe extern "C" fn(this: PlmModHandle, out: *mut PlmEntity) -> PlmResult>,
    pub entity_position: Option<unsafe extern "C" fn(this: PlmModHandle, entity: PlmEntity, out: *mut PlmVec3) -> PlmResult>,
    pub entity_set_position:
        Option<unsafe extern "C" fn(this: PlmModHandle, entity: PlmEntity, pos: *const PlmVec3) -> PlmResult>,

    pub key_down: Option<unsafe extern "C" fn(this: PlmModHandle, vk: u32, out_down: *mut u8) -> PlmResult>,

    // 1.1
    /// A message in the game's own notice: who it is from, the text, the
    /// game's 64-bit picture hash (0: the host's default). Queued; shown at
    /// a later game tick. Any thread.
    pub phone_message: Option<
        unsafe extern "C" fn(
            this: PlmModHandle,
            from: *const c_char,
            from_len: usize,
            text: *const c_char,
            text_len: usize,
            picture: u64,
        ) -> PlmResult,
    >,

    // 1.2
    /// The mod's shapes over the game from now on, in place of those it sent
    /// before: `n_cmds` of [`PlmDrawCmd`] and the text they name. The host
    /// copies both and checks every value. Game-thread callbacks only.
    pub draw: Option<
        unsafe extern "C" fn(
            this: PlmModHandle,
            cmds: *const PlmDrawCmd,
            n_cmds: usize,
            text: *const c_char,
            text_len: usize,
        ) -> PlmResult,
    >,

    // 1.3
    /// The wheels of `vehicle` (the game's two-slot handle, as `cmd_call`
    /// takes it) as the title holds them, read where the title's own
    /// commands read them. `PLM_E_GONE` when the handle names no vehicle
    /// now; `PLM_E_UNSUPPORTED` on a game build where the reads are not
    /// verified. Game-thread callbacks only.
    pub vehicle_wheels: Option<unsafe extern "C" fn(this: PlmModHandle, vehicle: *const u64, out: *mut PlmWheels) -> PlmResult>,
    /// Why the game's HUD is away now (`PLM_HUD_*`; 0: it is shown).
    /// Game-thread callbacks only.
    pub hud_hidden: Option<unsafe extern "C" fn(this: PlmModHandle, out: *mut u32) -> PlmResult>,

    // 1.4
    /// The gear of `vehicle` (as [`PlmHostV1::vehicle_wheels`] takes it) as
    /// its gearbox holds it. `PLM_E_GONE` when the handle names no vehicle
    /// now; `PLM_E_UNSUPPORTED` on a game build where the read is not
    /// verified, for a vehicle without a gearbox, or when the gearbox's
    /// numbers are not a gearbox's. Game-thread callbacks only.
    pub vehicle_gears: Option<unsafe extern "C" fn(this: PlmModHandle, vehicle: *const u64, out: *mut PlmGears) -> PlmResult>,
}

/// The most arguments [`PlmHostV1::cmd_call`] takes.
pub const CMD_MAX_ARGS: usize = 32;
/// The most results [`PlmHostV1::cmd_call`] returns.
pub const CMD_MAX_RESULTS: usize = 8;

impl PlmHostV1 {
    /// Whether the host's table reaches past `end`, the offset just after an
    /// entry (`offset_of!(PlmHostV1, field) + size_of::<usize>()`): the
    /// `PLM_HOST_HAS` of the header.
    pub const fn has(&self, end: usize) -> bool {
        self.size as usize >= end
    }
}

/// Every entry a host of version 1.0 has: the size its table is at least.
pub const HOST_V1_0_SIZE: usize = 184;
/// Every entry a host of version 1.1 has ([`PlmHostV1::phone_message`] appended).
pub const HOST_V1_1_SIZE: usize = 192;
/// Every entry a host of version 1.2 has ([`PlmHostV1::draw`] appended).
pub const HOST_V1_2_SIZE: usize = 200;
/// Every entry a host of version 1.3 has ([`PlmHostV1::vehicle_wheels`] and
/// [`PlmHostV1::hud_hidden`] appended).
pub const HOST_V1_3_SIZE: usize = 216;
/// Every entry a host of version 1.4 has ([`PlmHostV1::vehicle_gears`] appended).
pub const HOST_V1_4_SIZE: usize = core::mem::size_of::<PlmHostV1>();

/// What the mod returns. It stays valid until `on_unload` returns.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PlmModV1 {
    /// `size_of::<PlmModV1>()` as the mod built it.
    pub size: u32,
    pub abi_major: u16,
    pub abi_minor: u16,
    /// = the id in `mod.toml`.
    pub id: *const c_char,
    pub id_len: usize,
    /// = the version in `mod.toml`.
    pub version: *const c_char,
    pub version_len: usize,
    pub on_unload: PlmUnloadFn,
    pub user: *mut c_void,
}

/// The type of the `palmline_mod_v1` export.
pub type PlmModEntryV1 = unsafe extern "C" fn(host: *const PlmHostV1, this: PlmModHandle) -> *const PlmModV1;

// The layout the C header gives on 64-bit targets (Windows x64 and Linux
// x86_64 alike: every field is naturally aligned, no packing).
#[cfg(target_pointer_width = "64")]
const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<PlmVec3>() == 12);
    assert!(size_of::<PlmEventData>() == 40);
    assert!(offset_of!(PlmEventData, a) == 24);
    assert!(size_of::<PlmModV1>() == 56);
    assert!(offset_of!(PlmModV1, on_unload) == 40);
    assert!(offset_of!(PlmHostV1, game_blake3) == 32);
    assert!(offset_of!(PlmHostV1, log) == 64);
    assert!(offset_of!(PlmHostV1, key_down) == 176);
    assert!(offset_of!(PlmHostV1, phone_message) == HOST_V1_0_SIZE);
    assert!(offset_of!(PlmHostV1, draw) == HOST_V1_1_SIZE);
    assert!(offset_of!(PlmHostV1, vehicle_wheels) == HOST_V1_2_SIZE);
    assert!(offset_of!(PlmHostV1, vehicle_gears) == HOST_V1_3_SIZE);
    assert!(size_of::<PlmHostV1>() == 224);
    assert!(size_of::<PlmGears>() == 16);
    assert!(size_of::<PlmWheel>() == 16);
    assert!(size_of::<PlmWheels>() == 8 + 16 * PLM_WHEELS_MAX);
    assert!(size_of::<PlmDrawCmd>() == 48);
    assert!(offset_of!(PlmDrawCmd, text) == 32);
};

#[cfg(test)]
mod tests;
