// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md.

use crate::log;
use crate::mem::read;
use crate::scriptthread::{self as st, native};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const EVENT_TYPE: u64 = 0xB73A_81DD_DB2C_9477;
pub const SKIP_STAGE: u32 = 4;
const SUBMIT_SCRIPT_EVENT: u64 = 0xE220_C232_4E22_7F3C;
const GET_PLAYER_INDEX: u64 = 0x26A8_372B_B81C_7A4F;

fn owns_event() -> bool {
    crate::scriptspawn::owns(EVENT_TYPE)
}

pub fn send(code: u32) -> String {
    match submit(EVENT_TYPE, owns_event, code) {
        Some((Ok(s), t)) => {
            log!("mission: event {code} sent from thread {t}: {s}");
            if code == SKIP_STAGE { "skip sent (mission stages only)".into() } else { format!("mission event {code} sent") }
        }
        Some((Err(e), _)) => format!("skip failed: {e}"),
        None => "skip failed: no script thread with the mission event type".into(),
    }
}

pub fn submit(ty: u64, want: fn() -> bool, code: u32) -> Option<(Result<String, String>, u64)> {
    st::call_in(0, want, Duration::from_secs(5), move || {
        let rec = crate::scriptspawn::type_record(ty);
        if rec == 0 {
            return Err("no event type in this script program".to_string());
        }
        let size = read::<u16>(rec + 0x70).unwrap_or(0);
        let id = read::<u32>(rec + 0x18).unwrap_or(0);
        let mut payload = [0u64; 0x1b0 / 8];
        payload[0] = u64::from(code);
        let tyo = [0u64, 0, rec];
        let player = native(GET_PLAYER_INDEX, &[]).map_or(0, |r| r[0]);
        let mut bits = 1u64 << (player & 63);
        native(SUBMIT_SCRIPT_EVENT, &[payload.as_ptr() as u64, tyo.as_ptr() as u64, &mut bits as *mut u64 as u64]).ok_or("command not bound")?;
        Ok(format!("record {rec:#x} id {id:#x} size {size}"))
    })
}

pub fn skip() -> String {
    send(SKIP_STAGE)
}

const IS_PED_DEAD_OR_DYING: u64 = 0x7736_AFC7_CCE8_2124;
const IS_PLAYER_BEING_ARRESTED: u64 = 0x9C3A_7C8B_37E7_C516;
pub(crate) const IS_SCREEN_FADED_OUT: u64 = 0x20D0_07B8_0AB8_D37F;
const SET_CONTROL_VALUE_NEXT_FRAME: u64 = 0x045C_4FA1_175D_A798;
const INPUT_GAME_MENU_OPTION: u64 = 0xFBD7_B3E6;
const WINDOW_MS: u64 = 30_000;
static FAIL: AtomicU64 = AtomicU64::new(0);
const FADED: u64 = 1 << 63;

fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

pub fn fail_tick(ped: [u64; 2]) {
    let b = |r: Option<[u64; 4]>| r.is_some_and(|r| r[0] & 0xff != 0);
    let failing = b(native(IS_PED_DEAD_OR_DYING, &[ped[0], ped[1], 1])) || b(native(IS_PLAYER_BEING_ARRESTED, &[ped[0], ped[1], 1]));
    let now = now_ms();
    let mut f = FAIL.load(Ordering::Relaxed);
    if f != 0 && now - (f & !FADED) > WINDOW_MS {
        f = 0;
    }
    if f == 0 {
        if failing {
            log!("mission: player down, auto-skip armed");
            f = now;
        }
    } else if f & FADED == 0 && b(native(IS_SCREEN_FADED_OUT, &[])) {
        f |= FADED;
    }
    FAIL.store(f, Ordering::Relaxed);
    if f & FADED == 0 {
        return;
    }
    let t = (now - (f & !FADED)) % 1000;
    if t % 500 < 200 {
        native(SET_CONTROL_VALUE_NEXT_FRAME, &[if t < 500 { 0 } else { 2 }, INPUT_GAME_MENU_OPTION, u64::from(1.0f32.to_bits())]);
    }
}
