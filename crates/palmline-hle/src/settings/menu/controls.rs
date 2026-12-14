//! The controls rows of the menu, in both looks: the mouse and keyboard
//! options of `controls.ini` (`crate::modules::gameinput::mouse`), the key
//! bindings with their rebinding, and the presets.

use super::*;

/// Look sensitivity multiplier presets offered in `F1 -> Controls`.
const SENS_STEPS: &[f32] = &[
    0.20, 0.35, 0.50, 0.75, 1.00, 1.25, 1.50, 2.00, 2.50, 3.00, 4.00, 5.00,
];

/// Rows of the `Controls` tab: MnK options, rebindable actions, and Reset.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::settings) enum ControlRow {
    Profile,
    Enabled,
    Sensitivity,
    InvertY,
    WheelInvert,
    VehicleAutoCenter,
    KeyboardDriving,
    Bind(usize),
    ResetDefaults,
}

pub(in crate::settings) fn control_rows() -> Vec<ControlRow> {
    let mut rows = vec![
        ControlRow::Profile,
        ControlRow::Enabled,
        ControlRow::Sensitivity,
        ControlRow::InvertY,
        ControlRow::WheelInvert,
        ControlRow::VehicleAutoCenter,
        ControlRow::KeyboardDriving,
    ];
    for i in 0..mouse::CONTROLS.len() {
        rows.push(ControlRow::Bind(i));
    }
    rows.push(ControlRow::ResetDefaults);
    rows
}

fn nearest_sens_idx(sens: f32) -> usize {
    SENS_STEPS
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            ((*a - sens).abs())
                .partial_cmp(&((*b - sens).abs()))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map_or(4, |(i, _)| i)
}

pub(in crate::settings) fn control_choice_count(row: ControlRow) -> usize {
    match row {
        ControlRow::Enabled
        | ControlRow::InvertY
        | ControlRow::WheelInvert
        | ControlRow::KeyboardDriving
        | ControlRow::ResetDefaults => 2,
        ControlRow::VehicleAutoCenter | ControlRow::Profile => 3,
        ControlRow::Sensitivity => SENS_STEPS.len(),
        ControlRow::Bind(_) => 0,
    }
}

pub(in crate::settings) fn control_current_edit_idx(row: ControlRow) -> usize {
    match row {
        ControlRow::Profile => mouse::Profile::ALL
            .iter()
            .position(|&p| p == mouse::profile())
            .unwrap_or(0),
        ControlRow::Enabled => usize::from(mouse::live_enabled()),
        ControlRow::Sensitivity => nearest_sens_idx(mouse::look_sensitivity()),
        ControlRow::InvertY => usize::from(mouse::look_invert_y()),
        ControlRow::WheelInvert => usize::from(mouse::wheel_invert()),
        ControlRow::VehicleAutoCenter => match mouse::vehicle_auto_center_mode() {
            mouse::AutoCenterMode::Off => 0,
            mouse::AutoCenterMode::Auto => 1,
            mouse::AutoCenterMode::On => 2,
        },
        ControlRow::KeyboardDriving => usize::from(mouse::keyboard_driving_wanted()),
        ControlRow::ResetDefaults => 0,
        ControlRow::Bind(_) => 0,
    }
}

fn control_on_off(idx: usize) -> &'static str {
    palmline_core::i18n::text(if idx == 0 { "menu.choice.off" } else { "menu.choice.on" })
}

fn profile_label(profile: mouse::Profile) -> &'static str {
    let key = match profile {
        mouse::Profile::Modern => "controls.profile.modern",
        mouse::Profile::Classic => "controls.profile.classic",
        mouse::Profile::Custom => "controls.profile.custom",
    };
    palmline_core::i18n::text(key)
}

pub(in crate::settings) fn control_edit_choice_text(row: ControlRow, idx: usize) -> String {
    match row {
        ControlRow::Profile => profile_label(
            mouse::Profile::ALL[idx.min(mouse::Profile::ALL.len() - 1)],
        )
        .to_owned(),
        ControlRow::Enabled | ControlRow::InvertY | ControlRow::WheelInvert | ControlRow::KeyboardDriving => {
            control_on_off(idx).to_owned()
        }
        ControlRow::VehicleAutoCenter => match idx {
            0 => palmline_core::i18n::text("menu.choice.off").to_owned(),
            1 => palmline_core::i18n::text("controls.auto_1_5s").to_owned(),
            _ => palmline_core::i18n::text("menu.choice.on").to_owned(),
        },
        ControlRow::Sensitivity => format!("{:.2}", SENS_STEPS[idx.min(SENS_STEPS.len() - 1)]),
        ControlRow::ResetDefaults => match idx {
            1 => profile_label(mouse::Profile::Classic).to_owned(),
            _ => palmline_core::i18n::text("controls.cancel").to_owned(),
        },
        ControlRow::Bind(_) => String::new(),
    }
}

pub(in crate::settings) fn apply_control_edit(s: &mut State, row: ControlRow, idx: usize) {
    // The note is localized; the log line stays English.
    let res = match row {
        ControlRow::Profile => {
            let p = mouse::Profile::ALL[idx.min(mouse::Profile::ALL.len() - 1)];
            if p == mouse::profile() {
                return;
            }
            mouse::set_profile(p).map(|path| {
                let file = path.file_name().unwrap_or_default().to_string_lossy();
                let name = profile_label(p);
                let key = if p == mouse::Profile::Custom {
                    "controls.saved.profile.kept"
                } else {
                    "controls.saved.profile.replaced"
                };
                let ui = palmline_core::i18n::format(key, &[&name, &file]);
                let log = format!(
                    "Controls profile -> {} ({file}){}",
                    p.label(),
                    if p == mouse::Profile::Custom {
                        ": bindings kept."
                    } else {
                        ": all bindings replaced."
                    }
                );
                (ui, log)
            })
        }
        ControlRow::Enabled => {
            let on = idx != 0;
            mouse::set_live_enabled(on).map(|p| {
                let file = p.file_name().unwrap_or_default().to_string_lossy();
                let ui = palmline_core::i18n::format(
                    "controls.saved.enabled",
                    &[&control_on_off(idx), &file],
                );
                let log = format!("Mouse & keyboard -> {} ({file})", if on { "on" } else { "off" });
                (ui, log)
            })
        }
        ControlRow::Sensitivity => {
            let sens = SENS_STEPS[idx.min(SENS_STEPS.len() - 1)];
            mouse::set_sensitivity(sens).map(|p| {
                let file = p.file_name().unwrap_or_default().to_string_lossy();
                let ui = palmline_core::i18n::format(
                    "controls.saved.sensitivity",
                    &[&format!("{sens:.2}"), &file],
                );
                let log = format!("Mouse sensitivity -> {sens:.2} ({file})");
                (ui, log)
            })
        }
        ControlRow::InvertY => {
            let on = idx != 0;
            mouse::set_invert_y(on).map(|p| {
                let file = p.file_name().unwrap_or_default().to_string_lossy();
                let ui = palmline_core::i18n::format(
                    "controls.saved.invert_y",
                    &[&control_on_off(idx), &file],
                );
                let log = format!("Invert mouse Y -> {} ({file})", if on { "on" } else { "off" });
                (ui, log)
            })
        }
        ControlRow::WheelInvert => {
            let on = idx != 0;
            mouse::set_wheel_invert(on).map(|p| {
                let file = p.file_name().unwrap_or_default().to_string_lossy();
                let ui = palmline_core::i18n::format(
                    "controls.saved.invert_wheel",
                    &[&control_on_off(idx), &file],
                );
                let log = format!("Invert wheel scroll -> {} ({file})", if on { "on" } else { "off" });
                (ui, log)
            })
        }
        ControlRow::VehicleAutoCenter => {
            let mode = match idx {
                0 => mouse::AutoCenterMode::Off,
                1 => mouse::AutoCenterMode::Auto,
                _ => mouse::AutoCenterMode::On,
            };
            let shown = match mode {
                mouse::AutoCenterMode::Off => "menu.choice.off",
                mouse::AutoCenterMode::Auto => "controls.auto_1_5s",
                mouse::AutoCenterMode::On => "menu.choice.on",
            };
            mouse::set_vehicle_auto_center_mode(mode).map(|p| {
                let file = p.file_name().unwrap_or_default().to_string_lossy();
                let ui = palmline_core::i18n::format(
                    "controls.saved.vehicle_auto_center",
                    &[&palmline_core::i18n::text(shown), &file],
                );
                let log = format!("Vehicle auto-center -> {} ({file})", mode.as_str());
                (ui, log)
            })
        }
        ControlRow::KeyboardDriving => {
            let on = idx != 0;
            mouse::set_keyboard_driving(on).map(|p| {
                let value = control_on_off(idx);
                let file = p.file_name().unwrap_or_default().to_string_lossy();
                let ui = palmline_core::i18n::format(
                    "controls.saved.keyboard_driving",
                    &[&value, &file],
                );
                let log = format!("Keyboard driving -> {} ({file})", if on { "on" } else { "off" });
                (ui, log)
            })
        }
        ControlRow::ResetDefaults => match idx {
            1 => mouse::reset_defaults().map(|p| {
                let file = p.file_name().unwrap_or_default().to_string_lossy();
                let ui = palmline_core::i18n::format("controls.saved.reset_pc", &[&file]);
                let log = format!("Reset all controls to Classic PC defaults ({file}).");
                (ui, log)
            }),
            _ => return,
        },
        ControlRow::Bind(_) => return,
    };
    match res {
        Ok((ui, log)) => {
            println!("controls       menu: {log}");
            s.menu.note = Some(ui);
        }
        Err(e) => {
            s.menu.note = Some(palmline_core::i18n::format("controls.note.save_failed", &[&e]));
        }
    }
}

pub(in crate::settings) fn bind_label(key: &str, fallback: &'static str) -> &'static str {
    let key = format!("controls.bind.{key}.label");
    palmline_core::i18n::lookup(&key).unwrap_or(fallback)
}

fn bind_about(key: &str, fallback: &'static str) -> &'static str {
    let key = format!("controls.bind.{key}.about");
    palmline_core::i18n::lookup(&key).unwrap_or(fallback)
}

pub(in crate::settings) fn control_row_info(item: ControlRow) -> (&'static str, String, &'static str, &'static str) {
    let on_off = |v: bool| control_on_off(usize::from(v)).to_owned();
    let text = |key: &'static str| palmline_core::i18n::text(key);
    match item {
        ControlRow::Profile => (
            text("controls.profile.label"),
            profile_label(mouse::profile()).to_owned(),
            "controls.tag.preset",
            text("controls.about.profile"),
        ),
        ControlRow::Enabled => (
            text("controls.mouse_keyboard.label"),
            on_off(mouse::live_enabled()),
            if mouse::controls_mode() == mouse::ControlsMode::Pad {
                "controls.tag.env"
            } else {
                "menu.when.now"
            },
            text("controls.about.enabled"),
        ),
        ControlRow::Sensitivity => (
            text("controls.sensitivity.label"),
            format!("{:.2}", mouse::look_sensitivity()),
            "menu.when.now",
            text("controls.about.sensitivity"),
        ),
        ControlRow::InvertY => (
            text("controls.invert_y.label"),
            on_off(mouse::look_invert_y()),
            "menu.when.now",
            text("controls.about.invert_y"),
        ),
        ControlRow::WheelInvert => (
            text("controls.invert_wheel.label"),
            on_off(mouse::wheel_invert()),
            "menu.when.now",
            text("controls.about.invert_wheel"),
        ),
        ControlRow::VehicleAutoCenter => (
            text("controls.vehicle_auto_center.label"),
            match mouse::vehicle_auto_center_mode() {
                mouse::AutoCenterMode::Off => text("menu.choice.off").to_owned(),
                mouse::AutoCenterMode::Auto => text("controls.auto_1_5s").to_owned(),
                mouse::AutoCenterMode::On => text("menu.choice.on").to_owned(),
            },
            if crate::vehicle::auto_center_hook_active() {
                "menu.when.now"
            } else {
                "restart"
            },
            text("controls.about.vehicle_auto_center"),
        ),
        ControlRow::KeyboardDriving => (
            palmline_core::i18n::text("controls.keyboard_driving.label"),
            palmline_core::i18n::text(if mouse::keyboard_driving_wanted() { "menu.choice.on" } else { "menu.choice.off" }).to_owned(),
            if mouse::keyboard_driving_wanted() == crate::vehicle::keyboard_driving() {
                "now"
            } else {
                "controls.tag.restart"
            },
            palmline_core::i18n::text("controls.about.keyboard_driving"),
        ),
        ControlRow::Bind(i) => {
            let m = mouse::CONTROLS[i];
            (
                bind_label(m.key, m.label),
                match mouse::format_binding(m.key) {
                    text if text == "(unbound)" => palmline_core::i18n::text("controls.unbound").to_owned(),
                    text => text,
                },
                "controls.tag.rebind",
                bind_about(m.key, m.about),
            )
        }
        ControlRow::ResetDefaults => (
            text("controls.reset.label"),
            text("controls.choose").to_owned(),
            "controls.tag.action",
            text("controls.about.reset"),
        ),
    }
}
