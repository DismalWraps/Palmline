//! Where each part of the look is, in the pixels of a 1920 x 1080 reference: one set of numbers
//! for the painting (`super::paint`) and for the mouse ([`hit`]), so that what is clicked is what
//! was drawn there at any output size, window size and render scale.
//!
//! The reference is scaled into the picture and kept in a 16:9 area in its middle ([`Geo`]). The
//! list scrolls by whole reference pixels: to the row picked, or where the wheel or the bar put it
//! ([`scroll`]).
//!
//! The two skins (`super::view::Skin`) place the list, its arrows, the bar and the buttons apart:
//! each has its [`Frame`] ([`LAUNCHER`], [`GAME`]), and the categories' boxes come with the
//! [`Shape`] (a column in the launcher's, the game's tabs as wide as their names).

use super::canvas::Font;
use super::view::Skin;

/// A box: left, top, right, bottom.
pub(super) type Rect = (f32, f32, f32, f32);

/// The panel and its parts, in reference pixels.
pub(super) const PANEL: (f32, f32, f32, f32) = (150.0, 75.0, 1770.0, 1005.0);
pub(super) const TITLE_MID: f32 = 112.0;
pub(super) const TITLE_RULE: f32 = 150.0;
pub(super) const CATEGORIES: (f32, f32) = (150.0, 470.0);
pub(super) const CATEGORY_TOP: f32 = 168.0;
pub(super) const CATEGORY_HIGH: f32 = 62.0;
pub(super) const LIST: (f32, f32) = (500.0, 1180.0);
pub(super) const LIST_TOP: f32 = 168.0;
pub(super) const LIST_BOTTOM: f32 = 830.0;
pub(super) const ROW_HIGH: f32 = 54.0;
pub(super) const HEADING_HIGH: f32 = 46.0;
pub(super) const HEADING_GAP: f32 = 14.0;
pub(super) const DETAIL: (f32, f32, f32, f32) = (1210.0, 168.0, 1730.0, 855.0);
pub(super) const BUTTONS: (f32, f32, f32, f32) = (500.0, 875.0, 1730.0, 927.0);
pub(super) const BUTTON_GAP: f32 = 14.0;
pub(super) const NOTE_MID: f32 = 950.0;
pub(super) const FOOT_RULE: f32 = 968.0;
pub(super) const FOOT_MID: f32 = 987.0;

/// A row's extent across: the list less the scroll bar's room.
pub(super) const ROW: (f32, f32) = (LIST.0, LIST.1 - 16.0);
/// The value's column at a row's right: the arrow `‹` at its left, the value in the middle, the
/// arrow `›` at its right; each arrow's part is [`ARROW`] wide.
pub(super) const VALUE_COLUMN: (f32, f32) = (ROW.1 - 344.0, ROW.1 - 14.0);
pub(super) const ARROW: f32 = 36.0;
/// The scroll bar: as drawn, and the wider strip a click takes as the bar's.
pub(super) const BAR: (f32, f32) = (LIST.1 - 8.0, LIST.1 - 3.0);
pub(super) const BAR_HIT: (f32, f32) = (LIST.1 - 15.0, LIST.1 + 4.0);

/// Asking whether to reset the category: the box, and its yes and no buttons.
pub(super) const ASK: (f32, f32, f32, f32) = (610.0, 380.0, 1310.0, 700.0);
const ASK_BUTTONS: (f32, f32) = (630.0, 680.0);

/// Where a skin puts what the mouse can act on, in reference pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Frame {
    /// The menu's own area: a click outside it goes back.
    pub(super) panel: Rect,
    /// A row's extent across.
    pub(super) row: (f32, f32),
    pub(super) list_top: f32,
    pub(super) list_bottom: f32,
    pub(super) row_high: f32,
    pub(super) heading_high: f32,
    /// Before a heading after the first line.
    pub(super) heading_gap: f32,
    /// The part of a row its arrow `‹` takes, and its arrow `›`.
    pub(super) prev: (f32, f32),
    pub(super) next: (f32, f32),
    /// The scroll bar: as drawn, and the wider strip a click takes as the bar's.
    pub(super) bar: (f32, f32),
    pub(super) bar_hit: (f32, f32),
    /// The buttons' strip, and the gap between two.
    pub(super) buttons: Rect,
    pub(super) button_gap: f32,
    /// The reset question's yes and no.
    pub(super) ask_buttons: [Rect; 2],
}

/// The launcher's skin: a panel in the middle, the list between the categories' column and the
/// detail.
pub(super) const LAUNCHER: Frame = Frame {
    panel: PANEL,
    row: ROW,
    list_top: LIST_TOP,
    list_bottom: LIST_BOTTOM,
    row_high: ROW_HIGH,
    heading_high: HEADING_HIGH,
    heading_gap: HEADING_GAP,
    prev: (VALUE_COLUMN.0, VALUE_COLUMN.0 + ARROW),
    next: (VALUE_COLUMN.1 - ARROW, VALUE_COLUMN.1),
    bar: BAR,
    bar_hit: BAR_HIT,
    buttons: BUTTONS,
    button_gap: BUTTON_GAP,
    ask_buttons: [(640.0, ASK_BUTTONS.0, 940.0, ASK_BUTTONS.1), (960.0, ASK_BUTTONS.0, 1260.0, ASK_BUTTONS.1)],
};

/// The game's skin, placed as the game's own settings menu places its parts: the whole picture
/// is the menu; the title at the top left, the tabs under it ([`TABS`]), the list on the left
/// (headings and rows 68 high, the value and its place before both arrows), a thin scroll bar
/// right of it, the detail on the right under a centred heading ([`GAME_DETAIL`]), the keys at
/// the foot, right-aligned ([`foot`]). No buttons: what they do is in the keys at the foot.
pub(super) const GAME: Frame = Frame {
    panel: (0.0, 0.0, 1920.0, 1080.0),
    row: (33.0, 880.0),
    list_top: 173.0,
    list_bottom: 852.0,
    row_high: 68.0,
    heading_high: 66.0,
    heading_gap: 30.0,
    prev: (GAME_ARROW - 56.0, GAME_ARROW - 18.0),
    next: (GAME_ARROW - 18.0, GAME_ARROW + 22.0),
    bar: (899.0, 902.0),
    bar_hit: (889.0, 912.0),
    buttons: (0.0, 0.0, 0.0, 0.0),
    button_gap: 0.0,
    ask_buttons: [(660.0, 590.0, 1260.0, 658.0), (660.0, 658.0, 1260.0, 726.0)],
};

/// The game skin's arrow `›`'s middle; `‹` is 37 before it.
pub(super) const GAME_ARROW: f32 = 843.0;
/// Where the game skin's row's place ("2 / 5") ends, before the arrows.
pub(super) const GAME_PLACE_END: f32 = 768.0;
/// The game skin's detail: left, top, right; its heading is centred between left and right.
pub(super) const GAME_DETAIL: (f32, f32, f32) = (960.0, 173.0, 1884.0);
/// The game skin's page count ("1 / 9") under the list, and the line of the legend or the note.
pub(super) const GAME_COUNT_MID: f32 = 884.0;
pub(super) const GAME_NOTE_MID: f32 = 986.0;
/// The game skin's tabs: the room they slide in, their top and bottom, the room around a name,
/// the gap between two, how far their sides lean, and the fade where more is hidden.
pub(super) const TABS: (f32, f32) = (80.0, 1500.0);
pub(super) const TAB_Y: (f32, f32) = (77.0, 112.0);
/// The key that turns the tabs back, left of them: its middle.
pub(super) const TAB_KEY_LEFT: f32 = 48.0;
const TAB_PAD: f32 = 14.0;
const TAB_GAP: f32 = 8.0;
pub(super) const TAB_SLANT: f32 = 8.0;
pub(super) const TAB_FADE: f32 = 56.0;
/// A line of hints, right-aligned: its middle, the right end of the last hint, the left end none
/// may pass, the gap between a word and its keys and between two hints, how far above and below
/// its middle a hint takes the mouse, and how high a key's box is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FootLine {
    pub(super) y: f32,
    pub(super) right: f32,
    pub(super) left: f32,
    pub(super) word_gap: f32,
    pub(super) gap: f32,
    pub(super) half: f32,
    pub(super) key: f32,
}

/// The game skin's keys at the foot of the whole picture.
pub(super) const FOOT: FootLine = FootLine { y: 1037.0, right: 1884.0, left: 33.0, word_gap: 10.0, gap: 30.0, half: 20.0, key: 29.0 };
pub(super) const FOOT_Y: f32 = FOOT.y;

/// The game skin's hints at the foot, right-aligned from [`FOOT`]'s right end, each a word and
/// then its keys (`parts`: the word's and the keys' widths in reference pixels): each hint's box,
/// the word's left end and the keys' left end. Those that do not fit after its left end are left out
/// from the front (none: no box).
pub(super) fn foot(parts: &[(f32, f32)]) -> Vec<Option<(Rect, f32)>> {
    foot_in(&FOOT, parts)
}

/// [`foot`] on the line `line`.
pub(super) fn foot_in(line: &FootLine, parts: &[(f32, f32)]) -> Vec<Option<(Rect, f32)>> {
    let mut out = vec![None; parts.len()];
    let mut x = line.right;
    for (i, &(word, keys)) in parts.iter().enumerate().rev() {
        let gap = if word > 0.0 { line.word_gap } else { 0.0 };
        let need = word + gap + keys;
        if x - need < line.left {
            break;
        }
        let x0 = x - need;
        out[i] = Some(((x0 - 4.0, line.y - line.half, x + 4.0, line.y + line.half), x0 + word + gap));
        x = x0 - line.gap;
    }
    out
}

/// The game skin's small panel at the top left (`super::view::View::compact`), as the game's
/// own quick menus are: a title bar, a strip with the page's name and the row's place, the rows
/// (46 high, ten at most, the value between its arrows at the right), then the description and
/// a line of keys under them; the game is seen around it. Where its list ends depends on its
/// rows ([`compact_panel`]).
pub(super) const COMPACT: Frame = Frame {
    panel: (COMPACT_X.0, COMPACT_TOP, COMPACT_X.1, COMPACT_LIST_TOP + 460.0),
    row: (COMPACT_X.0, COMPACT_X.1 - 12.0),
    list_top: COMPACT_LIST_TOP,
    list_bottom: COMPACT_LIST_TOP + 460.0,
    row_high: 46.0,
    heading_high: 40.0,
    heading_gap: 0.0,
    prev: (COMPACT_PREV - 14.0, COMPACT_PREV + 14.0),
    next: (COMPACT_NEXT - 14.0, COMPACT_NEXT + 14.0),
    bar: (COMPACT_X.1 - 7.0, COMPACT_X.1 - 4.0),
    bar_hit: (COMPACT_X.1 - 12.0, COMPACT_X.1),
    buttons: (0.0, 0.0, 0.0, 0.0),
    button_gap: 0.0,
    ask_buttons: [(0.0, 0.0, 0.0, 0.0); 2],
};
/// The compact panel's left and right, its top, where its title bar ends and its list begins.
pub(super) const COMPACT_X: (f32, f32) = (48.0, 568.0);
pub(super) const COMPACT_TOP: f32 = 48.0;
pub(super) const COMPACT_TITLE_END: f32 = 112.0;
pub(super) const COMPACT_LIST_TOP: f32 = 146.0;
/// The middles of a compact row's arrows `‹` and `›`; its value is centred between them.
pub(super) const COMPACT_PREV: f32 = 374.0;
pub(super) const COMPACT_NEXT: f32 = 540.0;
/// The compact panel's line of keys: its height, and the line itself with its middle at 0 (the
/// panel's plan puts it).
pub(super) const COMPACT_FOOT_HIGH: f32 = 40.0;
pub(super) const COMPACT_FOOT: FootLine =
    FootLine { y: 0.0, right: COMPACT_X.1 - 12.0, left: COMPACT_X.0 + 12.0, word_gap: 7.0, gap: 18.0, half: 18.0, key: 22.0 };

/// Where the compact panel's list ends, its lines ending at `end` (before scrolling): no further
/// than the list's room.
pub(super) fn compact_list_end(end: f32) -> f32 {
    end.clamp(COMPACT.list_top, COMPACT.list_bottom)
}

/// The compact panel's box, its parts under the list (the description, the keys) ending at
/// `bottom`.
pub(super) fn compact_panel(bottom: f32) -> Rect {
    (COMPACT_X.0, COMPACT_TOP, COMPACT_X.1, bottom)
}

impl Frame {
    pub(super) fn of(skin: Skin) -> &'static Frame {
        match skin {
            Skin::Launcher => &LAUNCHER,
            Skin::Game => &GAME,
        }
    }
}

/// The game skin's tabs as they lie: each one's extent across, and whether more is hidden past
/// the room's left or right end.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Strip {
    pub(super) tabs: Vec<(f32, f32)>,
    pub(super) hidden_left: bool,
    pub(super) hidden_right: bool,
    /// Where the last tab ends (or the room does), for the key after them.
    pub(super) end: f32,
}

/// The game skin's tabs, each as wide as its name (`names`: the names' widths in reference
/// pixels), in a strip that slides so that the tab `shown` is in sight (with the fade after it
/// where more follows).
pub(super) fn strip(names: &[f32], shown: usize) -> Strip {
    let widths: Vec<f32> = names.iter().map(|w| w + 2.0 * TAB_PAD).collect();
    let mut starts = Vec::with_capacity(widths.len());
    let mut x = 0.0;
    for w in &widths {
        starts.push(x);
        x += w + TAB_GAP;
    }
    let long = (x - TAB_GAP).max(0.0);
    let room = TABS.1 - TABS.0;
    let shown = shown.min(widths.len().saturating_sub(1));
    let shown_end = starts.get(shown).map_or(0.0, |s| s + widths[shown]) + if shown + 1 < widths.len() { TAB_FADE } else { 0.0 };
    let shift = (shown_end - room).max(0.0).min((long - room).max(0.0));
    Strip {
        tabs: starts.iter().zip(&widths).map(|(s, w)| (TABS.0 + s - shift, TABS.0 + s - shift + w)).collect(),
        hidden_left: shift > 0.5,
        hidden_right: long - shift > room + 0.5,
        end: TABS.0 + long.min(room),
    }
}

/// The boxes of the tabs of `strip` the mouse can take: those in the room, cut to it.
pub(super) fn tab_boxes(strip: &Strip) -> Vec<Rect> {
    strip.tabs.iter().map(|&(x0, x1)| (x0.max(TABS.0), TAB_Y.0, x1.min(TABS.1), TAB_Y.1)).collect()
}

/// The reference's measures scaled into a picture: `k` reference pixels to one, and the 16:9
/// area's corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Geo {
    pub(super) k: f32,
    pub(super) ox: f32,
    pub(super) oy: f32,
    /// The text's own scale (`super::TEXTS`).
    pub(super) text: f32,
}

impl Geo {
    /// The reference in a picture `w` x `h`.
    pub(super) fn new(w: u32, h: u32, text: f32) -> Geo {
        let k = (w as f32 / 1920.0).min(h as f32 / 1080.0);
        Geo { k, ox: (w as f32 - 1920.0 * k) / 2.0, oy: (h as f32 - 1080.0 * k) / 2.0, text }
    }
    pub(super) fn x(&self, v: f32) -> f32 {
        self.ox + v * self.k
    }
    pub(super) fn y(&self, v: f32) -> f32 {
        self.oy + v * self.k
    }
    pub(super) fn s(&self, v: f32) -> f32 {
        v * self.k
    }
    /// A font of `v` reference pixels, at the text's scale.
    pub(super) fn font(&self, face: &'static str, v: f32, weight: i32) -> Font {
        (face, (v * self.k * self.text).round().max(8.0) as u32, weight)
    }
    /// The reference point at the picture's pixel `(x, y)`.
    pub(super) fn to_reference(&self, (x, y): (f32, f32)) -> (f32, f32) {
        if self.k <= 0.0 {
            return (-1.0, -1.0);
        }
        ((x - self.ox) / self.k, (y - self.oy) / self.k)
    }
}

/// Category `i`'s box in the launcher skin's column.
pub(super) fn category_box(i: usize) -> (f32, f32, f32, f32) {
    let y0 = CATEGORY_TOP + i as f32 * CATEGORY_HIGH;
    (CATEGORIES.0, y0, CATEGORIES.1, y0 + CATEGORY_HIGH - 6.0)
}

/// Button `i` of `n` under the list.
pub(super) fn button_box(f: &Frame, i: usize, n: usize) -> (f32, f32, f32, f32) {
    let n = n.max(1) as f32;
    let each = (f.buttons.2 - f.buttons.0 - f.button_gap * (n - 1.0)) / n;
    let x0 = f.buttons.0 + i as f32 * (each + f.button_gap);
    (x0, f.buttons.1, x0 + each, f.buttons.3)
}

/// The reset question's button `i` (0 yes, 1 no).
pub(super) fn ask_button_box(f: &Frame, i: usize) -> (f32, f32, f32, f32) {
    f.ask_buttons[i.min(1)]
}

/// Each line's extent down the list before scrolling (a heading after the first has a gap
/// above it), and where the lines end. `headings[i]`: line `i` is a section's heading.
pub(super) fn spans(f: &Frame, headings: &[bool]) -> (Vec<(f32, f32)>, f32) {
    let mut ys = Vec::with_capacity(headings.len());
    let mut y = f.list_top;
    for (i, &heading) in headings.iter().enumerate() {
        let high = if heading {
            if i > 0 {
                y += f.heading_gap;
            }
            f.heading_high
        } else {
            f.row_high
        };
        ys.push((y, y + high));
        y += high;
    }
    (ys, y)
}

/// How far the list scrolls at most, for lines ending at `end`.
pub(super) fn max_scroll(f: &Frame, end: f32) -> f32 {
    (end - f.list_bottom).max(0.0)
}

/// How far the list is scrolled: where the wheel or the bar put it (`wanted`), else so that the
/// row picked is in sight with its heading where it has one just before it, else (the cursor on
/// the buttons) to the list's end.
pub(super) fn scroll(f: &Frame, headings: &[bool], ys: &[(f32, f32)], end: f32, picked: Option<usize>, wanted: Option<f32>) -> f32 {
    let mut scroll: f32 = 0.0;
    if let Some(wanted) = wanted {
        scroll = wanted;
    } else if let Some(at) = picked
        && let Some(&(_, bottom)) = ys.get(at)
    {
        let first = if at > 0 && headings[at - 1] { at - 1 } else { at };
        if bottom > f.list_bottom {
            scroll = bottom - f.list_bottom;
        }
        if ys[first].0 - scroll < f.list_top {
            scroll = ys[first].0 - f.list_top;
        }
    } else if picked.is_none() {
        scroll = end - f.list_bottom;
    }
    scroll.clamp(0.0, max_scroll(f, end))
}

/// Whether line `i` is drawn at `scroll`: wholly inside the list, and a heading not left at
/// the foot without its first row.
pub(super) fn drawn(f: &Frame, ys: &[(f32, f32)], headings: &[bool], i: usize, scroll: f32) -> bool {
    let Some(&(y0, y1)) = ys.get(i) else { return false };
    if y0 - scroll < f.list_top - 0.5 || y1 - scroll > f.list_bottom + 0.5 {
        return false;
    }
    !(headings[i] && ys.get(i + 1).is_some_and(|&(_, next)| next - scroll > f.list_bottom + 0.5))
}

/// The scroll bar where the lines (ending at `end`) are more than the list shows: its track's
/// and its thumb's extent down.
pub(super) fn bar(f: &Frame, end: f32, scroll: f32) -> Option<((f32, f32), (f32, f32))> {
    let total = end - f.list_top;
    let shown = f.list_bottom - f.list_top;
    if total <= shown + 0.5 {
        return None;
    }
    let t0 = f.list_top + shown * (scroll / total);
    let t1 = (t0 + shown * (shown / total)).min(f.list_bottom);
    Some(((f.list_top, f.list_bottom), (t0, t1)))
}

/// The scroll that puts the bar's thumb's top at `top`, for lines ending at `end`.
pub(super) fn scroll_for_thumb(f: &Frame, end: f32, top: f32) -> f32 {
    let total = end - f.list_top;
    let shown = f.list_bottom - f.list_top;
    ((top - f.list_top) / shown * total).clamp(0.0, max_scroll(f, end))
}

/// What the mouse needs of the picture: its lines, the scroll, the categories and buttons.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Shape {
    pub(super) skin: Skin,
    /// Per line of the list: a heading.
    pub(super) headings: Vec<bool>,
    /// Per line: a row with arrows (its value is stepped here).
    pub(super) arrows: Vec<bool>,
    /// The line of the row picked; none while the cursor is on the buttons.
    pub(super) picked: Option<usize>,
    /// Where the wheel or the bar scrolled the list.
    pub(super) scroll: Option<f32>,
    /// Each category's box, where the picture draws it.
    pub(super) categories: Vec<Rect>,
    pub(super) buttons: usize,
    /// Each hint's box at the game skin's foot, where the picture draws it (none: left out).
    pub(super) hints: Vec<Option<Rect>>,
    /// The reset question is asked.
    pub(super) ask: bool,
    /// The game skin's small panel at the top left ([`COMPACT`]).
    pub(super) compact: bool,
    /// The menu's own area where it is not the frame's (the compact panel, as long as its rows).
    pub(super) panel: Option<Rect>,
}

impl Shape {
    pub(super) fn frame(&self) -> &'static Frame {
        if self.compact && self.skin == Skin::Game { &COMPACT } else { Frame::of(self.skin) }
    }

    /// The list's lines' extents, where they end, and the scroll now.
    pub(super) fn list(&self) -> (Vec<(f32, f32)>, f32, f32) {
        let f = self.frame();
        let (ys, end) = spans(f, &self.headings);
        let scroll = scroll(f, &self.headings, &ys, end, self.picked, self.scroll);
        (ys, end, scroll)
    }
}

/// What is at a reference point.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Hit {
    /// Outside the panel.
    Outside,
    /// In the panel, on nothing that acts.
    Panel,
    Category(usize),
    /// A row of the list, by its line.
    Line(usize),
    /// A row's arrow `‹`, by its line.
    Prev(usize),
    /// A row's arrow `›`, by its line.
    Next(usize),
    /// The scroll bar's track, off its thumb.
    Bar,
    /// The scroll bar's thumb.
    Thumb,
    Button(usize),
    /// A hint at the game skin's foot: clicked, it does what its key does.
    Hint(usize),
    /// The reset question's yes and no.
    Yes,
    No,
}

fn inside((x, y): (f32, f32), (x0, y0, x1, y1): (f32, f32, f32, f32)) -> bool {
    x >= x0 && x < x1 && y >= y0 && y < y1
}

/// What is at reference point `at` of the picture `shape` describes.
pub(super) fn hit(shape: &Shape, at: (f32, f32)) -> Hit {
    let f = shape.frame();
    if !inside(at, shape.panel.unwrap_or(f.panel)) {
        return Hit::Outside;
    }
    if let Some(i) = shape.hints.iter().position(|b| b.is_some_and(|b| inside(at, b))) {
        return Hit::Hint(i);
    }
    if shape.ask {
        return if inside(at, ask_button_box(f, 0)) {
            Hit::Yes
        } else if inside(at, ask_button_box(f, 1)) {
            Hit::No
        } else {
            Hit::Panel
        };
    }
    if let Some(i) = shape.categories.iter().position(|&b| inside(at, b)) {
        return Hit::Category(i);
    }
    if let Some(i) = (0..shape.buttons).find(|&i| inside(at, button_box(f, i, shape.buttons))) {
        return Hit::Button(i);
    }
    let (ys, end, scroll) = shape.list();
    let (x, y) = at;
    if let Some((_, (t0, t1))) = bar(f, end, scroll)
        && inside(at, (f.bar_hit.0, f.list_top, f.bar_hit.1, f.list_bottom))
    {
        return if y >= t0 && y < t1 { Hit::Thumb } else { Hit::Bar };
    }
    if x < f.row.0 || x >= f.row.1 || y < f.list_top || y >= f.list_bottom {
        return Hit::Panel;
    }
    for (i, &(y0, y1)) in ys.iter().enumerate() {
        if shape.headings[i] || !drawn(f, &ys, &shape.headings, i, scroll) || y < y0 - scroll || y >= y1 - scroll {
            continue;
        }
        if shape.arrows.get(i).copied().unwrap_or(false) {
            if x >= f.prev.0 && x < f.prev.1 {
                return Hit::Prev(i);
            }
            if x >= f.next.0 && x < f.next.1 {
                return Hit::Next(i);
            }
        }
        return Hit::Line(i);
    }
    Hit::Panel
}

/// Where a click on the bar's track or a drag of its thumb puts the scroll: the thumb's top at
/// `y` less `grab` (how far down the thumb it was taken).
pub(super) fn dragged(shape: &Shape, y: f32, grab: f32) -> Option<f32> {
    let f = shape.frame();
    let (_, end, _) = shape.list();
    bar(f, end, 0.0)?;
    Some(scroll_for_thumb(f, end, y - grab))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two sections: a heading, rows, a heading, rows; arrows on every row.
    fn shape(rows: usize) -> Shape {
        let mut headings = vec![true];
        headings.extend(std::iter::repeat_n(false, rows));
        headings.push(true);
        headings.extend(std::iter::repeat_n(false, rows));
        let arrows = headings.iter().map(|h| !h).collect();
        let categories = (0..7).map(category_box).collect();
        Shape { skin: Skin::Launcher, headings, arrows, picked: Some(1), categories, buttons: 4, ..Shape::default() }
    }

    fn mid((x0, y0, x1, y1): (f32, f32, f32, f32)) -> (f32, f32) {
        ((x0 + x1) / 2.0, (y0 + y1) / 2.0)
    }

    /// The reference is the picture's middle 16:9 area at any size; a point goes there and back.
    #[test]
    fn the_reference_fits_any_picture() {
        for (w, h) in [(1920, 1080), (1280, 720), (3840, 2160), (2560, 1080), (1280, 1024), (800, 600)] {
            let g = Geo::new(w, h, 1.0);
            assert!(g.x(1920.0) <= w as f32 + 0.01 && g.y(1080.0) <= h as f32 + 0.01, "{w}x{h}");
            assert!(g.ox >= -0.01 && g.oy >= -0.01);
            for p in [(0.0, 0.0), (960.0, 540.0), (1730.0, 900.0)] {
                let back = g.to_reference((g.x(p.0), g.y(p.1)));
                assert!((back.0 - p.0).abs() < 0.01 && (back.1 - p.1).abs() < 0.01, "{w}x{h} {p:?}");
            }
        }
        // Wider than 16:9: bars at the sides; taller: above and below.
        assert!(Geo::new(2560, 1080, 1.0).ox > 0.0);
        assert!(Geo::new(1280, 1024, 1.0).oy > 0.0);
    }

    #[test]
    fn categories_buttons_and_outside() {
        let s = shape(4);
        assert_eq!(hit(&s, (10.0, 10.0)), Hit::Outside);
        assert_eq!(hit(&s, (1800.0, 540.0)), Hit::Outside);
        for i in 0..7 {
            assert_eq!(hit(&s, mid(category_box(i))), Hit::Category(i));
        }
        // Below the last category: nothing.
        assert_eq!(hit(&s, mid(category_box(7))), Hit::Panel);
        for n in [3, 4] {
            let s = Shape { buttons: n, ..shape(4) };
            for i in 0..n {
                assert_eq!(hit(&s, mid(button_box(&LAUNCHER, i, n))), Hit::Button(i));
            }
            // The gap between two buttons is none of them.
            let gap = (button_box(&LAUNCHER, 0, n).2 + BUTTON_GAP / 2.0, 900.0);
            assert_eq!(hit(&s, gap), Hit::Panel);
        }
        // The title and the detail act on nothing.
        assert_eq!(hit(&s, (900.0, TITLE_MID)), Hit::Panel);
        assert_eq!(hit(&s, mid(DETAIL)), Hit::Panel);
    }

    #[test]
    fn rows_and_their_arrows() {
        let s = shape(4);
        let (ys, _, scroll) = s.list();
        assert_eq!(scroll, 0.0);
        let y = |i: usize| (ys[i].0 + ys[i].1) / 2.0;
        // A heading is not a row.
        assert_eq!(hit(&s, (700.0, y(0))), Hit::Panel);
        assert_eq!(hit(&s, (700.0, y(1))), Hit::Line(1));
        assert_eq!(hit(&s, (VALUE_COLUMN.0 + ARROW / 2.0, y(2))), Hit::Prev(2));
        assert_eq!(hit(&s, (VALUE_COLUMN.1 - ARROW / 2.0, y(2))), Hit::Next(2));
        // Between the arrows: the row.
        assert_eq!(hit(&s, ((VALUE_COLUMN.0 + VALUE_COLUMN.1) / 2.0, y(2))), Hit::Line(2));
        // A row without arrows is the row all across.
        let mut plain = s.clone();
        plain.arrows[3] = false;
        assert_eq!(hit(&plain, (VALUE_COLUMN.1 - ARROW / 2.0, y(3))), Hit::Line(3));
        // The second section, after its gap.
        assert_eq!(hit(&s, (700.0, y(7))), Hit::Line(7));
        assert!(ys[6].0 >= ys[4].1 + HEADING_GAP);
    }

    /// Scrolled, a row is hit where it is drawn; one scrolled out of the list is not hit.
    #[test]
    fn a_scrolled_list_is_hit_where_drawn() {
        let mut s = shape(12);
        let (ys, end, _) = s.list();
        assert!(end > LIST_BOTTOM, "the list scrolls");
        s.scroll = Some(ROW_HIGH * 3.0);
        let (_, _, scroll) = s.list();
        assert_eq!(scroll, ROW_HIGH * 3.0);
        // Line 5 is drawn 3 rows higher.
        let y5 = (ys[5].0 + ys[5].1) / 2.0 - scroll;
        assert_eq!(hit(&s, (700.0, y5)), Hit::Line(5));
        // Line 1 is above the list now: where it was, another row is.
        let y1 = (ys[1].0 + ys[1].1) / 2.0;
        assert_ne!(hit(&s, (700.0, y1)), Hit::Line(1));
        // Too far: held at the end.
        s.scroll = Some(1.0e6);
        assert_eq!(s.list().2, max_scroll(&LAUNCHER, end));
        s.scroll = Some(-50.0);
        assert_eq!(s.list().2, 0.0);
        // Not scrolled by hand: the row picked is in sight.
        s.scroll = None;
        s.picked = Some(s.headings.len() - 1);
        let (ys, _, scroll) = s.list();
        let last = s.headings.len() - 1;
        assert!(ys[last].1 - scroll <= LIST_BOTTOM + 0.5);
        assert!(drawn(&LAUNCHER, &ys, &s.headings, last, scroll));
    }

    /// The bar's thumb and track are hit where they are drawn, and dragging the thumb follows
    /// the pointer down to the list's end.
    #[test]
    fn the_scroll_bar() {
        let mut s = shape(12);
        s.scroll = Some(0.0);
        let (_, end, scroll) = s.list();
        let ((top, bottom), (t0, t1)) = bar(&LAUNCHER, end, scroll).expect("a bar");
        assert_eq!((top, bottom), (LIST_TOP, LIST_BOTTOM));
        let x = (BAR.0 + BAR.1) / 2.0;
        assert_eq!(hit(&s, (x, (t0 + t1) / 2.0)), Hit::Thumb);
        assert_eq!(hit(&s, (x, LIST_BOTTOM - 2.0)), Hit::Bar);
        // The thumb taken at its middle and moved down by its length: one screen further.
        let grab = (t1 - t0) / 2.0;
        let moved = dragged(&s, (t0 + t1) / 2.0 + (t1 - t0), grab).unwrap();
        assert!((moved - (LIST_BOTTOM - LIST_TOP)).abs() < 1.0, "{moved}");
        assert_eq!(dragged(&s, LIST_BOTTOM + 500.0, grab), Some(max_scroll(&LAUNCHER, end)));
        assert_eq!(dragged(&s, 0.0, grab), Some(0.0));
        // A list that fits has no bar.
        let short = shape(2);
        let (_, end, scroll) = short.list();
        assert!(bar(&LAUNCHER, end, scroll).is_none());
        assert_eq!(hit(&short, (x, 300.0)), Hit::Panel);
        assert_eq!(dragged(&short, 300.0, 0.0), None);
    }

    #[test]
    fn the_reset_question_takes_only_yes_and_no() {
        let s = Shape { ask: true, ..shape(4) };
        assert_eq!(hit(&s, mid(ask_button_box(&LAUNCHER, 0))), Hit::Yes);
        assert_eq!(hit(&s, mid(ask_button_box(&LAUNCHER, 1))), Hit::No);
        assert_eq!(hit(&s, mid(category_box(0))), Hit::Panel);
        assert_eq!(hit(&s, mid(button_box(&LAUNCHER, 0, 4))), Hit::Panel);
        assert_eq!(hit(&s, (10.0, 10.0)), Hit::Outside);
    }

    /// Hints at the foot as wide as these words and keys.
    const PARTS: [(f32, f32); 5] = [(260.0, 50.0), (220.0, 29.0), (120.0, 29.0), (140.0, 29.0), (110.0, 34.0)];

    /// The game skin's shape: its tabs where `strip` lays them, rows and arrows where the game
    /// skin draws them, the hints of [`PARTS`] at the foot.
    fn game_shape(rows: usize, tab: usize) -> Shape {
        let names = [120.0, 300.0, 90.0, 110.0, 140.0, 100.0, 130.0];
        let hints = foot(&PARTS).into_iter().map(|h| h.map(|(b, _)| b)).collect();
        Shape { skin: Skin::Game, categories: tab_boxes(&strip(&names, tab)), buttons: 0, hints, ..shape(rows) }
    }

    /// In the game skin the whole picture is the menu, the tabs are along the top, the arrows
    /// right of the value, and the hints at the foot do what their keys do.
    #[test]
    fn the_game_skin_is_hit_where_it_draws() {
        let s = game_shape(4, 0);
        assert_eq!(s.frame(), &GAME);
        assert_eq!(hit(&s, (10.0, 10.0)), Hit::Panel, "no outside: the whole picture is the menu");
        assert_eq!(hit(&s, (-5.0, 500.0)), Hit::Outside, "the bars beside a 16:9 area are");
        for (i, b) in s.categories.iter().enumerate().filter(|(_, b)| b.2 > b.0) {
            assert_eq!(hit(&s, mid(*b)), Hit::Category(i));
        }
        let (ys, _, _) = s.list();
        let y = |i: usize| (ys[i].0 + ys[i].1) / 2.0;
        assert_eq!(hit(&s, (400.0, y(0))), Hit::Panel, "a heading");
        assert_eq!(hit(&s, (400.0, y(1))), Hit::Line(1));
        assert_eq!(hit(&s, (GAME_ARROW - 37.0, y(2))), Hit::Prev(2));
        assert_eq!(hit(&s, (GAME_ARROW, y(2))), Hit::Next(2));
        assert_eq!(hit(&s, (GAME_PLACE_END - 40.0, y(2))), Hit::Line(2), "the value is the row's");
        // The detail on the right acts on nothing; there are no buttons.
        assert_eq!(hit(&s, (1500.0, 500.0)), Hit::Panel);
        assert_eq!(hit(&s, mid(LAUNCHER.buttons)), Hit::Panel);
        // Each hint at the foot, right-aligned, the last ending at the right; the gap between two
        // is none of them.
        let boxes = foot(&PARTS);
        assert!(boxes.iter().all(Option::is_some), "five short hints fit");
        for (i, b) in boxes.iter().enumerate() {
            let (b, keys) = b.unwrap();
            assert_eq!(hit(&s, mid(b)), Hit::Hint(i));
            assert_eq!(hit(&s, (keys + 5.0, FOOT_Y)), Hit::Hint(i), "its key");
        }
        assert!((boxes[4].unwrap().0.2 - 4.0 - FOOT.right).abs() < 0.01);
        let gap = (boxes[3].unwrap().0.2 + boxes[4].unwrap().0.0) / 2.0;
        assert_eq!(hit(&s, (gap, FOOT_Y)), Hit::Panel);
        let ask = Shape { ask: true, ..game_shape(4, 0) };
        assert_eq!(hit(&ask, mid(ask_button_box(&GAME, 0))), Hit::Yes);
        assert_eq!(hit(&ask, mid(ask_button_box(&GAME, 1))), Hit::No);
        assert_eq!(hit(&ask, mid(s.categories[0])), Hit::Panel);
        assert_eq!(hit(&ask, mid(boxes[4].unwrap().0)), Hit::Hint(4), "the keys at the foot answer too");
    }

    /// The compact panel at the top left: its rows, their arrows and its keys are hit where it
    /// draws them, the game around it is outside.
    #[test]
    fn the_compact_panel_is_hit_where_it_draws() {
        // A heading and eight rows, arrows on every other.
        let mut headings = vec![true];
        headings.extend([false; 8]);
        let arrows: Vec<bool> = headings.iter().enumerate().map(|(i, h)| !h && i % 2 == 1).collect();
        let (ys, end) = spans(&COMPACT, &headings);
        let bottom = compact_list_end(end) + 60.0 + COMPACT_FOOT_HIGH;
        let line = FootLine { y: bottom - COMPACT_FOOT_HIGH / 2.0, ..COMPACT_FOOT };
        let boxes = foot_in(&line, &[(60.0, 22.0), (50.0, 22.0)]);
        let s = Shape {
            skin: Skin::Game,
            compact: true,
            panel: Some(compact_panel(bottom)),
            headings,
            arrows,
            picked: Some(1),
            hints: boxes.iter().map(|h| h.map(|(b, _)| b)).collect(),
            ..Shape::default()
        };
        assert_eq!(s.frame(), &COMPACT);
        let y = |i: usize| (ys[i].0 + ys[i].1) / 2.0;
        assert_eq!(hit(&s, (200.0, y(0))), Hit::Panel, "a heading");
        assert_eq!(hit(&s, (200.0, y(1))), Hit::Line(1));
        assert_eq!(hit(&s, (COMPACT_PREV, y(1))), Hit::Prev(1));
        assert_eq!(hit(&s, (COMPACT_NEXT, y(1))), Hit::Next(1));
        assert_eq!(hit(&s, (COMPACT_PREV, y(2))), Hit::Line(2), "a row without arrows is the row all across");
        assert_eq!(hit(&s, (200.0, y(8))), Hit::Line(8));
        assert_eq!(hit(&s, (200.0, 80.0)), Hit::Panel, "the title bar");
        for (i, b) in boxes.iter().enumerate() {
            assert_eq!(hit(&s, mid(b.unwrap().0)), Hit::Hint(i));
        }
        // The game around it.
        assert_eq!(hit(&s, (800.0, y(1))), Hit::Outside);
        assert_eq!(hit(&s, (200.0, bottom + 10.0)), Hit::Outside);
        assert_eq!(hit(&s, (20.0, 300.0)), Hit::Outside);
        // Many rows: they scroll in the panel's room, and the bar takes the mouse at its right.
        let mut many = s.clone();
        many.headings = vec![false; 30];
        many.arrows = vec![false; 30];
        many.panel = Some(compact_panel(COMPACT.list_bottom + 100.0));
        let (_, end, _) = many.list();
        assert!(compact_list_end(end) <= COMPACT.list_bottom);
        assert_eq!(hit(&many, ((COMPACT.bar.0 + COMPACT.bar.1) / 2.0, COMPACT.list_top + 5.0)), Hit::Thumb);
    }

    /// Hints that do not fit are left out from the front, the last ones kept.
    #[test]
    fn the_foot_leaves_out_what_does_not_fit() {
        let many = [(500.0, 40.0); 6];
        let boxes = foot(&many);
        assert!(boxes[0].is_none() && boxes[5].is_some());
        let kept: Vec<_> = boxes.iter().flatten().collect();
        assert!(kept.iter().all(|(b, _)| b.0 >= FOOT.left - 4.0));
        assert_eq!(boxes.iter().position(Option::is_some), Some(6 - kept.len()), "a run at the end");
    }

    /// The tabs slide so the tab shown is in sight; those past the room are not hit.
    #[test]
    fn the_tab_strip_keeps_the_tab_shown_in_sight() {
        let names = [300.0; 7];
        let first = strip(&names, 0);
        assert!(!first.hidden_left && first.hidden_right);
        assert_eq!(first.tabs[0].0, TABS.0);
        let last = strip(&names, 6);
        assert!(last.hidden_left && !last.hidden_right);
        let (x0, x1) = last.tabs[6];
        assert!(x0 >= TABS.0 && x1 <= TABS.1 + 0.01, "{x0}..{x1}");
        // Tab 0, slid out to the left, is no box the mouse can take.
        let boxes = tab_boxes(&last);
        assert!(boxes[0].2 <= boxes[0].0);
        let s = Shape { categories: boxes, ..game_shape(4, 6) };
        assert_eq!(hit(&s, mid(s.categories[6])), Hit::Category(6));
        // Few short tabs fit: nothing hidden, nothing slid.
        let few = strip(&[100.0, 100.0], 1);
        assert!(!few.hidden_left && !few.hidden_right);
        assert_eq!(few.tabs[0].0, TABS.0);
        assert!(few.end < TABS.1);
    }
}
