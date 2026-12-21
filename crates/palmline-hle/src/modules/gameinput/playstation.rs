//! PlayStation pads read straight from HID: the PS4's DualShock 4 (both
//! revisions and Sony's wireless adapter) and the PS5's DualSense and
//! DualSense Edge. They are not XInput devices, so without a remapper (Steam
//! Input, DS4Windows) XInput never lists them. Reports can be USB or
//! Bluetooth. A scan thread looks for new pads every [`SCAN`]; each pad has a
//! reader thread that keeps its latest state until the pad goes away, and
//! sends the pad the motor speeds the title last asked for. By default XInput
//! has priority over HID, since a remapper can present the same pad twice.
//!
//! Unset, `PALMLINE_DS_TRIGGERS` defaults to on when a PlayStation controller is
//! detected (forwarding the title's PS5 adaptive-trigger effects, light bar, R2
//! vehicle notch and PS5 rumble curve); set `0` to turn them off.
//!
//! The DualShock 4 reading and the rumble reports (both pads, with the CRC
//! that Bluetooth output reports carry) are ported from
//! FrancescoGelosoEterea/VIscosity, commit d8db7a0 (`gameinput/hid.rs`, by
//! marquezini), GPL-3.0 like this crate. Its report layouts are the ones
//! Linux's `hid-playstation` and `hid-sony` drivers read and write. This
//! reader opens Sony's pads only; other HID pads are [`super::generic`]'s.
//!
//! This file holds the pads' reports, their trigger effects and light bar
//! and the title's hook; its modules are files of their own: `host` (the
//! HID side on Windows: the scan, the readers, the writes) and `tests`.

#[cfg(windows)]
pub(super) use host::{BluetoothHaptics, hid_paths, pads_into, rumble, stop_rumble};
use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, UP, VIEW, X, Y,
};

#[cfg(windows)]
mod host;
#[cfg(test)]
mod tests;

const SONY: u16 = 0x054C;
/// The DualShock 4 wireless adapter: a USB device that sends the USB
/// reports of the pad paired with it, and reports while no pad is.
const DONGLE: u16 = 0x0BA0;

/// The pads we read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sony {
    DualShock4,
    DualSense,
}

impl Sony {
    /// The pad with this vendor and product id, `None` for anything else.
    pub(super) fn of(vendor: u16, product: u16) -> Option<Sony> {
        match (vendor, product) {
            // Both revisions, and the wireless adapter.
            (SONY, 0x05C4 | 0x09CC | DONGLE) => Some(Sony::DualShock4),
            // DualSense and DualSense Edge (not PSVR2's Sense pads, 0x0E45 / 0x0E46).
            (SONY, 0x0CE6 | 0x0DF2) => Some(Sony::DualSense),
            _ => None,
        }
    }

    /// The calibration feature report: asking for it switches a pad on
    /// Bluetooth from its short reports to the full ones.
    #[cfg(windows)]
    fn full_reports_feature(self) -> u8 {
        match self {
            Sony::DualShock4 => 0x02,
            Sony::DualSense => 0x05,
        }
    }

    /// The feature report with the pad's Bluetooth address at 1..7: the
    /// DualSense's on both transports, the DualShock 4's over USB only.
    #[cfg(windows)]
    fn pairing_feature(self) -> u8 {
        match self {
            Sony::DualShock4 => 0x12,
            Sony::DualSense => 0x09,
        }
    }

    #[cfg(windows)]
    fn name(self) -> &'static str {
        match self {
            Sony::DualShock4 => "DualShock 4",
            Sony::DualSense => "DualSense",
        }
    }
}

/// One DualSense adaptive-trigger effect: the eleven bytes Sony's output
/// report carries (mode, then ten parameters).
pub(super) type Trigger = [u8; 11];

/// The latest effect on each trigger. Zero mode means no active effect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Triggers {
    pub left: Trigger,
    pub right: Trigger,
}

/// Real adaptive-trigger & lightbar presets as the title's PlayStation version sets them
/// (its control settings), for the 1.0.2.1 build.
pub(super) mod title_presets {
    use super::{Trigger, encode_multi_position};

    /// 10-zone `Strength` curves (`0` = disabled, `1..=8` = resistance level).
    pub const RIFLE_SHOTGUN_SNIPER: [u8; 10] = [1, 1, 1, 1, 1, 1, 1, 2, 2, 1];
    pub const VEH_BRAKE_HEAVY: [u8; 10] = [0, 0, 0, 2, 3, 5, 5, 3, 2, 2];

    /// Lightbar RGB colors from `<Category>lightEffects</Category>`.
    pub const LIGHTBAR_MAGENTA: [u8; 3] = [0xF3, 0x30, 0xD9];
    pub const LIGHTBAR_RED: [u8; 3] = [0xFF, 0x00, 0x00];
    pub const LIGHTBAR_AMBER: [u8; 3] = [0x94, 0x4F, 0x00];
    pub const LIGHTBAR_WHITE: [u8; 3] = [0xFF, 0xFF, 0xFF];

    pub fn resistance(strengths: [u8; 10]) -> Trigger {
        encode_multi_position(0x21, strengths, 0)
    }
}

/// `PALMLINE_DS_TRIGGERS` parsed setting (whitespace-trimmed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TriggerSetting {
    Off,
    Auto,
    ForceOn,
    Test,
    Demo,
}

fn parse_trigger_setting(raw: Option<&str>) -> TriggerSetting {
    let Some(val) = raw.map(str::trim) else {
        return TriggerSetting::Auto;
    };
    if val.is_empty() {
        return TriggerSetting::Auto;
    }
    if val == "0"
        || val.eq_ignore_ascii_case("off")
        || val.eq_ignore_ascii_case("false")
        || val.eq_ignore_ascii_case("no")
    {
        return TriggerSetting::Off;
    }
    match val {
        "1" => TriggerSetting::ForceOn,
        "2" => TriggerSetting::Test,
        "3" => TriggerSetting::Demo,
        _ if val.eq_ignore_ascii_case("on")
            || val.eq_ignore_ascii_case("true")
            || val.eq_ignore_ascii_case("yes") =>
        {
            TriggerSetting::ForceOn
        }
        _ => TriggerSetting::Auto,
    }
}

fn trigger_setting() -> TriggerSetting {
    static SETTING: std::sync::LazyLock<TriggerSetting> = std::sync::LazyLock::new(|| {
        parse_trigger_setting(std::env::var("PALMLINE_DS_TRIGGERS").ok().as_deref())
    });
    *SETTING
}

/// Trimmed boolean flag parser (`1`/`on`/`true`/`yes`).
pub(super) fn parse_flag(raw: Option<&str>) -> bool {
    raw.map(str::trim).is_some_and(|v| {
        v == "1"
            || v.eq_ignore_ascii_case("on")
            || v.eq_ignore_ascii_case("true")
            || v.eq_ignore_ascii_case("yes")
    })
}

pub(super) fn env_flag(name: &str) -> bool {
    parse_flag(std::env::var(name).ok().as_deref())
}

/// Whether a PlayStation pad is currently connected (initialized from
/// [`present`] at startup and updated dynamically by the HID scan/reader
/// threads when pads connect or disconnect after launch).
static CONNECTED_NOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Set when the process is exiting so every open pad sends a trigger release
/// (`0x05`) and motor stop `(0, 0)` before termination.
static RELEASING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the startup trigger/notch/rumble hooks should be placed (active
/// immediately if a pad is present or forced on, otherwise in standby until a
/// PlayStation pad connects). `false` when `PALMLINE_DS_TRIGGERS=0`, or in auto
/// mode when `PALMLINE_DUALSENSE=0`.
pub(super) fn hooks_enabled() -> bool {
    match trigger_setting() {
        TriggerSetting::Off => false,
        TriggerSetting::ForceOn | TriggerSetting::Test | TriggerSetting::Demo => true,
        TriggerSetting::Auto => {
            #[cfg(windows)]
            {
                mode() != Mode::Off
            }
            #[cfg(not(windows))]
            {
                false
            }
        }
    }
}

/// `PALMLINE_DS_TRIGGERS=0`: disable adaptive triggers, title light bar, R2 notch and PS5 rumble curve.
/// `PALMLINE_DS_TRIGGERS=1`: forward the title's DualSense effects & trigger rumble (default when a PlayStation controller is connected, including pads connected after launch).
/// `PALMLINE_DS_TRIGGERS=2`: fixed strong feedback test on both triggers.
/// `PALMLINE_DS_TRIGGERS=3`: the title's PlayStation preset demo (left = brake curve, right = rifle break).
pub(super) fn enabled() -> bool {
    use std::sync::atomic::Ordering;
    match trigger_setting() {
        TriggerSetting::Off => false,
        TriggerSetting::ForceOn | TriggerSetting::Test | TriggerSetting::Demo => true,
        TriggerSetting::Auto => {
            #[cfg(windows)]
            {
                mode() != Mode::Off && CONNECTED_NOW.load(Ordering::Acquire)
            }
            #[cfg(not(windows))]
            {
                false
            }
        }
    }
}

/// Whether a PlayStation pad is open now, without listing HID devices.
pub(super) fn connected() -> bool {
    #[cfg(windows)]
    {
        mode() != Mode::Off && CONNECTED_NOW.load(std::sync::atomic::Ordering::Acquire)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
fn sync_active_hooks() {
    let active = enabled();
    palmline_loader::vehicle_notch::set_active(active);
    palmline_loader::ps5_rumble::set_active(active);
}

/// Lets go of the trigger effects and levels the title asked for.
pub(super) fn clear_triggers() {
    *HOOKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Triggers::default();
    *LEVELS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Triggers::default();
}

fn clear_effects() {
    clear_triggers();
    *TITLE_LIGHTBAR
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// Optional DualSense lightbar override via `PALMLINE_DS_LIGHTBAR`
/// (`#RRGGBB`, `RRGGBB`, `red`, `amber`, `magenta`, `white`).
pub(super) fn configured_lightbar() -> Option<[u8; 3]> {
    static LIGHTBAR: std::sync::LazyLock<Option<[u8; 3]>> = std::sync::LazyLock::new(|| {
        let raw = std::env::var("PALMLINE_DS_LIGHTBAR").ok()?;
        parse_lightbar_color(&raw)
    });
    *LIGHTBAR
}

fn parse_lightbar_color(raw: &str) -> Option<[u8; 3]> {
    let s = raw.trim();
    if s.eq_ignore_ascii_case("off") {
        return Some([0, 0, 0]);
    }
    if s.eq_ignore_ascii_case("blue") {
        return Some(LIGHTBAR_DEFAULT);
    }
    if s.eq_ignore_ascii_case("red") {
        return Some(title_presets::LIGHTBAR_RED);
    }
    if s.eq_ignore_ascii_case("amber") || s.eq_ignore_ascii_case("orange") {
        return Some(title_presets::LIGHTBAR_AMBER);
    }
    if s.eq_ignore_ascii_case("magenta") || s.eq_ignore_ascii_case("pink") {
        return Some(title_presets::LIGHTBAR_MAGENTA);
    }
    if s.eq_ignore_ascii_case("white") {
        return Some(title_presets::LIGHTBAR_WHITE);
    }
    let hex = s.strip_prefix('#').unwrap_or(s);
    // Six hex digits and nothing else: so each pair below is cut between
    // characters, and `from_str_radix` is given no sign to take.
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

/// A strong vibration on both triggers: full force on every zone. It stays
/// until the process ends, so a pad that takes it is easy to tell from one
/// that does not.
fn test_effect() -> Triggers {
    Triggers {
        left: zone_effect(0x21, 7, 0),
        right: zone_effect(0x21, 7, 0),
    }
}

/// Sends real the title's own PlayStation presets (left = heavy brake curve, right = rifle break).
fn title_demo_effect() -> Triggers {
    Triggers {
        left: title_presets::resistance(title_presets::VEH_BRAKE_HEAVY),
        right: title_presets::resistance(title_presets::RIFLE_SHOTGUN_SNIPER),
    }
}

/// Cleanly disables an adaptive trigger motor (DualSense mode `0x05`).
pub(super) const fn effect_off() -> Trigger {
    [0x05, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
}

/// Encodes a 10-zone `Strength` array (`0` = zone inactive, `1..=8` = force)
/// into DualSense's 11-byte multi-position payload (`0x21` Feedback,
/// `0x25` Weapon, or `0x26` Vibration with `frequency_hz` at byte 9).
pub(super) fn encode_multi_position(mode: u8, strengths: [u8; 10], frequency_hz: u8) -> Trigger {
    let mut effect = [0u8; 11];
    let mut mask = 0u16;
    let mut packed = 0u32;
    for (zone, &strength) in strengths.iter().enumerate() {
        if strength == 0 {
            continue;
        }
        mask |= 1u16 << zone;
        let force = u32::from(strength.min(8) - 1);
        packed |= force << (3 * zone);
    }
    if mask == 0 {
        return effect_off();
    }
    effect[0] = mode;
    effect[1] = (mask & 0xFF) as u8;
    effect[2] = ((mask >> 8) & 0x03) as u8;
    effect[3..7].copy_from_slice(&packed.to_le_bytes());
    effect[9] = frequency_hz;
    effect
}

/// Sony's uniform zone-bitmask form across all 10 zones (`force` in `0..=7`).
fn zone_effect(mode: u8, force: u8, frequency: u8) -> Trigger {
    let mut effect = [0u8; 11];
    effect[0] = mode;
    effect[1] = 0xFF; // zones 0..7
    effect[2] = 0x03; // zones 8..9
    let force = u32::from(force.min(7));
    let mut bits = 0u32;
    for zone in 0..10 {
        bits |= force << (3 * zone);
    }
    effect[3..7].copy_from_slice(&bits.to_le_bytes());
    effect[9] = frequency;
    effect
}

static HOOKED: std::sync::Mutex<Triggers> = std::sync::Mutex::new(Triggers {
    left: [0; 11],
    right: [0; 11],
});
static LEVELS: std::sync::Mutex<Triggers> = std::sync::Mutex::new(Triggers {
    left: [0; 11],
    right: [0; 11],
});

fn lock_triggers(slot: &'static std::sync::Mutex<Triggers>) -> Triggers {
    *slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Live PS5-style trigger effect intensity (`0xFF` = not overridden live; falls
/// back to `PALMLINE_DS_TRIGGER_STRENGTH` env var, defaulting to `Strong`).
static LIVE_TRIGGER_INTENSITY: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(0xFF);

fn configured_trigger_intensity() -> super::ps5_trigger::Intensity {
    static INTENSITY: std::sync::LazyLock<super::ps5_trigger::Intensity> =
        std::sync::LazyLock::new(|| {
            // A launcher's percentage (0-100) as it is, else a word.
            if let Ok(raw) = std::env::var("PALMLINE_DS_TRIGGER_STRENGTH")
                && raw.trim().parse::<u8>().is_ok()
            {
                return super::ps5_trigger::Intensity::parse(Some(&raw));
            }
            let word = palmline_core::switch::word(
                "PALMLINE_DS_TRIGGER_STRENGTH",
                &["strong", "medium", "weak", "off"],
            );
            super::ps5_trigger::Intensity::parse(word)
        });
    *INTENSITY
}

pub(super) fn trigger_intensity() -> super::ps5_trigger::Intensity {
    let raw = LIVE_TRIGGER_INTENSITY.load(std::sync::atomic::Ordering::Acquire);
    if raw == 0xFF {
        configured_trigger_intensity()
    } else {
        super::ps5_trigger::Intensity::from_raw(raw)
    }
}

/// Updates the DualSense trigger effect intensity live from the F1 menu.
pub(super) fn set_live_trigger_intensity(spec: &str) {
    let intensity = super::ps5_trigger::Intensity::parse(Some(spec));
    LIVE_TRIGGER_INTENSITY.store(intensity.to_raw(), std::sync::atomic::Ordering::Release);
}

/// The effects to send: the title's own effects (from the hook) when it
/// built any this frame, otherwise the trigger levels GameInput's
/// `SetRumble` carries, scaled by the active [`trigger_intensity`]; none while
/// the title's Vibration & Haptics Strength is 0.
pub(super) fn triggers() -> Triggers {
    if RELEASING.load(std::sync::atomic::Ordering::Acquire)
        || !super::Feedback::current().enabled()
        || !enabled()
    {
        return Triggers::default();
    }
    // Debug sanity modes (`PALMLINE_DS_TRIGGERS=2` test, `3` demo) bypass intensity
    // scaling so hardware checks stay deterministic even when strength is Off.
    match trigger_setting() {
        TriggerSetting::Test => return test_effect(),
        TriggerSetting::Demo => return title_demo_effect(),
        _ => {}
    }
    let intensity = trigger_intensity();
    if intensity == super::ps5_trigger::Intensity::Off {
        return Triggers::default();
    }
    let raw = per_trigger(lock_triggers(&HOOKED), lock_triggers(&LEVELS));
    Triggers {
        left: super::ps5_trigger::scale_encoded(raw.left, intensity),
        right: super::ps5_trigger::scale_encoded(raw.right, intensity),
    }
}

/// Each trigger's effect: the title's own (from the hook) when it has one on
/// that trigger, else the level `SetRumble` carries for it. The title keeps
/// an effect until it changes or releases it, so an effect on one trigger
/// must not hide the other trigger's level.
fn per_trigger(built: Triggers, levels: Triggers) -> Triggers {
    let pick = |own: Trigger, level: Trigger| if own[0] != 0 { own } else { level };
    Triggers {
        left: pick(built.left, levels.left),
        right: pick(built.right, levels.right),
    }
}

/// Resolves the hardware report triggers from the previous sent state and the
/// newly desired state: if a previously active trigger (`mode != 0 && mode != 0x05`)
/// drops to zero, emit `effect_off()` (`0x05`) so the hardware releases it.
pub(super) fn resolve_trigger_transition(sent: Triggers, wanted: Triggers) -> Triggers {
    let transition = |prev: Trigger, next: Trigger| -> Trigger {
        if next[0] != 0 {
            next
        } else if prev[0] != 0 && prev[0] != 0x05 {
            effect_off()
        } else {
            [0u8; 11]
        }
    };
    Triggers {
        left: transition(sent.left, wanted.left),
        right: transition(sent.right, wanted.right),
    }
}

/// The title's trigger levels from `SetRumble` (`params[2]`, `params[3]`),
/// dropped when `feedback` is muted or no longer the current one.
pub(super) fn set_levels(feedback: super::Feedback, left: f32, right: f32) {
    if RELEASING.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let mut levels = LEVELS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !feedback.allows() {
        return;
    }
    *levels = Triggers {
        left: vibration(left),
        right: vibration(right),
    };
}

/// `PALMLINE_DS_TRIGGER_RUMBLE`: how the title's trigger rumble levels reach the
/// triggers: vibration (unset), a rigid wall (`wall`) or not at all (`off`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TriggerRumble {
    Vibrate,
    Wall,
    Off,
}

fn parse_trigger_rumble(raw: Option<&str>) -> TriggerRumble {
    let raw = raw.map(std::ffi::OsStr::new);
    match palmline_core::switch::word_in(
        "PALMLINE_DS_TRIGGER_RUMBLE",
        raw,
        &["wall", "off", "0", "false", "none", "vibration", "1", "on"],
    ) {
        Some(word) if word.eq_ignore_ascii_case("wall") => TriggerRumble::Wall,
        Some(word) if ["off", "0", "false", "none"].iter().any(|w| word.eq_ignore_ascii_case(w)) => {
            TriggerRumble::Off
        }
        _ => TriggerRumble::Vibrate,
    }
}

fn trigger_rumble() -> TriggerRumble {
    static RUMBLE: std::sync::LazyLock<TriggerRumble> = std::sync::LazyLock::new(|| {
        parse_trigger_rumble(std::env::var("PALMLINE_DS_TRIGGER_RUMBLE").ok().as_deref())
    });
    *RUMBLE
}

/// Maps a scalar trigger rumble level (`0.0..=1.0`) to DualSense adaptive-trigger
/// vibration (`0x26`) with dynamic frequency (`28..=80` Hz), or `0x21` rigid wall
/// when `PALMLINE_DS_TRIGGER_RUMBLE=wall`; nothing with `off`.
fn vibration(level: f32) -> Trigger {
    vibration_for_mode(level, trigger_rumble())
}

fn vibration_for_mode(level: f32, rumble: TriggerRumble) -> Trigger {
    if level <= 0.0 || rumble == TriggerRumble::Off {
        return [0u8; 11];
    }
    let clamped = level.clamp(0.0, 1.0);
    let force = (clamped * 7.0).round() as u8;
    // Preserve #875: never emit all-zones-enabled mode 0x26/0x21 with packed
    // force=0, which DualSense latches as resistance level 1.
    if force == 0 {
        return [0u8; 11];
    }
    if rumble == TriggerRumble::Wall {
        zone_effect(0x21, force, 0)
    } else {
        let freq = (28.0 + clamped * 52.0).round() as u8;
        zone_effect(0x26, force, freq)
    }
}

/// Where the title's `pad` class apply lives in the 1.0.2.1 image, and the
/// vtable slot that holds it (also the base vtable's slot 22).
#[cfg(windows)]
const APPLY_RVA: usize = 0xc16250;
#[cfg(windows)]
const APPLY_SLOT_RVA: usize = 0x65f1cf0;
/// Upper bound on the mapped image, for validating pointers the title passes.
#[cfg(windows)]
const IMAGE_MAX: usize = 0xb06c200;

/// The light bar colour the title's own effects asked for last (target 4 of
/// its effect objects: type 1 sets the colour from the bytes at +0x10, type 2
/// puts the default back), as the PS5 build shows it (police lights and the
/// like). From lobomfz/VIctory-xmem#273 (`pad_effects.rs`). `None`: the pad's
/// own colour, or `PALMLINE_DS_LIGHTBAR`'s.
static TITLE_LIGHTBAR: std::sync::Mutex<Option<[u8; 3]>> = std::sync::Mutex::new(None);

/// Optional live override set from the F1 settings menu:
/// - `None`: no menu override yet (follow `PALMLINE_DS_LIGHTBAR` env, else title)
/// - `Some(None)`: menu explicitly picked `dynamic` (follow title)
/// - `Some(Some(rgb))`: menu picked a fixed color (or `off`)
static LIVE_LIGHTBAR: std::sync::Mutex<Option<Option<[u8; 3]>>> = std::sync::Mutex::new(None);

/// Updates the DualSense light bar live from the F1 settings menu (`None` or
/// `"dynamic"` returns control to the title's live PS5 light bar effects).
pub(super) fn set_live_lightbar(spec: Option<&str>) {
    let parsed = spec.and_then(|s| {
        let s = s.trim();
        if s.is_empty() || s.eq_ignore_ascii_case("dynamic") {
            None
        } else {
            parse_lightbar_color(s)
        }
    });
    if parsed.is_none() {
        let mut title = TITLE_LIGHTBAR
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if title.is_none() {
            *title = Some(LIGHTBAR_DEFAULT);
        }
    }
    *LIVE_LIGHTBAR
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(parsed);
}

/// The light bar to show: live F1 override when chosen, else `PALMLINE_DS_LIGHTBAR`,
/// else the title's live PS5 light bar colour.
pub(super) fn lightbar() -> Option<[u8; 3]> {
    let live = *LIVE_LIGHTBAR
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match live {
        Some(Some(rgb)) => Some(rgb),
        Some(None) => *TITLE_LIGHTBAR
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        None => configured_lightbar().or_else(|| {
            *TITLE_LIGHTBAR
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }),
    }
}

/// The colour the PS5 build puts back with a type 2 effect on the light bar.
const LIGHTBAR_DEFAULT: [u8; 3] = [0, 0, 0x40];

/// Points the title's pad apply at [`apply_hook`], which forwards the effects
/// it builds and then runs the original, and installs the PS5 R2 vehicle notch
/// and rumble curve. Placed unless `PALMLINE_DS_TRIGGERS=0` (or `PALMLINE_DUALSENSE=0`
/// in auto mode), and only when the slot still holds the expected function.
/// Hooks activate automatically when a PlayStation pad is present at startup or
/// connects later, leaving Xbox controllers untouched while none is connected.
#[cfg(windows)]
pub(super) fn install_hook() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};

    static INSTALLED: AtomicBool = AtomicBool::new(false);
    if INSTALLED.swap(true, Ordering::AcqRel) {
        return;
    }
    CONNECTED_NOW.store(present(), Ordering::Release);
    if !hooks_enabled() {
        tracing::debug!("adaptive triggers: disabled (PALMLINE_DS_TRIGGERS=0 or PALMLINE_DUALSENSE=0)");
        return;
    }
    let active = enabled();
    let Some(base) = crate::runtime::main_image() else {
        return;
    };
    let size = crate::runtime::image_size(base);
    if APPLY_SLOT_RVA + std::mem::size_of::<usize>() > size {
        return;
    }
    let slot = (base + APPLY_SLOT_RVA) as *mut usize;
    let original = base + APPLY_RVA;
    // SAFETY: the slot is in the mapped image's read-only data.
    if unsafe { std::ptr::read_volatile(slot) } != original {
        tracing::debug!("adaptive triggers: the pad apply slot is not this build's");
        return;
    }
    let mut old = 0;
    // SAFETY: the slot is inside the mapped image.
    if unsafe {
        VirtualProtect(
            slot.cast(),
            std::mem::size_of::<usize>(),
            PAGE_READWRITE,
            &mut old,
        )
    } == 0
    {
        tracing::warn!("adaptive triggers: could not make the pad apply slot writable");
        return;
    }
    // SAFETY: writable now, and the original is called before it is replaced.
    unsafe { std::ptr::write_volatile(slot, apply_hook as *const () as usize) };
    // SAFETY: restore the page's protection.
    unsafe {
        VirtualProtect(
            slot.cast(),
            std::mem::size_of::<usize>(),
            old,
            &mut old,
        )
    };
    ORIGINAL.store(original, Ordering::Release);
    if active {
        tracing::info!("adaptive triggers: forwarding the title's DualSense effects");
    } else {
        tracing::info!(
            "adaptive triggers: hooks ready in standby (will activate automatically when a PlayStation pad connects; PALMLINE_DS_TRIGGERS=0 disables)"
        );
    }
    let log = env_flag("PALMLINE_PAD_EFFECTS_LOG");
    // SAFETY: `base` is the mapped title image (`size` bytes) and title
    // code is not running yet.
    unsafe {
        palmline_loader::vehicle_notch::install(base, size, log, active);
        palmline_loader::ps5_rumble::install(base, size, active);
    }
}

#[cfg(windows)]
static ORIGINAL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(windows)]
unsafe extern "system" fn apply_hook(
    pad: *mut std::ffi::c_void,
    list: *const std::ffi::c_void,
) -> u8 {
    use std::sync::atomic::Ordering;
    palmline_loader::vehicle_notch::set_pad(pad as usize);
    let original = ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return 0;
    }
    // SAFETY: the slot held this function until [`install_hook`] replaced it.
    let original: unsafe extern "system" fn(*mut std::ffi::c_void, *const std::ffi::c_void) -> u8 =
        unsafe { std::mem::transmute(original) };
    // SAFETY: forwarded from the title's call.
    let result = unsafe { original(pad, list) };
    if enabled()
        && !RELEASING.load(Ordering::Acquire)
        && let Some(base) = crate::runtime::main_image()
    {
        let feedback = super::Feedback::current();
        // SAFETY: the list is the title's, and `capture` checks every pointer.
        unsafe { capture(base, list, feedback) };
    }
    result
}

/// Logs each effect kind and target the first time the title sends it.
#[cfg(windows)]
fn note_target(ty: i32, target: u32) {
    static SEEN: std::sync::Mutex<Vec<(i32, u32)>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if seen.len() < 64 && !seen.contains(&(ty, target)) {
        seen.push((ty, target));
        tracing::info!(kind = ty, target, "adaptive triggers: first effect of this kind for this target (0/1 motors, 2 L2, 3 R2, 4 light bar)");
    }
}

/// Reads the effect objects the title built and keeps the last one of each
/// trigger. The list is `{ pointer, count }` at `list`. With `feedback`
/// muted only the light bar is taken.
#[cfg(windows)]
unsafe fn capture(base: usize, list: *const std::ffi::c_void, feedback: super::Feedback) {
    // The title sends an effect when it changes, not every frame: a trigger
    // keeps its effect until the title sends another or releases it.
    if list.is_null() {
        return;
    }
    // SAFETY: the title passes this layout.
    let objects =
        unsafe { std::ptr::read_unaligned(list.cast::<*const *const std::ffi::c_void>()) };
    let count = unsafe { std::ptr::read_unaligned((list as *const u8).add(8).cast::<u32>()) };
    if objects.is_null() || count == 0 || count > 64 {
        return;
    }
    let in_image = |address: usize, size: usize| {
        address >= base && address.saturating_add(size) <= base.saturating_add(IMAGE_MAX)
    };
    let mut found = lock_triggers(&HOOKED);
    for index in 0..count as usize {
        // SAFETY: checked pointer array.
        let object = unsafe { std::ptr::read_unaligned(objects.add(index)) };
        // The objects are heap allocations; only their vtable and getter
        // have to be in the title image.
        if object.is_null() {
            continue;
        }
        // SAFETY: the object starts with its vtable.
        let vtable = unsafe { std::ptr::read_unaligned(object.cast::<usize>()) };
        if !in_image(vtable, 16) {
            continue;
        }
        // SAFETY: the type getter is the object's second vtable method.
        let getter = unsafe { std::ptr::read_unaligned((vtable as *const usize).add(1)) };
        if !in_image(getter, 1) {
            continue;
        }
        let getter: unsafe extern "system" fn(*const std::ffi::c_void) -> i32 =
            unsafe { std::mem::transmute(getter) };
        // SAFETY: a method of this object's vtable.
        let ty = unsafe { getter(object) };
        // SAFETY: the object has its target at +8 and its values from +0x10.
        let target = unsafe { std::ptr::read_unaligned((object as *const u8).add(8).cast::<u32>()) };
        let values = unsafe { std::ptr::read_unaligned((object as *const u8).add(0x10).cast::<[u8; 16]>()) };
        note_target(ty, target);
        // Targets: 0 and 1 the rumble motors (they reach the pad as rumble
        // already), 2 L2, 3 R2, 4 the light bar (lobomfz/VIctory-xmem#273).
        if target == 4 {
            let colour = match ty {
                1 => Some([values[0], values[1], values[2]]),
                2 => Some(LIGHTBAR_DEFAULT),
                _ => None,
            };
            if let Some(colour) = colour {
                *TITLE_LIGHTBAR
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(colour);
            }
            continue;
        }
        if !feedback.enabled() {
            continue;
        }
        let slot = match target {
            2 => &mut found.left,
            3 => &mut found.right,
            _ => continue,
        };
        let Some(effect) = super::ps5_trigger::decode(ty, &values) else {
            continue;
        };
        // A release is no effect: the pad loop sends the pad its release.
        let bytes = super::ps5_trigger::encode(effect);
        *slot = if bytes[0] == 0x05 { [0; 11] } else { bytes };
    }
    if feedback.enabled() {
        let mut hooked = HOOKED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if feedback.allows() {
            *hooked = found;
        }
    }
}

/// The D-pad hat (low nibble of the first button byte): 0 up, clockwise in
/// eighths, 8 and above centred.
fn hat(value: u8) -> u32 {
    match value & 0xF {
        0 => UP,
        1 => UP | RIGHT,
        2 => RIGHT,
        3 => RIGHT | DOWN,
        4 => DOWN,
        5 => DOWN | LEFT,
        6 => LEFT,
        7 => LEFT | UP,
        _ => 0,
    }
}

/// Face buttons in the first button byte, the rest in the second and third
/// (the PS button and the mute button have no console pad button). Both pads
/// lay the three bytes out alike; the DualShock 4's Share is the
/// DualSense's Create.
const BUTTONS: [(usize, u8, u32); 11] = [
    (0, 0x10, X), // square
    (0, 0x20, A), // cross
    (0, 0x40, B), // circle
    (0, 0x80, Y), // triangle
    (1, 0x01, LEFT_SHOULDER),
    (1, 0x02, RIGHT_SHOULDER),
    (1, 0x10, VIEW), // create
    (1, 0x20, MENU), // options
    (1, 0x40, LEFT_STICK),
    (1, 0x80, RIGHT_STICK),
    (2, 0x02, VIEW), // touchpad click
];

/// Offsets of `(sticks, triggers, buttons)` inside a Sony HID input report.
fn report_offsets(pad: Sony, report_id: u8, bluetooth: bool) -> Option<(usize, usize, usize)> {
    match (pad, report_id, bluetooth) {
        (Sony::DualSense, 0x01, false) => Some((1, 5, 8)),
        (Sony::DualSense, 0x31, true) => Some((2, 6, 9)),
        (Sony::DualSense, 0x01, true) => Some((1, 8, 5)),
        (Sony::DualShock4, 0x01, _) => Some((1, 8, 5)),
        (Sony::DualShock4, 0x11, _) => Some((3, 10, 7)),
        _ => None,
    }
}

/// Raw `(create_or_share_held, touchpad_click_held)` bits for a Sony HID report.
#[cfg(any(windows, test))]
fn raw_clicks(pad: Sony, report: &[u8], bluetooth: bool) -> (bool, bool) {
    let Some(&report_id) = report.first() else {
        return (false, false);
    };
    let Some((_, _, buttons)) = report_offsets(pad, report_id, bluetooth) else {
        return (false, false);
    };
    if report.len() < buttons + 3 {
        return (false, false);
    }
    let bytes = &report[buttons..buttons + 3];
    (bytes[1] & 0x10 != 0, bytes[2] & 0x02 != 0)
}

/// Applies a split-click right-half override (`VIEW` -> `MENU`) while keeping
/// `VIEW` set if Create/Share is held simultaneously.
#[cfg(any(windows, test))]
fn apply_split_click(state: &mut PadState, create_held: bool) {
    if !create_held {
        state.buttons &= !VIEW;
    }
    state.buttons |= MENU;
}

/// A stick byte (0 to 255, the hardware's centre 128) as -1 to 1 with the
/// centre exactly 0: 128 steps below it, 127 above. Centred on 127.5
/// instead, a stick at rest read +1/255 on every axis. Not a calibration
/// and no dead zone: the ends still reach -1 and 1, and the gameplay
/// response (`super::sticks`) is unchanged.
fn stick_axis(v: u8) -> f32 {
    let from_centre = f32::from(v) - 128.0;
    (from_centre / if v < 128 { 128.0 } else { 127.0 }).clamp(-1.0, 1.0)
}

/// The pad in one input report, `None` for a report of another kind.
/// `bluetooth`: the pad is connected over Bluetooth, where the DualSense's
/// full report is 0x31 (one byte further in) and 0x01 is the short report
/// the pad sends before it was asked for the full one. The DualShock 4's
/// 0x01 is the same report over USB and Bluetooth (buttons before the
/// triggers, as in the DualSense's short one), and its full Bluetooth report
/// 0x11 is that two bytes further in; 0x11 is never a USB report, so it
/// needs no transport.
pub(super) fn parse(pad: Sony, report: &[u8], bluetooth: bool) -> Option<PadState> {
    // Offsets of the sticks (LX LY RX RY), the triggers (L2 R2) and the
    // three button bytes.
    let (sticks, triggers, buttons) = report_offsets(pad, *report.first()?, bluetooth)?;
    if report.len() < sticks + 4 || report.len() < triggers + 2 || report.len() < buttons + 3 {
        return None;
    }
    let bytes = &report[buttons..buttons + 3];
    // 0 to 255 with 128 centred; down is positive on the pad, up here.
    let axis = stick_axis;
    Some(PadState {
        buttons: BUTTONS
            .iter()
            .filter(|&&(byte, mask, _)| bytes[byte] & mask != 0)
            .fold(hat(bytes[0]), |all, &(_, _, bit)| all | bit),
        left_trigger: f32::from(report[triggers]) / 255.0,
        right_trigger: f32::from(report[triggers + 1]) / 255.0,
        left_x: axis(report[sticks]),
        left_y: -axis(report[sticks + 1]),
        right_x: axis(report[sticks + 2]),
        right_y: -axis(report[sticks + 3]),
    })
}

/// How far a DualSense trigger has to travel to read as fully pressed: 95%.
///
/// The Xbox build's input checks ask for a press of very nearly 1.0 in
/// places, and a DualSense trigger often stops a few percent short of its
/// end: from wear or unit to unit, and further under the PS5 build's
/// resistance, which palmline adds. One player's L2 read 0.97-0.98 on a normal
/// full press in any program (1.0 only when forced), peaked at 243-249 of
/// 255 under a title's resistance, and neither the title's hold-both prompt
/// nor its workout reps (no resistance) counted.
#[cfg(any(windows, test))]
const FULL_PRESS: f32 = 0.95;

/// Rescales both triggers so that [`FULL_PRESS`] of their travel reads as
/// 1.0, keeping the pull proportional below it.
#[cfg(any(windows, test))]
fn full_press_short_of_end(state: &mut PadState) {
    let stretch = |value: f32| (value / FULL_PRESS).min(1.0);
    state.left_trigger = stretch(state.left_trigger);
    state.right_trigger = stretch(state.right_trigger);
}

/// How far (in the pad's 255 steps) a DualSense trigger has to move before
/// the title sees the new value: `PALMLINE_DS_TRIGGER_HOLD`, default 6, `0`
/// passes every step.
///
/// An adaptive trigger that vibrates (the title's trigger rumble while the
/// engine works, or its resistance) moves under a finger that holds it still,
/// a few steps up and down; the throttle followed it, the engine's load
/// changed the rumble, and the revs went up and down on their own at the
/// resistance point. Steps inside the band are taken for the value held;
/// a release (0) and a full press pass at once.
#[cfg(any(windows, test))]
fn trigger_hold_band() -> f32 {
    static BAND: std::sync::LazyLock<f32> = std::sync::LazyLock::new(|| {
        let steps = std::env::var("PALMLINE_DS_TRIGGER_HOLD")
            .ok()
            .and_then(|v| v.trim().parse::<u8>().ok())
            .unwrap_or(6);
        hold_band_of(steps)
    });
    *BAND
}

/// The band for `steps` of the pad's 255, as the title reads it after
/// [`full_press_short_of_end`].
#[cfg(any(windows, test))]
fn hold_band_of(steps: u8) -> f32 {
    f32::from(steps) / 255.0 / FULL_PRESS
}

/// Where a trigger that read fully pressed lets go of full again: 80% of its
/// travel (as the title reads it after [`full_press_short_of_end`]).
///
/// Under the title's resistance and the engine's trigger rumble a DualSense
/// trigger is pushed back against a finger that holds it at its end, and it
/// reads 225-245 of 255 instead of 255. The throttle then went from full to
/// about 0.9 and back many times a second, and the automatic gearbox shifted
/// down at full throttle and up at part throttle in turn (5, 3, 5, 3 at a
/// steady pull). Once full, a trigger reads full until it is let back past
/// this point.
#[cfg(any(windows, test))]
const FULL_LATCH_RELEASE: f32 = 0.80 / FULL_PRESS;

/// The trigger values last passed on, per pad (see [`trigger_hold_band`]),
/// and whether each trigger is held at full ([`FULL_LATCH_RELEASE`]).
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct TriggerHold {
    left: f32,
    right: f32,
    left_full: bool,
    right_full: bool,
}

#[cfg(any(windows, test))]
impl TriggerHold {
    /// Holds each trigger of `state` at full while it stays past
    /// [`FULL_LATCH_RELEASE`] after a full press, else at its last value
    /// while it moved less than the band since.
    pub(super) fn apply(&mut self, state: &mut PadState) {
        self.apply_with(state, trigger_hold_band());
    }

    pub(super) fn apply_with(&mut self, state: &mut PadState, band: f32) {
        let hold = |last: &mut f32, full: &mut bool, value: &mut f32| {
            if *value >= 1.0 {
                *full = true;
            } else if *full && *value >= FULL_LATCH_RELEASE {
                *value = 1.0;
            } else {
                *full = false;
            }
            if *value <= 0.0 || *value >= 1.0 || (*value - *last).abs() >= band {
                *last = *value;
            } else {
                *value = *last;
            }
        };
        hold(&mut self.left, &mut self.left_full, &mut state.left_trigger);
        hold(&mut self.right, &mut self.right_full, &mut state.right_trigger);
    }
}

/// The Bluetooth address in a pairing feature report (0x09, the address at
/// 1..7 on both transports), `None` when it is too short or all zeros.
fn mac(pairing: &[u8]) -> Option<[u8; 6]> {
    let mac: [u8; 6] = pairing.get(1..7)?.try_into().ok()?;
    (mac != [0; 6]).then_some(mac)
}

/// The Bluetooth address in the serial number Windows gives a Bluetooth HID
/// device (twelve hex digits, the first byte first as the address is
/// written; separators allowed), in the pairing report's order (last byte
/// first), `None` for anything else. A DualShock 4 on Bluetooth has no
/// pairing report to ask, and without the address its USB twin is not
/// recognised: only that is lost when this reads nothing.
fn serial_mac(serial: &str) -> Option<[u8; 6]> {
    let digits: Vec<u8> = serial
        .bytes()
        .filter(|c| !matches!(c, b':' | b'-'))
        .map(|c| char::from(c).to_digit(16).map(|d| d as u8))
        .collect::<Option<_>>()?;
    if digits.len() != 12 {
        return None;
    }
    let mut mac = [0u8; 6];
    // Last byte first.
    for (byte, pair) in mac.iter_mut().rev().zip(digits.chunks(2)) {
        *byte = pair[0] << 4 | pair[1];
    }
    (mac != [0; 6]).then_some(mac)
}

/// The DualShock 4 adapter's report while no pad is paired with it: bit 2
/// of byte 31 of its 64-byte USB report, which a pad (wired or through the
/// adapter) leaves clear (as Linux's `hid-sony` reads it).
fn dongle_empty(report: &[u8]) -> bool {
    report.len() >= 64 && report[0] == 0x01 && report[31] & 0x04 != 0
}

/// CRC-32 (IEEE) as Sony's Bluetooth output reports carry it.
fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = !0u32;
    for byte in parts.iter().flat_map(|p| p.iter()) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// The output report that sets the motors (`low` the left, heavy one;
/// `high` the right, light one) and, on a DualSense, the adaptive-trigger
/// effects in `triggers`. Over Bluetooth the report is 78 bytes ending in
/// its CRC (seeded with 0xA2, the HID output header). Windows takes a write
/// as long as the device's longest output report (`length`, 547 bytes for
/// these pads over Bluetooth), so the report is padded with zeros to that
/// after the CRC, which stays at 74.
#[cfg(test)]
pub(super) fn rumble_report(
    pad: Sony,
    bluetooth: bool,
    length: usize,
    low: u16,
    high: u16,
    triggers: Triggers,
) -> Vec<u8> {
    rumble_report_with_lightbar(pad, bluetooth, length, low, high, triggers, None)
}

pub(super) fn rumble_report_with_lightbar(
    pad: Sony,
    bluetooth: bool,
    length: usize,
    low: u16,
    high: u16,
    triggers: Triggers,
    lightbar: Option<[u8; 3]>,
) -> Vec<u8> {
    output_report(pad, bluetooth, length, Some((low, high)), triggers, lightbar)
}

/// The output report as [`rumble_report_with_lightbar`] builds it; with
/// `motors` `None` (haptics streaming) a DualSense report leaves the
/// compatible-vibration and haptics-select bits clear and its motors still,
/// so the pad stays in haptics mode and plays its actuators and speaker.
pub(super) fn output_report(
    pad: Sony,
    bluetooth: bool,
    length: usize,
    motors: Option<(u16, u16)>,
    triggers: Triggers,
    lightbar: Option<[u8; 3]>,
) -> Vec<u8> {
    let haptics_mode = pad == Sony::DualSense && motors.is_none();
    let (low, high) = motors.unwrap_or_default();
    let (low, high) = ((low >> 8) as u8, (high >> 8) as u8);
    let min_usb = if pad == Sony::DualSense && lightbar.is_some() {
        48
    } else {
        32
    };
    let mut r = vec![0u8; if bluetooth { 78 } else { length.max(min_usb) }];
    // Where the part both transports share (flags, then the motors) starts.
    let common = match (pad, bluetooth) {
        (Sony::DualSense, false) => {
            r[0] = 0x02;
            1
        }
        (Sony::DualSense, true) => {
            r[0] = 0x31;
            r[1] = 0x00; // sequence 0
            r[2] = 0x10; // the tag Sony's driver sends
            3
        }
        (Sony::DualShock4, false) => {
            r[0] = 0x05;
            1
        }
        (Sony::DualShock4, true) => {
            r[0] = 0x11;
            r[1] = 0xC0; // a HID report, with a CRC
            3
        }
    };
    // DualSense: compatible vibration and haptics select, plus the triggers
    // that carry an effect. DualShock 4: motors, plus RGB light bar when set.
    r[common] = match pad {
        Sony::DualSense if haptics_mode => 0x00,
        Sony::DualSense => 0x03,
        Sony::DualShock4 => 0x01,
    };
    let motors = match pad {
        Sony::DualSense => common + 2,
        Sony::DualShock4 => common + 3,
    };
    r[motors] = high;
    r[motors + 1] = low;
    match pad {
        Sony::DualSense => {
            if triggers.right[0] != 0 {
                r[common] |= 0x04;
                r[common + 10..common + 21].copy_from_slice(&triggers.right);
            }
            if triggers.left[0] != 0 {
                r[common] |= 0x08;
                r[common + 21..common + 32].copy_from_slice(&triggers.left);
            }
            if let Some([red, green, blue]) = lightbar
                && r.len() > common + 46
            {
                // DS_OUTPUT_VALID_FLAG1_LIGHTBAR_CONTROL_ENABLE (0x04)
                r[common + 1] |= 0x04;
                r[common + 38] |= 0x02; // lightbar setup enable
                r[common + 41] = 0x02; // enable LEDs immediately
                r[common + 44] = red;
                r[common + 45] = green;
                r[common + 46] = blue;
            }
        }
        Sony::DualShock4 => {
            if let Some([red, green, blue]) = lightbar
                && r.len() > common + 7
            {
                // DS4_OUTPUT_VALID_FLAG0_LED (0x02): RGB at common+5..=common+7
                // (USB bytes 6..=8, Bluetooth bytes 8..=10).
                r[common] |= 0x02;
                r[common + 5] = red;
                r[common + 6] = green;
                r[common + 7] = blue;
            }
        }
    }
    if bluetooth {
        let crc = crc32(&[&[0xA2], &r[..74]]);
        r[74..].copy_from_slice(&crc.to_le_bytes());
        r.resize(length.max(78), 0);
    }
    r
}

/// Signed actuator samples in one Bluetooth haptics report: 32 stereo frames
/// at 3 kHz, left first.
pub(super) const HAPTICS_SAMPLES: usize = 64;

/// The Bluetooth DualSense haptics report (0x32, 142 bytes ending in its
/// CRC): a control packet with a running `counter`, then the samples; padded
/// to `length`.
pub(super) fn haptics_report(counter: u8, samples: &[i8; HAPTICS_SAMPLES], length: usize) -> Vec<u8> {
    let mut r = vec![0u8; 142];
    r[0] = 0x32;
    r[1] = counter << 4;
    r[2..11].copy_from_slice(&[0x91, 7, 0xFE, 0, 0, 0, 0, 0xFF, counter]);
    r[11] = 0x92;
    r[12] = HAPTICS_SAMPLES as u8;
    for (to, &sample) in r[13..].iter_mut().zip(samples) {
        *to = sample as u8;
    }
    let crc = crc32(&[&[0xA2], &r[..138]]);
    r[138..142].copy_from_slice(&crc.to_le_bytes());
    r.resize(length.max(142), 0);
    r
}

/// Builds the shutdown output report sent when the game exits: stops both
/// rumble motors, explicitly releases both DualSense adaptive triggers (`0x05`),
/// and optionally restores the default light bar colour if the title changed it.
pub(super) fn release_report(
    pad: Sony,
    bluetooth: bool,
    length: usize,
    reset_lightbar: bool,
) -> Vec<u8> {
    rumble_report_with_lightbar(
        pad,
        bluetooth,
        length,
        0,
        0,
        Triggers {
            left: effect_off(),
            right: effect_off(),
        },
        reset_lightbar.then_some(LIGHTBAR_DEFAULT),
    )
}

/// Where a wired DualSense plays channels 1 and 2: its speaker, or its
/// headphone jack (the pad's default).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AudioPath {
    Jack,
    Speaker,
}

/// The speaker while the pad's sounds play there and no headphones are in.
pub(super) fn audio_path(speaker_live: bool, headphones: bool) -> AudioPath {
    if speaker_live && !headphones {
        AudioPath::Speaker
    } else {
        AudioPath::Jack
    }
}

/// Whether a wired DualSense should receive an explicit audio-path output report.
/// Starts with `sent = None` so the first report always sets the controller's hardware
/// audio path (forcing `AudioPath::Jack` when `PALMLINE_DS_SPEAKER=0`, even if a previous
/// session left the pad routed to its internal speaker).
pub(super) fn should_send_audio_path(
    wired_dualsense: bool,
    sent: Option<AudioPath>,
    wanted: AudioPath,
) -> bool {
    wired_dualsense && sent != Some(wanted)
}

/// Puts a wired DualSense's sound on its speaker or back on its headphone
/// jack, in its USB output report (0x02); any other report is left alone.
///
/// Counted from the report id: byte 1 is the change mask (its top bit lets
/// the pad take a new output path, bit 5 a new speaker volume), byte 2's top
/// bit lets it take byte 38; byte 6 is the speaker volume, bits 4 and 5 of
/// byte 8 the output path (0 the jack, 3 the speaker), byte 38 the speaker's
/// preamp.
pub(super) fn with_audio_path(report: &mut [u8], pad: Sony, bluetooth: bool, path: AudioPath) {
    if pad != Sony::DualSense || bluetooth || report.len() < 39 || report[0] != 0x02 {
        return;
    }
    report[1] |= 0x80;
    match path {
        AudioPath::Jack => report[8] = 0,
        AudioPath::Speaker => {
            report[1] |= 0x20;
            report[2] |= 0x80;
            report[6] = 100;
            report[8] = 0x30;
            report[38] = 0x02;
        }
    }
}

/// Whether headphones are in a DualSense's jack, from its input report.
pub(super) fn headphones_in(pad: Sony, report: &[u8], bluetooth: bool) -> bool {
    let at = match (pad, report.first(), bluetooth) {
        (Sony::DualSense, Some(0x01), false) => 54,
        (Sony::DualSense, Some(0x31), true) => 55,
        _ => return false,
    };
    report.get(at).is_some_and(|status| status & 0x01 != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    Auto,
    Both,
}

fn parse_dualsense_mode(raw: Option<&str>) -> Mode {
    let Some(val) = raw.map(str::trim) else {
        return Mode::Auto;
    };
    if val == "0"
        || val.eq_ignore_ascii_case("off")
        || val.eq_ignore_ascii_case("false")
        || val.eq_ignore_ascii_case("no")
    {
        return Mode::Off;
    }
    if val == "1" {
        return Mode::Both;
    }
    Mode::Auto
}

/// `PALMLINE_DUALSENSE`, named before the DualShock 4 was read and kept for
/// both: 0 reads no PlayStation pad, 1 reads them beside XInput's pads, and
/// anything else only while XInput lists none.
#[cfg(windows)]
pub(super) fn mode() -> Mode {
    static MODE: std::sync::LazyLock<Mode> = std::sync::LazyLock::new(|| {
        parse_dualsense_mode(std::env::var("PALMLINE_DUALSENSE").ok().as_deref())
    });
    *MODE
}

/// Whether PlayStation capacitive touchpad world-map navigation should keep
/// the `mapmouse` map camera hooks installed even under `PALMLINE_CONTROLS=pad`.
pub(crate) fn touchpad_map_enabled() -> bool {
    #[cfg(windows)]
    {
        mode() != Mode::Off && super::touchpad::mode().map_enabled()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Whether a PlayStation pad (DualSense, DualSense Edge or DualShock 4) is
/// connected, read from the HID device paths alone, without opening one:
/// the runner draws PlayStation prompts at the start when it is (unless
/// `PALMLINE_PROMPTS=xbox`).
/// None with `PALMLINE_DUALSENSE=0`, which reads no PlayStation pad.
#[cfg(windows)]
pub(super) fn present() -> bool {
    mode() != Mode::Off && hid_paths().iter().any(|path| in_path(&String::from_utf16_lossy(path)).is_some())
}

/// The PlayStation pad a HID device path names by its vendor and product
/// id: `vid_054c&pid_0ce6` on USB, `vid&0002054c_pid&0ce6` on Bluetooth.
pub(super) fn in_path(path: &str) -> Option<Sony> {
    let path = path.to_ascii_lowercase();
    let hex = |key: &str| -> Option<u16> {
        let at = path.find(key)? + key.len();
        u16::from_str_radix(path.get(at..at + 4)?, 16).ok()
    };
    let vendor = hex("vid_").or_else(|| hex("vid&0002"))?;
    let product = hex("pid_").or_else(|| hex("pid&"))?;
    Sony::of(vendor, product)
}

/// Read every XInput slot first: a takeover must release its HID owner before
/// even the lowest vacant slot tries to claim that device in this poll.
#[cfg(any(windows, test))]
pub(super) fn read_xinput_slots<T>(
    mut read: impl FnMut(usize) -> Option<T>,
    mut release_hid: impl FnMut(usize),
) -> [Option<T>; super::PADS] {
    std::array::from_fn(|slot| {
        let state = read(slot);
        if state.is_some() {
            release_hid(slot);
        }
        state
    })
}

/// The HID pad of each slot: a pad keeps its slot while it stays connected
/// and that slot has no XInput pad, and a pad without a slot takes the lowest
/// free one (in the order the pads connected). `xinput`: the slots an XInput
/// pad was read in this poll, which HID never takes.
#[cfg(any(windows, test))]
pub(super) fn assign_native_slots(
    previous: [Option<u64>; super::PADS],
    xinput: [bool; super::PADS],
    connected: &[(u64, PadState)],
) -> [Option<u64>; super::PADS] {
    let mut slots = std::array::from_fn(|slot| {
        previous[slot].filter(|id| !xinput[slot] && connected.iter().any(|pad| pad.0 == *id))
    });
    for &(id, _) in connected {
        if slots.contains(&Some(id)) {
            continue;
        }
        let Some(slot) = (0..super::PADS).find(|&slot| !xinput[slot] && slots[slot].is_none()) else {
            break;
        };
        slots[slot] = Some(id);
    }
    slots
}

/// XInput does not identify the corresponding physical HID device. Prefer
/// it in automatic mode. If both sources are requested, retain the slot of
/// every connected HID pad unless that slot has been claimed by XInput.
#[cfg(test)]
pub(super) fn slots(
    mode: Mode,
    mut xinput: [Option<PadState>; super::PADS],
    assigned: &mut [Option<u64>; super::PADS],
    hid: impl FnOnce() -> Vec<(u64, PadState)>,
) -> [Option<PadState>; super::PADS] {
    if mode == Mode::Off || mode == Mode::Auto && xinput.iter().any(Option::is_some) {
        assigned.fill(None);
        return xinput;
    }
    let pads = hid();
    for (slot, owner) in xinput.iter_mut().zip(assigned.iter_mut()) {
        if slot.is_none()
            && let Some((_, state)) = pads.iter().find(|(id, _)| Some(*id) == *owner)
        {
            *slot = Some(*state);
        } else {
            *owner = None;
        }
    }
    for (id, state) in pads {
        if assigned.contains(&Some(id)) {
            continue;
        }
        let Some(slot) = xinput.iter().position(Option::is_none) else {
            break;
        };
        xinput[slot] = Some(state);
        assigned[slot] = Some(id);
    }
    xinput
}
