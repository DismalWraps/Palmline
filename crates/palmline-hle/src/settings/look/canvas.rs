//! The look's canvas: a DIB section painted on the processor, shapes into
//! its pixels and text with GDI, made into the RGBA picture the overlay
//! blends over the game (`palmline_gpu::overlay::show_painted`).

use std::collections::HashMap;
use std::ffi::c_void;

pub(super) use palmline_gpu::overlay::palette::Rgb;

/// The faces: Segoe UI, as Windows draws its own windows (and the launcher
/// its own), and a face with the Chinese letters.
pub(super) const HEAD_FACE: &str = "Segoe UI Semibold";
pub(super) const BODY_FACE: &str = "Segoe UI";
const CHINESE_FACE: &str = "Microsoft YaHei UI";

/// The game skin's faces: Bahnschrift's SemiBold Condensed for the title,
/// the tabs, the headings and the keys (narrow capitals, as the game's own
/// menus have), Bahnschrift at its normal width for the rows and the help (a
/// wide, plain geometric face, the nearest Windows has to the game's). Both
/// ship with Windows (Bahnschrift since Windows 10 1709); no face of the
/// game's is read.
pub(super) const GAME_HEAD_FACE: &str = "Bahnschrift SemiBold Condensed";
pub(super) const GAME_BODY_FACE: &str = "Bahnschrift";

/// The faces asked for in turn for `face`, the first one the system has
/// taken: an older Windows without Bahnschrift, or Wine, gets a narrow face
/// it has, else a plain one, never GDI's own stand-in.
fn candidates(face: &'static str) -> &'static [&'static str] {
    match face {
        GAME_HEAD_FACE => &[
            GAME_HEAD_FACE,
            "Bahnschrift Condensed",
            "Arial Narrow",
            "Roboto Condensed",
            "DejaVu Sans Condensed",
            "Liberation Sans Narrow",
            "Segoe UI Semibold",
            "Tahoma",
        ],
        GAME_BODY_FACE => &[GAME_BODY_FACE, "Segoe UI Variable Text", "Segoe UI", "DejaVu Sans", "Liberation Sans", "Tahoma"],
        _ => &[],
    }
}

/// Where a line of `face`'s text begins above its middle, in its heights: the
/// Bahnschrift's capitals sit higher in their cell than Segoe's.
fn rise(face: &str) -> f32 {
    if face == GAME_HEAD_FACE || face == GAME_BODY_FACE { 0.62 } else { 0.70 }
}

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels_per_meter: i32,
    y_pels_per_meter: i32,
    clr_used: u32,
    clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
}

#[repr(C)]
struct GdiSize {
    cx: i32,
    cy: i32,
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn CreateDIBSection(
        hdc: *mut c_void,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: *mut c_void,
        offset: u32,
    ) -> *mut c_void;
    fn SelectObject(hdc: *mut c_void, object: *mut c_void) -> *mut c_void;
    fn DeleteObject(object: *mut c_void) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strikeout: u32,
        charset: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch_and_family: u32,
        face: *const u16,
    ) -> *mut c_void;
    fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
    fn SetTextColor(hdc: *mut c_void, color: u32) -> u32;
    fn TextOutW(hdc: *mut c_void, x: i32, y: i32, text: *const u16, count: i32) -> i32;
    fn GetTextExtentPoint32W(hdc: *mut c_void, text: *const u16, count: i32, size: *mut GdiSize) -> i32;
    fn GetTextFaceW(hdc: *mut c_void, count: i32, face: *mut u16) -> i32;
    fn GdiFlush() -> i32;
}

const TRANSPARENT: i32 = 1;
const ANTIALIASED_QUALITY: u32 = 4;
const DEFAULT_CHARSET: u32 = 1;

/// A font: its face, its height in pixels and its weight.
pub(super) type Font = (&'static str, u32, i32);

/// A DIB section to paint on: shapes into its pixels, text with GDI as it
/// comes (GDI leaves the alpha byte of the pixels it touched at 0, which
/// [`Canvas::finish`] makes solid).
pub(super) struct Canvas {
    dc: *mut c_void,
    bitmap: *mut c_void,
    old: *mut c_void,
    bits: *mut u8,
    w: i32,
    h: i32,
    fonts: HashMap<Font, *mut c_void>,
    chinese: bool,
}

impl Canvas {
    pub(super) fn new(w: u32, h: u32, chinese: bool) -> Option<Canvas> {
        let info = BitmapInfo {
            header: BitmapInfoHeader {
                size: size_of::<BitmapInfoHeader>() as u32,
                width: w as i32,
                height: -(h as i32),
                planes: 1,
                bit_count: 32,
                compression: 0,
                size_image: 0,
                x_pels_per_meter: 0,
                y_pels_per_meter: 0,
                clr_used: 0,
                clr_important: 0,
            },
            colors: [0],
        };
        // SAFETY: a DC and a DIB section of our own, released in `drop`.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(dc, &info, 0, &mut bits, std::ptr::null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            SetBkMode(dc, TRANSPARENT);
            Some(Canvas { dc, bitmap, old, bits: bits.cast(), w: w as i32, h: h as i32, fonts: HashMap::new(), chinese })
        }
    }

    pub(super) fn px(&mut self) -> &mut [u8] {
        // SAFETY: the DIB section's pixels, 4 bytes each, ours while the canvas lives; GDI's
        // drawing so far is finished first.
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize)
        }
    }

    fn font(&mut self, (face, px, weight): Font) -> *mut c_void {
        let face = if self.chinese { CHINESE_FACE } else { face };
        if let Some(&f) = self.fonts.get(&(face, px, weight)) {
            return f;
        }
        let make = |name: &str| {
            let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
            // SAFETY: a font of our own, deleted in `drop` (or at once, when not taken).
            unsafe { CreateFontW(-(px as i32), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, 0, 0, ANTIALIASED_QUALITY, 0, name.as_ptr()) }
        };
        // The first of the face's candidates the system has; a face without a list is taken
        // as GDI gives it.
        let mut font = std::ptr::null_mut();
        for name in candidates(face) {
            let f = make(name);
            if f.is_null() {
                continue;
            }
            if self.face_of(f).eq_ignore_ascii_case(name) {
                font = f;
                break;
            }
            // SAFETY: the font just made, never selected.
            unsafe { DeleteObject(f) };
        }
        if font.is_null() {
            font = make(face);
        }
        self.fonts.insert((face, px, weight), font);
        font
    }

    /// The face GDI gives for `font`.
    fn face_of(&mut self, font: *mut c_void) -> String {
        let mut name = [0u16; 64];
        // SAFETY: our DC; the font is selected only for the question, the one before put back.
        unsafe {
            let old = SelectObject(self.dc, font);
            GetTextFaceW(self.dc, name.len() as i32, name.as_mut_ptr());
            SelectObject(self.dc, old);
        }
        let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        String::from_utf16_lossy(&name[..len])
    }

    pub(super) fn width(&mut self, text: &str, font: Font) -> f32 {
        let f = self.font(font);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut size = GdiSize { cx: 0, cy: 0 };
        // SAFETY: our DC and font; the text and size are ours.
        unsafe {
            SelectObject(self.dc, f);
            GetTextExtentPoint32W(self.dc, wide.as_ptr(), wide.len() as i32, &mut size);
        }
        size.cx as f32
    }

    /// Text at `x` with its middle at `mid`.
    pub(super) fn text(&mut self, x: f32, mid: f32, text: &str, font: Font, [r, g, b]: Rgb) {
        let f = self.font(font);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let top = mid - font.1 as f32 * rise(font.0);
        // SAFETY: our DC and font; the text is ours.
        unsafe {
            SelectObject(self.dc, f);
            SetTextColor(self.dc, u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16);
            TextOutW(self.dc, x.round() as i32, top.round() as i32, wide.as_ptr(), wide.len() as i32);
        }
    }

    pub(super) fn text_right(&mut self, right: f32, mid: f32, text: &str, font: Font, rgb: Rgb) {
        let w = self.width(text, font);
        self.text(right - w, mid, text, font, rgb);
    }

    /// `text` cut with "…" to fit `room`.
    pub(super) fn fitted(&mut self, text: &str, font: Font, room: f32) -> String {
        if self.width(text, font) <= room {
            return text.to_owned();
        }
        let chars: Vec<char> = text.chars().collect();
        for n in (0..chars.len()).rev() {
            let cut = chars[..n].iter().collect::<String>().trim_end().to_owned() + "…";
            if self.width(&cut, font) <= room {
                return cut;
            }
        }
        String::new()
    }

    /// `text` broken into lines no wider than `room`.
    pub(super) fn wrap(&mut self, text: &str, font: Font, room: f32) -> Vec<String> {
        let mut lines = Vec::new();
        let mut line = String::new();
        let cjk = text.chars().any(|c| palmline_core::i18n::char_width(c) > 1);
        let pieces: Vec<String> =
            if cjk { text.chars().map(String::from).collect() } else { text.split_whitespace().map(|w| format!("{w} ")).collect() };
        for p in pieces {
            let next = format!("{line}{p}");
            if !line.is_empty() && self.width(next.trim_end(), font) > room {
                lines.push(line.trim_end().to_owned());
                line = p;
            } else {
                line = next;
            }
        }
        if !line.trim().is_empty() {
            lines.push(line.trim_end().to_owned());
        }
        lines
    }

    /// `rgb` over pixel `(x, y)` by `a`; `solid`: the pixel becomes as solid as that much of it.
    fn put(px: &mut [u8], w: i32, h: i32, x: i32, y: i32, [r, g, b]: Rgb, a: f32, solid: bool) {
        if x < 0 || y < 0 || x >= w || y >= h || a <= 0.0 {
            return;
        }
        let a = a.min(1.0);
        let i = (y * w + x) as usize * 4;
        let p = &mut px[i..i + 4];
        if a == 1.0 {
            // What the mixing below gives at 1, without it.
            Self::fill(p, [r, g, b], solid);
            return;
        }
        p[0] = mix(p[0], b, a);
        p[1] = mix(p[1], g, a);
        p[2] = mix(p[2], r, a);
        if solid {
            let old = if p[3] == 0 { 255.0 } else { f32::from(p[3]) };
            p[3] = (old + (255.0 - old) * a).round().clamp(1.0, 255.0) as u8;
        }
    }

    /// The pixels of `px` (4 bytes each) become `rgb`, and solid with `solid`: what
    /// [`Canvas::put`] makes of a pixel covered wholly by an opaque colour.
    fn fill(px: &mut [u8], [r, g, b]: Rgb, solid: bool) {
        for p in px.chunks_exact_mut(4) {
            p[..3].copy_from_slice(&[b, g, r]);
            if solid {
                p[3] = 255;
            }
        }
    }

    pub(super) fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: Rgb, a: f32, solid: bool) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        let (left, right) = ((x0.floor() as i32).max(0), (x1.ceil() as i32).min(w));
        // The columns each row covers wholly (`cx` 1 below).
        let (inner_left, inner_right) = ((x0.ceil() as i32).max(left), (x1.floor() as i32).min(right));
        for y in (y0.floor() as i32).max(0)..(y1.ceil() as i32).min(h) {
            let cy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)).clamp(0.0, 1.0);
            let mut x = left;
            while x < right {
                if x == inner_left && inner_left < inner_right && a * cy >= 1.0 {
                    // Wholly covered by an opaque colour: filled at once (#5116; the
                    // reset question covers the screen so).
                    let at = (y * w) as usize * 4;
                    Self::fill(&mut px[at + inner_left as usize * 4..at + inner_right as usize * 4], rgb, solid);
                    x = inner_right;
                    continue;
                }
                let cx = (x1.min(x as f32 + 1.0) - x0.max(x as f32)).clamp(0.0, 1.0);
                Self::put(px, w, h, x, y, rgb, a * cx * cy, solid);
                x += 1;
            }
        }
    }


    pub(super) fn outline(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, t: f32, rgb: Rgb, a: f32) {
        self.rect(x0, y0, x1, y0 + t, rgb, a, true);
        self.rect(x0, y1 - t, x1, y1, rgb, a, true);
        self.rect(x0, y0 + t, x0 + t, y1 - t, rgb, a, true);
        self.rect(x1 - t, y0 + t, x1, y1 - t, rgb, a, true);
    }

    /// A shape by its signed distance (negative inside) over its box, smoothed at the edge.
    pub(super) fn shape(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), rgb: Rgb, a: f32, solid: bool, d: impl Fn(f32, f32) -> f32) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        for y in (y0.floor() as i32 - 1).max(0)..(y1.ceil() as i32 + 1).min(h) {
            for x in (x0.floor() as i32 - 1).max(0)..(x1.ceil() as i32 + 1).min(w) {
                let cover = (0.5 - d(x as f32 + 0.5, y as f32 + 0.5)).clamp(0.0, 1.0);
                if cover > 0.0 {
                    Self::put(px, w, h, x, y, rgb, a * cover, solid);
                }
            }
        }
    }

    pub(super) fn disc(&mut self, cx: f32, cy: f32, r: f32, rgb: Rgb) {
        self.shape((cx - r, cy - r, cx + r, cy + r), rgb, 1.0, true, |px, py| ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r);
    }

    pub(super) fn line(&mut self, (ax, ay): (f32, f32), (bx, by): (f32, f32), t: f32, rgb: Rgb) {
        let (dx, dy) = (bx - ax, by - ay);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        let r = t / 2.0;
        let b = (ax.min(bx) - r, ay.min(by) - r, ax.max(bx) + r, ay.max(by) + r);
        self.shape(b, rgb, 1.0, true, |px, py| {
            let s = (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0);
            ((px - ax - s * dx).powi(2) + (py - ay - s * dy).powi(2)).sqrt() - r
        });
    }

    /// A box of `rgb` over what is there, as much of it as `alpha` says at each place across
    /// (`across`: 0 at the left, 1 at the right) or down (0 at the top, 1 at the bottom).
    pub(super) fn faded(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), rgb: Rgb, across: bool, alpha: impl Fn(f32) -> f32) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        let (span_x, span_y) = ((x1 - x0).max(1.0), (y1 - y0).max(1.0));
        for y in (y0.floor() as i32).max(0)..(y1.ceil() as i32).min(h) {
            let cy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)).clamp(0.0, 1.0);
            let ty = ((y as f32 + 0.5 - y0) / span_y).clamp(0.0, 1.0);
            for x in (x0.floor() as i32).max(0)..(x1.ceil() as i32).min(w) {
                let cx = (x1.min(x as f32 + 1.0) - x0.max(x as f32)).clamp(0.0, 1.0);
                let tx = ((x as f32 + 0.5 - x0) / span_x).clamp(0.0, 1.0);
                Self::put(px, w, h, x, y, rgb, alpha(if across { tx } else { ty }) * cx * cy, true);
            }
        }
    }

    /// A box of `rgb` over what is there, made solid, as much of it as `alpha` says at each
    /// pixel's middle, given in the picture's pixels (`x`, `y`): a fade that leans.
    pub(super) fn faded_at(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), rgb: Rgb, alpha: impl Fn(f32, f32) -> f32) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        for y in (y0.floor() as i32).max(0)..(y1.ceil() as i32).min(h) {
            let cy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)).clamp(0.0, 1.0);
            for x in (x0.floor() as i32).max(0)..(x1.ceil() as i32).min(w) {
                let cx = (x1.min(x as f32 + 1.0) - x0.max(x as f32)).clamp(0.0, 1.0);
                Self::put(px, w, h, x, y, rgb, alpha(x as f32 + 0.5, y as f32 + 0.5) * cx * cy, true);
            }
        }
    }

    /// A box with corners rounded by `r`, `a` of `rgb` over what is there, made solid.
    pub(super) fn round_rect(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), r: f32, rgb: Rgb, a: f32) {
        let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        let (hx, hy) = ((x1 - x0) / 2.0 - r, (y1 - y0) / 2.0 - r);
        self.shape((x0, y0, x1, y1), rgb, a, true, |px, py| {
            let (dx, dy) = (((px - cx).abs() - hx).max(0.0), ((py - cy).abs() - hy).max(0.0));
            (dx * dx + dy * dy).sqrt() - r
        });
    }

    /// A ring around `(cx, cy)`: its outer radius `r`, `t` thick.
    pub(super) fn ring(&mut self, cx: f32, cy: f32, r: f32, t: f32, rgb: Rgb, a: f32) {
        self.shape((cx - r, cy - r, cx + r, cy + r), rgb, a, true, |px, py| {
            let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
            (d - (r - t / 2.0)).abs() - t / 2.0
        });
    }

    /// A disc `a` of `rgb` over what is there.
    pub(super) fn disc_a(&mut self, cx: f32, cy: f32, r: f32, rgb: Rgb, a: f32) {
        self.shape((cx - r, cy - r, cx + r, cy + r), rgb, a, true, |px, py| ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r);
    }

    /// A chevron pointing left or right, its middle at `(x, y)`, `h` high.
    pub(super) fn chevron(&mut self, x: f32, y: f32, h: f32, right: bool, rgb: Rgb) {
        let w = h * 0.45 * if right { 1.0 } else { -1.0 };
        let t = (h * 0.13).max(1.4);
        self.line((x - w / 2.0, y - h / 2.0), (x + w / 2.0, y), t, rgb);
        self.line((x + w / 2.0, y), (x - w / 2.0, y + h / 2.0), t, rgb);
    }

    /// The picture as RGBA: GDI's letters (alpha left at 0) made solid.
    pub(super) fn finish(mut self) -> Vec<[u8; 4]> {
        to_rgba(self.px())
    }
}

/// BGRA pixels to RGBA, an alpha GDI left at 0 made 255 ([`Canvas::finish`]): a word at a
/// time, with no branch, so the compiler does several at once (#5116: at 4K this was a fifth
/// of the painting). Pixels that do not start on a word (never a DIB section's, which start on
/// a page) take the same conversion from their bytes.
fn to_rgba(px: &[u8]) -> Vec<[u8; 4]> {
    fn rgba(bgra: u32) -> [u8; 4] {
        let rgba = (bgra & 0xFF00_FF00) | (bgra >> 16 & 0xFF) | (bgra & 0xFF) << 16;
        (rgba | (u32::from(rgba >> 24 == 0) * 0xFF00_0000)).to_le_bytes()
    }
    // SAFETY: `align_to` is an unsafe fn; any 4 initialised bytes are a valid `u32`.
    let (head, words, tail) = unsafe { px.align_to::<u32>() };
    if head.is_empty() && tail.is_empty() {
        words.iter().map(|&w| rgba(u32::from_le(w))).collect()
    } else {
        px.chunks_exact(4).map(|p| rgba(u32::from_le_bytes([p[0], p[1], p[2], p[3]]))).collect()
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: objects created by `new` and `font`, deselected before deletion.
        unsafe {
            SelectObject(self.dc, self.old);
            for &f in self.fonts.values() {
                DeleteObject(f);
            }
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

fn mix(a: u8, b: u8, t: f32) -> u8 {
    (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round().clamp(0.0, 255.0) as u8
}

pub(super) fn mix_rgb([ar, ag, ab]: Rgb, [br, bg, bb]: Rgb, t: f32) -> Rgb {
    [mix(ar, br, t), mix(ag, bg, t), mix(ab, bb, t)]
}

/// How much of each pixel of a `w` x `h` picture the polygons `polys` (in pixels) cover, as
/// their union: 0 to 1 per pixel, the edges smoothed (four rows a pixel, exact across).
pub(super) fn coverage(w: u32, h: u32, polys: &[Vec<(f32, f32)>]) -> Vec<f32> {
    const ROWS: usize = 4;
    let (w, h) = (w as usize, h as usize);
    let mut mask = vec![0.0f32; w * h];
    let mut row: Vec<f32> = Vec::new();
    let mut cross: Vec<f32> = Vec::new();
    for poly in polys.iter().filter(|p| p.len() >= 3) {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in poly {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
        let (px0, px1) = ((x0.floor().max(0.0) as usize).min(w), (x1.ceil().max(0.0) as usize).min(w));
        let (py0, py1) = ((y0.floor().max(0.0) as usize).min(h), (y1.ceil().max(0.0) as usize).min(h));
        if px1 <= px0 || py1 <= py0 {
            continue;
        }
        let span = px1 - px0;
        for y in py0..py1 {
            row.clear();
            row.resize(span, 0.0);
            for s in 0..ROWS {
                let sy = y as f32 + (s as f32 + 0.5) / ROWS as f32;
                cross.clear();
                for (i, &(ax, ay)) in poly.iter().enumerate() {
                    let (bx, by) = poly[(i + 1) % poly.len()];
                    if (ay <= sy) != (by <= sy) {
                        cross.push(ax + (sy - ay) / (by - ay) * (bx - ax));
                    }
                }
                cross.sort_by(f32::total_cmp);
                for pair in cross.chunks_exact(2) {
                    let (a, b) = (pair[0].max(px0 as f32), pair[1].min(px1 as f32));
                    if b <= a {
                        continue;
                    }
                    for x in (a.floor() as usize)..(b.ceil() as usize).min(px1) {
                        let over = (b.min(x as f32 + 1.0) - a.max(x as f32)).clamp(0.0, 1.0);
                        row[x - px0] += over / ROWS as f32;
                    }
                }
            }
            let line = &mut mask[y * w + px0..y * w + px1];
            for (m, &r) in line.iter_mut().zip(&row) {
                *m = m.max(r.min(1.0));
            }
        }
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The game skin's faces are taken from their lists, never GDI's own stand-in; a face
    /// without a list is made as GDI gives it.
    #[test]
    fn the_game_faces_come_from_their_lists() {
        let mut c = Canvas::new(8, 8, false).expect("a canvas");
        for face in [GAME_HEAD_FACE, GAME_BODY_FACE] {
            let f = c.font((face, 20, 400));
            let got = c.face_of(f);
            println!("{face}: {got}");
            assert!(candidates(face).iter().any(|n| n.eq_ignore_ascii_case(&got)), "{face} became {got}");
        }
        assert!(!c.font((BODY_FACE, 20, 400)).is_null());
    }
}
