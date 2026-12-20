// SPDX-License-Identifier: GPL-3.0-or-later
//! The Rust mirror against the C header: the same fields in the same order
//! at increasing offsets, the same constants, the same sizes.

extern crate std;

use super::*;
use core::mem::{offset_of, size_of};
use std::string::{String, ToString};
use std::vec::Vec;

const HEADER: &str = include_str!("../include/palmline_mod.h");

/// The header without its comments.
fn header_code() -> String {
    let mut out = String::new();
    let mut rest = HEADER;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        let end = rest[start..].find("*/").expect("unterminated comment") + start + 2;
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// The field names of `typedef struct NAME { ... } NAME;` in the header, in order.
fn header_fields(name: &str) -> Vec<String> {
    let code = header_code();
    let open = format!("typedef struct {name} {{");
    let start = code.find(&open).unwrap_or_else(|| panic!("{name} is not in the header")) + open.len();
    let end = code[start..].find(&format!("}} {name};")).expect("struct end") + start;
    code[start..end]
        .split(';')
        .map(str::trim)
        .filter(|piece| !piece.is_empty())
        .map(|piece| {
            if let Some(at) = piece.find("(*") {
                let rest = &piece[at + 2..];
                rest[..rest.find(')').expect("fn pointer name")].trim().to_string()
            } else {
                let last = piece.split_whitespace().last().expect("field");
                let last = last.split('[').next().unwrap_or(last);
                last.trim_start_matches('*').to_string()
            }
        })
        .collect()
}

/// The `#define NAME <integer>` of the header.
fn header_define(name: &str) -> i64 {
    let code = header_code();
    for line in code.lines() {
        let mut words = line.split_whitespace();
        if words.next() == Some("#define") && words.next() == Some(name) {
            let value: String = words.collect::<Vec<_>>().join("");
            let value = value.trim_start_matches('(').trim_end_matches(')').trim_end_matches('u');
            return if let Some(hex) = value.strip_prefix("0x") {
                i64::from_str_radix(hex, 16).unwrap()
            } else {
                value.parse().unwrap_or_else(|_| panic!("{name} = {value}"))
            };
        }
    }
    panic!("#define {name} is not in the header")
}

macro_rules! fields {
    ($ty:ty; $($field:ident),* $(,)?) => {
        [$((stringify!($field), offset_of!($ty, $field))),*]
    };
}

fn check(name: &str, rust: &[(&str, usize)]) {
    let header = header_fields(name);
    let names: Vec<&str> = rust.iter().map(|(n, _)| *n).collect();
    // `self` is a keyword in Rust; the mirror calls the parameter `this`,
    // which is not a field, so the names compare one to one.
    assert_eq!(header, names, "{name}: the fields of the header and of the mirror differ");
    for pair in rust.windows(2) {
        assert!(pair[0].1 < pair[1].1, "{name}: {} is not after {}", pair[1].0, pair[0].0);
    }
}

#[test]
fn host_table_matches_the_header() {
    check(
        "PlmHostV1",
        &fields!(PlmHostV1;
            size, abi_major, abi_minor, flags, reserved0, palmline_version, palmline_version_len,
            game_blake3, log, report_fault, setting_get, setting_set, store_get, store_put,
            store_remove, action_register, subscribe, queue, cmd_call, player_ped,
            entity_position, entity_set_position, key_down, phone_message, draw, vehicle_wheels,
            hud_hidden, vehicle_gears),
    );
}

#[test]
fn mod_info_matches_the_header() {
    check("PlmModV1", &fields!(PlmModV1; size, abi_major, abi_minor, id, id_len, version, version_len, on_unload, user));
}

#[test]
fn event_data_and_vec3_match_the_header() {
    check("PlmEventData", &fields!(PlmEventData; size, event, frame, dt, reserved, a, b));
    check("PlmVec3", &fields!(PlmVec3; x, y, z));
}

#[test]
fn the_draw_command_matches_the_header() {
    check("PlmDrawCmd", &fields!(PlmDrawCmd; kind, rgba, x, y, w, h, a, b, text, text_len, flags, reserved));
}

#[test]
fn the_wheels_match_the_header() {
    check("PlmWheel", &fields!(PlmWheel; flags, tyre_health, tyre_max, damage));
    check("PlmWheels", &fields!(PlmWheels; size, count, wheel));
}

#[test]
fn the_gears_match_the_header() {
    check("PlmGears", &fields!(PlmGears; size, gear, next, gears));
}

#[test]
fn constants_match_the_header() {
    let pairs: &[(&str, i64)] = &[
        ("PLM_ABI_MAJOR", ABI_MAJOR as i64),
        ("PLM_ABI_MINOR", ABI_MINOR as i64),
        ("PLM_OK", PLM_OK as i64),
        ("PLM_E_UNSUPPORTED", PLM_E_UNSUPPORTED as i64),
        ("PLM_E_WRONG_THREAD", PLM_E_WRONG_THREAD as i64),
        ("PLM_E_GONE", PLM_E_GONE as i64),
        ("PLM_E_BUSY", PLM_E_BUSY as i64),
        ("PLM_E_ARGS", PLM_E_ARGS as i64),
        ("PLM_E_TOO_SMALL", PLM_E_TOO_SMALL as i64),
        ("PLM_E_NOT_FOUND", PLM_E_NOT_FOUND as i64),
        ("PLM_LOG_ERROR", PLM_LOG_ERROR as i64),
        ("PLM_LOG_WARN", PLM_LOG_WARN as i64),
        ("PLM_LOG_INFO", PLM_LOG_INFO as i64),
        ("PLM_LOG_DEBUG", PLM_LOG_DEBUG as i64),
        ("PLM_LOG_TRACE", PLM_LOG_TRACE as i64),
        ("PLM_EVENT_TICK", PLM_EVENT_TICK as i64),
        ("PLM_EVENT_GAME_READY", PLM_EVENT_GAME_READY as i64),
        ("PLM_EVENT_SESSION_START", PLM_EVENT_SESSION_START as i64),
        ("PLM_EVENT_SESSION_END", PLM_EVENT_SESSION_END as i64),
        ("PLM_EVENT_MENU_OPEN", PLM_EVENT_MENU_OPEN as i64),
        ("PLM_EVENT_MENU_CLOSE", PLM_EVENT_MENU_CLOSE as i64),
        ("PLM_EVENT_PLAYER_DIED", PLM_EVENT_PLAYER_DIED as i64),
        ("PLM_EVENT_PLAYER_SPAWNED", PLM_EVENT_PLAYER_SPAWNED as i64),
        ("PLM_EVENT_VEHICLE_ENTER", PLM_EVENT_VEHICLE_ENTER as i64),
        ("PLM_EVENT_VEHICLE_LEAVE", PLM_EVENT_VEHICLE_LEAVE as i64),
        ("PLM_EVENT_CUTSCENE_START", PLM_EVENT_CUTSCENE_START as i64),
        ("PLM_EVENT_CUTSCENE_END", PLM_EVENT_CUTSCENE_END as i64),
        ("PLM_HOST_GAME_API", PLM_HOST_GAME_API as i64),
        ("PLM_HOST_DEV_RELOAD", PLM_HOST_DEV_RELOAD as i64),
        ("PLM_DRAW_RECT", PLM_DRAW_RECT as i64),
        ("PLM_DRAW_ARC", PLM_DRAW_ARC as i64),
        ("PLM_DRAW_LINE", PLM_DRAW_LINE as i64),
        ("PLM_DRAW_TRIANGLE", PLM_DRAW_TRIANGLE as i64),
        ("PLM_DRAW_TEXT", PLM_DRAW_TEXT as i64),
        ("PLM_DRAW_ANCHOR", PLM_DRAW_ANCHOR as i64),
        ("PLM_DRAW_ALIGN_LEFT", PLM_DRAW_ALIGN_LEFT as i64),
        ("PLM_DRAW_ALIGN_CENTER", PLM_DRAW_ALIGN_CENTER as i64),
        ("PLM_DRAW_ALIGN_RIGHT", PLM_DRAW_ALIGN_RIGHT as i64),
        ("PLM_DRAW_BOLD", PLM_DRAW_BOLD as i64),
        ("PLM_DRAW_ROUND", PLM_DRAW_ROUND as i64),
        ("PLM_DRAW_TOP", PLM_DRAW_TOP as i64),
        ("PLM_DRAW_BOTTOM", PLM_DRAW_BOTTOM as i64),
        ("PLM_DRAW_MAX_CMDS", PLM_DRAW_MAX_CMDS as i64),
        ("PLM_DRAW_MAX_TEXT", PLM_DRAW_MAX_TEXT as i64),
        ("PLM_DRAW_MAX_TEXT_LEN", PLM_DRAW_MAX_TEXT_LEN as i64),
        ("PLM_WHEELS_MAX", PLM_WHEELS_MAX as i64),
        ("PLM_WHEEL_PRESENT", PLM_WHEEL_PRESENT as i64),
        ("PLM_WHEEL_TYRE", PLM_WHEEL_TYRE as i64),
        ("PLM_WHEEL_DAMAGE", PLM_WHEEL_DAMAGE as i64),
        ("PLM_HUD_MENU", PLM_HUD_MENU as i64),
        ("PLM_HUD_PAUSED", PLM_HUD_PAUSED as i64),
        ("PLM_HUD_CINEMATIC", PLM_HUD_CINEMATIC as i64),
        ("PLM_HUD_CAMERA", PLM_HUD_CAMERA as i64),
        ("PLM_HUD_FADED", PLM_HUD_FADED as i64),
        ("PLM_HUD_SWITCH", PLM_HUD_SWITCH as i64),
        ("PLM_HUD_LOADING", PLM_HUD_LOADING as i64),
    ];
    for (name, value) in pairs {
        assert_eq!(header_define(name), *value, "{name}");
    }
}

#[test]
fn the_entry_name_matches_the_header() {
    assert!(HEADER.contains(&format!("#define PLM_ENTRY_V1 \"{ENTRY_V1}\"")));
    assert_eq!(ENTRY_V1_C.to_str().unwrap(), ENTRY_V1);
    assert!(HEADER.contains("palmline_mod_v1(const PlmHostV1 *host, PlmModHandle self)"));
}

#[test]
fn has_compares_against_the_size_the_host_gives() {
    // A host of an older minor: its table ends before `key_down`.
    let end_of_key_down = offset_of!(PlmHostV1, key_down) + size_of::<usize>();
    assert_eq!(end_of_key_down, HOST_V1_0_SIZE);
    // 1.1 appended `phone_message`; a 1.0 host's table does not reach it.
    let end_of_phone = offset_of!(PlmHostV1, phone_message) + size_of::<usize>();
    assert_eq!(end_of_phone, HOST_V1_1_SIZE);
    // 1.2 appended `draw`; a 1.1 host's table does not reach it.
    let end_of_draw = offset_of!(PlmHostV1, draw) + size_of::<usize>();
    assert_eq!(end_of_draw, HOST_V1_2_SIZE);
    // SAFETY: every field of the table is an integer, a raw pointer or an
    // `Option` of a function pointer, for which all zero bits are valid.
    let mut host: PlmHostV1 = unsafe { core::mem::zeroed() };
    host.size = HOST_V1_0_SIZE as u32;
    assert!(host.has(end_of_key_down));
    assert!(!host.has(end_of_phone));
    host.size = HOST_V1_1_SIZE as u32;
    assert!(host.has(end_of_phone) && !host.has(end_of_draw));
    // 1.3 appended `vehicle_wheels` and `hud_hidden`; a 1.2 host's table reaches neither.
    let end_of_wheels = offset_of!(PlmHostV1, vehicle_wheels) + size_of::<usize>();
    let end_of_hud = offset_of!(PlmHostV1, hud_hidden) + size_of::<usize>();
    assert_eq!(end_of_hud, HOST_V1_3_SIZE);
    host.size = HOST_V1_2_SIZE as u32;
    assert!(host.has(end_of_draw) && !host.has(end_of_wheels) && !host.has(end_of_hud));
    host.size = HOST_V1_3_SIZE as u32;
    assert!(host.has(end_of_wheels) && host.has(end_of_hud));
    // 1.4 appended `vehicle_gears`; a 1.3 host's table does not reach it.
    let end_of_gears = offset_of!(PlmHostV1, vehicle_gears) + size_of::<usize>();
    assert_eq!(end_of_gears, HOST_V1_4_SIZE);
    assert!(!host.has(end_of_gears));
    host.size = HOST_V1_4_SIZE as u32;
    assert!(host.has(end_of_gears));
    host.size = HOST_V1_0_SIZE as u32 - 8;
    assert!(!host.has(end_of_key_down));
    assert!(host.has(offset_of!(PlmHostV1, entity_set_position) + size_of::<usize>()));
}

#[test]
fn the_header_names_this_licence() {
    assert!(HEADER.starts_with("/* SPDX-License-Identifier: GPL-3.0-or-later */"));
}
