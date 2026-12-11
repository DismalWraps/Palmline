//! Pages another part of Palmline puts into this menu, as tabs after its own categories: the
//! mod menu's management pages (Mods, Mod hotkeys, Mod settings; `apps/palmline` `modmenu`).
//! This crate does not know them: the app sets a [`Pages`] at its start ([`set_pages`]), and the
//! menu asks it for a page's content as a [`Sheet`] and hands it the keys pressed there.
//!
//! A page's tab is drawn as the full sheet is (`super::sheet`), under the menu's own title and
//! tabs, so it looks as the other tabs do, in either skin. Q and E (the pad's bumpers) turn the
//! tabs, Esc (B) closes the menu, as on every tab; the arrows, Enter and Space (A, X) are the
//! page's. The mouse picks a row, clicks its arrows, clicks a key at the foot and scrolls, as on
//! the other tabs. The menu pauses the game as it does on every tab.
//!
//! The menu calls a [`Pages`] under its own lock: a [`Pages`] must not call back into this
//! menu (or the sheet) while it is called. After a change the menu did not ask for (a key bound
//! on the input's thread), the app calls [`super::super::menu::pages_changed`].

use std::sync::{Arc, OnceLock};

use super::super::State;
use super::super::menu::{BACK, CONFIRM, DOWN, LEFT, NEXT_PAGE, PREV_PAGE, RESET, RIGHT, UP};
use super::sheet::{Sheet, Size, view_sized};
use super::view::{Hint, View, style};
use super::{game, t};

/// Pages shown in the settings menu that another part of Palmline owns.
pub trait Pages: Send + Sync {
    /// The pages' names, in their order and the player's language: a tab each, after the
    /// menu's own.
    fn names(&self) -> Vec<String>;
    /// The menu opened: what the pages show is read afresh.
    fn opened(&self);
    /// The menu closed.
    fn closed(&self);
    /// What page `page` (an index into [`Pages::names`]) shows; its `pages`, `title` and
    /// `closes` are not used (the menu's own are shown).
    fn sheet(&self, page: usize) -> Sheet;
    /// The row `row` (an index into the sheet's rows) of page `page` picked, as the mouse
    /// picks it.
    fn pick(&self, page: usize, row: usize);
    /// A key pressed on page `page`: one of the menu's actions `UP`, `DOWN`, `LEFT`, `RIGHT`,
    /// `CONFIRM` and `RESET`, one at a time.
    fn press(&self, page: usize, action: u32);
    /// Whether the pages wait for a key to bind: the menu takes no input meanwhile, and once
    /// the key is taken it waits until everything is let go.
    fn capturing(&self) -> bool;
}

static PAGES: OnceLock<Arc<dyn Pages>> = OnceLock::new();

#[cfg(test)]
thread_local! {
    /// A test's own pages, for its thread alone: the other tests see none.
    static TEST_PAGES: std::cell::RefCell<Option<Arc<dyn Pages>>> = const { std::cell::RefCell::new(None) };
}

/// Puts `pages` into the settings menu, as tabs after its own. Once; the first stays.
pub fn set_pages(pages: Arc<dyn Pages>) {
    let _ = PAGES.set(pages);
}

#[cfg(test)]
pub(super) fn set_test_pages(pages: Option<Arc<dyn Pages>>) {
    TEST_PAGES.with(|p| *p.borrow_mut() = pages);
}

fn pages() -> Option<Arc<dyn Pages>> {
    #[cfg(test)]
    return TEST_PAGES.with(|p| p.borrow().clone());
    #[cfg(not(test))]
    PAGES.get().cloned()
}

/// The pages' names (none without pages).
pub(super) fn names() -> Vec<String> {
    pages().map_or_else(Vec::new, |p| p.names())
}

pub(in super::super) fn opened() {
    if let Some(p) = pages() {
        p.opened();
    }
}

pub(in super::super) fn closed() {
    if let Some(p) = pages() {
        p.closed();
    }
}

pub(in super::super) fn capturing() -> bool {
    pages().is_some_and(|p| p.capturing())
}

pub(super) fn pick(page: usize, row: usize) {
    if let Some(p) = pages() {
        p.pick(page, row);
    }
}

/// The page's share of the actions `act`, in the order they act; the rest (the tabs, closing)
/// are the menu's.
pub(super) fn press(page: usize, act: u32) {
    let Some(p) = pages() else { return };
    for action in [UP, DOWN, LEFT, RIGHT, RESET, CONFIRM] {
        if act & action != 0 {
            p.press(page, action);
        }
    }
}

/// What a key of a page's line of hints does (its first key, as the keyboard names it): the
/// menu's action, as the key does it.
fn action_of(key: &str) -> u32 {
    match key.split(" or ").next().unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "enter" => CONFIRM,
        "esc" | "escape" => BACK,
        "space" => RESET,
        "q/e" | "e" => NEXT_PAGE,
        "q" => PREV_PAGE,
        "left/right" | "right" => RIGHT,
        "left" => LEFT,
        "up/down" | "down" => DOWN,
        "up" => UP,
        _ => 0,
    }
}

/// The keys at the game skin's foot for a page's line of hints `hints` (the keyboard's keys):
/// as `shown` names them (the pad's buttons when the pad was used last), each with what a click
/// on it does.
fn foot(hints: &str, shown: &str) -> Vec<Hint> {
    let acts: Vec<u32> = hints
        .split("   ")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.split_once(": ").or_else(|| p.split_once(' ')).map(|(key, _)| action_of(key)))
        .collect();
    let mut out = game::hints_of(shown);
    for (h, act) in out.iter_mut().zip(acts) {
        h.act = act;
    }
    out
}

/// The menu's picture while page `page`'s tab is shown: the page's sheet as the full sheet is
/// drawn, under the menu's own title, with the menu's categories `own` and the pages' names as
/// its tabs. None without pages.
pub(super) fn view(s: &State, own: Vec<String>, page: usize) -> Option<View> {
    let p = pages()?;
    let sheet = p.sheet(page);
    let pad = s.menu.look.pad;
    let mut v = view_sized(&sheet, style(Some(s)), Size::Full, pad);
    v.title = t("look.title").to_owned();
    v.heading = t("look.title.short").to_owned();
    v.closes = t("look.closes").to_owned();
    v.category = own.len() + page;
    v.categories = own.into_iter().chain(p.names()).collect();
    v.foot = foot(&sheet.hints, &v.hints);
    v.scroll = s.menu.look.scroll;
    v.hover = s.menu.look.hover;
    Some(v)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::super::super::{State, file::File, menu::Menu, switches::Board};
    use super::super::{act_now, categories, shape, view::view};
    use super::*;
    use crate::settings::SheetRow;

    /// Three pages of two rows each, which keep the presses and picks they are given.
    #[derive(Default)]
    struct Fake {
        got: Mutex<Vec<(usize, &'static str)>>,
        picked: Mutex<[usize; 3]>,
    }

    impl Pages for Fake {
        fn names(&self) -> Vec<String> {
            vec!["Mods".into(), "Mod hotkeys".into(), "Mod settings".into()]
        }
        fn opened(&self) {}
        fn closed(&self) {}
        fn sheet(&self, page: usize) -> Sheet {
            Sheet {
                headings: vec![(0, format!("heading {page}"))],
                rows: (0..2).map(|i| SheetRow { label: format!("page {page} row {i}"), ..SheetRow::default() }).collect(),
                picked: self.picked.lock().unwrap()[page],
                detail_title: format!("page {page}"),
                hints: "Up/Down: Select   Enter or Left/Right: On/off   Q/E: Page   Esc: Close".into(),
                ..Sheet::default()
            }
        }
        fn pick(&self, page: usize, row: usize) {
            self.picked.lock().unwrap()[page] = row;
            self.got.lock().unwrap().push((page, "pick"));
        }
        fn press(&self, page: usize, action: u32) {
            let word = match action {
                UP => "up",
                DOWN => "down",
                LEFT => "left",
                RIGHT => "right",
                CONFIRM => "enter",
                RESET => "space",
                _ => "other",
            };
            self.got.lock().unwrap().push((page, word));
        }
        fn capturing(&self) -> bool {
            false
        }
    }

    fn state() -> State {
        let settings = std::env::temp_dir().join(format!("palmline-pages-{}", std::process::id())).join("settings.ini");
        State {
            path: settings.clone(),
            file: File::parse(""),
            opts: Vec::new(),
            menu: Menu::default(),
            manager: None,
            live: false,
            applied: false,
            start: Board::load(&settings),
        }
    }

    /// The pages are tabs after the menu's own categories; on one, its sheet is the picture under
    /// the menu's own title, the keys at the foot do what their keys do.
    #[test]
    fn the_pages_are_tabs_after_the_categories() {
        let fake = Arc::new(Fake::default());
        set_test_pages(Some(fake.clone()));
        let mut s = state();
        let own = categories(&s).len();
        let v = view(&s);
        assert_eq!(v.categories.len(), own + 3);
        assert_eq!(&v.categories[own..], ["Mods", "Mod hotkeys", "Mod settings"]);
        assert!(!v.detail.title.is_empty(), "a category's own picture");
        // Q from the first category goes round to the last page.
        act_now(&mut s, PREV_PAGE);
        assert_eq!(s.menu.look.tab, own + 2);
        let v = view(&s);
        assert_eq!(v.category, own + 2);
        assert_eq!(v.detail.title, "page 2");
        assert_eq!(v.title, t("look.title"), "the menu's own title");
        assert_eq!(v.lines.len(), 3, "the page's heading and rows");
        assert_eq!(v.foot.iter().map(|h| h.act).collect::<Vec<_>>(), [DOWN, CONFIRM, NEXT_PAGE, BACK]);
        // The mouse finds the same tabs and lines.
        let shape = shape(&s, (1920, 1080));
        assert_eq!(shape.headings, [true, false, false]);
        assert_eq!(shape.picked, Some(1));
        set_test_pages(None);
    }

    /// On a page's tab the arrows, Enter and Space are the page's, one at a time; Q and E turn
    /// the menu's tabs and are not the page's.
    #[test]
    fn a_pages_tab_hands_the_page_its_keys() {
        let fake = Arc::new(Fake::default());
        set_test_pages(Some(fake.clone()));
        let mut s = state();
        let own = categories(&s).len();
        s.menu.look.tab = own;
        act_now(&mut s, DOWN | CONFIRM);
        act_now(&mut s, LEFT);
        act_now(&mut s, RESET);
        act_now(&mut s, NEXT_PAGE);
        assert_eq!(s.menu.look.tab, own + 1, "E: the next tab, the second page");
        act_now(&mut s, RIGHT);
        act_now(&mut s, NEXT_PAGE);
        act_now(&mut s, NEXT_PAGE);
        assert_eq!(s.menu.look.tab, 0, "round to the first category");
        act_now(&mut s, PREV_PAGE);
        act_now(&mut s, UP);
        assert_eq!(
            *fake.got.lock().unwrap(),
            [(0, "down"), (0, "enter"), (0, "left"), (0, "space"), (1, "right"), (2, "up")],
            "nothing of Q and E"
        );
        pick(1, 1);
        s.menu.look.tab = own + 1;
        assert_eq!(view(&s).picked, Some(2), "the row picked, its heading counted");
        set_test_pages(None);
    }

    /// Without pages the menu is its categories alone.
    #[test]
    fn without_pages_only_the_categories() {
        set_test_pages(None);
        let mut s = state();
        let own = categories(&s).len();
        assert_eq!(view(&s).categories.len(), own);
        s.menu.look.tab = own;
        act_now(&mut s, DOWN);
        assert_eq!(s.menu.look.tab, own - 1, "kept within the categories");
        assert!(super::super::page_view(&s).is_none());
    }

    #[test]
    fn the_keys_at_the_foot_do_what_their_keys_do() {
        let shown = "↑↓: Select   A or ←→: On/off   LB/RB: Page   B: Close";
        let keys = "Up/Down: Select   Enter or Left/Right: On/off   Q/E: Page   Esc: Close";
        let foot = foot(keys, shown);
        assert_eq!(foot.iter().map(|h| h.act).collect::<Vec<_>>(), [DOWN, CONFIRM, NEXT_PAGE, BACK]);
        assert_eq!(foot[3].keys, ["B"], "named as shown");
        assert_eq!(action_of("Space"), RESET);
        assert_eq!(action_of("nothing"), 0);
    }
}
