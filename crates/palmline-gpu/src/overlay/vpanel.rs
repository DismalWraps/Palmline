//! VIctory-RT's performance card, carried over as it was drawn there (the
//! user asked for that panel itself, not palmline's restyled): a small card in
//! the upper left corner of the picture, through which the picture is seen.
//!
//! What it answers, in this order: how fast (the rate, large and in the
//! colour of its pace, a frame's time, the rate of the slowest hundredth of
//! the last 600 frames, how even the last frames were, the last frames' times
//! as bars with a line at the title's 33.3 ms); what holds the frame (a word
//! at the top right: the title's own pace, the card, or the processor; then
//! the card's share of the frame, the processor with a bar for each logical
//! one, and the submitting thread's preparing against the title's 33.3 ms);
//! and whether memory is short (the card's, the system's). A line names the
//! card, the picture's size, draws and dropped draws, our memory; the last
//! one shows the key that opens the details (F9). The details, under it: the
//! slowest thousandth and the longest frame, what a frame copies and waits
//! for the card, the pipelines, and what the card's memory holds by the
//! layer's pools and how much each eats.
//!
//! Its words are written with the system's own text four times a second
//! ([`paint`], on a thread of its own); the frames' bars and the meters are
//! put on that for every frame ([`live`]), each bar a whole number of pixels
//! wide, so that the card moves with the picture. The picture goes to the
//! overlay's corner as a painted picture, mixed over the frame by its
//! transparency.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::core::w;

/// The card's size and its distance from the corner in its own units: a
/// picture 1200 high shows a unit as a pixel. The compact card's height;
/// the details add theirs.
const WIDE: f32 = 372.0;
const HIGH: f32 = 188.0;
/// The time at the bars' top, and the title's pace by default (its cap of
/// 30 a second).
const GRAPH_MS: f32 = 66.7;
const PACE_MS: f64 = 1000.0 / 30.0;

/// The pace the frames are held to, ms: the frame clock's interval
/// (`crate::frame::pace`, the frame-rate cap's), `None` uncapped.
fn cap_ms() -> Option<f64> {
    crate::frame::pace().map(|d| d.as_secs_f64() * 1e3)
}

/// The cap's word for a pace of `ms`.
fn cap_word(ms: f64) -> &'static str {
    match (1e3 / ms).round() as u32 {
        30 => "30 FPS CAP",
        40 => "40 FPS CAP",
        60 => "60 FPS CAP",
        120 => "120 FPS CAP",
        _ => "FPS CAP",
    }
}

/// Colours, as red, green, blue.
type Rgb = [u8; 3];
/// The card's ground (what is exactly this colour is seen through, [`THROUGH`]).
const GROUND: Rgb = [14, 16, 22];
const THROUGH: u8 = 150;
const TEXT: Rgb = [238, 241, 245];
const DIM: Rgb = [150, 158, 172];
const TROUGH: Rgb = [46, 52, 66];
const GOOD: Rgb = [84, 222, 128];
const FAIR: Rgb = [255, 186, 73];
const BAD: Rgb = [255, 92, 92];
const CORE: Rgb = [104, 184, 255];
/// The key's cap in the last line.
const KEY: Rgb = [255, 138, 192];

/// The card's units for a picture that high.
fn unit(height: u32) -> f32 {
    (height as f32 / 1200.0).clamp(0.8, 2.5)
}

/// A card's name without the maker's words every name has.
pub(super) fn plain(name: &str) -> String {
    let words: Vec<&str> = name
        .split_whitespace()
        .filter(|w| !matches!(w.to_ascii_uppercase().as_str(), "NVIDIA" | "AMD" | "INTEL(R)" | "GEFORCE" | "RADEON" | "GRAPHICS" | "(TM)"))
        .collect();
    let mut out = words.join(" ");
    out.truncate(out.char_indices().nth(22).map_or(out.len(), |c| c.0));
    out
}

/// The system's memory: in use and all of it.
fn system_memory() -> (u64, u64) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data, its length set; filled in by the call.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a valid out pointer.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return (0, 0);
    }
    (status.ullTotalPhys - status.ullAvailPhys, status.ullTotalPhys)
}

/// A colour for a share of something that should not be all used.
fn load(share: f64) -> Rgb {
    if share < 0.8 {
        GOOD
    } else if share < 0.95 {
        FAIR
    } else {
        BAD
    }
}

/// A colour for a frame's time, by the title's 30 a second.
fn pace(ms: f64) -> Rgb {
    if ms <= 35.0 {
        GOOD
    } else if ms <= 50.0 {
        FAIR
    } else {
        BAD
    }
}

/// What the card says besides the frames' times; painted four times a
/// second.
#[derive(Clone, Default)]
pub(super) struct Said {
    /// A frame's time over the last half second.
    pub ms: f64,
    /// The card's busy share of the frame, 0 to 1 (NaN before the first).
    pub card: f64,
    /// The submitting thread's preparing per frame, ms.
    pub submit: f64,
    pub draws: f64,
    pub dropped: f64,
    pub card_name: String,
    /// The card's memory: budget and in use.
    pub video: [u64; 2],
    /// Ours: private bytes.
    pub ours: u64,
    /// The slowest hundredth and thousandth of the last frames, and the
    /// longest, ms (0 before there are enough).
    pub low: f32,
    pub low_thousandth: f32,
    pub longest: f32,
    /// How even the last frames were: the mean difference between
    /// neighbouring frames' times and its 95th percentile, ms.
    pub even: Option<(f32, f32)>,
    /// The details: shown, what a frame copies (MB) and waits for the card
    /// (ms), the pipelines, the card's memory by pools (name, bytes, colour).
    pub details: bool,
    pub copied: f64,
    pub wait: f64,
    pub pipelines: u64,
    pub compiling: u64,
    /// While pipelines are queued or being made: those of the batch loaded
    /// from their blobs and those compiled (`crate::pipeline::batch_line`),
    /// and the line shorter for where it does not fit.
    pub batch: Option<[String; 2]>,
    pub pools: Vec<(String, u64, Rgb)>,
    /// The free space of the layer's heaps on the card.
    pub heaps_free: u64,
    /// What the layer holds in the PC's memory (its pools there).
    pub layer_pc: u64,
    /// The PC's memory shared with the card: budget and in use.
    pub shared: [u64; 2],
}

/// What holds the frame, in a word, and its colour.
fn held_by(said: &Said, cores: f64) -> (&'static str, Rgb) {
    if let Some(cap) = cap_ms()
        && said.ms <= cap * 1.03
    {
        (cap_word(cap), GOOD)
    } else if said.card >= 0.9 {
        ("GPU BOUND", FAIR)
    } else if cores >= 0.0 {
        ("CPU BOUND", FAIR)
    } else {
        ("", DIM)
    }
}

/// A device context of ours with a picture of 32 bits a pixel selected, and
/// the fonts.
struct Paper {
    dc: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    bits: *mut u8,
    size: (u32, u32),
    unit: f32,
    /// Large, middle, small.
    fonts: [HFONT; 3],
}

fn colour([r, g, b]: Rgb) -> COLORREF {
    COLORREF(u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16)
}

impl Paper {
    fn new(size: (u32, u32), unit: f32) -> Option<Paper> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.0 as i32,
                // (Top down.)
                biHeight: -(size.1 as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let font = |pixels: f32, weight: i32| {
            // SAFETY: plain creation; the name lives in the program.
            unsafe {
                CreateFontW(
                    -(pixels * unit).round() as i32,
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    ANTIALIASED_QUALITY,
                    0,
                    w!("Segoe UI"),
                )
            }
        };
        // SAFETY: plain creation of objects of ours; the bits' pointer is
        // filled in by the call and lives as long as the bitmap.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let mut bits = std::ptr::null_mut();
            let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            let before = SelectObject(dc, HGDIOBJ(bitmap.0));
            SetBkMode(dc, TRANSPARENT);
            Some(Paper {
                dc,
                bitmap,
                before,
                bits: bits.cast(),
                size,
                unit,
                fonts: [font(40.0, 700), font(16.0, 600), font(12.5, 600)],
            })
        }
    }

    /// A length of the card in pixels.
    fn px(&self, at: f32) -> i32 {
        (at * self.unit).round() as i32
    }

    fn rect(&self, x: f32, y: f32, w: f32, h: f32, of: Rgb) {
        let rect = RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + w).max(self.px(x) + 1),
            bottom: self.px(y + h).max(self.px(y) + 1),
        };
        // SAFETY: our context; the brush is let go right after.
        unsafe {
            let brush = CreateSolidBrush(colour(of));
            FillRect(self.dc, &rect, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
    }

    /// How wide `text` is in font `font`, in pixels.
    fn wide(&self, font: usize, text: &str) -> i32 {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE::default();
        // SAFETY: our context and font; room for the answer.
        unsafe {
            SelectObject(self.dc, HGDIOBJ(self.fonts[font].0));
            let _ = GetTextExtentPoint32W(self.dc, &text, &mut size);
        }
        size.cx
    }

    /// `text` with its left end at `x` (its right end, with `right`), its
    /// top at `y`; where it ends, in the card's units.
    fn text(&self, font: usize, x: f32, y: f32, text: &str, of: Rgb, right: bool) -> f32 {
        let wide = self.wide(font, text);
        let units: Vec<u16> = text.encode_utf16().collect();
        let left = if right { self.px(x) - wide } else { self.px(x) };
        // SAFETY: our context, the font selected by `wide`.
        unsafe {
            SetTextColor(self.dc, colour(of));
            let _ = TextOutW(self.dc, left, self.px(y), &units);
        }
        (left + wide) as f32 / self.unit
    }

    /// A bar of `share` of its length, on its trough.
    fn meter(&self, x: f32, y: f32, w: f32, h: f32, share: f64, of: Rgb) {
        self.rect(x, y, w, h, TROUGH);
        let part = (w * share.clamp(0.0, 1.0) as f32).max(0.0);
        if part * self.unit >= 0.5 {
            self.rect(x, y, part, h, of);
        }
    }

    /// The picture as red, green, blue and solidity: the ground seen
    /// through, the corners round.
    fn taken(&self) -> Vec<[u8; 4]> {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        // SAFETY: what was drawn is in the bits; they are `w * h` pixels of ours.
        let bgra = unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts(self.bits, w * h * 4)
        };
        let round = 10.0 * self.unit;
        let mut out = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let p = &bgra[(y * w + x) * 4..][..4];
                let rgb = [p[2], p[1], p[0]];
                let mut a = if rgb == GROUND { f32::from(THROUGH) } else { 255.0 };
                // How far into a corner's square, past its circle.
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let dx = (round - fx).max(fx - (w as f32 - round)).max(0.0);
                let dy = (round - fy).max(fy - (h as f32 - round)).max(0.0);
                let out_by = (dx * dx + dy * dy).sqrt() - round;
                a *= (0.5 - out_by).clamp(0.0, 1.0);
                out.push([rgb[0], rgb[1], rgb[2], a.round() as u8]);
            }
        }
        out
    }
}

impl Drop for Paper {
    fn drop(&mut self) {
        // SAFETY: objects of ours, selected out first.
        unsafe {
            SelectObject(self.dc, self.before);
            for font in self.fonts {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

/// The card as written ([`paint`]): its pixels, and where the meters of
/// every frame go ([`live`]).
pub(super) struct Written {
    /// The output height it was written for.
    pub height: u32,
    size: (u32, u32),
    unit: f32,
    pixels: Vec<[u8; 4]>,
    /// Where the meters begin and how long they are, in the card's units.
    bar: f32,
    bar_w: f32,
}

/// The frames' bars: their left end, top and height in the card's units.
const GRAPH: (f32, f32, f32) = (14.0, 52.0, 24.0);
/// The rows of the meters: the card's, the processors', the preparing thread's.
const ROWS: [f32; 3] = [90.0, 103.0, 124.0];
/// A row of the details, in the card's units.
const DETAIL_ROW: f32 = 15.0;

/// The details' rows: a rule, the lows, copies and waits, pipelines, and the
/// card's memory by pools (a row and a meter each).
fn details_high(said: &Said) -> f32 {
    if !said.details {
        return 0.0;
    }
    // The rule; four rows; VRAM's head, bar and a row with a meter for
    // each pool; RAM's head, bar and three rows.
    8.0 + 4.0 * DETAIL_ROW + 6.0 + (DETAIL_ROW + 12.0) + (said.pools.len() + 2) as f32 * (DETAIL_ROW + 5.0) + 6.0
        + (DETAIL_ROW + 12.0) + 3.0 * DETAIL_ROW + 8.0
}

/// The colours of the parts the memory bars show besides the pools.
const FREE_HEAPS: Rgb = [112, 132, 162];
const UNNAMED: Rgb = [84, 92, 110];
const OURS: Rgb = [255, 61, 154];
const OTHERS: Rgb = [138, 236, 255];

/// The card for an output `width` x `height` with everything on it that is
/// written: the words, the troughs, the memory, the details.
pub(super) fn paint(width: u32, height: u32, said: &Said, cores: &[f32]) -> Option<Written> {
    let unit = unit(height);
    let high = HIGH + details_high(said);
    let size = ((WIDE * unit).round() as u32, (high * unit).round() as u32);
    let paper = Paper::new(size, unit)?;
    let gb = |bytes: u64| bytes as f64 / (1u64 << 30) as f64;
    let ms = said.ms.max(0.001);
    let (wide, pad) = (WIDE, 14.0);
    paper.rect(0.0, 0.0, wide, high, GROUND);

    // How fast.
    let end = paper.text(0, pad, 2.0, &format!("{:.0}", 1e3 / ms), pace(ms), false);
    paper.text(2, end + 5.0, 12.0, "FPS", DIM, false);
    paper.text(1, end + 5.0, 25.0, &format!("{ms:.1} ms"), TEXT, false);
    let all = if cores.is_empty() { -1.0 } else { f64::from(cores.iter().sum::<f32>()) / cores.len() as f64 };
    let (word, of) = held_by(said, all);
    paper.text(2, wide - pad, 9.0, word, of, true);
    let low = said.low;
    paper.text(2, wide - pad, 23.0, &format!("1% low {:.0}", if low > 0.0 { 1e3 / low } else { 0.0 }), DIM, true);
    // How even the frames are: pairs of frames close together show as a
    // jitter near the frame's time, an even run as a few milliseconds.
    if let Some((jitter, p95)) = said.even {
        paper.text(2, wide - pad, 37.0, &format!("jitter {jitter:.0} ms  ·  p95 {p95:.0}"), DIM, true);
    }
    // The last frames' trough ([`live`] fills it).
    paper.rect(GRAPH.0, GRAPH.1, wide - 2.0 * pad, GRAPH.2, TROUGH);

    // What holds it.
    let labels = ["GPU", "CPU", "SUBMIT"];
    let bar = pad + labels.iter().map(|l| paper.wide(2, l)).max().unwrap_or(0) as f32 / unit + 8.0;
    let values = wide - pad - 92.0;
    let bar_w = (values - bar).max(40.0);
    let card = if said.card.is_nan() { 0.0 } else { said.card };
    paper.text(2, pad, 84.0, labels[0], DIM, false);
    paper.rect(bar, ROWS[0], bar_w, 6.0, TROUGH);
    paper.text(2, wide - pad, 84.0, &format!("{:.0}%  ·  {:.1} ms", card * 100.0, card * ms), TEXT, true);
    paper.text(2, pad, 101.0, labels[1], DIM, false);
    let each = bar_w / cores.len().max(1) as f32;
    for i in 0..cores.len() {
        paper.rect(bar + i as f32 * each, ROWS[1], (each - 1.5).max(1.0), 12.0, TROUGH);
    }
    paper.text(2, wide - pad, 101.0, &format!("{:.0}%", all.max(0.0) * 100.0), TEXT, true);
    paper.text(2, pad, 118.0, labels[2], DIM, false);
    paper.rect(bar, ROWS[2], bar_w, 6.0, TROUGH);
    paper.text(2, wide - pad, 118.0, &format!("{:.1} ms", said.submit), TEXT, true);

    // Whether memory is short: the card's, then the system's, each on half the card.
    let half = (wide - 2.0 * pad - 14.0) / 2.0;
    let memory = |x: f32, name: &str, used: u64, all: u64| {
        let share = gb(used) / gb(all).max(0.001);
        let value = format!("{:.1} / {:.0} GB", gb(used), gb(all));
        let end = paper.text(2, x, 136.0, name, DIM, false);
        let from = x + half - paper.wide(2, &value) as f32 / unit;
        paper.text(2, x + half, 136.0, &value, TEXT, true);
        if from - end > 22.0 {
            paper.meter(end + 7.0, 142.0, from - end - 14.0, 6.0, share, load(share));
        }
    };
    let system = system_memory();
    memory(pad, "VRAM", said.video[1], said.video[0]);
    memory(pad + half + 14.0, "RAM", system.0, system.1);

    let dropped = if said.dropped >= 0.5 { format!("  ·  {:.0} dropped", said.dropped) } else { String::new() };
    let ours = format!("{:.1} GB", gb(said.ours));
    let line = format!("{}  ·  {}×{}  ·  {:.0} draws{dropped}", said.card_name, width, height, said.draws);
    paper.text(2, pad, 154.0, &line, DIM, false);
    // (Our own memory where the line leaves room for it.)
    if (paper.wide(2, &line) + paper.wide(2, &ours)) as f32 / unit + 12.0 < wide - 2.0 * pad {
        paper.text(2, wide - pad, 154.0, &ours, DIM, true);
    }
    // The key that opens (or closes) the details, and pipelines being made.
    let end = paper.text(2, pad, 169.0, "F9", KEY, false);
    let end = paper.text(2, end + 6.0, 169.0, if said.details { "hide" } else { "details" }, DIM, false);
    // (Not "compiling n": most of a start's are loaded from their blobs.)
    if let Some([long, short]) = said.batch.as_ref().filter(|_| said.compiling > 0) {
        let room = wide - pad - end - 10.0;
        let batch = if paper.wide(2, long) as f32 / unit <= room { long } else { short };
        paper.text(2, wide - pad, 169.0, batch, FAIR, true);
    }

    // The details.
    if said.details {
        let mut y = HIGH + 2.0;
        paper.rect(pad, y, wide - 2.0 * pad, 1.0, TROUGH);
        y += 6.0;
        let row = |y: f32, name: &str, value: &str, of: Rgb| {
            paper.text(2, pad, y, name, DIM, false);
            paper.text(2, wide - pad, y, value, of, true);
        };
        let rate = |ms: f32| if ms > 0.0 { format!("{:.0} fps  ·  {ms:.1} ms", 1e3 / ms) } else { "-".to_owned() };
        row(y, "0.1% low", &rate(said.low_thousandth), if said.low_thousandth > 0.0 { pace(f64::from(said.low_thousandth)) } else { DIM });
        y += DETAIL_ROW;
        row(y, "longest", &rate(said.longest), DIM);
        y += DETAIL_ROW;
        row(y, "copied  ·  waits for GPU", &format!("{:.0} MB/frame  ·  {:.1} ms", said.copied, said.wait), TEXT);
        y += DETAIL_ROW;
        row(y, "pipelines", &format!("{}", said.pipelines), TEXT);
        y += DETAIL_ROW + 6.0;
        let size = |bytes: u64| if bytes >= 1 << 30 { format!("{:.1} GB", gb(bytes)) } else { format!("{} MB", bytes >> 20) };
        let inner = wide - 2.0 * pad;
        // A bar of parts laid side by side from the left, on a scale whose
        // whole width is `scale`, with a light mark at `mark`.
        let stacked = |y: f32, parts: &[(u64, Rgb)], scale: u64, mark: Option<u64>| {
            paper.rect(pad, y, inner, 7.0, TROUGH);
            let mut x = pad;
            for &(bytes, of) in parts {
                let w = inner * (bytes as f64 / scale.max(1) as f64) as f32;
                if w * unit >= 0.5 && x < pad + inner {
                    paper.rect(x, y, w.min(pad + inner - x), 7.0, of);
                }
                x += w;
            }
            if let Some(mark) = mark {
                let at = pad + inner * (mark as f64 / scale.max(1) as f64).min(1.0) as f32;
                paper.rect(at - 0.5, y - 2.0, 1.5, 11.0, TEXT);
            }
        };
        // The card's memory: what it holds by the layer's pools, the free
        // space of the layer's heaps and what no pool names, against the
        // budget (the mark); then a row and a meter for each.
        let (budget, used) = (said.video[0].max(1), said.video[1]);
        let named: u64 = said.pools.iter().map(|p| p.1).sum::<u64>() + said.heaps_free;
        let unnamed = used.saturating_sub(named);
        let scale = budget.max(used).max(named);
        paper.text(1, pad, y - 2.0, "VRAM", TEXT, false);
        paper.text(2, wide - pad, y, &format!("{} of {}  ·  {:.0}%", size(used), size(budget), used as f64 * 100.0 / budget as f64), load(used as f64 / budget as f64), true);
        y += DETAIL_ROW + 2.0;
        let mut parts: Vec<(u64, Rgb)> = said.pools.iter().map(|p| (p.1, p.2)).collect();
        parts.push((said.heaps_free, FREE_HEAPS));
        parts.push((unnamed, UNNAMED));
        stacked(y, &parts, scale, Some(budget));
        y += 12.0;
        let mut rows: Vec<(&str, u64, Rgb)> = said.pools.iter().map(|p| (p.0.as_str(), p.1, p.2)).collect();
        rows.push(("free in our heaps", said.heaps_free, FREE_HEAPS));
        rows.push(("not in a pool", unnamed, UNNAMED));
        for (name, bytes, of) in rows {
            paper.text(2, pad, y, name, if of == UNNAMED { DIM } else { of }, false);
            paper.text(2, wide - pad, y, &format!("{}  ·  {:.0}%", size(bytes), bytes as f64 * 100.0 / budget as f64), TEXT, true);
            paper.meter(pad, y + DETAIL_ROW - 1.0, inner, 3.0, bytes as f64 / scale as f64, of);
            y += DETAIL_ROW + 5.0;
        }
        y += 6.0;
        // The PC's memory: ours, the other programs', free; then what the
        // layer holds there and the memory shared with the card.
        let (sys_used, sys_all) = system_memory();
        let others = sys_used.saturating_sub(said.ours);
        paper.text(1, pad, y - 2.0, "RAM", TEXT, false);
        paper.text(2, wide - pad, y, &format!("{} of {}  ·  {:.0}%", size(sys_used), size(sys_all), sys_used as f64 * 100.0 / sys_all.max(1) as f64), load(sys_used as f64 / sys_all.max(1) as f64), true);
        y += DETAIL_ROW + 2.0;
        stacked(y, &[(said.ours, OURS), (others, OTHERS)], sys_all.max(1), None);
        y += 12.0;
        row(y, "Palmline", &size(said.ours), OURS);
        y += DETAIL_ROW;
        row(y, "graphics buffers in RAM", &size(said.layer_pc), TEXT);
        y += DETAIL_ROW;
        row(y, "shared with the card", &format!("{} of {}", size(said.shared[1]), size(said.shared[0])), TEXT);
    }
    Some(Written { height, size, unit, pixels: paper.taken(), bar, bar_w })
}

/// The written card with what every frame puts on it: the last frames'
/// times as bars, the newest at the right, a line at the title's pace, and the
/// meters. `times`: the last frames' milliseconds, the newest last.
pub(super) fn live(w: &Written, times: &VecDeque<f32>, said: &Said, cores: &[f32]) -> (u32, u32, Vec<[u8; 4]>) {
    let mut pixels = w.pixels.clone();
    let (wide, high) = (w.size.0 as i32, w.size.1 as i32);
    let px = |at: f32| (at * w.unit).round() as i32;
    let mut fill = |x0: i32, y0: i32, x1: i32, y1: i32, of: Rgb| {
        let (x0, x1) = (x0.clamp(0, wide), x1.clamp(0, wide));
        for y in y0.clamp(0, high)..y1.clamp(0, high) {
            for p in &mut pixels[(y * wide + x0) as usize..(y * wide + x1.max(x0)) as usize] {
                *p = [of[0], of[1], of[2], 255];
            }
        }
    };
    // The last frames: each bar a whole number of pixels wide, so that the row moves by
    // that much with every frame and no bar changes its width on the way.
    let (left, right) = (px(GRAPH.0), px(WIDE - GRAPH.0));
    let (top, bottom) = (px(GRAPH.1), px(GRAPH.1 + GRAPH.2));
    let step = px(2.0).max(1);
    let shown = times.len().min(((right - left) / step).max(0) as usize);
    for (k, &t) in times.iter().rev().take(shown).enumerate() {
        let tall = (((t / GRAPH_MS).min(1.0) * (bottom - top) as f32).round() as i32).max(1);
        let x1 = right - k as i32 * step;
        fill(x1 - step, bottom - tall, x1, bottom, pace(f64::from(t)));
    }
    let pace_ms = cap_ms().unwrap_or(PACE_MS);
    let line = bottom - (((pace_ms as f32 / GRAPH_MS).min(1.0)) * (bottom - top) as f32).round() as i32;
    fill(left, line, right, line + 1, DIM);

    // The meters, on their troughs.
    let mut meter = |y: f32, share: f64, of: Rgb| {
        let part = w.bar_w * share.clamp(0.0, 1.0) as f32;
        if part * w.unit >= 0.5 {
            fill(px(w.bar), px(y), px(w.bar + part).max(px(w.bar) + 1), px(y + 6.0).max(px(y) + 1), of);
        }
    };
    let card = if said.card.is_nan() { 0.0 } else { said.card };
    meter(ROWS[0], card, load(card));
    meter(ROWS[2], said.submit / pace_ms, pace(said.submit + 1.7));
    let each = w.bar_w / cores.len().max(1) as f32;
    for (i, &busy) in cores.iter().enumerate() {
        let x = w.bar + i as f32 * each;
        let tall = busy.clamp(0.0, 1.0) * 12.0;
        if tall * w.unit >= 0.5 {
            let (x0, y1) = (px(x), px(ROWS[1] + 12.0));
            fill(x0, px(ROWS[1] + 12.0 - tall).min(y1 - 1), px(x + (each - 1.5).max(1.0)).max(x0 + 1), y1, CORE);
        }
    }
    (w.size.0, w.size.1, pixels)
}

/// The painting thread: what to write next (the output's size, what is
/// said, the processors), and the latest card written.
struct Painting {
    ask: Mutex<Option<(u32, u32, Said, Vec<f32>)>>,
    ready: std::sync::Condvar,
    written: Mutex<Option<Arc<Written>>>,
}

fn painting() -> &'static Painting {
    static P: OnceLock<&'static Painting> = OnceLock::new();
    P.get_or_init(|| {
        let p: &'static Painting = Box::leak(Box::new(Painting {
            ask: Mutex::new(None),
            ready: std::sync::Condvar::new(),
            written: Mutex::new(None),
        }));
        let spawned = std::thread::Builder::new().name("perf card".into()).spawn(move || {
            loop {
                let (width, height, said, cores) = {
                    let mut ask = p.ask.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if let Some(a) = ask.take() {
                            break a;
                        }
                        ask = p.ready.wait(ask).unwrap_or_else(|e| e.into_inner());
                    }
                };
                if let Some(w) = paint(width, height, &said, &cores) {
                    *p.written.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(w));
                }
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "performance card: no thread to paint it");
        }
        p
    })
}

/// The output's size the card was last asked for (the painter learns it).
static OUTPUT: AtomicU32 = AtomicU32::new(0);
static OUTPUT_H: AtomicU32 = AtomicU32::new(0);

/// Asks for the card's words to be written anew (four times a second).
pub(super) fn ask(said: Said, cores: Vec<f32>) {
    let (w, h) = (OUTPUT.load(Ordering::Relaxed), OUTPUT_H.load(Ordering::Relaxed));
    if w == 0 || h == 0 {
        return;
    }
    let p = painting();
    *p.ask.lock().unwrap_or_else(|e| e.into_inner()) = Some((w, h, said, cores));
    p.ready.notify_one();
}

/// Shows the card for this frame: the latest written words with this
/// frame's bars and meters.
pub(super) fn show(times: VecDeque<f32>, said: Said, cores: Vec<f32>) {
    let written = painting().written.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let painter: super::Painter = Arc::new(move |width, height| {
        OUTPUT.store(width, Ordering::Relaxed);
        OUTPUT_H.store(height, Ordering::Relaxed);
        let w = written.as_ref().filter(|w| w.height == height)?;
        let (cw, ch, pixels) = live(w, &times, &said, &cores);
        (cw <= width && ch <= height).then_some((cw, ch, pixels))
    });
    super::show_painted_in_corner(painter);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(plain("NVIDIA GeForce RTX 5090"), "RTX 5090");
        assert_eq!(plain("AMD Radeon RX 7900 XTX"), "RX 7900 XTX");
        assert_eq!(plain("Intel(R) Arc(TM) B580 Graphics"), "Arc(TM) B580");
    }

    #[test]
    fn a_card_is_painted_with_and_without_details() {
        let mut said = Said { ms: 33.3, card: 0.5, submit: 4.0, card_name: "RTX 5090".into(), video: [32 << 30, 12 << 30], low: 36.0, ..Default::default() };
        let cores = vec![0.5; 16];
        let small = paint(3840, 2160, &said, &cores).expect("painted");
        said.details = true;
        said.pools = vec![("textures".into(), 4 << 30, [255, 146, 72]), ("geometry".into(), 1 << 30, [184, 124, 255])];
        let big = paint(3840, 2160, &said, &cores).expect("painted");
        assert!(big.size.1 > small.size.1);
        assert_eq!(small.size.0, big.size.0);
        let times: VecDeque<f32> = (0..200).map(|i| 30.0 + (i % 7) as f32).collect();
        let (w, h, px) = live(&big, &times, &said, &cores);
        assert_eq!(px.len(), (w * h) as usize);
        // The ground is seen through, the corner is round (clear).
        assert_eq!(px[0][3], 0);
        assert!(px.iter().any(|p| p[3] == THROUGH));
    }
}
