//! The F1 menu's one upscaler choice and its one render-size row.
//!
//! What enlarges the picture, and from what size, is kept in the places the launcher keeps it,
//! and stays there, so that files written before load as they did:
//! - `PALMLINE_UPSCALER` (where it is not set, the settings file's `upscaler`): DLSS, FSR, XeSS
//!   or DittoSR of Palmline's, or off, the game's own;
//! - `PALMLINE_TITLE_UPSCALER`: which of the game's own two runs while none of Palmline's does,
//!   6 its temporal upscaler (TAA) or 7 its built-in FidelityFX; not set, TAA (the runtime turns
//!   the game's own FidelityFX pick into TAA unless 7 is asked for);
//! - the render size of Palmline's upscalers: `PALMLINE_UPSCALER_SCALE` (where it is not set,
//!   the file's `upscaler_mode`);
//! - the render size of the game's TAA: the file's `scaling_mode`, else the launcher's
//!   `PALMLINE_RENDER_SCALE` (read at the start), else two thirds of the output.
//!
//! The menu shows the first two as one row, `PALMLINE_UPSCALER`'s, whose values are [`Scaler`]s
//! (`super::switches` asks here for them), and of the render sizes only the one of the upscaler
//! chosen ([`size_row`]), under one name. The game's FidelityFX renders at a size of its own: its
//! row is greyed ([`size_refused`]). A change between the game's TAA and one of Palmline's
//! carries the render size over to the nearest the other offers, so that the picture's size does
//! not jump.

use palmline_game::settings::{SETTINGS, Setting};
use palmline_gpu::dlss;

use super::State;
use super::switches::{self, Value};

pub(crate) const UPSCALER: &str = "PALMLINE_UPSCALER";
pub(crate) const TITLE_UPSCALER: &str = "PALMLINE_TITLE_UPSCALER";
pub(crate) const UPSCALER_SCALE: &str = "PALMLINE_UPSCALER_SCALE";
pub(crate) const RENDER_SCALE: &str = "PALMLINE_RENDER_SCALE";
/// The option of the game's TAA's render scale.
pub(crate) const OWN_SCALE: &str = "scaling_mode";
/// The switches the two rows stand for that have no row of their own (the look's tests check
/// that none has one).
#[cfg(test)]
pub(crate) const FOLDED: [&str; 2] = [TITLE_UPSCALER, RENDER_SCALE];

/// The options of the file the switches stand for.
const UPSCALER_KEY: &str = "upscaler";
const UPSCALER_SCALE_KEY: &str = "upscaler_mode";

/// What enlarges the picture: one of the game's own two or one of Palmline's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Scaler {
    /// The game's temporal upscaler (TAA2, its pick 6).
    Taa,
    /// The game's built-in AMD FidelityFX (its pick 7, the Series S path).
    Fidelity,
    Dlss,
    Fsr,
    Xess,
    Ditto,
}

impl Scaler {
    /// In the order the row offers them, the launcher's.
    pub(crate) const ALL: [Scaler; 6] = [Scaler::Taa, Scaler::Fidelity, Scaler::Dlss, Scaler::Fsr, Scaler::Xess, Scaler::Ditto];

    /// As the row's value carries it; never written to a file.
    pub(crate) fn text(self) -> &'static str {
        match self {
            Scaler::Taa => "game",
            Scaler::Fidelity => "fidelity",
            Scaler::Dlss => "dlss",
            Scaler::Fsr => "fsr",
            Scaler::Xess => "xess",
            Scaler::Ditto => "dittosr",
        }
    }

    /// A value given to the row: one of [`Self::text`], or what `PALMLINE_UPSCALER` takes
    /// (`off`, `dlss`, `2`, ...), the game's TAA for one it does not; `None` for none (back to
    /// not set).
    pub(crate) fn from_value(value: Option<&str>) -> Option<Scaler> {
        let v = value?.trim();
        Some(Scaler::ALL.into_iter().find(|s| s.text().eq_ignore_ascii_case(v)).unwrap_or_else(|| {
            super::env_value(def(UPSCALER_KEY), v).and_then(|n| Scaler::of_layer(n as u32)).unwrap_or(Scaler::Taa)
        }))
    }

    /// Palmline's upscaler's number (`palmline_gpu::dlss`, the option's value); none for the
    /// game's own two.
    fn layer(self) -> Option<u32> {
        match self {
            Scaler::Taa | Scaler::Fidelity => None,
            Scaler::Dlss => Some(dlss::DLSS),
            Scaler::Fsr => Some(dlss::FSR),
            Scaler::Xess => Some(dlss::XESS),
            Scaler::Ditto => Some(dlss::DITTO),
        }
    }

    fn of_layer(n: u32) -> Option<Scaler> {
        Scaler::ALL.into_iter().find(|s| s.layer() == Some(n))
    }

    /// Whether it is one of Palmline's.
    fn ours(self) -> bool {
        self.layer().is_some()
    }

    /// As the menu shows it.
    pub(crate) fn shown(self) -> String {
        match self {
            Scaler::Taa => palmline_core::i18n::text("scaler.game"),
            Scaler::Fidelity => palmline_core::i18n::text("scaler.fidelity"),
            Scaler::Dlss => "DLSS",
            Scaler::Fsr => "FSR",
            Scaler::Xess => "XeSS",
            Scaler::Ditto => "DittoSR",
        }
        .to_owned()
    }
}

fn def(key: &str) -> &'static Setting {
    SETTINGS.iter().find(|d| d.key == key).expect("an option of the table")
}

fn opt_of(s: &State, key: &str) -> Option<usize> {
    s.opts.iter().position(|o| o.def.key == key)
}

/// The settings file's value of option `key`, if it sets one.
fn file_value(s: &State, key: &str) -> Option<f64> {
    opt_of(s, key).and_then(|o| s.opts[o].wanted.map(|i| s.opts[o].def.choices[i].value))
}

/// The switch `var` chosen for the next start, as its text.
fn switch_text(s: &State, var: &str) -> Option<String> {
    switches::index_of(var).and_then(|i| switches::chosen(s, i))
}

/// The switch `var` chosen for the next start, as option `key`'s number.
fn switch_value(s: &State, var: &str, key: &str) -> Option<f64> {
    switch_text(s, var).and_then(|t| super::env_value(def(key), &t))
}

fn fidelity(title: Option<&str>) -> bool {
    title.is_some_and(|t| t.trim() == "7")
}

/// The console chosen for the next start is Series S.
fn series_s(s: &State) -> bool {
    switch_text(s, "PALMLINE_CONSOLE").is_some_and(|c| c.trim().eq_ignore_ascii_case("series-s"))
}

/// The upscaler chosen for the next start.
pub(crate) fn chosen(s: &State) -> Scaler {
    let layer = switch_value(s, UPSCALER, UPSCALER_KEY).or_else(|| file_value(s, UPSCALER_KEY));
    match layer.and_then(|n| Scaler::of_layer(n as u32)) {
        Some(ours) => ours,
        None if fidelity(switch_text(s, TITLE_UPSCALER).as_deref()) => Scaler::Fidelity,
        None => Scaler::Taa,
    }
}

/// The upscaler this run runs with.
pub(crate) fn running(s: &State) -> Scaler {
    let layer = opt_of(s, UPSCALER_KEY).and_then(|o| s.opts[o].written()).map_or(0, |v| v as u32);
    match Scaler::of_layer(layer) {
        Some(ours) if dlss::wanted() && dlss::unavailable(layer).is_none() => ours,
        _ => {
            let title = switches::index_of(TITLE_UPSCALER).and_then(|i| switches::started(s, i));
            if fidelity(title) { Scaler::Fidelity } else { Scaler::Taa }
        }
    }
}

/// Whether Palmline's upscaler `n` is offered: where it can answer in this run, or for the next
/// start in a run that started without Palmline's (they are readied only at a start that wants
/// one, so nothing here says whether the card can run it).
fn offered_ours(n: u32) -> bool {
    !dlss::wanted() || dlss::unavailable(n).is_none()
}

/// The upscalers the row offers: the game's two, each of Palmline's that is offered, and the
/// one chosen whatever it is.
pub(crate) fn offered(s: &State) -> Vec<Scaler> {
    let now = chosen(s);
    Scaler::ALL.into_iter().filter(|&x| x == now || x.layer().is_none_or(offered_ours)).collect()
}

/// The upscaler row's values and the place of the one chosen (`super::switches::values`).
pub(crate) fn values(s: &State) -> (Vec<Value>, usize) {
    let list = offered(s);
    let now = chosen(s);
    let at = list.iter().position(|&x| x == now).unwrap_or(0);
    (list.into_iter().map(|x| Value { text: Some(x.text().to_owned()), shown: x.shown() }).collect(), at)
}

/// The upscaler row's notes: why each of Palmline's that is not offered cannot run, or that they
/// are offered for the next start.
pub(crate) fn notes() -> Vec<String> {
    if !dlss::wanted() {
        return vec![palmline_core::i18n::text("scaler.ours_next_start").to_owned()];
    }
    Scaler::ALL
        .into_iter()
        .filter_map(|x| x.layer().and_then(|n| dlss::unavailable(n).map(|why| format!("{}: {why}", x.shown()))))
        .collect()
}

/// Whether the upscaler row holds anything but the defaults (`PALMLINE_UPSCALER` or
/// `PALMLINE_TITLE_UPSCALER` set).
pub(crate) fn is_set(s: &State) -> bool {
    switch_text(s, UPSCALER).is_some() || switch_text(s, TITLE_UPSCALER).is_some()
}

/// The upscaler `to` chosen by the player (`None`: both switches back to not set): written to
/// `palmline-start.ini`, taken in this run where it can be (Palmline's), and the render size
/// carried over to the new one's row. The menu's note.
pub(crate) fn choose(s: &mut State, to: Option<Scaler>) -> String {
    let was = chosen(s);
    let size = size_of(s, was);
    let title = match to {
        Some(Scaler::Fidelity) => Some("7"),
        // As Series S the launcher reads "not set" as FidelityFX: TAA is said.
        Some(Scaler::Taa) if series_s(s) => Some("6"),
        _ => None,
    };
    let layer = match to {
        Some(ours) if ours.ours() => Some(ours.text()),
        // The game's own over a settings file that has one of Palmline's.
        Some(_) if file_value(s, UPSCALER_KEY).is_some_and(|v| v != 0.0) => Some("off"),
        _ => None,
    };
    for (var, value) in [(TITLE_UPSCALER, title), (UPSCALER, layer)] {
        let Some(i) = switches::index_of(var) else { continue };
        if switches::chosen(s, i).as_deref() != value
            && let Err(why) = switches::change(s, i, value)
        {
            return why;
        }
    }
    let now = chosen(s);
    let carried = carry(s, was, now, size);
    let key = if running(s) == now { "switch.changed_now" } else { "switch.changed_next" };
    let mut note = palmline_core::i18n::format(key, &[&now.shown()]);
    if let Some(c) = carried {
        note.push(' ');
        note.push_str(&palmline_core::i18n::format("scaler.size.carried", &[&c]));
    }
    note
}

/// The game's TAA's render scale chosen in the settings file (`scaling_mode`), as a part.
fn own_scale_chosen(s: &State) -> Option<f64> {
    let d = def(OWN_SCALE);
    super::render_scale(d, file_value(s, OWN_SCALE)).map(|(n, k)| f64::from(n) / f64::from(k))
}

/// The launcher's render scale for the game's TAA chosen for the next start.
fn launcher_scale(s: &State) -> Option<f64> {
    switch_text(s, RENDER_SCALE).and_then(|t| t.trim().parse::<f64>().ok()).filter(|v| (0.5..=1.0).contains(v))
}

/// The render size upscaler `x` is chosen to render at, as a part of the output's side; none for
/// the game's FidelityFX, whose size is its own.
pub(crate) fn size_of(s: &State, x: Scaler) -> Option<f64> {
    match x {
        Scaler::Fidelity => None,
        Scaler::Taa => Some(own_scale_chosen(s).or_else(|| launcher_scale(s)).unwrap_or(2.0 / 3.0)),
        _ => {
            let d = def(UPSCALER_SCALE_KEY);
            let default = d.target.layer_default().and_then(|t| d.choices.iter().find(|c| c.text == t)).map(|c| c.value);
            switch_value(s, UPSCALER_SCALE, UPSCALER_SCALE_KEY).or_else(|| file_value(s, UPSCALER_SCALE_KEY)).or(default)
        }
    }
}

/// The index of the part in `parts` nearest to `to` (the first of two as near).
fn nearest(parts: &[f64], to: f64) -> Option<usize> {
    (0..parts.len()).min_by(|&a, &b| (parts[a] - to).abs().total_cmp(&(parts[b] - to).abs()))
}

/// The render size `size` of upscaler `from` given to `to`'s row, the nearest it offers, where
/// the two are the game's TAA and one of Palmline's and the row does not hold it already. The
/// choice set, as shown.
fn carry(s: &mut State, from: Scaler, to: Scaler, size: Option<f64>) -> Option<String> {
    let size = size?;
    let same = |a: f64, b: f64| (a - b).abs() < 1e-3;
    if from.ours() && to == Scaler::Taa {
        let d = def(OWN_SCALE);
        let parts: Vec<f64> = d
            .choices
            .iter()
            .map(|c| super::render_scale(d, Some(c.value)).map_or(f64::NAN, |(n, k)| f64::from(n) / f64::from(k)))
            .collect();
        let k = nearest(&parts, size)?;
        if size_of(s, Scaler::Taa).is_some_and(|now| same(now, parts[k])) {
            return None;
        }
        let o = opt_of(s, OWN_SCALE)?;
        super::menu::change(s, o, Some(k));
        return Some(super::display_choice(d.target, d.choices[k].text));
    }
    if from == Scaler::Taa && to.ours() {
        let d = def(UPSCALER_SCALE_KEY);
        let parts: Vec<f64> = d.choices.iter().map(|c| c.value).collect();
        let k = nearest(&parts, size)?;
        if size_of(s, to).is_some_and(|now| same(now, parts[k])) {
            return None;
        }
        let i = switches::index_of(UPSCALER_SCALE)?;
        switches::change(s, i, Some(d.choices[k].text)).ok()?;
        return Some(super::display_choice(d.target, d.choices[k].text));
    }
    None
}

/// The render-size row of the upscaler chosen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SizeRow {
    /// `PALMLINE_UPSCALER_SCALE`'s, by its index in `switches::SWITCHES`: Palmline's upscalers.
    Switch(usize),
    /// The option `scaling_mode`'s, by its index in the state's: the game's own two (greyed with
    /// its FidelityFX).
    Opt(usize),
}

pub(crate) fn size_row(s: &State) -> Option<SizeRow> {
    if chosen(s).ours() {
        switches::index_of(UPSCALER_SCALE).map(SizeRow::Switch)
    } else {
        opt_of(s, OWN_SCALE).map(SizeRow::Opt)
    }
}

/// Why option `o`'s row cannot be changed as the upscaler stands: the game's TAA's render scale
/// while the game's FidelityFX is chosen.
pub(crate) fn size_refused(s: &State, o: usize) -> Option<String> {
    (s.opts[o].def.key == OWN_SCALE && chosen(s) == Scaler::Fidelity)
        .then(|| palmline_core::i18n::text("scaler.size.fidelity").to_owned())
}

/// The render-size row's name, whichever upscaler it is for.
pub(crate) fn size_label() -> String {
    palmline_core::i18n::text("scaler.size.label").to_owned()
}

/// The render-size row's note: the upscaler it is for.
pub(crate) fn size_note(s: &State) -> String {
    palmline_core::i18n::format("scaler.size.for", &[&chosen(s).shown()])
}

/// The game's TAA's render scale left at its default, as shown where the launcher's render scale
/// is that default.
pub(crate) fn own_scale_default(s: &State) -> Option<String> {
    if file_value(s, OWN_SCALE).is_some() {
        return None;
    }
    let part = launcher_scale(s)?;
    let percent = format!("{} %", (part * 100.0).round());
    Some(palmline_core::i18n::format("scaler.size.launcher", &[&percent]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Opt, file, menu, start_file};

    /// A state of every option at its default, with `start` as `palmline-start.ini` and
    /// `settings` as the settings file, in a folder of its own.
    fn state(name: &str, start: &str, settings: &str) -> (State, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("palmline-scaler-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("folder");
        std::fs::write(dir.join(start_file::FILE_NAME), start).expect("start file");
        let path = dir.join("settings.ini");
        std::fs::write(&path, settings).expect("settings");
        let file = file::File::parse(settings);
        let mut opts: Vec<Opt> =
            SETTINGS.iter().map(|def| Opt { def, wanted: None, running: None, queued: None, title: None, env: None }).collect();
        for e in file.entries() {
            if let Some(o) = opts.iter_mut().find(|o| o.def.key == e.key) {
                o.wanted = o.def.choices.iter().position(|c| c.text == e.value);
            }
        }
        let start = switches::Board::load(&path);
        let s = State { path, file, opts, menu: menu::Menu::default(), manager: None, live: false, applied: false, start };
        (s, dir)
    }

    /// Switch `var` as `palmline-start.ini` in `dir` has it.
    fn written(dir: &std::path::Path, var: &str) -> Option<String> {
        let file = start_file::StartFile::read(&dir.join(start_file::FILE_NAME));
        file.get(start_file::SWITCHES, var).map(str::to_owned)
    }

    fn key_set(s: &State, key: &str) -> Option<&'static str> {
        let o = opt_of(s, key).expect("option");
        s.opts[o].wanted.map(|i| s.opts[o].def.choices[i].text)
    }

    /// Files written before the one row load as they were: each pair of the two switches (and
    /// the settings file's upscaler) reads as one upscaler.
    #[test]
    fn old_files_read_as_one_upscaler() {
        for (start, settings, want) in [
            ("", "", Scaler::Taa),
            ("[switches]\nPALMLINE_TITLE_UPSCALER = 7\n", "", Scaler::Fidelity),
            ("[switches]\nPALMLINE_TITLE_UPSCALER = 6\n", "", Scaler::Taa),
            ("[switches]\nPALMLINE_UPSCALER = off\nPALMLINE_TITLE_UPSCALER = 7\n", "", Scaler::Fidelity),
            // Both set: Palmline's answers the game's upscaler, the game's choice waits.
            ("[switches]\nPALMLINE_UPSCALER = dlss\nPALMLINE_TITLE_UPSCALER = 7\n", "", Scaler::Dlss),
            ("[switches]\nPALMLINE_UPSCALER = 2\n", "", Scaler::Fsr),
            ("", "[picture]\nupscaler = xess\n", Scaler::Xess),
            // The switch goes first.
            ("[switches]\nPALMLINE_UPSCALER = off\n", "[picture]\nupscaler = dlss\n", Scaler::Taa),
        ] {
            let (s, dir) = state("old", start, settings);
            assert_eq!(chosen(&s), want, "{start:?} {settings:?}");
            let (values, at) = values(&s);
            assert_eq!(values[at].text.as_deref(), Some(want.text()), "{start:?} {settings:?}");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// The row offers the game's two always, never twice, and the one chosen even where it
    /// cannot run.
    #[test]
    fn the_row_offers_the_games_two_and_the_one_chosen() {
        let (s, dir) = state("offered", "[switches]\nPALMLINE_UPSCALER = dittosr\n", "");
        let list = offered(&s);
        assert_eq!(&list[..2], &[Scaler::Taa, Scaler::Fidelity]);
        assert!(list.contains(&Scaler::Ditto));
        for x in &list {
            assert_eq!(list.iter().filter(|y| *y == x).count(), 1, "{x:?}");
        }
        let _ = std::fs::remove_dir_all(dir);
        for x in Scaler::ALL {
            assert_eq!(Scaler::from_value(Some(x.text())), Some(x));
        }
        assert_eq!(Scaler::from_value(Some("off")), Some(Scaler::Taa));
        assert_eq!(Scaler::from_value(Some("1")), Some(Scaler::Dlss));
        assert_eq!(Scaler::from_value(None), None);
    }

    /// One render-size row: the upscaler mode's with Palmline's, the game's render scale with
    /// its own two, greyed with its FidelityFX.
    #[test]
    fn only_the_render_size_row_that_applies_is_shown() {
        let (s, dir) = state("rows", "[switches]\nPALMLINE_UPSCALER = fsr\n", "");
        assert_eq!(size_row(&s), switches::index_of(UPSCALER_SCALE).map(SizeRow::Switch));
        let _ = std::fs::remove_dir_all(dir);
        let (s, dir) = state("rows", "", "");
        let own = opt_of(&s, OWN_SCALE).expect("scaling_mode");
        assert_eq!(size_row(&s), Some(SizeRow::Opt(own)));
        assert_eq!(size_refused(&s, own), None);
        let _ = std::fs::remove_dir_all(dir);
        let (s, dir) = state("rows", "[switches]\nPALMLINE_TITLE_UPSCALER = 7\n", "");
        assert_eq!(size_row(&s), Some(SizeRow::Opt(own)));
        assert!(size_refused(&s, own).is_some());
        assert_eq!(size_of(&s, Scaler::Fidelity), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// From the game's TAA to one of Palmline's and back, the render size goes along to the
    /// nearest the other row offers; the two switches are written as the launcher writes them.
    #[test]
    fn a_change_of_upscaler_carries_the_render_size_over() {
        let (mut s, dir) = state("carry", "", "[picture]\nscaling_mode = 3/4\n");
        assert_eq!(size_of(&s, Scaler::Taa), Some(0.75));
        choose(&mut s, Some(Scaler::Dlss));
        assert_eq!(chosen(&s), Scaler::Dlss);
        assert_eq!(written(&dir, UPSCALER).as_deref(), Some("dlss"));
        assert_eq!(written(&dir, UPSCALER_SCALE).as_deref(), Some("ultra quality"));
        assert_eq!(written(&dir, TITLE_UPSCALER), None);
        assert_eq!(size_row(&s), switches::index_of(UPSCALER_SCALE).map(SizeRow::Switch));
        // DLSS to FSR: the same row, nothing carried.
        choose(&mut s, Some(Scaler::Fsr));
        assert_eq!(written(&dir, UPSCALER).as_deref(), Some("fsr"));
        assert_eq!(written(&dir, UPSCALER_SCALE).as_deref(), Some("ultra quality"));
        // Balanced (0.58) back to the game's TAA: its nearest is 1/2.
        let scale = switches::index_of(UPSCALER_SCALE).expect("switch");
        switches::change(&mut s, scale, Some("balanced")).expect("written");
        choose(&mut s, Some(Scaler::Taa));
        assert_eq!(chosen(&s), Scaler::Taa);
        assert_eq!(key_set(&s, OWN_SCALE), Some("1/2"));
        let settings = std::fs::read_to_string(&s.path).expect("settings");
        assert!(settings.contains("scaling_mode = 1/2"), "{settings}");
        assert_eq!(written(&dir, UPSCALER), None);
        // The game's FidelityFX: no size of the row's to carry either way.
        choose(&mut s, Some(Scaler::Fidelity));
        assert_eq!(chosen(&s), Scaler::Fidelity);
        assert_eq!(written(&dir, TITLE_UPSCALER).as_deref(), Some("7"));
        choose(&mut s, Some(Scaler::Dlss));
        assert_eq!(written(&dir, UPSCALER_SCALE).as_deref(), Some("balanced"));
        assert_eq!(written(&dir, TITLE_UPSCALER), None);
        // Back to not set: both switches go.
        choose(&mut s, None);
        assert_eq!((written(&dir, UPSCALER), written(&dir, TITLE_UPSCALER)), (None, None));
        assert_eq!(chosen(&s), Scaler::Taa);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A size the other row holds already is left as it is: the console default of 2/3 and
    /// quality are the same size; and the launcher's render scale is the game's TAA's size where
    /// the settings file has none.
    #[test]
    fn an_equal_size_is_not_written_again() {
        let (mut s, dir) = state("equal", "[switches]\nPALMLINE_UPSCALER_SCALE = quality\n", "");
        choose(&mut s, Some(Scaler::Dlss));
        choose(&mut s, Some(Scaler::Taa));
        assert_eq!(key_set(&s, OWN_SCALE), None);
        let _ = std::fs::remove_dir_all(dir);
        let (mut s, dir) = state("equal", "[switches]\nPALMLINE_RENDER_SCALE = 0.5\n", "");
        assert_eq!(size_of(&s, Scaler::Taa), Some(0.5));
        assert!(own_scale_default(&s).is_some_and(|t| t.contains("50 %")));
        choose(&mut s, Some(Scaler::Xess));
        // Performance (0.5) is the upscaler mode's default: not written.
        assert_eq!(written(&dir, UPSCALER_SCALE), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The game's own over a settings file with one of Palmline's says off; as Series S, TAA is
    /// said, which the launcher reads as the game's own and not as FidelityFX.
    #[test]
    fn the_games_own_is_written_so_the_launcher_reads_it() {
        let (mut s, dir) = state("own", "[switches]\nPALMLINE_CONSOLE = series-s\n", "[picture]\nupscaler = dlss\n");
        assert_eq!(chosen(&s), Scaler::Dlss);
        choose(&mut s, Some(Scaler::Taa));
        assert_eq!(written(&dir, UPSCALER).as_deref(), Some("off"));
        assert_eq!(written(&dir, TITLE_UPSCALER).as_deref(), Some("6"));
        assert_eq!(chosen(&s), Scaler::Taa);
        let _ = std::fs::remove_dir_all(dir);
    }
}
