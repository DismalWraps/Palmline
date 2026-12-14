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
#![cfg_attr(not(test), no_std)]

use core::ffi::{c_char, c_void};

/// The major version of this ABI. A change here is a new export name.
pub const ABI_MAJOR: u16 = 1;
/// The minor version of this ABI. Only appended host entries change it.
pub const ABI_MINOR: u16 = 1;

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
pub const HOST_V1_1_SIZE: usize = core::mem::size_of::<PlmHostV1>();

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
    assert!(size_of::<PlmHostV1>() == 192);
};

#[cfg(test)]
mod tests;
