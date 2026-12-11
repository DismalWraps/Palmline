// Written for Palmline by Raxu, based on worldsmith by worldsmithh (GPL-3.0-or-later): see NOTICE.md.
// Added for palmline integration (the palmline runtime's built-in menu): see UPSTREAM.md.

//! The palmline runtime's bridge: when this menu runs inside the palmline runtime, the runtime's
//! own character rows (each player swapped with another story character, a story woman's look
//! on Lucia, and back) show as a page of this menu: a row per player, Left / Right pick the model. The runtime exports `palmline_bridge_v1` from its program; on
//! any other runtime there is no such export and the page is not offered.
//!
//! The table's layout and its text format are the runtime's (`apps/palmline/src/bridge.rs` in
//! the palmline repository): the page's name on the first line, then one row per line,
//! `id \t label \t value \t detail \t choices`; an empty id is a row that does not run (its detail
//! says why). `choices` are the models to pick, `model=name=value` joined by `;`: the name stands
//! for `{0}` in the label and the detail, the value is what the row shows while that one is picked.
//!
//! The menu also tells the runtime when it opens and closes (`menu_open`): while it is open the
//! runtime keeps the controller and the keys from the game. And it asks the runtime's frame rate
//! for its footer (`fps`).

use std::sync::OnceLock;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

#[repr(C)]
struct BridgeV1 {
    size: u32,
    version: u32,
    rows: unsafe extern "C" fn(buf: *mut u8, cap: usize) -> usize,
    run: unsafe extern "C" fn(id: *const u8, id_len: usize, choice: *const u8, choice_len: usize, msg: *mut u8, msg_cap: usize, msg_len: *mut usize) -> i32,
    menu_open: unsafe extern "C" fn(open: i32),
    fps: unsafe extern "C" fn() -> f32,
}

/// One model a row of the runtime's page can be run with.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub model: String,
    pub name: String,
    pub value: String,
}

/// One row of the runtime's page.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: String,
    pub label: String,
    pub value: String,
    pub detail: String,
    pub choices: Vec<Choice>,
}

impl Row {
    /// The model picked first: the one that shows a value (the one on now), else the first.
    pub fn first_pick(&self) -> usize {
        self.choices.iter().position(|c| !c.value.is_empty()).unwrap_or(0)
    }

    fn picked(&self, pick: usize) -> Option<&Choice> {
        self.choices.get(pick % self.choices.len().max(1))
    }

    fn name(&self, pick: usize) -> &str {
        self.picked(pick).map_or("", |c| c.name.as_str())
    }

    /// The label with the picked character's name for `{0}`.
    pub fn label_at(&self, pick: usize) -> String {
        self.label.replace("{0}", self.name(pick))
    }

    /// The detail with the picked character's name for `{0}`.
    pub fn detail_at(&self, pick: usize) -> String {
        self.detail.replace("{0}", self.name(pick))
    }

    /// The picked model's name to run the row with (empty for a row without models).
    pub fn model_at(&self, pick: usize) -> String {
        self.picked(pick).map_or(String::new(), |c| c.model.clone())
    }

    /// A row with models as a slider: what it shows, the place picked and how many.
    pub fn slider(&self, pick: usize) -> Option<(String, Option<usize>, usize)> {
        let c = self.picked(pick)?;
        let n = self.choices.len();
        let shown = if self.id.is_empty() {
            self.value.clone()
        } else if c.value.is_empty() {
            c.name.clone()
        } else {
            format!("{} \u{00b7} {}", c.name, c.value)
        };
        Some((shown, Some(pick % n), n))
    }
}

fn table() -> Option<&'static BridgeV1> {
    static FOUND: OnceLock<usize> = OnceLock::new();
    let at = *FOUND.get_or_init(|| {
        let exe = unsafe { GetModuleHandleW(std::ptr::null()) };
        if exe.is_null() {
            return 0;
        }
        let Some(get) = (unsafe { GetProcAddress(exe, c"palmline_bridge_v1".as_ptr() as *const u8) }) else { return 0 };
        let get: unsafe extern "C" fn() -> *const BridgeV1 = unsafe { std::mem::transmute(get) };
        let t = unsafe { get() };
        // A table too short or of another major version is not ours to read.
        let ok = !t.is_null() && unsafe { (*t).version == 1 && (*t).size as usize >= size_of::<BridgeV1>() };
        crate::log!("bridge: {}", if ok { "palmline runtime found: its character rows are offered, and it keeps the controller and the keys from the game while the menu is open" } else { "palmline runtime's bridge not usable" });
        if ok { t as usize } else { 0 }
    });
    (at != 0).then(|| unsafe { &*(at as *const BridgeV1) })
}

/// Whether the menu runs inside the palmline runtime and its page can be offered.
pub fn available() -> bool {
    table().is_some()
}

/// Reads text the runtime writes into a buffer, asking again with the length it says.
fn read_text(mut write: impl FnMut(*mut u8, usize) -> usize) -> String {
    let mut buf = vec![0u8; 4096];
    for _ in 0..3 {
        let n = write(buf.as_mut_ptr(), buf.len());
        if n <= buf.len() {
            buf.truncate(n);
            return String::from_utf8_lossy(&buf).into_owned();
        }
        buf.resize(n, 0);
    }
    String::new()
}

/// Tells the runtime that the menu is open or closed (once per change): while it is open, the
/// runtime keeps the controller and the keys from the game. Nothing on another runtime.
pub fn menu_open(open: bool) {
    use std::sync::atomic::{AtomicU8, Ordering};
    static TOLD: AtomicU8 = AtomicU8::new(2);
    let Some(t) = table() else { return };
    if TOLD.swap(u8::from(open), Ordering::Relaxed) != u8::from(open) {
        unsafe { (t.menu_open)(i32::from(open)) };
    }
}

/// The runtime's frame rate (the title's frames a second, as its meter counts them); `None`
/// before it counted one, a while after the last, or on another runtime.
pub fn fps() -> Option<f32> {
    let f = unsafe { (table()?.fps)() };
    (f.is_finite() && f > 0.0).then_some(f)
}

/// The picks for the rows `new` of the page read again: each row keeps the model picked on the
/// row of `old` in its place with the same label where `new` still offers it, else its place.
pub fn keep_picks(old: &[Row], picks: &[usize], new: &[Row]) -> Vec<usize> {
    new.iter()
        .enumerate()
        .map(|(k, r)| {
            let pick = picks.get(k).copied().unwrap_or_else(|| r.first_pick());
            let was = old.get(k).filter(|o| o.label == r.label && !o.choices.is_empty()).map(|o| o.model_at(pick));
            was.and_then(|w| r.choices.iter().position(|c| c.model == w)).unwrap_or(pick)
        })
        .collect()
}

/// The runtime's page: its name and rows, in the runtime's language.
pub fn page() -> Option<(String, Vec<Row>)> {
    let t = table()?;
    parse(&read_text(|p, n| unsafe { (t.rows)(p, n) }))
}

fn parse(text: &str) -> Option<(String, Vec<Row>)> {
    let mut lines = text.lines();
    let title = lines.next()?.trim().to_string();
    let rows = lines
        .filter_map(|l| {
            let mut f = l.splitn(5, '\t');
            let id = f.next()?.to_string();
            let label = f.next()?.to_string();
            let value = f.next().unwrap_or("").to_string();
            let detail = f.next().unwrap_or("").to_string();
            let choices = f
                .next()
                .unwrap_or("")
                .split(';')
                .filter_map(|c| {
                    let mut p = c.splitn(3, '=');
                    let model = p.next().filter(|m| !m.is_empty())?.to_string();
                    Some(Choice { model, name: p.next().unwrap_or("").to_string(), value: p.next().unwrap_or("").to_string() })
                })
                .collect();
            Some(Row { id, label, value, detail, choices })
        })
        .collect();
    Some((title, rows))
}

/// Runs the row `id` with the model `choice` picked (empty for a row without models) in the
/// runtime, at its next game tick. What to say: that it runs, or why not.
pub fn run(id: &str, choice: &str) -> String {
    let Some(t) = table() else { return crate::lang::tr("Needs the palmline runtime").to_string() };
    let mut queued = 0;
    let said = read_text(|p, n| {
        let mut len = 0usize;
        queued = unsafe { (t.run)(id.as_ptr(), id.len(), choice.as_ptr(), choice.len(), p, n, &mut len) };
        len
    });
    crate::log!("bridge: {id} ({choice}): {} {said}", match queued { 1 => "queued", 0 => "refused", _ => "bad call" });
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_its_name_then_rows() {
        let text = "Character\nlook_lucia\tLucia looks like {0}\t\t{0}'s own outfits\tcs_mandy=Mandy=;cs_vicki=Vicki=1/3\n\tJason: swap with {0}\tunavailable\tNot available | Lucia plays\tcs_cal=Cal=\nbody_undo\tLucia: own model back\t\t\t\n";
        let (title, rows) = parse(text).unwrap();
        assert_eq!(title, "Character");
        assert_eq!(rows.len(), 3);
        let choice = |m: &str, n: &str, v: &str| Choice { model: m.into(), name: n.into(), value: v.into() };
        assert_eq!(rows[0].choices, [choice("cs_mandy", "Mandy", ""), choice("cs_vicki", "Vicki", "1/3")]);
        assert_eq!(rows[0].first_pick(), 1, "the look on is picked first");
        assert_eq!(rows[0].label_at(0), "Lucia looks like Mandy");
        assert_eq!(rows[0].detail_at(1), "Vicki's own outfits");
        assert_eq!(rows[0].model_at(3), "cs_vicki", "the pick wraps");
        assert_eq!(rows[0].slider(0), Some(("Mandy".into(), Some(0), 2)));
        assert_eq!(rows[0].slider(1), Some(("Vicki \u{00b7} 1/3".into(), Some(1), 2)));
        assert!(rows[1].id.is_empty());
        assert_eq!(rows[1].slider(0), Some(("unavailable".into(), Some(0), 1)), "a greyed row says so");
        assert_eq!(rows[1].detail, "Not available | Lucia plays");
        assert!(rows[2].choices.is_empty());
        assert_eq!((rows[2].slider(0), rows[2].model_at(0), rows[2].label_at(0)), (None, String::new(), "Lucia: own model back".into()));
        assert_eq!(parse(""), None);
    }

    #[test]
    fn a_page_read_again_keeps_the_model_picked() {
        let choice = |m: &str| Choice { model: m.into(), name: m.into(), value: String::new() };
        let row = |label: &str, models: &[&str]| Row { id: "swap_lucia".into(), label: label.into(), value: String::new(), detail: String::new(), choices: models.iter().map(|m| choice(m)).collect() };
        let old = [row("Lucia: swap with {0}", &["cs_mandy", "cs_wyman"]), row("Lucia looks like {0}", &["cs_mandy", "cs_bert"])];
        let new = [row("Lucia: swap with {0}", &["cs_mandy", "cs_bert", "cs_wyman"]), row("Lucia looks like {0}", &["cs_mandy"]), row("Undo", &[])];
        assert_eq!(keep_picks(&old, &[1, 1], &new), [2, 1, 0], "Wyman kept; Bert gone: the place; a new row: its first");
        let other = [row("Jason: swap with {0}", &["cs_bert", "cs_mandy"])];
        assert_eq!(keep_picks(&old, &[1, 1], &other), [1], "another row: the place");
    }

    #[test]
    fn text_longer_than_the_buffer_is_asked_again() {
        let long = "x".repeat(10_000);
        let got = read_text(|p, n| {
            let k = long.len().min(n);
            unsafe { std::ptr::copy_nonoverlapping(long.as_ptr(), p, k) };
            long.len()
        });
        assert_eq!(got, long);
    }

    #[test]
    fn no_runtime_no_page() {
        // The test program exports no bridge.
        assert!(!available());
        assert!(page().is_none());
        assert_eq!(fps(), None);
        menu_open(true);
    }
}
