// SPDX-License-Identifier: GPL-3.0-or-later
//! The dashboard's settings (`mod.toml`'s `[settings]`, changed in F1 > Mod settings or the
//! launcher) and its colours: a theme, an accent picked from a few, and a hex colour of its own
//! for each part, which wins over both.

use palmline_sdk::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// A round cluster: the speed's dial with its needle, the engine's ring with its red zone,
    /// the gear in the middle.
    Analogue,
    /// Large figures, the engine's speed as a row of lights.
    Digital,
    /// One low strip.
    Bar,
}

/// Where the dashboard stands: a corner of the safe area, or the middle of its bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corner {
    BottomRight,
    BottomLeft,
    BottomMiddle,
    TopRight,
    TopLeft,
}

impl Corner {
    /// The anchor: the corner as fractions of the safe area.
    pub fn anchor(self) -> (f32, f32) {
        match self {
            Corner::BottomRight => (1.0, 1.0),
            Corner::BottomLeft => (0.0, 1.0),
            Corner::BottomMiddle => (0.5, 1.0),
            Corner::TopRight => (1.0, 0.0),
            Corner::TopLeft => (0.0, 0.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Units {
    Kmh,
    Mph,
}

impl Units {
    pub fn per_mps(self) -> f32 {
        match self {
            Units::Kmh => 3.6,
            Units::Mph => 2.236_936,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Units::Kmh => "km/h",
            Units::Mph => "mph",
        }
    }
}

/// The colours of every part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub background: Color,
    pub text: Color,
    pub accent: Color,
    pub needle: Color,
    pub warning: Color,
    pub redzone: Color,
    pub tyre_ok: Color,
    pub tyre_damaged: Color,
    pub tyre_flat: Color,
}

pub const THEMES: [&str; 5] = ["night", "palm", "sport", "mono", "daylight"];

const fn hex(v: u32) -> Color {
    Color((v << 8) | 0xFF)
}

/// A theme's colours (the night's for a name it does not know). The background's opacity is
/// its own; the dashboard's opacity lies over all.
pub fn theme(name: &str) -> Palette {
    let night = Palette {
        background: Color(0x0A0E_148C),
        text: hex(0xF4F6F8),
        accent: hex(0x3FA9F5),
        needle: hex(0xFF5A36),
        warning: hex(0xFFB020),
        redzone: hex(0xE5383B),
        tyre_ok: hex(0x7CD992),
        tyre_damaged: hex(0xFFB020),
        tyre_flat: hex(0xE5383B),
    };
    match name {
        // The game's own menus: a plum ground and a pink mark.
        "palm" => Palette { background: Color(0x2A1C_30A0), accent: hex(0xFD8AB4), needle: hex(0xFFFFFF), ..night },
        "sport" => Palette { background: Color(0x0000_00A0), accent: hex(0xFF3B30), needle: hex(0xFFD60A), redzone: hex(0xFF3B30), ..night },
        "mono" => Palette {
            background: Color(0x0000_0090),
            text: hex(0xFFFFFF),
            accent: hex(0xFFFFFF),
            needle: hex(0xFFFFFF),
            redzone: hex(0xBBBBBB),
            ..night
        },
        "daylight" => Palette {
            background: Color(0xF2F4_F6B8),
            text: hex(0x15181C),
            accent: hex(0x0A6CD6),
            needle: hex(0xD7261E),
            warning: hex(0xC77700),
            redzone: hex(0xD7261E),
            tyre_ok: hex(0x1E8E3E),
            tyre_damaged: hex(0xC77700),
            tyre_flat: hex(0xD7261E),
        },
        _ => night,
    }
}

pub const ACCENTS: [(&str, u32); 9] = [
    ("blue", 0x3FA9F5),
    ("pink", 0xFD8AB4),
    ("red", 0xFF3B30),
    ("orange", 0xFF8A00),
    ("yellow", 0xFFD60A),
    ("green", 0x34C759),
    ("teal", 0x2EC4B6),
    ("purple", 0xAF52DE),
    ("white", 0xFFFFFF),
];

/// Every setting, read.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    pub style: Style,
    pub position: Corner,
    /// Moved from the corner, in the safe area's heights: right and down.
    pub offset: (f32, f32),
    pub size: f32,
    pub opacity: f32,
    pub units: Units,
    pub show_rpm: bool,
    pub show_gear: bool,
    pub show_fuel: bool,
    pub show_condition: bool,
    pub show_tyres: bool,
    pub passenger: bool,
    pub text_size: f32,
    pub palette: Palette,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings::read(|_| None)
    }
}

/// The colour settings and the part of the palette each sets.
pub const COLOR_KEYS: [&str; 9] = [
    "accent_color",
    "needle_color",
    "background_color",
    "text_color",
    "warning_color",
    "redzone_color",
    "tyre_ok_color",
    "tyre_damaged_color",
    "tyre_flat_color",
];

impl Settings {
    /// The settings `get` gives (by key, as the host's strings); a key it has not, or a value
    /// that does not fit, takes the default (`mod.toml`'s).
    pub fn read(get: impl Fn(&str) -> Option<String>) -> Settings {
        let text = |key: &str| get(key).map(|v| v.trim().to_owned());
        let on = |key: &str, default: bool| match text(key).as_deref() {
            Some("true") => true,
            Some("false") => false,
            _ => default,
        };
        let number = |key: &str, default: f32, (lo, hi): (f32, f32)| {
            text(key).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()).map_or(default, |v| v.clamp(lo, hi))
        };
        let style = match text("style").as_deref() {
            Some("digital") => Style::Digital,
            Some("bar") => Style::Bar,
            _ => Style::Analogue,
        };
        let position = match text("position").as_deref() {
            Some("bottom left") => Corner::BottomLeft,
            Some("bottom middle") => Corner::BottomMiddle,
            Some("top right") => Corner::TopRight,
            Some("top left") => Corner::TopLeft,
            _ => Corner::BottomRight,
        };
        let units = if text("units").as_deref() == Some("mph") { Units::Mph } else { Units::Kmh };
        let mut palette = theme(text("theme").as_deref().unwrap_or("night"));
        if let Some(&(_, rgb)) = text("accent").and_then(|a| ACCENTS.iter().find(|(name, _)| *name == a)) {
            palette.accent = hex(rgb);
        }
        let colour = |key: &str, keep: Color| text(key).and_then(|v| Color::parse(&v)).unwrap_or(keep);
        let p = palette;
        let palette = Palette {
            accent: colour("accent_color", p.accent),
            needle: colour("needle_color", p.needle),
            background: colour("background_color", p.background),
            text: colour("text_color", p.text),
            warning: colour("warning_color", p.warning),
            redzone: colour("redzone_color", p.redzone),
            tyre_ok: colour("tyre_ok_color", p.tyre_ok),
            tyre_damaged: colour("tyre_damaged_color", p.tyre_damaged),
            tyre_flat: colour("tyre_flat_color", p.tyre_flat),
        };
        Settings {
            enabled: on("enabled", true),
            style,
            position,
            offset: (number("offset_x", 0.0, (-0.5, 0.5)), number("offset_y", 0.0, (-0.5, 0.5))),
            size: number("size", 1.0, (0.5, 2.0)),
            opacity: number("opacity", 0.9, (0.2, 1.0)),
            units,
            show_rpm: on("show_rpm", true),
            show_gear: on("show_gear", true),
            show_fuel: on("show_fuel", true),
            show_condition: on("show_condition", true),
            show_tyres: on("show_tyres", true),
            passenger: on("passenger", false),
            text_size: number("text_size", 1.0, (0.7, 1.5)),
            palette,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn with(pairs: &[(&str, &str)]) -> Settings {
        let map: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Settings::read(|k| map.get(k).cloned())
    }

    #[test]
    fn values_are_read_and_bad_ones_take_the_default() {
        let s = with(&[("style", "bar"), ("units", "mph"), ("size", "9"), ("opacity", "abc"), ("show_rpm", "false"), ("position", "top left")]);
        assert_eq!((s.style, s.units, s.position), (Style::Bar, Units::Mph, Corner::TopLeft));
        assert_eq!(s.size, 2.0, "clamped");
        assert_eq!(s.opacity, 0.9, "not a number: the default");
        assert!(!s.show_rpm && s.show_gear && s.enabled && !s.passenger);
        assert_eq!(Settings::default(), with(&[]));
    }

    #[test]
    fn a_hex_colour_wins_over_the_accent_and_the_theme() {
        let s = with(&[("theme", "sport"), ("accent", "green")]);
        assert_eq!(s.palette.accent, hex(0x34C759));
        assert_eq!(s.palette.needle, theme("sport").needle);
        let s = with(&[("theme", "sport"), ("accent", "green"), ("accent_color", "#102030"), ("needle_color", "nonsense")]);
        assert_eq!(s.palette.accent, Color(0x1020_30FF));
        assert_eq!(s.palette.needle, theme("sport").needle, "a colour that does not parse is left out");
        assert_eq!(with(&[("theme", "unknown")]).palette, theme("night"));
    }
}
