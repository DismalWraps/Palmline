//! The bridge a mod's menu in the game uses to show palmline's own rows:
//! a C function table the program exports, so the built-in mod menu by
//! Raxu (`raxu_menu`, `third_party/raxu-menu`) offers the F2 menu's
//! character page (each player swapped with another story character, both
//! ways; Lucia in a story woman's look; their undo) as a page of its own,
//! while it holds F2.
//!
//! A DLL in the process finds it with
//! `GetProcAddress(GetModuleHandleW(NULL), "palmline_bridge_v1")` (the
//! program's export, `build.rs`); where that finds nothing (another
//! runtime), it shows no such page. The function returns a pointer to a
//! [`BridgeV1`] that lives as long as the process. The table only grows:
//! a later field is added at its end, `size` says how far it reaches, and a
//! change that breaks a field is a new export (`palmline_bridge_v2`).
//!
//! - `rows(buf, cap)`: the page as UTF-8 text, written into `buf` (at most
//!   `cap` bytes; `buf` may be null with `cap` 0); returns the length of the
//!   whole text, so a caller whose buffer was too small asks again with
//!   that. The first line is the page's name; each further line a row,
//!   `id \t label \t value \t detail \t choices`, ended by `\n`. `id` is
//!   empty for a greyed row (its detail starts with why), `value` is what
//!   the row shows beside its label ("unavailable"; often empty), the
//!   detail's lines are joined by " | ". `choices` are the models to pick
//!   on a row (left and right step through them), `model=name=value`
//!   joined by `;`: the model's name to run it with, the character's name
//!   that stands for `{0}` in the label and the detail, and what the row
//!   shows while that one is picked ("on", the look's outfit; often
//!   empty); a row without choices has an empty field. No field holds a
//!   tab or a line break, no choice part a `;` or `=`. The words are in
//!   the player's language.
//! - `run(id, id_len, choice, choice_len, msg, msg_cap, msg_len)`: the row
//!   `id` (UTF-8, `id_len` bytes) run with the model `choice` picked (the
//!   choice's first part; empty or null for a row without choices) at the
//!   next in-game tick; only the character page's ids are taken. Returns 1
//!   when it is queued, 0 when it is refused, -1 for a bad call; what to
//!   say (that it runs, or why not) is written into `msg` as for `rows`,
//!   and its whole length into `msg_len` when that is not null.
//! - `menu_open(open)`: the mod's menu opened (1) or closed (0). While it
//!   is open the title is given no keys and no pad, as while the F2 menu is
//!   open, and no slot runs; after it closed, none until everything held is
//!   let go (`palmline_hle`'s `modkeys::set_other_menu_open`). The menu
//!   reads the keys and the pad itself.
//! - `fps()`: the title's frames a second as the frame line last counted
//!   them (the performance panel's meter, shown or not); 0 before the first
//!   or when none was counted for a few seconds.
//!
//! All may be called from any thread, any number of times; none waits for
//! the game.

use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::trainer::pages::BridgeRow;

/// The table's version: the export's name says it too.
pub const VERSION: u32 = 1;

/// The function table (`#[repr(C)]`: its layout is the ABI).
#[repr(C)]
pub struct BridgeV1 {
    /// The table's size in bytes: the fields a caller may read.
    pub size: u32,
    /// [`VERSION`].
    pub version: u32,
    /// The character page as text (see the module).
    pub rows: unsafe extern "C" fn(buf: *mut u8, cap: usize) -> usize,
    /// A character row's action run by its id (see the module).
    #[allow(clippy::type_complexity)]
    pub run: unsafe extern "C" fn(
        id: *const u8,
        id_len: usize,
        choice: *const u8,
        choice_len: usize,
        msg: *mut u8,
        msg_cap: usize,
        msg_len: *mut usize,
    ) -> i32,
    /// The mod's menu opened or closed (see the module).
    pub menu_open: unsafe extern "C" fn(open: i32),
    /// The title's frame rate (see the module).
    pub fps: unsafe extern "C" fn() -> f32,
}

static BRIDGE: BridgeV1 = BridgeV1 { size: size_of::<BridgeV1>() as u32, version: VERSION, rows, run, menu_open, fps };

/// The program's export (`build.rs`): the table, alive as long as the process.
#[unsafe(no_mangle)]
pub extern "C" fn palmline_bridge_v1() -> *const BridgeV1 {
    &BRIDGE
}

/// A field with its tabs and line breaks turned into spaces.
fn field(s: &str) -> String {
    s.chars().map(|c| if matches!(c, '\t' | '\n' | '\r') { ' ' } else { c }).collect()
}

/// A choice's part: as [`field`], its `;` and `=` turned into spaces too.
fn part(s: &str) -> String {
    field(s).replace([';', '='], " ")
}

/// The page as `rows` gives it: its name, then a line per row.
pub(crate) fn page_text(title: &str, rows: &[BridgeRow]) -> String {
    let mut out = field(title);
    out.push('\n');
    for r in rows {
        let detail: Vec<String> = r.detail.iter().map(|d| field(d)).collect();
        let id = r.id.as_deref().map(field).unwrap_or_default();
        let choices: Vec<String> = r.choices.iter().map(|(m, n, v)| format!("{}={}={}", part(m), part(n), part(v))).collect();
        out.push_str(&format!("{id}\t{}\t{}\t{}\t{}\n", field(&r.label), field(&r.value), detail.join(" | "), choices.join(";")));
    }
    out
}

/// `text` copied into `buf` as far as `cap` allows (cut at a whole
/// character); returns the whole text's length.
///
/// # Safety
/// `buf` is null or valid for `cap` bytes of writing.
unsafe fn write_out(text: &str, buf: *mut u8, cap: usize) -> usize {
    if !buf.is_null() && cap > 0 {
        let mut n = text.len().min(cap);
        while !text.is_char_boundary(n) {
            n -= 1;
        }
        // SAFETY: `buf` holds `cap` >= `n` bytes, by the caller.
        unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), buf, n) };
    }
    text.len()
}

/// What a row's run with `choice` says, and whether it is queued: the
/// label names the character picked for `{0}`.
pub(crate) fn run_id(
    id: &str,
    choice: &str,
    queue: impl FnOnce(&str, &str) -> Result<(), String>,
    row: impl FnOnce(&str) -> Option<BridgeRow>,
) -> (bool, String) {
    match queue(id, choice) {
        Ok(()) => {
            let label = row(id).map_or_else(
                || id.to_owned(),
                |r| {
                    let name = r.choices.iter().find(|c| c.0 == choice).map_or(choice, |c| c.1.as_str());
                    r.label.replace("{0}", name)
                },
            );
            (true, palmline_core::i18n::format("trainer.note.queued", &[&label]))
        }
        Err(why) => (false, why),
    }
}

/// `len` bytes at `p` as UTF-8: `Some("")` for null with 0, `None` for a bad call.
///
/// # Safety
/// `p` is null or valid for `len` bytes of reading.
unsafe fn text_at<'a>(p: *const u8, len: usize) -> Option<&'a str> {
    if p.is_null() {
        return (len == 0).then_some("");
    }
    // SAFETY: by the caller.
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(p, len) }).ok()
}

unsafe extern "C" fn rows(buf: *mut u8, cap: usize) -> usize {
    let text = catch_unwind(|| {
        let (title, rows) = crate::trainer::character_page();
        page_text(&title, &rows)
    })
    .unwrap_or_default();
    // SAFETY: as the caller promised for `rows`.
    unsafe { write_out(&text, buf, cap) }
}

unsafe extern "C" fn run(
    id: *const u8,
    id_len: usize,
    choice: *const u8,
    choice_len: usize,
    msg: *mut u8,
    msg_cap: usize,
    msg_len: *mut usize,
) -> i32 {
    // SAFETY: both are valid for their lengths, by the caller.
    let (Some(id), Some(choice)) = (unsafe { text_at(id, id_len) }, unsafe { text_at(choice, choice_len) }) else { return -1 };
    if id.is_empty() {
        return -1;
    }
    let row = |id: &str| {
        let (_, rows) = crate::trainer::character_page();
        rows.into_iter().find(|r| r.id.as_deref() == Some(id))
    };
    let Ok((queued, said)) = catch_unwind(AssertUnwindSafe(|| run_id(id, choice, crate::trainer::queue_character, row))) else { return -1 };
    tracing::info!("bridge: {id} with {} {} ({said})", if choice.is_empty() { "no model" } else { choice }, if queued { "queued" } else { "refused" });
    // SAFETY: as the caller promised for `run`.
    let n = unsafe { write_out(&said, msg, msg_cap) };
    if !msg_len.is_null() {
        // SAFETY: `msg_len` is valid for writing, by the caller.
        unsafe { *msg_len = n };
    }
    i32::from(queued)
}

unsafe extern "C" fn menu_open(open: i32) {
    let open = open != 0;
    palmline_hle::modules::gameinput::modkeys::set_other_menu_open(open);
    tracing::info!(
        "bridge: the mod's menu {}",
        if open { "is open: the game gets no keys and no pad meanwhile" } else { "closed: the game gets the keys and the pad again (once all are let go)" }
    );
}

unsafe extern "C" fn fps() -> f32 {
    palmline_gpu::overlay::perf::rate().unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: Option<&str>, label: &str, value: &str, detail: &[&str], choices: &[(&str, &str, &str)]) -> BridgeRow {
        BridgeRow {
            id: id.map(Into::into),
            label: label.into(),
            value: value.into(),
            detail: detail.iter().map(|d| (*d).to_owned()).collect(),
            choices: choices.iter().map(|(m, n, v)| ((*m).to_owned(), (*n).to_owned(), (*v).to_owned())).collect(),
        }
    }

    #[test]
    fn the_page_is_a_title_then_a_line_per_row() {
        let rows = [
            row(Some("look_lucia"), "Lucia looks like {0}", "", &["{0}'s own outfits"], &[("cs_mandy", "Mandy", "1/3"), ("cs_vicki", "Vic;ki=", "")]),
            row(None, "Jason: swap with {0}", "unavailable", &["Not available", "needs\tanother\nbody"], &[("cs_cal", "Cal", "")]),
            row(Some("body_undo"), "Lucia: own model back", "", &[], &[]),
        ];
        let text = page_text("Char\tacter", &rows);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "Char acter");
        assert_eq!(lines[1], "look_lucia\tLucia looks like {0}\t\t{0}'s own outfits\tcs_mandy=Mandy=1/3;cs_vicki=Vic ki =");
        assert_eq!(lines[2], "\tJason: swap with {0}\tunavailable\tNot available | needs another body\tcs_cal=Cal=");
        assert_eq!(lines[3], "body_undo\tLucia: own model back\t\t\t");
        assert!(text.ends_with('\n'));
        assert!(lines[1..].iter().all(|l| l.split('\t').count() == 5));
    }

    #[test]
    fn a_small_buffer_gets_whole_characters_and_the_whole_length() {
        let text = "Größe";
        let mut buf = [0u8; 3];
        // SAFETY: `buf` holds 3 bytes.
        let n = unsafe { write_out(text, buf.as_mut_ptr(), buf.len()) };
        assert_eq!(n, text.len());
        assert_eq!(&buf[..2], "Gr".as_bytes(), "the ö is not cut in half");
        // SAFETY: a null buffer with no room is allowed.
        assert_eq!(unsafe { write_out(text, std::ptr::null_mut(), 0) }, text.len());
    }

    #[test]
    fn the_table_says_its_size_and_version() {
        let b = palmline_bridge_v1();
        assert!(!b.is_null());
        // SAFETY: the table is a static.
        let b = unsafe { &*b };
        assert_eq!(b.version, 1);
        assert_eq!(b.size as usize, size_of::<BridgeV1>());
        assert_eq!(size_of::<BridgeV1>(), 8 + 4 * size_of::<usize>());
    }

    #[test]
    fn only_the_character_rows_run_with_a_model_the_row_offers() {
        use crate::trainer::character_action as act;
        use palmline_game::models::model_hash;
        use palmline_game::trainer::{Action, Body, Look};
        let lucia = Some(model_hash("player_story000_00"));
        let jason = Some(model_hash("player_story000_01"));
        assert_eq!(act("swap_lucia", "cs_mandy", lucia), Ok(Action::Body(Body::Mandy)));
        assert_eq!(act("swap_lucia", "player_story000_01", None), Ok(Action::Body(Body::Jason)));
        assert_eq!(act("swap_jason", "player_story000_00", jason), Ok(Action::Body(Body::Lucia)));
        assert!(act("swap_jason", "cs_mandy", lucia).is_err(), "Jason's row while Lucia plays");
        assert!(act("swap_lucia", "player_story000_00", lucia).is_err(), "not with herself");
        assert!(act("swap_lucia", "cs_nobody", lucia).is_err());
        assert_eq!(act("look_lucia", "cs_vicki", lucia), Ok(Action::Look(Look::Vicki)));
        assert!(act("look_lucia", "cs_vicki", jason).is_err());
        assert!(act("look_lucia", "cs_cal", lucia).is_err(), "not a look");
        assert_eq!(act("look_undo", "", lucia), Ok(Action::LookUndo));
        assert_eq!(act("body_undo", "", jason), Ok(Action::BodyUndo));
        for id in ["heal", "god_mode", "clothes_off", "spawn_sanchez", "body_mandy", "look_mandy", "swap_mandy", "swap_", ""] {
            assert!(act(id, "cs_mandy", None).is_err(), "{id}");
        }
        assert!(crate::trainer::queue_character("heal", "").is_err());
    }

    #[test]
    fn a_run_says_queued_with_the_label_and_the_model_picked_or_why_not() {
        let r = row(Some("swap_lucia"), "Lucia: swap with {0}", "", &[], &[("cs_mandy", "Mandy", "")]);
        let (queued, said) = run_id("swap_lucia", "cs_mandy", |_, _| Ok(()), |_| Some(r.clone()));
        assert!(queued);
        assert!(said.contains("Lucia: swap with Mandy"), "{said}");
        let (queued, said) = run_id("swap_lucia", "cs_mandy", |_, _| Err("no tick".into()), |_| None);
        assert!(!queued);
        assert_eq!(said, "no tick");
    }

    #[test]
    fn a_bad_call_is_refused_and_an_unarmed_trainer_says_why() {
        let b = palmline_bridge_v1();
        let null = std::ptr::null();
        // SAFETY: the table is a static; the pointers below are null or valid.
        unsafe {
            assert_eq!(((*b).run)(null, 0, null, 0, std::ptr::null_mut(), 0, std::ptr::null_mut()), -1);
            let bad = [0xffu8, 0xfe];
            assert_eq!(((*b).run)(bad.as_ptr(), bad.len(), null, 0, std::ptr::null_mut(), 0, std::ptr::null_mut()), -1);
            let id = b"swap_lucia";
            assert_eq!(((*b).run)(id.as_ptr(), id.len(), bad.as_ptr(), bad.len(), std::ptr::null_mut(), 0, std::ptr::null_mut()), -1);
            // Before the trainer is armed nothing runs: refused, with why.
            let choice = b"cs_mandy";
            let mut msg = [0u8; 256];
            let mut len = 0usize;
            assert_eq!(((*b).run)(id.as_ptr(), id.len(), choice.as_ptr(), choice.len(), msg.as_mut_ptr(), msg.len(), &mut len), 0);
            assert!(len > 0);
            // The page is there with its name and the rows, greyed.
            let n = ((*b).rows)(std::ptr::null_mut(), 0);
            let mut buf = vec![0u8; n];
            assert_eq!(((*b).rows)(buf.as_mut_ptr(), buf.len()), n);
            let text = String::from_utf8(buf).unwrap();
            let rows: Vec<&str> = text.lines().skip(1).collect();
            assert_eq!(rows.len(), 5, "{text}");
            assert!(rows.iter().all(|l| l.starts_with('\t')), "unarmed: every row greyed\n{text}");
            // No frame counted in a test.
            assert_eq!(((*b).fps)(), 0.0);
            ((*b).menu_open)(1);
            assert!(palmline_hle::modules::gameinput::modkeys::other_menu_open());
            ((*b).menu_open)(0);
            assert!(!palmline_hle::modules::gameinput::modkeys::other_menu_open());
        }
    }
}
