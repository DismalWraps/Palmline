//! The classic panel: the menu as rows of text on the overlay's grid
//! (`palmline_gpu::overlay::Panel`), in the launcher's colours. Shown when the
//! menu's file asks for it (`style = classic`) or when Palmline's painted look
//! cannot be painted. Its pages: the title's tested options, the launcher's
//! start switches, the controls, and the untested options.

use palmline_game::settings::{Page, When};
use palmline_gpu::overlay::{self, Band, Panel, Row, Span, Tone};

use super::controls::{
    ControlRow, apply_control_edit, control_choice_count, control_current_edit_idx, control_edit_choice_text,
    control_row_info, control_rows,
};
use super::*;
use crate::settings::{extra, file, switches};

const COLUMNS: u16 = 76;
/// Options shown at once; the list scrolls past them.
const VISIBLE: usize = 14;
const LABEL_AT: u16 = 2;
const VALUE_AT: u16 = 34;
const WHEN_AT: u16 = 60;
/// Rows of the selected option's description.
const ABOUT_ROWS: usize = 2;
/// Rows of when its change takes effect.
const EFFECT_ROWS: usize = 2;

/// The panel's pages: the title's tested options, the start switches
/// (`palmline-start.ini`), the controls, the untested options.
pub(in crate::settings) const PAGE_COUNT: usize = 4;
const TAB_PICTURE: usize = 0;
const TAB_START: usize = 1;
const TAB_CONTROLS: usize = 2;
const TAB_UNTESTED: usize = 3;

/// The start page's rows after its switches: the restart, the save and
/// quit, and the plain close (the same end, named for what it is).
const RESTART_ROW: usize = usize::MAX;
const QUIT_ROW: usize = usize::MAX - 1;
const CLOSE_ROW: usize = usize::MAX - 2;

/// The start page's rows: each switch by its index in `switches::SWITCHES`,
/// by their groups, then the restart (only when it is safe,
/// `extra::restart_refused`), the quit and the close.
fn start_rows(s: &State) -> Vec<usize> {
    // (The switches the upscaler row stands for have no row of their own, `scaler`.)
    let mut rows: Vec<usize> =
        (0..switches::SWITCHES.len()).filter(|&i| !crate::settings::scaler::FOLDED.contains(&switches::SWITCHES[i].var)).collect();
    rows.sort_by_key(|&i| switches::SWITCHES[i].group);
    if extra::restart_refused(s).is_none() {
        rows.push(RESTART_ROW);
    }
    rows.push(QUIT_ROW);
    rows.push(CLOSE_ROW);
    rows
}

/// The start page's rows that end or restart the game, each with the note
/// that asks for its second press.
fn again_note(r: usize) -> Option<&'static str> {
    match r {
        RESTART_ROW => Some("look.button.restart.again"),
        QUIT_ROW => Some("look.button.quit.again"),
        CLOSE_ROW => Some("look.quit.again"),
        _ => None,
    }
}

/// The options of a settings page (`TAB_PICTURE` or `TAB_UNTESTED`), by index.
fn on_page(s: &State, page: usize) -> Vec<usize> {
    let target = match page {
        TAB_PICTURE => Page::Picture,
        TAB_UNTESTED => Page::Untested,
        _ => return Vec::new(),
    };
    let mut list: Vec<usize> = (0..s.opts.len())
        .filter(|&i| s.opts[i].def.page == target)
        .collect();
    // The first page ends with the menu's style (the way to the new look) and
    // the export and import of the settings.
    if page == TAB_PICTURE {
        list.extend([DISPLAY_ROW, STYLE_ROW, EXPORT_ROW, IMPORT_ROW, RECOMMEND_ROW]);
    }
    list
}

/// The window mode (`extra::STARTS`' `display_mode`) as a row of the
/// classic panel, as the painted look has it.
const DISPLAY_ROW: usize = usize::MAX - 4;

/// The menu's style as a row of the classic panel (not one of the options).
const STYLE_ROW: usize = usize::MAX;
/// The settings export and import, rows of the classic panel after the style.
const EXPORT_ROW: usize = usize::MAX - 1;
const IMPORT_ROW: usize = usize::MAX - 2;
/// The recommended settings for this PC, reviewed before anything changes.
const RECOMMEND_ROW: usize = usize::MAX - 3;

/// Whether a row of a page is one of these and no option.
fn special(o: usize) -> bool {
    o >= DISPLAY_ROW
}

fn keep_cursor_in_view(s: &mut State) {
    let page = s.menu.page;
    let at = s.menu.cursor[page];
    let top = &mut s.menu.top[page];
    if at < *top {
        *top = at;
    } else if at >= *top + VISIBLE {
        *top = at + 1 - VISIBLE;
    }
}

/// The actions pressed at this poll, on the panel's page.
pub(super) fn act_on(s: &mut State, act: u32) {
    let page = s.menu.page;
    if page == TAB_CONTROLS {
        act_on_controls(s, act);
        return;
    }
    if page == TAB_START {
        act_on_start(s, act);
        return;
    }
    let list = on_page(s, page);
    let at = s.menu.cursor[page].min(list.len().saturating_sub(1));
    let Some(&o) = list.get(at) else { return };
    s.menu.note = None;
    if o == STYLE_ROW && act & CONFIRM != 0 {
        switch_style(s);
        return;
    }
    if o == EXPORT_ROW && act & CONFIRM != 0 {
        s.menu.note = Some(share::export(s));
        return;
    }
    if o == IMPORT_ROW && act & CONFIRM != 0 {
        s.menu.note = Some(share::start_import(s));
        return;
    }
    if o == RECOMMEND_ROW && act & CONFIRM != 0 {
        crate::settings::recommend::open(s, false);
        return;
    }
    // The window mode: Enter or right steps it on, left back, at once (as
    // Alt+Enter); fixed by the environment, it says so.
    if o == DISPLAY_ROW && act & (CONFIRM | LEFT | RIGHT) != 0 {
        if let Some(i) = extra::start("display_mode")
            && !extra::step(s, i, act & LEFT != 0)
        {
            s.menu.note = Some(palmline_core::i18n::text("look.start.fixed").to_owned());
        }
        keep_cursor_in_view(s);
        return;
    }
    if let Some(e) = s.menu.edit.filter(|_| !special(o)) {
        let n = s.opts[o].def.choices.len() + 1;
        if act & (UP | LEFT) != 0 {
            s.menu.edit = Some((e + n - 1) % n);
        } else if act & (DOWN | RIGHT) != 0 {
            s.menu.edit = Some((e + 1) % n);
        } else if act & CONFIRM != 0 {
            s.menu.edit = None;
            change(s, o, pick(e));
        } else if act & BACK != 0 {
            s.menu.edit = None;
        }
        return;
    }
    if act & UP != 0 {
        s.menu.cursor[page] = (at + list.len() - 1) % list.len();
    } else if act & DOWN != 0 {
        s.menu.cursor[page] = (at + 1) % list.len();
    } else if act & (LEFT | PREV_PAGE) != 0 {
        s.menu.page = (page + PAGE_COUNT - 1) % PAGE_COUNT;
    } else if act & (RIGHT | NEXT_PAGE) != 0 {
        s.menu.page = (page + 1) % PAGE_COUNT;
    } else if act & CONFIRM != 0 && !special(o) {
        match s.opts[o].def.env.filter(|_| s.opts[o].env.is_some()) {
            Some(var) => {
                s.menu.note = Some(palmline_core::i18n::format("menu.note.fixed_by_env", &[&var]));
            }
            None => s.menu.edit = Some(index(s.opts[o].wanted)),
        }
    } else if act & BACK != 0 {
        close(s);
        return;
    }
    keep_cursor_in_view(s);
}

/// The start page: a switch's value chosen (written to `palmline-start.ini`
/// at once), the restart, the quit.
fn act_on_start(s: &mut State, act: u32) {
    let rows = start_rows(s);
    let at = s.menu.cursor[TAB_START].min(rows.len() - 1);
    let r = rows[at];
    // A row that ends or restarts the game asks for a second press in a row.
    let armed = again_note(r).is_some_and(|k| s.menu.note.as_deref() == Some(palmline_core::i18n::text(k)));
    s.menu.note = None;
    if let Some(e) = s.menu.edit.filter(|_| r < switches::SWITCHES.len()) {
        let (values, _) = switches::values(s, r);
        let n = values.len();
        if act & (UP | LEFT) != 0 {
            s.menu.edit = Some((e + n - 1) % n);
        } else if act & (DOWN | RIGHT) != 0 {
            s.menu.edit = Some((e + 1) % n);
        } else if act & CONFIRM != 0 {
            s.menu.edit = None;
            let to = values.get(e).and_then(|v| v.text.clone());
            s.menu.note = Some(switches::set(s, r, to.as_deref()));
        } else if act & BACK != 0 {
            s.menu.edit = None;
        }
        return;
    }
    if act & UP != 0 {
        s.menu.cursor[TAB_START] = (at + rows.len() - 1) % rows.len();
    } else if act & DOWN != 0 {
        s.menu.cursor[TAB_START] = (at + 1) % rows.len();
    } else if act & (LEFT | PREV_PAGE) != 0 {
        s.menu.page = (TAB_START + PAGE_COUNT - 1) % PAGE_COUNT;
    } else if act & (RIGHT | NEXT_PAGE) != 0 {
        s.menu.page = (TAB_START + 1) % PAGE_COUNT;
    } else if act & CONFIRM != 0 {
        match r {
            RESTART_ROW | QUIT_ROW | CLOSE_ROW if !armed => {
                s.menu.note = again_note(r).map(|k| palmline_core::i18n::text(k).to_owned());
            }
            RESTART_ROW => extra::restart(s),
            QUIT_ROW => extra::save_and_quit(),
            CLOSE_ROW => extra::close_game(),
            _ => match switches::unavailable(s, r) {
                Some(why) => s.menu.note = Some(why),
                None => s.menu.edit = Some(switches::values(s, r).1),
            },
        }
    } else if act & RESET != 0 && r < switches::SWITCHES.len() {
        s.menu.note = Some(switches::set(s, r, None));
    } else if act & BACK != 0 {
        close(s);
        return;
    }
    keep_cursor_in_view(s);
}

fn act_on_controls(s: &mut State, act: u32) {
    let rows = control_rows();
    let at = s.menu.cursor[TAB_CONTROLS].min(rows.len().saturating_sub(1));
    let Some(&cur) = rows.get(at) else { return };
    s.menu.note = None;

    if let Some(e) = s.menu.edit {
        let n = control_choice_count(cur);
        if act & (UP | LEFT) != 0 {
            s.menu.edit = Some((e + n - 1) % n);
        } else if act & (DOWN | RIGHT) != 0 {
            s.menu.edit = Some((e + 1) % n);
        } else if act & CONFIRM != 0 {
            s.menu.edit = None;
            apply_control_edit(s, cur, e);
        } else if act & BACK != 0 {
            s.menu.edit = None;
        }
        return;
    }

    if act & UP != 0 {
        s.menu.cursor[TAB_CONTROLS] = (at + rows.len() - 1) % rows.len();
    } else if act & DOWN != 0 {
        s.menu.cursor[TAB_CONTROLS] = (at + 1) % rows.len();
    } else if act & (LEFT | PREV_PAGE) != 0 {
        s.menu.page = (TAB_CONTROLS + PAGE_COUNT - 1) % PAGE_COUNT;
    } else if act & (RIGHT | NEXT_PAGE) != 0 {
        s.menu.page = (TAB_CONTROLS + 1) % PAGE_COUNT;
    } else if act & CONFIRM != 0 {
        match cur {
            ControlRow::Enabled if mouse::controls_mode() == mouse::ControlsMode::Pad => {
                s.menu.note = Some(palmline_core::i18n::text("controls.note.fixed_by_pad").to_owned());
            }
            ControlRow::Bind(control_idx) => start_rebind(s, control_idx),
            _ => {
                s.menu.edit = Some(control_current_edit_idx(cur));
            }
        }
    } else if act & BACK != 0 {
        close(s);
        return;
    }
    keep_cursor_in_view(s);
}

/// Words / characters of `text` in lines of at most `width` display columns.
pub(in crate::settings) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    let mut col = 0usize;
    let mut is_first_word = true;
    for word in text.split_whitespace() {
        let word_w = palmline_core::i18n::display_width(word);
        let need_space = usize::from(!is_first_word && col > 0);
        if col > 0 && col + need_space + word_w <= width {
            let line = lines.last_mut().expect("one line at least");
            if need_space > 0 {
                line.push(' ');
                col += 1;
            }
            line.push_str(word);
            col += word_w;
        } else if word_w <= width {
            if col > 0 {
                lines.push(String::new());
            }
            let line = lines.last_mut().expect("one line at least");
            line.push_str(word);
            col = word_w;
        } else {
            // Long CJK run or unspaced token: break on char boundaries by display width.
            if col > 0 && need_space > 0 {
                let first_cw = word.chars().next().map_or(1, palmline_core::i18n::char_width);
                if col + 1 + first_cw <= width {
                    lines.last_mut().expect("one line at least").push(' ');
                    col += 1;
                } else {
                    lines.push(String::new());
                    col = 0;
                }
            }
            for ch in word.chars() {
                let cw = palmline_core::i18n::char_width(ch);
                if col > 0 && col + cw > width {
                    lines.push(String::new());
                    col = 0;
                }
                lines.last_mut().expect("one line at least").push(ch);
                col += cw;
            }
        }
        is_first_word = false;
    }
    lines
}

fn span(column: u16, text: impl Into<String>, tone: Tone) -> Span {
    Span {
        column,
        text: text.into(),
        tone,
    }
}

fn row(band: Band, spans: Vec<Span>) -> Row {
    Row { band, spans }
}

fn rule() -> Row {
    row(Band::Rule, Vec::new())
}

fn when_text(when: When) -> (&'static str, Tone) {
    match when {
        When::Now => (palmline_core::i18n::text("menu.when.now"), Tone::Now),
        When::Reset => (palmline_core::i18n::text("menu.when.reset"), Tone::Now),
        When::Start(_) => (palmline_core::i18n::text("menu.when.start"), Tone::Later),
    }
}

/// The tabs' names, as message keys. The Controls tab shares its name with
/// the new look's (`look.tab.controls`), which every locale translates.
const PAGE_NAMES: [&str; PAGE_COUNT] = [
    "menu.page.picture",
    "menu.page.start",
    "look.tab.controls",
    "menu.page.untested",
];

fn title_row(page: usize) -> Row {
    let mut title = vec![span(1, palmline_core::i18n::text("menu.title"), Tone::Heading)];
    let page_names = PAGE_NAMES.map(|key| palmline_core::i18n::text(key));
    let tabs_width: u16 = page_names
        .iter()
        .map(|name| palmline_core::i18n::display_width(name) as u16 + 4)
        .sum();
    let mut column = (COLUMNS - 2).saturating_sub(tabs_width);
    for (i, name) in page_names.iter().enumerate() {
        let tone = if i == page { Tone::Value } else { Tone::Dim };
        let text = if i == page {
            format!("[{name}]")
        } else {
            format!(" {name} ")
        };
        let width = palmline_core::i18n::display_width(&text) as u16 + 2;
        title.push(span(column, text, tone));
        column += width;
    }
    row(Band::Title, title)
}

pub(super) fn fit_control_text(text: &str, width: usize) -> String {
    use palmline_core::i18n::{char_width, display_width};

    if display_width(text) <= width {
        return text.to_owned();
    }
    let mut remaining = width.saturating_sub(3);
    let mut clipped: String = text
        .chars()
        .take_while(|&ch| {
            let width = char_width(ch);
            if width > remaining {
                return false;
            }
            remaining -= width;
            true
        })
        .collect();
    clipped.push_str(&"..."[..width.min(3)]);
    clipped
}

pub(super) fn control_default_hint(profile: mouse::Profile, control: mouse::ControlMeta) -> String {
    let hint = mouse::default_hint_text(profile, control.key)
        .unwrap_or_else(|| control.default_text.to_owned());
    let default = match hint.as_str() {
        "none" => palmline_core::i18n::text("controls.unbound"),
        key => key,
    };
    palmline_core::i18n::format("controls.effect.bind_default", &[&default])
}

fn show_controls(s: &State) {
    let list = control_rows();
    let at = s.menu.cursor[TAB_CONTROLS].min(list.len().saturating_sub(1));
    let top = s.menu.top[TAB_CONTROLS];
    let mut rows = Vec::new();
    rows.push(title_row(TAB_CONTROLS));
    rows.push(row(
        Band::Plain,
        vec![
            span(1, palmline_core::i18n::text("controls.live_note"), Tone::Dim),
            span(WHEN_AT + 6, format!("{}/{}", at + 1, list.len()), Tone::Dim),
        ],
    ));
    rows.push(rule());

    for slot in 0..VISIBLE {
        let Some(&item) = list.get(top + slot) else {
            rows.push(row(Band::Plain, Vec::new()));
            continue;
        };
        let selected = top + slot == at;
        let (label, value, tag, _) = control_row_info(item);
        let label_tone = if selected { Tone::Heading } else { Tone::Text };
        let mut spans = vec![span(
            LABEL_AT,
            fit_control_text(label, (VALUE_AT - LABEL_AT - 1) as usize),
            label_tone,
        )];
        let tag_text = palmline_core::i18n::text(tag);
        let tag_tone = if tag == "controls.tag.env" {
            Tone::Fixed
        } else if tag == "controls.tag.restart" {
            Tone::Later
        } else {
            Tone::Now
        };
        if selected && s.menu.rebind.is_some() {
            spans.push(span(
                VALUE_AT,
                palmline_core::i18n::text("controls.press_key"),
                Tone::Later,
            ));
            spans.push(span(
                WHEN_AT,
                palmline_core::i18n::text("controls.listening"),
                Tone::Later,
            ));
        } else if selected && let Some(e) = s.menu.edit {
            spans.push(span(
                VALUE_AT,
                format!("< {} >", control_edit_choice_text(item, e)),
                Tone::Value,
            ));
            spans.push(span(WHEN_AT, tag_text, tag_tone));
        } else {
            spans.push(span(
                VALUE_AT,
                fit_control_text(&value, (WHEN_AT - VALUE_AT - 1) as usize),
                Tone::Value,
            ));
            spans.push(span(WHEN_AT, tag_text, tag_tone));
        }
        rows.push(row(
            if selected {
                Band::Selected
            } else {
                Band::Plain
            },
            spans,
        ));
    }

    rows.push(rule());
    let selected_about = list
        .get(at)
        .map(|&item| control_row_info(item).3)
        .unwrap_or_default();
    let mut about = wrap(selected_about, (COLUMNS - 2) as usize);
    about.resize(ABOUT_ROWS, String::new());
    for line in about.into_iter().take(ABOUT_ROWS) {
        rows.push(row(Band::Plain, vec![span(1, line, Tone::Text)]));
    }

    let effect_text = if s.menu.rebind.is_some() {
        palmline_core::i18n::text("controls.effect.rebind").to_owned()
    } else if let Some(ControlRow::Bind(i)) = list.get(at).copied() {
        control_default_hint(mouse::profile(), mouse::CONTROLS[i])
    } else {
        palmline_core::i18n::text("controls.effect.generic").to_owned()
    };
    let mut effect = wrap(&effect_text, (COLUMNS - 2) as usize);
    effect.resize(EFFECT_ROWS, String::new());
    for line in effect.into_iter().take(EFFECT_ROWS) {
        rows.push(row(
            Band::Plain,
            vec![span(
                1,
                line,
                if s.menu.rebind.is_some() {
                    Tone::Later
                } else {
                    Tone::Now
                },
            )],
        ));
    }

    let max_status = (COLUMNS - 2) as usize;
    let status = s.menu.note.clone().unwrap_or_else(|| {
        palmline_core::i18n::format("controls.current_file", &[&mouse::controls_path().display()])
    });
    rows.push(row(
        Band::Plain,
        vec![span(1, share::shorten_tail(&status, max_status), Tone::Later)],
    ));
    rows.push(rule());
    let hints = if s.menu.rebind.is_some() {
        palmline_core::i18n::text("controls.hints.rebind")
    } else if s.menu.edit.is_some() {
        palmline_core::i18n::text("controls.hints.edit")
    } else {
        "Up/Down move  Left/Right tab  Enter edit/rebind  Esc close  F1 hide"
    };
    rows.push(row(Band::Plain, vec![span(1, hints, Tone::Dim)]));
    show_rows(rows, s);
}

pub(super) fn playtime_line(s: &State) -> Option<String> {
    let minutes = s.menu.playtime?;
    let time = |minutes: u64| format!("{}:{:02}", minutes / 60, minutes % 60);
    let total = minutes.total.map_or_else(|| "?".to_owned(), time);
    Some(palmline_core::i18n::format("menu.playtime", &[&time(minutes.session), &total]))
}

fn show_rows(mut rows: Vec<Row>, s: &State) {
    if let Some(line) = playtime_line(s) {
        rows.push(row(Band::Plain, vec![span(1, line, Tone::Dim)]));
    }
    overlay::show(Panel { columns: COLUMNS, rows });
}

/// The start page: each switch with its value, the restart and the quit.
fn show_start(s: &State) {
    let list = start_rows(s);
    let at = s.menu.cursor[TAB_START].min(list.len() - 1);
    let top = s.menu.top[TAB_START];
    let text = palmline_core::i18n::text;
    let mut rows = vec![
        title_row(TAB_START),
        row(
            Band::Plain,
            vec![
                span(1, text("menu.page_about.start"), Tone::Dim),
                span(WHEN_AT + 6, format!("{}/{}", at + 1, list.len()), Tone::Dim),
            ],
        ),
        rule(),
    ];
    for slot in 0..VISIBLE {
        let Some(&r) = list.get(top + slot) else {
            rows.push(row(Band::Plain, Vec::new()));
            continue;
        };
        let selected = top + slot == at;
        let band = if selected { Band::Selected } else { Band::Plain };
        let label_tone = if selected { Tone::Heading } else { Tone::Text };
        if r >= CLOSE_ROW {
            let (label, value) = match r {
                RESTART_ROW => ("look.button.restart", "look.button.restart.value"),
                QUIT_ROW => ("look.button.quit", "look.button.quit.value"),
                _ => ("look.quit.label", "look.quit.value"),
            };
            rows.push(row(band, vec![span(LABEL_AT, text(label), label_tone), span(VALUE_AT, text(value), Tone::Value)]));
            continue;
        }
        let (label, _) = switches::texts(r);
        let greyed = switches::unavailable(s, r).is_some();
        let (values, now) = switches::values(s, r);
        let mut value = match s.menu.edit.filter(|_| selected) {
            Some(e) => format!("< {} >", values.get(e).map_or("", |v| v.shown.as_str())),
            None => values.get(now).map_or(String::new(), |v| v.shown.clone()),
        };
        if switches::pending(s, r) {
            value.push_str(" *");
        }
        let (when, when_tone) = if switches::takes_now(s, r) {
            (text("menu.when.now"), Tone::Now)
        } else {
            (text("menu.when.start"), Tone::Later)
        };
        let tone = |t: Tone| if greyed { Tone::Dim } else { t };
        let mut spans = vec![
            span(LABEL_AT, label, tone(label_tone)),
            span(VALUE_AT, value, tone(Tone::Value)),
            span(WHEN_AT, when, tone(when_tone)),
        ];
        if spans[1].text.chars().count() as u16 >= WHEN_AT - VALUE_AT {
            spans.pop();
        }
        rows.push(row(band, spans));
    }
    rows.push(rule());
    let r = list[at];
    let (about, effect, effect_tone) = match r {
        RESTART_ROW => (text("look.button.restart.about").to_owned(), String::new(), Tone::Now),
        QUIT_ROW => (text("look.button.quit.about").to_owned(), String::new(), Tone::Now),
        CLOSE_ROW => (text("look.quit.about").to_owned(), String::new(), Tone::Now),
        _ => {
            let (_, about) = switches::texts(r);
            let mut effect = match switches::unavailable(s, r) {
                Some(why) => why,
                None => switches::notes(s, r).join(" "),
            };
            let now = palmline_core::i18n::format("look.detail.now", &[&switches::running(s, r)]);
            effect = if effect.is_empty() { now } else { format!("{now}  {effect}") };
            let tone = if switches::takes_now(s, r) { Tone::Now } else { Tone::Later };
            (about, effect, tone)
        }
    };
    let mut about = wrap(&about, (COLUMNS - 2) as usize);
    about.resize(ABOUT_ROWS, String::new());
    for line in about.into_iter().take(ABOUT_ROWS) {
        rows.push(row(Band::Plain, vec![span(1, line, Tone::Text)]));
    }
    let mut effect = wrap(&effect, (COLUMNS - 2) as usize);
    effect.resize(EFFECT_ROWS, String::new());
    for line in effect.into_iter().take(EFFECT_ROWS) {
        rows.push(row(Band::Plain, vec![span(1, line, effect_tone)]));
    }
    let status = s.menu.note.clone().unwrap_or_else(|| {
        s.start.path().map_or_else(String::new, |p| palmline_core::i18n::format("look.detail.file", &[&p.display().to_string()]))
    });
    rows.push(row(Band::Plain, vec![span(1, status, Tone::Later)]));
    rows.push(rule());
    let hints = if s.menu.edit.is_some() { text("menu.hints.edit") } else { text("menu.hints.browse") };
    rows.push(row(Band::Plain, vec![span(1, hints, Tone::Dim)]));
    overlay::show(Panel { columns: COLUMNS, rows });
}

/// The classic panel for the menu as it stands.
pub(super) fn show(s: &State) {
    let page = s.menu.page;
    if page == TAB_CONTROLS {
        show_controls(s);
        return;
    }
    if page == TAB_START {
        show_start(s);
        return;
    }
    let list = on_page(s, page);
    let at = s.menu.cursor[page].min(list.len().saturating_sub(1));
    let top = s.menu.top[page];
    let mut rows = Vec::new();
    rows.push(title_row(page));
    let about_page = match page {
        TAB_PICTURE => palmline_core::i18n::text("menu.page_about.picture"),
        _ => palmline_core::i18n::text("menu.page_about.untested"),
    };
    rows.push(row(
        Band::Plain,
        vec![
            span(1, about_page, Tone::Dim),
            span(WHEN_AT + 6, format!("{}/{}", at + 1, list.len()), Tone::Dim),
        ],
    ));
    rows.push(rule());
    for slot in 0..VISIBLE {
        let Some(&o) = list.get(top + slot) else {
            rows.push(row(Band::Plain, Vec::new()));
            continue;
        };
        let selected = top + slot == at;
        if o == DISPLAY_ROW {
            let tone = if selected { Tone::Heading } else { Tone::Text };
            let start = extra::start("display_mode");
            let fixed = start.is_some_and(extra::fixed);
            let value = start.map_or_else(String::new, |i| {
                extra::name(extra::STARTS[i].values[extra::current(s, i)].1).to_owned()
            });
            let (when, when_tone) = if fixed {
                (palmline_core::i18n::text("menu.when.env"), Tone::Fixed)
            } else {
                (palmline_core::i18n::text("menu.when.now"), Tone::Now)
            };
            rows.push(row(
                if selected { Band::Selected } else { Band::Plain },
                vec![
                    span(LABEL_AT, palmline_core::i18n::text("look.start.display_mode.label"), tone),
                    span(VALUE_AT, value, Tone::Value),
                    span(WHEN_AT, when, when_tone),
                ],
            ));
            continue;
        }
        if special(o) {
            let tone = if selected { Tone::Heading } else { Tone::Text };
            let (label, value, when) = match o {
                STYLE_ROW => ("look.menu_style.label", "look.menu_style.classic", "menu.when.now"),
                EXPORT_ROW => ("look.share.export.label", "look.share.export.value", "menu.when.now"),
                RECOMMEND_ROW => ("recommend.row.label", "recommend.row.value", "menu.when.now"),
                _ => ("look.share.import.label", "look.share.import.value", "menu.when.now"),
            };
            rows.push(row(
                if selected { Band::Selected } else { Band::Plain },
                vec![
                    span(LABEL_AT, palmline_core::i18n::text(label), tone),
                    span(VALUE_AT, palmline_core::i18n::text(value), Tone::Value),
                    span(WHEN_AT, palmline_core::i18n::text(when), Tone::Now),
                ],
            ));
            continue;
        }
        let opt = &s.opts[o];
        let label_tone = if selected { Tone::Heading } else { Tone::Text };
        let mut spans = vec![span(LABEL_AT, setting_label(opt.def), label_tone)];
        match (&opt.env, s.menu.edit.filter(|_| selected)) {
            (Some((text, _)), _) => {
                spans.push(span(VALUE_AT, text.clone(), Tone::Fixed));
                spans.push(span(
                    WHEN_AT,
                    palmline_core::i18n::text("menu.when.env"),
                    Tone::Fixed,
                ));
            }
            (None, Some(e)) => {
                spans.push(span(
                    VALUE_AT,
                    format!("< {} >", opt.display_text(pick(e))),
                    Tone::Value,
                ));
                let (w, t) = when_text(opt.when(s.live));
                spans.push(span(WHEN_AT, w, t));
            }
            (None, None) => {
                spans.push(span(VALUE_AT, opt.display_text(opt.wanted), Tone::Value));
                let (w, t) = when_text(opt.when(s.live));
                spans.push(span(WHEN_AT, w, t));
            }
        }
        // A value longer than its column: the when-column gives way to it.
        if spans.iter().any(|sp| sp.column == VALUE_AT && palmline_core::i18n::display_width(&sp.text) as u16 >= WHEN_AT - VALUE_AT) {
            spans.retain(|sp| sp.column != WHEN_AT);
        }
        rows.push(row(
            if selected {
                Band::Selected
            } else {
                Band::Plain
            },
            spans,
        ));
    }
    rows.push(rule());
    let special_row = list.get(at).copied().filter(|&o| special(o));
    let selected = list.get(at).filter(|&&o| !special(o)).map(|&o| &s.opts[o]);
    let mut about = match (selected, special_row) {
        (Some(o), _) => wrap(setting_about(o.def), (COLUMNS - 2) as usize),
        (None, Some(DISPLAY_ROW)) => wrap(palmline_core::i18n::text("look.start.display_mode.about"), (COLUMNS - 2) as usize),
        (None, Some(STYLE_ROW)) => wrap(palmline_core::i18n::text("look.menu_style.about"), (COLUMNS - 2) as usize),
        (None, Some(EXPORT_ROW)) => wrap(&palmline_core::i18n::format("look.share.export.about", &[&share::FILE_NAME]), (COLUMNS - 2) as usize),
        (None, Some(RECOMMEND_ROW)) => wrap(palmline_core::i18n::text("recommend.row.about"), (COLUMNS - 2) as usize),
        (None, Some(_)) => wrap(palmline_core::i18n::text("look.share.import.about"), (COLUMNS - 2) as usize),
        (None, None) => Vec::new(),
    };
    about.resize(ABOUT_ROWS, String::new());
    for line in about.into_iter().take(ABOUT_ROWS) {
        rows.push(row(Band::Plain, vec![span(1, line, Tone::Text)]));
    }
    let (effect, effect_tone, state_line) = match (selected, special_row) {
        (None, Some(DISPLAY_ROW)) => match extra::start("display_mode") {
            Some(i) if extra::fixed(i) => {
                let option = &extra::STARTS[i];
                display_mode_effect(true, option.first.unwrap_or("PALMLINE_DISPLAY_MODE"), option.values[extra::current(s, i)].0)
            }
            _ => display_mode_effect(false, "", ""),
        },
        (Some(o), _) => match (&o.env, o.def.env) {
            (Some((text, _)), Some(var)) => (
                palmline_core::i18n::format("menu.effect.env", &[&var, text]),
                Tone::Fixed,
                String::new(),
            ),
            _ => {
                let when = o.when(s.live);
                let tone = if matches!(when, When::Now | When::Reset) {
                    Tone::Now
                } else {
                    Tone::Later
                };
                let running = if o.wanted != o.running && !matches!(when, When::Now | When::Reset) {
                    palmline_core::i18n::format("menu.status.this_run", &[&o.display_text(o.running)])
                } else {
                    crate::settings::ours_status(o.def.target)
                };
                (file::when_localized(when), tone, running)
            }
        },
        (None, _) => (String::new(), Tone::Dim, String::new()),
    };
    let mut effect = wrap(&effect, (COLUMNS - 2) as usize);
    effect.resize(EFFECT_ROWS, String::new());
    for line in effect.into_iter().take(EFFECT_ROWS) {
        rows.push(row(Band::Plain, vec![span(1, line, effect_tone)]));
    }
    let line = s.menu.note.clone().unwrap_or(state_line);
    rows.push(row(Band::Plain, vec![span(1, line, Tone::Later)]));
    if s.manager.is_none() && selected.is_some_and(|o| o.def.target.in_block()) {
        let last = rows.len() - 1;
        rows[last] = row(
            Band::Plain,
            vec![span(
                1,
                palmline_core::i18n::text("menu.status.no_hooks"),
                Tone::Fixed,
            )],
        );
    }
    rows.push(rule());
    let hints = if s.menu.edit.is_some() {
        palmline_core::i18n::text("menu.hints.edit")
    } else {
        palmline_core::i18n::text("menu.hints.browse")
    };
    rows.push(row(Band::Plain, vec![span(1, hints, Tone::Dim)]));
    show_rows(rows, s);
}

/// What the window-mode row's foot says: fixed by `var`=`value` where the
/// environment decides, else that a change is taken at once.
fn display_mode_effect(fixed: bool, var: &str, value: &str) -> (String, Tone, String) {
    if fixed {
        (palmline_core::i18n::format("menu.effect.env", &[&var, &value]), Tone::Fixed, String::new())
    } else {
        (palmline_core::i18n::text("menu.effect.now").to_owned(), Tone::Now, String::new())
    }
}

#[cfg(test)]
mod close_and_display_tests {
    use super::*;

    #[test]
    fn the_start_page_ends_with_the_quit_and_the_close() {
        let rows = [QUIT_ROW, CLOSE_ROW];
        assert!(rows.iter().all(|&r| again_note(r).is_some()));
        assert!(again_note(RESTART_ROW).is_some());
        assert!(again_note(0).is_none());
        // Each asks for its second press with a message the locales have.
        for r in [RESTART_ROW, QUIT_ROW, CLOSE_ROW] {
            let key = again_note(r).unwrap();
            assert_ne!(palmline_core::i18n::text(key), key, "{key}");
        }
    }

    #[test]
    fn the_display_row_is_special_and_no_option() {
        assert!(special(DISPLAY_ROW));
        assert!(special(RECOMMEND_ROW));
        assert!(!special(0));
        const { assert!(DISPLAY_ROW < RECOMMEND_ROW) };
    }

    #[test]
    fn a_fixed_display_mode_foot_names_the_environment() {
        let (effect, tone, state_line) = display_mode_effect(true, "PALMLINE_DISPLAY_MODE", "borderless");
        assert!(matches!(tone, Tone::Fixed));
        assert!(effect.contains("PALMLINE_DISPLAY_MODE"));
        assert!(effect.contains("borderless"));
        assert!(state_line.is_empty());
        let (_, tone, _) = display_mode_effect(false, "", "");
        assert!(matches!(tone, Tone::Now));
    }
}

#[cfg(test)]
mod page_name_tests {
    use super::PAGE_NAMES;

    #[test]
    fn every_tab_name_is_a_message_the_locales_have() {
        for key in PAGE_NAMES {
            assert!(
                palmline_core::i18n::lookup(key).is_some(),
                "{key} is in no locale"
            );
        }
    }
}
