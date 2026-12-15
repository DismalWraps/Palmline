//! The launcher's start switches in the F1 menu: the one table of them ([`SWITCHES`]), what each
//! row offers, and what a change does.
//!
//! A switch is one of the runtime's environment variables that the launcher's PLAY tab sets. The
//! menu shows the value chosen for the next start, kept in `palmline-start.ini`
//! ([`super::start_file`]); a change is written there at once (with its mark under `[changed]`,
//! for the launcher), and takes effect:
//! - at once, where the runtime can take it safely: a switch that is also an option of the
//!   settings file (the frame cap, the upscaler, frame generation, Reflex, ...) goes the option's
//!   way (`super::menu::take_effect`) whenever the option itself takes effect while the title
//!   runs; the performance panel is shown at its new size;
//! - else from the next start, which the row marks.
//!
//! Two switches are the launcher's alone (`start_file::LAUNCHER_ONLY`: the console and skipping
//! the prologue): the runtime never reads them as variables; the menu changes them in the file
//! and the launcher applies them at its next start. `PALMLINE_DLSS_PATH` and
//! `PALMLINE_XESS_PATH`, which the launcher's DLSS and XeSS searches set, are shown and not
//! changed.
//!
//! The upscalers and frame generation stay off unless the player picks them: the table only
//! offers them, and a row the card or a missing library cannot use is greyed with the reason.
//! Frame generation needs an upscaler: its rows are greyed while none is chosen.
//!
//! `PALMLINE_UPSCALER`'s row is the menu's one upscaler row: it also stands for
//! `PALMLINE_TITLE_UPSCALER` (the game's own two), and its values and changes are
//! [`super::scaler`]'s.
//!
//! The table follows the Windows launcher's list of its switches (21 keys, their values and
//! defaults) of 2026-12-08, with `PALMLINE_XESS_PATH` beside `PALMLINE_DLSS_PATH` (Intel XeSS,
//! `palmline_gpu::xess`), `PALMLINE_MENU_LOOK`, the F1 and F2 menus' look, and
//! `PALMLINE_MENU_PAUSE`, whether the F1 menu pauses the game, and `PALMLINE_NO_NUDITY`, whether
//! the F2 trainer keeps the player dressed; all three taken at once.

use std::path::{Path, PathBuf};

use palmline_game::settings::{SETTINGS, Setting, When};

use super::State;
use super::scaler;
use super::start_file::{self, StartFile};

/// The menu's category a switch is shown in (`super::look`), and the classic panel's order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Group {
    /// The picture: output size, frame cap, the title's own render scale and upscaler.
    Picture,
    /// The layer's upscalers, frame generation and latency.
    Upscaling,
    /// How the game starts: console, card, ray tracing, safe mode, the intro.
    Start,
    /// The window and the performance panel.
    Display,
}

/// When a change of a switch takes effect.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Takes {
    /// As the settings file's option that reads the same variable: at once where the option
    /// does, else at the next start.
    Option,
    /// The performance panel: shown at its new size at once.
    Panel,
    /// The menus' own ways: their look (`super::look`), painted in it from the next picture on,
    /// and the F1 menu's pause of the game, taken at the next in-game tick.
    Menu,
    /// At the next start: the runtime reads it once, as it starts.
    NextStart,
    /// At the launcher's next start: the launcher applies it, the runtime never reads it.
    Launcher,
    /// Shown, not changed here (set by the launcher).
    ReadOnly,
}

/// What a switch needs to be of use in this run, which greys its row otherwise.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Needs {
    Nothing,
    /// An upscaler of the layer's (DLSS, FSR, DittoSR or XeSS) that can answer the title.
    Upscaler,
    /// NVIDIA DLSS (an NVIDIA card and `nvngx_dlss.dll`).
    Dlss,
    /// A frame generator that can generate, and an upscaler chosen for the next start.
    FrameGeneration,
    /// NVIDIA Reflex (an NVIDIA driver).
    Reflex,
    /// Ray tracing off for the next start (the stand-in light).
    NoRayTracing,
}

/// One start switch.
#[derive(Debug)]
pub(crate) struct Switch {
    /// The runtime's environment variable, the key in `palmline-start.ini`.
    pub(crate) var: &'static str,
    /// Its texts' keys: `switch.<stem>.label` and `switch.<stem>.about` (an option's switch has
    /// the option's own texts).
    pub(crate) stem: &'static str,
    pub(crate) group: Group,
    /// Its values as the variable carries them, each with the message key of its name (or the
    /// name itself). An option's switch offers the option's choices; `[choices]` in the file,
    /// where the launcher wrote them, replace these.
    pub(crate) values: &'static [(&'static str, &'static str)],
    pub(crate) takes: Takes,
    pub(crate) needs: Needs,
}

const OFF_ON: &[(&str, &str)] = &[("0", "menu.choice.off"), ("1", "menu.choice.on")];

/// Every start switch of the launcher's PLAY tab, by the runtime's names (the launcher's
/// `Get-KinName`): the settings, the preparation and the game's start, with the performance
/// panel's. docs/f1-menu.md lists the same; a test holds them together.
pub(crate) const SWITCHES: &[Switch] = &[
    // The picture.
    Switch {
        var: "PALMLINE_RESOLUTION",
        stem: "resolution",
        group: Group::Picture,
        values: &[],
        takes: Takes::Option,
        needs: Needs::Nothing,
    },
    Switch { var: "PALMLINE_FRAME_RATE", stem: "frame_rate", group: Group::Picture, values: &[], takes: Takes::Option, needs: Needs::Nothing },
    Switch {
        var: "PALMLINE_RENDER_SCALE",
        stem: "render_scale",
        group: Group::Picture,
        values: &[("0.5", "50 %"), ("0.6", "60 %"), ("0.75", "75 %"), ("0.85", "85 %"), ("1.0", "100 %")],
        takes: Takes::NextStart,
        needs: Needs::Nothing,
    },
    Switch {
        var: "PALMLINE_TITLE_UPSCALER",
        stem: "title_upscaler",
        group: Group::Picture,
        values: &[("6", "switch.title_upscaler.taa"), ("7", "switch.title_upscaler.fidelityfx")],
        takes: Takes::NextStart,
        needs: Needs::Nothing,
    },
    // Upscaling and frame generation (off unless picked).
    // (The one upscaler row: the game's own two are always offered, `super::scaler`.)
    Switch { var: "PALMLINE_UPSCALER", stem: "upscaler", group: Group::Upscaling, values: &[], takes: Takes::Option, needs: Needs::Nothing },
    Switch {
        var: "PALMLINE_UPSCALER_SCALE",
        stem: "upscaler_scale",
        group: Group::Upscaling,
        values: &[],
        takes: Takes::Option,
        needs: Needs::Upscaler,
    },
    Switch {
        var: "PALMLINE_DLSS_PRESET",
        stem: "dlss_preset",
        group: Group::Upscaling,
        values: &[("J", "J"), ("K", "K"), ("L", "L"), ("M", "M")],
        takes: Takes::NextStart,
        needs: Needs::Dlss,
    },
    Switch {
        var: "PALMLINE_FRAME_GENERATION",
        stem: "frame_generation",
        group: Group::Upscaling,
        values: &[],
        takes: Takes::Option,
        needs: Needs::FrameGeneration,
    },
    Switch {
        var: "PALMLINE_FRAME_GENERATOR",
        stem: "frame_generator",
        group: Group::Upscaling,
        values: &[],
        takes: Takes::Option,
        needs: Needs::FrameGeneration,
    },
    Switch { var: "PALMLINE_REFLEX", stem: "reflex", group: Group::Upscaling, values: &[], takes: Takes::Option, needs: Needs::Reflex },
    Switch { var: "PALMLINE_DLSS_PATH", stem: "dlss_path", group: Group::Upscaling, values: &[], takes: Takes::ReadOnly, needs: Needs::Nothing },
    Switch { var: "PALMLINE_XESS_PATH", stem: "xess_path", group: Group::Upscaling, values: &[], takes: Takes::ReadOnly, needs: Needs::Nothing },
    // How the game starts.
    Switch {
        var: "PALMLINE_CONSOLE",
        stem: "console",
        group: Group::Start,
        values: &[("series-x", "Xbox Series X"), ("series-s", "Xbox Series S")],
        takes: Takes::Launcher,
        needs: Needs::Nothing,
    },
    Switch { var: "PALMLINE_BVH_BUILDER", stem: "ray_tracing", group: Group::Start, values: OFF_ON, takes: Takes::NextStart, needs: Needs::Nothing },
    Switch {
        var: "PALMLINE_AMBIENT",
        stem: "ambient",
        group: Group::Start,
        values: &[("0.2", "0.2"), ("0.4", "0.4"), ("0.6", "0.6"), ("0.8", "0.8"), ("1", "1")],
        takes: Takes::NextStart,
        needs: Needs::NoRayTracing,
    },
    Switch {
        var: "PALMLINE_AMBIENT_AIR",
        stem: "ambient_air",
        group: Group::Start,
        values: &[("0", "switch.ambient_air.unbounded"), ("1", "1"), ("1.5", "1.5"), ("2", "2"), ("3", "3")],
        takes: Takes::NextStart,
        needs: Needs::NoRayTracing,
    },
    Switch { var: "PALMLINE_D3D12_ADAPTER", stem: "adapter", group: Group::Start, values: &[], takes: Takes::NextStart, needs: Needs::Nothing },
    Switch { var: "PALMLINE_SAFE", stem: "safe", group: Group::Start, values: OFF_ON, takes: Takes::NextStart, needs: Needs::Nothing },
    Switch { var: "PALMLINE_SKIP_INTRO", stem: "skip_intro", group: Group::Start, values: OFF_ON, takes: Takes::NextStart, needs: Needs::Nothing },
    Switch {
        var: "PALMLINE_SKIP_PROLOGUE",
        stem: "skip_prologue",
        group: Group::Start,
        values: OFF_ON,
        takes: Takes::Launcher,
        needs: Needs::Nothing,
    },
    // The window and the performance panel.
    Switch {
        var: "PALMLINE_WINDOW_MAX",
        stem: "window_max",
        group: Group::Display,
        values: &[("1280x720", "1280x720"), ("1600x900", "1600x900"), ("1920x1080", "1920x1080"), ("2560x1440", "2560x1440"), ("3840x2160", "3840x2160")],
        takes: Takes::NextStart,
        needs: Needs::Nothing,
    },
    Switch {
        var: "PALMLINE_PERF_OVERLAY",
        stem: "perf_overlay",
        group: Group::Display,
        values: OFF_ON,
        takes: Takes::Panel,
        needs: Needs::Nothing,
    },
    Switch {
        var: "PALMLINE_MENU_LOOK",
        stem: "menu_look",
        group: Group::Display,
        values: &[("game", "switch.menu_look.game"), ("launcher", "switch.menu_look.launcher")],
        takes: Takes::Menu,
        needs: Needs::Nothing,
    },
    Switch { var: "PALMLINE_MENU_PAUSE", stem: "menu_pause", group: Group::Display, values: OFF_ON, takes: Takes::Menu, needs: Needs::Nothing },
    Switch { var: "PALMLINE_NO_NUDITY", stem: "no_nudity", group: Group::Display, values: OFF_ON, takes: Takes::Menu, needs: Needs::Nothing },
];

/// The switch of the F1 and F2 menus' look: the game's (the default) or the launcher's
/// (`super::look::view::Skin`).
pub(crate) const MENU_LOOK: &str = "PALMLINE_MENU_LOOK";
/// The switch of the F1 menu's pause of the game (on unless `0`; `super::menu_pause_on`).
pub(crate) const MENU_PAUSE: &str = "PALMLINE_MENU_PAUSE";
/// The switch of the F2 trainer's "no nudity" (off unless `1`; `super::no_nudity_on`).
pub(crate) const NO_NUDITY: &str = "PALMLINE_NO_NUDITY";

/// The switch reading `var`, by its index in [`SWITCHES`].
pub(crate) fn index_of(var: &str) -> Option<usize> {
    SWITCHES.iter().position(|s| s.var.eq_ignore_ascii_case(var))
}

/// The settings file's option that reads the same variable as switch `i`, by its index.
fn option_of(s: &State, i: usize) -> Option<usize> {
    s.opts.iter().position(|o| o.def.env == Some(SWITCHES[i].var))
}

/// The definition of the option that reads `var`, if one does.
fn setting_of(var: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|d| d.env == Some(var))
}

/// The switches as the menu holds them: the file, and what this run started with.
#[derive(Default)]
pub(crate) struct Board {
    /// `palmline-start.ini`'s path; `None` until the settings are loaded.
    path: Option<PathBuf>,
    file: StartFile,
    /// Each switch's value at the start (the environment after the file was applied), by its
    /// index in [`SWITCHES`].
    started: Vec<Option<String>>,
    /// The switches changed in this run, for a restart's environment.
    changed: Vec<usize>,
}

impl Board {
    /// The start settings beside `settings` (the settings file), or where the launcher named
    /// them, and the switches as this run started with them.
    pub(crate) fn load(settings: &Path) -> Board {
        let dir = settings.parent().unwrap_or(Path::new("."));
        let path = start_file::path(dir, std::env::var_os(start_file::VARIABLE).as_deref());
        let file = StartFile::read(&path);
        let started = SWITCHES
            .iter()
            .map(|sw| match sw.takes {
                Takes::Launcher => file.get(start_file::SWITCHES, sw.var).filter(|v| !v.is_empty()).map(str::to_owned),
                _ => std::env::var(sw.var).ok().filter(|v| !v.trim().is_empty()),
            })
            .collect();
        Board { path: Some(path), file, started, changed: Vec::new() }
    }

    /// The file's path, if loaded.
    pub(crate) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn started(&self, i: usize) -> Option<&str> {
        self.started.get(i).and_then(|v| v.as_deref())
    }
}

/// Switch `i`'s value this run started with.
pub(crate) fn started(s: &State, i: usize) -> Option<&str> {
    s.start.started(i)
}

/// Whether switch `i`'s row holds anything but its default (the upscaler's row: either of the
/// two switches it stands for).
pub(crate) fn is_set(s: &State, i: usize) -> bool {
    if SWITCHES[i].var == scaler::UPSCALER {
        return scaler::is_set(s);
    }
    chosen(s, i).is_some()
}

/// One value a switch's row offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Value {
    /// As the variable carries it; `None`: not set, the runtime's own default.
    pub(crate) text: Option<String>,
    /// As the menu shows it.
    pub(crate) shown: String,
}

/// A value's name as shown: its message, or itself.
fn name(text: &str) -> String {
    palmline_core::i18n::lookup(text).unwrap_or(text).to_owned()
}

/// The value chosen for the next start: the file's, else the one this run started with
/// (a variable set by hand or by a launcher that wrote no file); `None` when neither sets it.
pub(crate) fn chosen(s: &State, i: usize) -> Option<String> {
    let b = &s.start;
    match b.file.get(start_file::SWITCHES, SWITCHES[i].var) {
        Some(v) if !v.is_empty() => Some(v.to_owned()),
        _ => b.started(i).map(str::to_owned),
    }
}

/// Whether two texts of switch `i` are the same value (by the option's numbers where it has
/// any: `0.667` is `quality`).
fn same(i: usize, a: &str, b: &str) -> bool {
    if a.trim().eq_ignore_ascii_case(b.trim()) {
        return true;
    }
    match setting_of(SWITCHES[i].var) {
        Some(def) => matches!((super::env_value(def, a), super::env_value(def, b)), (Some(x), Some(y)) if (x - y).abs() < 1e-3),
        None => matches!((a.trim().parse::<f64>(), b.trim().parse::<f64>()), (Ok(x), Ok(y)) if (x - y).abs() < 1e-9),
    }
}

/// The values switch `i`'s row offers, its own default first, and the place of the chosen one.
pub(crate) fn values(s: &State, i: usize) -> (Vec<Value>, usize) {
    let sw = &SWITCHES[i];
    if sw.var == scaler::UPSCALER {
        return scaler::values(s);
    }
    let mut out = vec![Value { text: None, shown: default_shown(s, i) }];
    match (s.start.file.choices(sw.var), setting_of(sw.var)) {
        (Some(list), _) => out.extend(list.into_iter().map(|t| Value { shown: t.clone(), text: Some(t) })),
        (None, Some(def)) if sw.values.is_empty() => out.extend(
            def.choices.iter().map(|c| Value { text: Some(c.text.to_owned()), shown: super::display_choice(def.target, c.text) }),
        ),
        (None, _) => out.extend(sw.values.iter().map(|&(t, n)| Value { text: Some(t.to_owned()), shown: name(n) })),
    }
    let now = chosen(s, i);
    let at = match &now {
        None => 0,
        Some(v) => match out.iter().position(|x| x.text.as_deref().is_some_and(|t| same(i, t, v))) {
            Some(at) => at,
            None => {
                // A value the list does not have (a card the launcher did not list): shown as it is.
                out.push(Value { text: Some(v.clone()), shown: v.clone() });
                out.len() - 1
            }
        },
    };
    (out, at)
}

/// The not-set value of switch `i` as shown. Unset, a switch that stands for an option of the
/// settings file leaves that option's value: named, when the file has one.
fn default_shown(s: &State, i: usize) -> String {
    if SWITCHES[i].takes == Takes::Option
        && let Some(o) = option_of(s, i)
    {
        let opt = &s.opts[o];
        return match opt.wanted {
            Some(_) => palmline_core::i18n::format("switch.default.from_settings", &[&opt.display_text(opt.wanted)]),
            None => opt.display_text(None),
        };
    }
    // A switch whose default has a name of its own (`switch.<stem>.default`) shows it.
    palmline_core::i18n::lookup(&format!("switch.{}.default", SWITCHES[i].stem))
        .unwrap_or_else(|| palmline_core::i18n::text("menu.value.default"))
        .to_owned()
}

/// The row's label and its help.
pub(crate) fn texts(i: usize) -> (String, String) {
    let sw = &SWITCHES[i];
    if sw.takes == Takes::Option
        && let Some(def) = setting_of(sw.var)
    {
        let about = if sw.var == scaler::UPSCALER {
            palmline_core::i18n::text("scaler.about")
        } else {
            super::menu::setting_about(def)
        };
        return (super::menu::setting_label(def).to_owned(), about.to_owned());
    }
    let key = |part: &str| format!("switch.{}.{part}", sw.stem);
    (
        palmline_core::i18n::lookup(&key("label")).unwrap_or(sw.var).to_owned(),
        palmline_core::i18n::lookup(&key("about")).unwrap_or("").to_owned(),
    )
}

/// Whether a change of switch `i` takes effect in this run.
pub(crate) fn takes_now(s: &State, i: usize) -> bool {
    match SWITCHES[i].takes {
        Takes::Panel | Takes::Menu => true,
        Takes::NextStart | Takes::Launcher | Takes::ReadOnly => false,
        Takes::Option => option_of(s, i).is_some_and(|o| matches!(s.opts[o].when(s.live), When::Now | When::Reset)),
    }
}

/// Whether the value chosen differs from what this run runs with, and waits for the next start:
/// the row's mark.
pub(crate) fn pending(s: &State, i: usize) -> bool {
    if SWITCHES[i].var == scaler::UPSCALER {
        return scaler::chosen(s) != scaler::running(s);
    }
    if takes_now(s, i) || SWITCHES[i].takes == Takes::ReadOnly {
        return false;
    }
    match (chosen(s, i), s.start.started(i)) {
        (Some(a), Some(b)) => !same(i, &a, b),
        (a, b) => a.is_some() != b.is_some(),
    }
}

/// What this run runs with, as shown ("now: ...").
pub(crate) fn running(s: &State, i: usize) -> String {
    let sw = &SWITCHES[i];
    if sw.var == scaler::UPSCALER {
        return scaler::running(s).shown();
    }
    if let Some(o) = option_of(s, i).filter(|_| sw.takes == Takes::Option) {
        let opt = &s.opts[o];
        return match &opt.env {
            Some((text, _)) => shown_of(s, i, text),
            None => opt.display_text(opt.running),
        };
    }
    if sw.takes == Takes::Panel {
        return name(match palmline_gpu::overlay::perf::size() {
            palmline_gpu::overlay::perf::Size::Off => "menu.choice.off",
            palmline_gpu::overlay::perf::Size::Small => "look.perf.small",
            palmline_gpu::overlay::perf::Size::Medium => "look.perf.medium",
        });
    }
    if sw.takes == Takes::Menu {
        // The look the menu is painted in now: the one chosen.
        let (values, at) = values(s, i);
        return values.into_iter().nth(at).map_or_else(String::new, |v| v.shown);
    }
    match s.start.started(i) {
        Some(v) => shown_of(s, i, v),
        None => palmline_core::i18n::text("menu.value.default").to_owned(),
    }
}

/// A value of switch `i` as the row shows it.
fn shown_of(s: &State, i: usize, text: &str) -> String {
    let (values, _) = values(s, i);
    values
        .into_iter()
        .find(|v| v.text.as_deref().is_some_and(|t| same(i, t, text)))
        .map_or_else(|| text.to_owned(), |v| v.shown)
}

/// Why switch `i` is of no use in this run (its row greyed), if it is not.
pub(crate) fn unavailable(s: &State, i: usize) -> Option<String> {
    use palmline_gpu::dlss;
    match SWITCHES[i].needs {
        Needs::Nothing => None,
        // Chosen for the next start in a run that started without them (none is readied).
        Needs::Upscaler if !dlss::wanted() => None,
        Needs::Upscaler => {
            // Of no use while none of the four can answer.
            let all = [dlss::DLSS, dlss::FSR, dlss::DITTO, dlss::XESS].map(dlss::unavailable);
            all.iter().all(Option::is_some).then(|| upscaler_reasons(&all))
        }
        Needs::Dlss => dlss::unavailable(dlss::DLSS).map(|why| format!("DLSS: {why}")),
        Needs::FrameGeneration => match index_of("PALMLINE_UPSCALER").and_then(|u| chosen(s, u)) {
            Some(u) if !matches!(u.trim().to_ascii_lowercase().as_str(), "off" | "0" | "") => palmline_gpu::dlssfg::unavailable(),
            _ => Some(palmline_core::i18n::text("switch.needs_upscaler").to_owned()),
        },
        Needs::Reflex => palmline_gpu::reflex::unavailable(),
        Needs::NoRayTracing => index_of("PALMLINE_BVH_BUILDER")
            .and_then(|rt| chosen(s, rt))
            .filter(|v| !matches!(v.trim(), "0" | "off" | "false" | "no"))
            .map(|_| palmline_core::i18n::text("switch.needs_no_ray_tracing").to_owned()),
    }
}

/// Each upscaler's reason, by its name.
fn upscaler_reasons(all: &[Option<String>; 4]) -> String {
    ["DLSS", "FSR", "DittoSR", "XeSS"]
        .iter()
        .zip(all)
        .filter_map(|(n, why)| why.as_ref().map(|w| format!("{n}: {w}")))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Notes for the detail of switch `i`: each upscaler that cannot answer, by its reason (the
/// upscaler row), and that a list comes from the launcher.
pub(crate) fn notes(s: &State, i: usize) -> Vec<String> {
    let mut notes = Vec::new();
    if SWITCHES[i].var == scaler::UPSCALER {
        notes.extend(scaler::notes());
    }
    if SWITCHES[i].var == "PALMLINE_D3D12_ADAPTER" && s.start.file.choices(SWITCHES[i].var).is_none() {
        notes.push(palmline_core::i18n::text("switch.adapter.no_list").to_owned());
    }
    notes
}

/// Switch `i` set to `to` (`None`: not set, the runtime's own default) by the player: written to
/// `palmline-start.ini` at once, and taken in this run where it can be. Returns the note for
/// the menu.
pub(crate) fn set(s: &mut State, i: usize, to: Option<&str>) -> String {
    if SWITCHES[i].var == scaler::UPSCALER {
        return scaler::choose(s, scaler::Scaler::from_value(to));
    }
    match change(s, i, to) {
        Ok(note) | Err(note) => note,
    }
}

/// Switch `i` set to `to` as [`set`] does it, but for the upscaler row's values too (one of the
/// two switches it stands for): the note of the change, or of why it was not written.
pub(crate) fn change(s: &mut State, i: usize, to: Option<&str>) -> Result<String, String> {
    let sw = &SWITCHES[i];
    if sw.takes == Takes::ReadOnly {
        return Err(palmline_core::i18n::text("switch.read_only").to_owned());
    }
    let Some(path) = s.start.path.clone() else {
        return Err(palmline_core::i18n::text("switch.not_loaded").to_owned());
    };
    // The file as it is now: the launcher may have written it since (another of its windows).
    let mut file = StartFile::read(&path);
    file.change(sw.var, to, &start_file::now_utc());
    let written = file.write(&path);
    s.start.file = file;
    if sw.var == "PALMLINE_CONSOLE" && written.is_ok() {
        // Also as the menu's own file keeps it, which the runtime reads at a start without a
        // launcher (a `--console` on the command line goes first).
        super::menu::set_value(s, "console", to);
    }
    if !s.start.changed.contains(&i) {
        s.start.changed.push(i);
    }
    let shown = to.map_or_else(|| palmline_core::i18n::text("menu.value.default").to_owned(), |t| shown_of(s, i, t));
    if let Err(e) = &written {
        println!("settings       menu: {} -> {shown}, not written to {} ({e})", sw.var, path.display());
        return Err(palmline_core::i18n::format("switch.not_written", &[&path.display().to_string(), &e.to_string()]));
    }
    let now = take_effect(s, i, to);
    let launcher = sw.takes == Takes::Launcher;
    println!(
        "settings       menu: {} -> {}, {}; written to {}",
        sw.var,
        to.unwrap_or("(not set)"),
        if now { "at once" } else if launcher { "at the launcher's next start" } else { "at the next start" },
        path.display()
    );
    let key = if now {
        "switch.changed_now"
    } else if launcher {
        "switch.changed_launcher"
    } else {
        "switch.changed_next"
    };
    Ok(palmline_core::i18n::format(key, &[&shown]))
}

/// Takes switch `i`'s new value in this run where it can be: true if it did.
fn take_effect(s: &mut State, i: usize, to: Option<&str>) -> bool {
    match SWITCHES[i].takes {
        Takes::NextStart | Takes::Launcher | Takes::ReadOnly => false,
        Takes::Panel => {
            use palmline_gpu::overlay::perf::{Size, set_size};
            set_size(match to.map(str::trim) {
                None | Some("0" | "off" | "") => Size::Off,
                Some("mini" | "small") => Size::Small,
                Some(_) => Size::Medium,
            });
            true
        }
        // The menu reads its look from the file at its next picture; its pause is asked at the
        // game's next in-game tick.
        Takes::Menu => {
            if SWITCHES[i].var == MENU_PAUSE {
                super::set_menu_pause(to);
            }
            if SWITCHES[i].var == NO_NUDITY {
                super::set_no_nudity(to);
            }
            true
        }
        Takes::Option => {
            if !takes_now(s, i) {
                return false;
            }
            let Some(o) = option_of(s, i) else { return false };
            let def = s.opts[o].def;
            // The variable's value now stands for the option, as it would at a start with it;
            // without one, the settings file's value again.
            let env = to.and_then(|t| super::env_value(def, t).map(|v| (t.trim().to_owned(), v)));
            let pick = match &env {
                Some((_, v)) => def.choices.iter().position(|c| (c.value - v).abs() < 1e-4),
                None => s.opts[o].wanted,
            };
            s.opts[o].env = env;
            super::menu::take_effect(s, o, pick);
            true
        }
    }
}

/// The environment of a restart: each switch changed in this run as the file now has it, so the
/// new run starts with what the menu chose and not with what the launcher set at this start.
pub(crate) fn restart_environment(s: &State) -> Vec<(&'static str, Option<String>)> {
    s.start
        .changed
        .iter()
        .filter(|&&i| !matches!(SWITCHES[i].takes, Takes::Launcher | Takes::ReadOnly))
        .map(|&i| (SWITCHES[i].var, chosen_in_file(s, i)))
        .collect()
}

/// Whether a switch only the launcher applies was changed in this run: a restart from the menu
/// would not take it.
pub(crate) fn launcher_switch_changed(s: &State) -> bool {
    s.start.changed.iter().any(|&i| SWITCHES[i].takes == Takes::Launcher)
}

fn chosen_in_file(s: &State, i: usize) -> Option<String> {
    s.start.file.get(start_file::SWITCHES, SWITCHES[i].var).filter(|v| !v.is_empty()).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every switch of the table is documented, in the environment variables' page and in the
    /// F1 menu's page, and each variable is in the table once.
    #[test]
    fn the_switch_table_matches_the_docs() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("docs");
        let vars = std::fs::read_to_string(root.join("environment-variables.md")).expect("environment-variables.md");
        let page = std::fs::read_to_string(root.join("f1-menu.md")).expect("f1-menu.md");
        for (n, sw) in SWITCHES.iter().enumerate() {
            let name = format!("`{}`", sw.var);
            assert!(vars.contains(&name), "{} is not in environment-variables.md", sw.var);
            assert!(page.contains(&name), "{} is not in f1-menu.md", sw.var);
            assert_eq!(index_of(sw.var), Some(n), "{} twice", sw.var);
        }
        // And the page names no switch the table does not have.
        for word in page.split('`').skip(1).step_by(2) {
            if word.starts_with("PALMLINE_") && word.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') {
                let known = index_of(word).is_some()
                    || [start_file::VARIABLE, "PALMLINE_CONTROLS_INI", "PALMLINE_DATA_DIR"].contains(&word);
                assert!(known, "f1-menu.md names {word}, which the table does not have");
            }
        }
    }

    /// An option's switch is read by its option (the same variable), and its values are the
    /// option's; every other switch has values of its own but the card's.
    #[test]
    fn each_switch_has_its_values() {
        for sw in SWITCHES {
            match sw.takes {
                Takes::Option => {
                    let def = setting_of(sw.var).unwrap_or_else(|| panic!("{} has no option", sw.var));
                    assert!(sw.values.is_empty(), "{}: the option's choices are its values", sw.var);
                    for c in def.choices {
                        assert!(super::super::env_value(def, c.text).is_some(), "{}: {} is not read", sw.var, c.text);
                    }
                }
                _ if sw.var == "PALMLINE_D3D12_ADAPTER" => assert!(sw.values.is_empty(), "the cards are the launcher's list"),
                Takes::ReadOnly => assert!(sw.values.is_empty(), "{} is not chosen here", sw.var),
                _ => assert!(!sw.values.is_empty(), "{} offers nothing", sw.var),
            }
        }
    }

    /// The upscalers and frame generation are offered and never on by themselves: the menu's
    /// first value of every switch is "not set".
    #[test]
    fn nothing_is_on_unless_picked() {
        let groups: Vec<Group> = SWITCHES.iter().map(|s| s.group).collect();
        assert!(groups.contains(&Group::Upscaling));
        for var in ["PALMLINE_UPSCALER", "PALMLINE_FRAME_GENERATION", "PALMLINE_FRAME_GENERATOR", "PALMLINE_REFLEX", "PALMLINE_DLSS_PRESET"] {
            assert!(index_of(var).is_some(), "{var} is offered");
        }
        // Frame generation's first choice is off, the upscaler's too.
        for var in ["PALMLINE_FRAME_GENERATION", "PALMLINE_UPSCALER"] {
            assert_eq!(setting_of(var).map(|d| d.choices[0].text), Some("off"), "{var}");
        }
    }

    /// The table has the 21 keys of the Windows launcher's list (f1-menu-switches.md), the
    /// XeSS library's path, the menus' look, the F1 menu's pause and the trainer's "no nudity", and
    /// the launcher's own keys
    /// are the ones `start_file` keeps from the environment.
    #[test]
    fn the_table_is_the_launchers_list() {
        const LAUNCHER: [&str; 25] = [
            "PALMLINE_RESOLUTION",
            "PALMLINE_WINDOW_MAX",
            "PALMLINE_RENDER_SCALE",
            "PALMLINE_TITLE_UPSCALER",
            "PALMLINE_FRAME_RATE",
            "PALMLINE_PERF_OVERLAY",
            "PALMLINE_SKIP_INTRO",
            "PALMLINE_SKIP_PROLOGUE",
            "PALMLINE_CONSOLE",
            "PALMLINE_BVH_BUILDER",
            "PALMLINE_AMBIENT",
            "PALMLINE_AMBIENT_AIR",
            "PALMLINE_D3D12_ADAPTER",
            "PALMLINE_SAFE",
            "PALMLINE_UPSCALER",
            "PALMLINE_UPSCALER_SCALE",
            "PALMLINE_FRAME_GENERATION",
            "PALMLINE_FRAME_GENERATOR",
            "PALMLINE_REFLEX",
            "PALMLINE_DLSS_PRESET",
            "PALMLINE_DLSS_PATH",
            "PALMLINE_XESS_PATH",
            "PALMLINE_MENU_LOOK",
            "PALMLINE_MENU_PAUSE",
            "PALMLINE_NO_NUDITY",
        ];
        assert_eq!(SWITCHES.len(), LAUNCHER.len());
        for var in LAUNCHER {
            assert!(index_of(var).is_some(), "{var} is missing");
        }
        for sw in SWITCHES {
            assert_eq!(sw.takes == Takes::Launcher, start_file::LAUNCHER_ONLY.contains(&sw.var), "{}", sw.var);
        }
    }

    /// The F1 menu's pause: on unless turned off, offered in the Display category as off and on,
    /// and a change from its row is taken at once.
    #[test]
    fn the_menu_pause_is_on_unless_turned_off() {
        assert!(super::super::menu_pause_asked(None));
        assert!(super::super::menu_pause_asked(Some("1")));
        assert!(super::super::menu_pause_asked(Some("junk")));
        for off in ["0", " off ", "FALSE", "no"] {
            assert!(!super::super::menu_pause_asked(Some(off)), "{off}");
        }
        let i = index_of(MENU_PAUSE).expect("the pause's switch");
        assert_eq!((SWITCHES[i].group, SWITCHES[i].takes), (Group::Display, Takes::Menu));
        assert_eq!(SWITCHES[i].values, OFF_ON);
        super::super::set_menu_pause(Some("0"));
        assert!(!super::super::menu_pause_on());
        super::super::set_menu_pause(None);
        assert!(super::super::menu_pause_on(), "its default is on");
    }

    /// "No nudity": off unless turned on, offered in the Display category as off and on, and a
    /// change from its row is taken at once.
    #[test]
    fn no_nudity_is_off_unless_turned_on() {
        assert!(!super::super::no_nudity_asked(None));
        assert!(!super::super::no_nudity_asked(Some("0")));
        assert!(!super::super::no_nudity_asked(Some("junk")));
        for on in ["1", " on ", "TRUE", "yes"] {
            assert!(super::super::no_nudity_asked(Some(on)), "{on}");
        }
        let i = index_of(NO_NUDITY).expect("the switch");
        assert_eq!((SWITCHES[i].group, SWITCHES[i].takes), (Group::Display, Takes::Menu));
        assert_eq!(SWITCHES[i].values, OFF_ON);
        super::super::set_no_nudity(Some("1"));
        assert!(super::super::no_nudity_on());
        super::super::set_no_nudity(None);
        assert!(!super::super::no_nudity_on(), "its default is off");
    }

    #[test]
    fn values_compare_by_their_numbers() {
        let scale = index_of("PALMLINE_UPSCALER_SCALE").unwrap();
        assert!(same(scale, "0.667", "quality"));
        assert!(same(scale, "Quality", "quality"));
        assert!(!same(scale, "0.5", "quality"));
        let rate = index_of("PALMLINE_FRAME_RATE").unwrap();
        assert!(same(rate, "0", "uncapped"));
        let amb = index_of("PALMLINE_AMBIENT").unwrap();
        assert!(same(amb, "1", "1.0"));
    }
}
