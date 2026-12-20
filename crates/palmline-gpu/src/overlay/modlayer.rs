//! The mods' layer (mod ABI 1.2, `draw`): the shapes the mod host hands over
//! after each game tick ([`mods_layer`]), painted on the processor into one
//! picture around them and blended over the game's frame at the next present.
//!
//! The shapes come checked (`palmline_core::moddraw`): every number finite and
//! within its range. They stand in the game's picture inset by
//! [`SAFE_INSET`]; a length is in that safe area's heights. On a monitor wider
//! than 16:9 the game's picture is drawn narrower into the buffer and the
//! window stretches it back (`planes::aspect_viewport`); the shapes are
//! painted through the same squeeze, so a circle on the screen is round.
//!
//! Cost: nothing while no mod draws (the place is not shown). While one does,
//! a list equal to the last is not painted again; a new one is painted once,
//! on a thread of its own (the present only copies the finished picture and
//! shows the last one meanwhile), around its shapes only, each shape over its
//! own box (a ring skips its hole), within a budget of one output's pixels,
//! and texts come from a cache. The layer is not drawn while a menu over the game is open, nor once
//! no list came for [`FRESH_MS`] (the game does not tick: its pause menu, the
//! map, a loading screen).
//!
//! The hand-over: a new list goes straight to the painting thread for the
//! output the present draws on, and the finished picture is put up by that
//! thread, so that the next present shows it, however soon the list after it
//! comes. (Put up with each list and shown only when its own picture was
//! ready at a present, a list that changed every game tick was shown only
//! where two presents fell between two ticks: a dial moving all the time
//! stood still for seconds.)

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Instant;

use palmline_core::moddraw::{Align, Layer, Placed, Rgba, SAFE_INSET, Shape, Valign};

use super::{Content, Painter, Place};

/// How long the layer stays drawn after the last list. The host sends one
/// each game tick while a mod draws; a gap this long means the game stopped.
pub(super) const FRESH_MS: u64 = 300;

/// The newest list and its number ([`LAYERS`]); none while no mod draws.
static LAST: Mutex<Option<(u64, Arc<Layer>)>> = Mutex::new(None);
/// When the last list came ([`now_ms`]), 0 for none.
static STAMP: AtomicU64 = AtomicU64::new(0);
/// The painted picture's top left in the output's pixels, x in the high half.
static ORIGIN: AtomicU64 = AtomicU64::new(0);
/// The output the present last drew the layer on, its width in the high
/// half; 0 before it first did.
static OUTPUT: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// The mods' shapes from now on, in place of the last; an empty list takes
/// them away. Called by the mod host after each game tick that has any.
pub fn mods_layer(layer: Layer) {
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if layer.is_empty() {
        *last = None;
        STAMP.store(0, Ordering::Release);
        drop(last);
        super::take_away(Place::Mods);
        return;
    }
    STAMP.store(now_ms(), Ordering::Release);
    if last.as_ref().is_some_and(|(_, l)| **l == layer) {
        return;
    }
    let layer = Arc::new(layer);
    let number = LAYERS.fetch_add(1, Ordering::Relaxed) + 1;
    *last = Some((number, layer.clone()));
    match output() {
        // Painted for the output the present draws on; the painting thread
        // puts the picture up when it is done.
        Some(output) => ask(number, &layer, output),
        // No present drew the layer yet: the place is shown, and the first
        // present asks for the picture on its output.
        None => super::put_content(Place::Mods, Content::Painted(painter())),
    }
}

/// The output the present last drew the layer on, if it did.
fn output() -> Option<(u32, u32)> {
    let v = OUTPUT.load(Ordering::Acquire);
    (v != 0).then_some(((v >> 32) as u32, v as u32))
}

/// Whether a list came within [`FRESH_MS`].
pub(super) fn fresh() -> bool {
    let stamp = STAMP.load(Ordering::Acquire);
    stamp != 0 && now_ms().saturating_sub(stamp) < FRESH_MS
}

/// Where the picture the painter made last goes, in the output's pixels.
pub(super) fn origin() -> (u32, u32) {
    let v = ORIGIN.load(Ordering::Acquire);
    ((v >> 32) as u32, v as u32)
}

/// The number of the last layer put up, one more each.
static LAYERS: AtomicU64 = AtomicU64::new(0);

/// What the painting thread is asked for: a layer by its number, for an output.
#[derive(Default)]
struct Job {
    /// The last asked for, so that it is asked once.
    asked: Option<(u64, (u32, u32))>,
    /// Waiting to be painted.
    next: Option<(u64, Arc<Layer>, (u32, u32))>,
}

static JOB: Mutex<Job> = Mutex::new(Job { asked: None, next: None });
static WAKE: Condvar = Condvar::new();
/// The picture painted last: its layer's number, its output and the picture (none when
/// nothing of the layer fell on the output).
type Done = Option<(u64, (u32, u32), Option<Arc<Painted>>)>;
static DONE: Mutex<Done> = Mutex::new(None);

/// The painter for the present: the picture the painting thread finished last, if it was made
/// for this output; otherwise none (the place keeps showing the one before) and the newest list
/// is asked for on this output. The present calls it again each time the painting thread puts
/// a finished picture up.
fn painter() -> Painter {
    static PAINTER: OnceLock<Painter> = OnceLock::new();
    PAINTER
        .get_or_init(|| {
            Arc::new(|width, height| {
                let output = (width, height);
                OUTPUT.store(u64::from(width) << 32 | u64::from(height), Ordering::Release);
                let done = DONE.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if let Some((_, out, painted)) = done
                    && out == output
                {
                    let p = painted?;
                    ORIGIN.store(u64::from(p.at.0) << 32 | u64::from(p.at.1), Ordering::Release);
                    return Some((p.w, p.h, p.px.clone()));
                }
                let newest = LAST.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if let Some((number, layer)) = newest {
                    ask(number, &layer, output);
                }
                None
            })
        })
        .clone()
}

/// Asks the painting thread for a layer on an output, once.
fn ask(number: u64, layer: &Arc<Layer>, output: (u32, u32)) {
    static THREAD: OnceLock<bool> = OnceLock::new();
    let running = *THREAD.get_or_init(|| {
        std::thread::Builder::new()
            .name("palmline-mod-draw".into())
            .spawn(painting)
            .inspect_err(|e| tracing::warn!(error = %e, "overlay: no thread to paint the mods' shapes"))
            .is_ok()
    });
    if !running {
        return;
    }
    let mut job = JOB.lock().unwrap_or_else(|e| e.into_inner());
    if job.asked == Some((number, output)) {
        return;
    }
    job.asked = Some((number, output));
    job.next = Some((number, layer.clone(), output));
    WAKE.notify_one();
}

/// The painting thread: the newest layer asked for, painted, kept for the present and put up
/// (unless the layer was taken away meanwhile).
fn painting() {
    loop {
        let (number, layer, output) = {
            let mut job = JOB.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(next) = job.next.take() {
                    break next;
                }
                job = WAKE.wait(job).unwrap_or_else(|e| e.into_inner());
            }
        };
        let sq = super::squeeze_of(output.0, output.1);
        let squeeze = (sq.0 as f32 / 4096.0, sq.1 as f32 / 4096.0);
        let painted = paint(&layer, output, squeeze, &mut cached_mask).map(Arc::new);
        *DONE.lock().unwrap_or_else(|e| e.into_inner()) = Some((number, output, painted));
        // Held while it is put up: an empty list takes the place away after this, never before.
        let last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some() {
            super::put_content(Place::Mods, Content::Painted(painter()));
        }
    }
}

/// A painted picture: where its top left goes in the output, its size and
/// its pixels (RGBA, straight alpha, rows top to bottom).
#[derive(Debug)]
pub(super) struct Painted {
    pub at: (u32, u32),
    pub w: u32,
    pub h: u32,
    pub px: Vec<[u8; 4]>,
}

/// A text's coverage, in the output's pixels: its size, where its line's
/// middle is (rows from the top), where its letters start and how wide they
/// run (columns), and one byte a pixel.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Mask {
    pub w: u32,
    pub h: u32,
    pub mid: f32,
    pub left: f32,
    pub width: f32,
    pub cov: Vec<u8>,
}

/// Makes a text's mask: the text, its line's height in pixels, bold or not.
pub(super) type MaskFn<'a> = dyn FnMut(&str, u32, bool) -> Option<Arc<Mask>> + 'a;

/// How the safe area lies in the output: the game's picture in the buffer
/// (`left`, `top`, squeezed by `fx`, `fy`), and in the picture's own pixels
/// (unsqueezed) the safe area's top left and size. `u` is its height.
#[derive(Debug, Clone, Copy)]
struct Frame {
    left: f32,
    top: f32,
    fx: f32,
    fy: f32,
    sx: f32,
    sy: f32,
    sw: f32,
    u: f32,
}

impl Frame {
    fn of((width, height): (u32, u32), (fx, fy): (f32, f32)) -> Frame {
        let (w, h) = (width as f32, height as f32);
        Frame {
            left: (w - w * fx) / 2.0,
            top: (h - h * fy) / 2.0,
            fx,
            fy,
            sx: SAFE_INSET * w,
            sy: SAFE_INSET * h,
            sw: (1.0 - 2.0 * SAFE_INSET) * w,
            u: (1.0 - 2.0 * SAFE_INSET) * h,
        }
    }

    /// A shape's point, in the picture's pixels.
    fn point(&self, anchor: (f32, f32), (x, y): (f32, f32)) -> (f32, f32) {
        (self.sx + anchor.0 * self.sw + x * self.u, self.sy + anchor.1 * self.u + y * self.u)
    }

    /// A buffer pixel's middle, in the picture's pixels.
    fn back(&self, i: i32, j: i32) -> (f32, f32) {
        ((i as f32 + 0.5 - self.left) / self.fx, (j as f32 + 0.5 - self.top) / self.fy)
    }

    /// A box in the picture's pixels as buffer pixels, `[x0, x1) x [y0, y1)`.
    fn cells(&self, (x0, y0, x1, y1): (f32, f32, f32, f32)) -> (i32, i32, i32, i32) {
        let bx = |x: f32| self.left + x * self.fx;
        let by = |y: f32| self.top + y * self.fy;
        (bx(x0).floor() as i32 - 1, by(y0).floor() as i32 - 1, bx(x1).ceil() as i32 + 1, by(y1).ceil() as i32 + 1)
    }
}

/// A shape made ready: its numbers in the picture's pixels.
enum Ready {
    Rect { c: (f32, f32), half: (f32, f32), r: f32, outline: f32 },
    Arc { c: (f32, f32), outer: f32, thick: f32, start: f32, sweep: f32, round: bool },
    Line { a: (f32, f32), b: (f32, f32), half: f32, round: bool },
    Triangle { p: [(f32, f32); 3] },
    Text { at: (i32, i32), mask: Arc<Mask> },
}

fn sub(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    (a.0 - b.0, a.1 - b.1)
}

fn dot(a: (f32, f32), b: (f32, f32)) -> f32 {
    a.0 * b.0 + a.1 * b.1
}

fn len(a: (f32, f32)) -> f32 {
    dot(a, a).sqrt()
}

/// The distance from `p` to the segment `a`-`b`.
fn to_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (ab, ap) = (sub(b, a), sub(p, a));
    let t = if dot(ab, ab) > 0.0 { (dot(ap, ab) / dot(ab, ab)).clamp(0.0, 1.0) } else { 0.0 };
    len(sub(ap, (ab.0 * t, ab.1 * t)))
}

/// The direction of an angle (degrees from straight up, clockwise; y down).
fn dir(degrees: f32) -> (f32, f32) {
    let r = degrees.to_radians();
    (r.sin(), -r.cos())
}

impl Ready {
    /// The signed distance from `p` to the shape's edge, negative inside.
    fn distance(&self, p: (f32, f32)) -> f32 {
        match *self {
            Ready::Rect { c, half, r, outline } => {
                let q = ((p.0 - c.0).abs() - half.0 + r, (p.1 - c.1).abs() - half.1 + r);
                let d = len((q.0.max(0.0), q.1.max(0.0))) + q.0.max(q.1).min(0.0) - r;
                if outline > 0.0 { d.max(-d - outline) } else { d }
            }
            Ready::Arc { c, outer, thick, start, sweep, round } => {
                let v = sub(p, c);
                let r = len(v);
                let (mid, half) = (outer - thick / 2.0, thick / 2.0);
                let radial = (r - mid).abs() - half;
                if sweep >= 360.0 {
                    return radial;
                }
                let theta = v.0.atan2(-v.1).to_degrees();
                if (theta - start).rem_euclid(360.0) <= sweep {
                    return radial;
                }
                let end = start + sweep;
                let to_start = (start - theta).rem_euclid(360.0);
                let to_end = (theta - end).rem_euclid(360.0);
                let e = dir(if to_start < to_end { start } else { end });
                if round {
                    len(sub(v, (e.0 * mid, e.1 * mid))) - half
                } else {
                    to_segment(v, (e.0 * (outer - thick), e.1 * (outer - thick)), (e.0 * outer, e.1 * outer))
                }
            }
            Ready::Line { a, b, half, round } => {
                if round {
                    return to_segment(p, a, b) - half;
                }
                let ab = sub(b, a);
                let l = len(ab);
                let n = (ab.0 / l, ab.1 / l);
                let ap = sub(p, a);
                let along = dot(ap, n) - l / 2.0;
                let across = ap.0 * n.1 - ap.1 * n.0;
                let q = (along.abs() - l / 2.0, across.abs() - half);
                len((q.0.max(0.0), q.1.max(0.0))) + q.0.max(q.1).min(0.0)
            }
            Ready::Triangle { p: t } => {
                let mut d = f32::MIN;
                for k in 0..3 {
                    let (a, b) = (t[k], t[(k + 1) % 3]);
                    let e = sub(b, a);
                    let l = len(e);
                    // Outward for corners in clockwise order on the screen (y down).
                    let n = (e.1 / l, -e.0 / l);
                    d = d.max(dot(sub(p, a), n));
                }
                d
            }
            Ready::Text { .. } => f32::MAX,
        }
    }
}

/// `rgba` laid over `acc` (premultiplied, 0 to 255) at `cover` (0 to 1).
#[inline]
fn over(acc: &mut [f32; 4], rgba: Rgba, cover: f32) {
    let a = cover * f32::from(rgba[3]) / 255.0;
    if a <= 0.0 {
        return;
    }
    let k = 1.0 - a;
    for n in 0..3 {
        acc[n] = f32::from(rgba[n]) * a + acc[n] * k;
    }
    acc[3] = a + acc[3] * k;
}

/// The layer painted for an output `width` x `height` whose game picture is
/// squeezed by `squeeze`: a picture around its shapes and where it goes;
/// none when nothing of it falls on the output. `mask` makes the texts.
pub(super) fn paint(layer: &Layer, output: (u32, u32), squeeze: (f32, f32), mask: &mut MaskFn<'_>) -> Option<Painted> {
    let (width, height) = output;
    if width == 0 || height == 0 || !(squeeze.0 > 0.0 && squeeze.1 > 0.0) {
        return None;
    }
    let frame = Frame::of(output, squeeze);
    // Half a buffer pixel's smoothing, in the picture's pixels.
    let aa = 1.0 / squeeze.0.min(squeeze.1);
    let mut ready: Vec<(Ready, Rgba, (i32, i32, i32, i32))> = Vec::with_capacity(layer.len());
    for placed in layer {
        if let Some((shape, cells)) = make_ready(placed, &frame, aa, mask) {
            ready.push((shape, placed.shape.rgba(), cells));
        }
    }
    // The picture: around every shape, on the output.
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for (_, _, c) in &ready {
        x0 = x0.min(c.0);
        y0 = y0.min(c.1);
        x1 = x1.max(c.2);
        y1 = y1.max(c.3);
    }
    let (x0, y0) = (x0.max(0), y0.max(0));
    let (x1, y1) = (x1.min(width as i32), y1.min(height as i32));
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
    let mut acc = vec![[0f32; 4]; w * h];
    // The work, over all shapes, is held to one output's pixels.
    let mut budget = u64::from(width) * u64::from(height);
    for (shape, rgba, c) in &ready {
        let (cx0, cy0, cx1, cy1) = (c.0.max(x0), c.1.max(y0), c.2.min(x1), c.3.min(y1));
        if cx0 >= cx1 || cy0 >= cy1 {
            continue;
        }
        let area = (cx1 - cx0) as u64 * (cy1 - cy0) as u64;
        if area > budget {
            continue;
        }
        budget -= area;
        if let Ready::Text { at, mask } = shape {
            for j in cy0..cy1 {
                let my = j - at.1;
                if my < 0 || my >= mask.h as i32 {
                    continue;
                }
                for i in cx0..cx1 {
                    let mx = i - at.0;
                    if mx < 0 || mx >= mask.w as i32 {
                        continue;
                    }
                    let cover = mask.cov[my as usize * mask.w as usize + mx as usize];
                    if cover > 0 {
                        over(&mut acc[(j - y0) as usize * w + (i - x0) as usize], *rgba, f32::from(cover) / 255.0);
                    }
                }
            }
            continue;
        }
        for j in cy0..cy1 {
            let (mut from, mut to) = (cx0, cx1);
            let mut hole = None;
            if let Ready::Arc { c, outer, thick, .. } = *shape {
                // A row meets the ring's outer circle over a span, and its hole
                // (pixels whose middle is that far inside cover nothing).
                let dy = frame.back(0, j).1 - c.1;
                let reach = outer + aa;
                if dy.abs() >= reach {
                    continue;
                }
                let half = (reach * reach - dy * dy).sqrt();
                let col = |x: f32| frame.left + x * frame.fx;
                from = from.max(col(c.0 - half).floor() as i32 - 1);
                to = to.min(col(c.0 + half).ceil() as i32 + 1);
                let inner = outer - thick - aa;
                if inner > 0.0 && dy.abs() < inner {
                    let ih = (inner * inner - dy * dy).sqrt();
                    hole = Some((col(c.0 - ih).ceil() as i32 + 1, col(c.0 + ih).floor() as i32 - 1));
                }
            }
            let row = (j - y0) as usize * w;
            for i in from..to {
                if hole.is_some_and(|(a, b)| i >= a && i < b) {
                    continue;
                }
                let d = shape.distance(frame.back(i, j));
                let cover = (0.5 - d / aa).clamp(0.0, 1.0);
                if cover > 0.0 {
                    over(&mut acc[row + (i - x0) as usize], *rgba, cover);
                }
            }
        }
    }
    let px = acc
        .iter()
        .map(|&[r, g, b, a]| {
            if a <= 0.0 {
                return [0; 4];
            }
            let s = |v: f32| (v / a).round().clamp(0.0, 255.0) as u8;
            [s(r), s(g), s(b), (a * 255.0).round().clamp(0.0, 255.0) as u8]
        })
        .collect();
    Some(Painted { at: (x0 as u32, y0 as u32), w: w as u32, h: h as u32, px })
}

/// A shape's numbers in the picture's pixels and the buffer pixels it may
/// cover; none for one that covers nothing.
fn make_ready(placed: &Placed, f: &Frame, aa: f32, mask: &mut MaskFn<'_>) -> Option<(Ready, (i32, i32, i32, i32))> {
    let at = |x: f32, y: f32| f.point(placed.anchor, (x, y));
    let u = f.u;
    let grow = |(x0, y0, x1, y1): (f32, f32, f32, f32), by: f32| (x0 - by, y0 - by, x1 + by, y1 + by);
    Some(match placed.shape {
        Shape::Rect { x, y, w, h, radius, outline, .. } => {
            let (w, h) = (w * u, h * u);
            if w <= 0.0 || h <= 0.0 {
                return None;
            }
            let p = at(x, y);
            let half = (w / 2.0, h / 2.0);
            let r = (radius * u).min(half.0).min(half.1);
            let ready = Ready::Rect { c: (p.0 + half.0, p.1 + half.1), half, r, outline: outline * u };
            (ready, f.cells(grow((p.0, p.1, p.0 + w, p.1 + h), aa)))
        }
        Shape::Arc { x, y, radius, thick, start, sweep, round, .. } => {
            let outer = radius * u;
            let thick = (thick * u).min(outer);
            if outer <= 0.0 || thick <= 0.0 || sweep == 0.0 {
                return None;
            }
            let (start, sweep) = if sweep < 0.0 { (start + sweep, -sweep) } else { (start, sweep) };
            let c = at(x, y);
            let ready = Ready::Arc { c, outer, thick, start: start.rem_euclid(360.0), sweep: sweep.min(360.0), round };
            (ready, f.cells(grow((c.0 - outer, c.1 - outer, c.0 + outer, c.1 + outer), aa)))
        }
        Shape::Line { x, y, dx, dy, thick, round, .. } => {
            let half = thick * u / 2.0;
            let (a, b) = (at(x, y), at(x + dx, y + dy));
            let l = len(sub(b, a));
            if half <= 0.0 || (l <= 1e-3 && !round) {
                return None;
            }
            let ready = Ready::Line { a, b, half, round };
            (ready, f.cells(grow((a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)), half + aa)))
        }
        Shape::Triangle { x, y, b, c, .. } => {
            let mut p = [at(x, y), at(x + b.0, y + b.1), at(x + c.0, y + c.1)];
            let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[1].1 - p[0].1) * (p[2].0 - p[0].0);
            if area.abs() < 1e-3 {
                return None;
            }
            if area < 0.0 {
                p.swap(1, 2);
            }
            let xs = p.iter().map(|q| q.0);
            let ys = p.iter().map(|q| q.1);
            let bounds = (xs.clone().fold(f32::MAX, f32::min), ys.clone().fold(f32::MAX, f32::min), xs.fold(f32::MIN, f32::max), ys.fold(f32::MIN, f32::max));
            (Ready::Triangle { p }, f.cells(grow(bounds, aa)))
        }
        Shape::Text { x, y, size, ref text, align, valign, bold, .. } => {
            let px = (size * u * f.fy).round();
            if !(4.0..=512.0).contains(&px) {
                return None;
            }
            let m = mask(text, px as u32, bold)?;
            let m = if (f.fx / f.fy - 1.0).abs() > 0.005 { Arc::new(narrowed(&m, f.fx / f.fy)) } else { m };
            let p = at(x, y);
            let (bx, by) = (f.left + p.0 * f.fx, f.top + p.1 * f.fy);
            let start = match align {
                Align::Left => bx,
                Align::Center => bx - m.width / 2.0,
                Align::Right => bx - m.width,
            };
            let mid = match valign {
                Valign::Top => by + px / 2.0,
                Valign::Middle => by,
                Valign::Bottom => by - px / 2.0,
            };
            let at = ((start - m.left).round() as i32, (mid - m.mid).round() as i32);
            let cells = (at.0, at.1, at.0 + m.w as i32, at.1 + m.h as i32);
            (Ready::Text { at, mask: m }, cells)
        }
    })
}

/// `m` made `by` as wide (below 1 narrower), each pixel the mean of what it covers.
fn narrowed(m: &Mask, by: f32) -> Mask {
    let nw = ((m.w as f32 * by).round() as u32).max(1);
    let step = m.w as f32 / nw as f32;
    let mut cov = vec![0u8; (nw * m.h) as usize];
    for y in 0..m.h as usize {
        let row = &m.cov[y * m.w as usize..(y + 1) * m.w as usize];
        for i in 0..nw as usize {
            let (a, b) = (i as f32 * step, (i + 1) as f32 * step);
            let mut sum = 0.0;
            let mut k = a.floor() as usize;
            while (k as f32) < b && k < row.len() {
                let part = ((k + 1) as f32).min(b) - (k as f32).max(a);
                sum += f32::from(row[k]) * part.max(0.0);
                k += 1;
            }
            cov[y * nw as usize + i] = (sum / step).round().clamp(0.0, 255.0) as u8;
        }
    }
    Mask { w: nw, h: m.h, mid: m.mid, left: m.left * by, width: m.width * by, cov }
}

/// The most texts kept painted; past it the cache starts again.
const MASKS_KEPT: usize = 256;

type MaskKey = (String, u32, bool);

/// [`gdi_mask`] through a cache: a speed shown is the same few texts again.
fn cached_mask(text: &str, px: u32, bold: bool) -> Option<Arc<Mask>> {
    static MASKS: OnceLock<Mutex<HashMap<MaskKey, Arc<Mask>>>> = OnceLock::new();
    let masks = MASKS.get_or_init(Mutex::default);
    let key = (text.to_owned(), px, bold);
    if let Some(m) = masks.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Some(m.clone());
    }
    let m = Arc::new(gdi_mask(text, px, bold)?);
    let mut kept = masks.lock().unwrap_or_else(|e| e.into_inner());
    if kept.len() >= MASKS_KEPT {
        kept.clear();
    }
    kept.insert(key, m.clone());
    Some(m)
}

/// A text painted white on black with GDI in the game skin's faces (the
/// narrow heading face when `bold`), its coverage read from the green.
fn gdi_mask(text: &str, px: u32, bold: bool) -> Option<Mask> {
    use super::look::canvas::{Canvas, GAME_BODY_FACE, GAME_HEAD_FACE};
    let font = (if bold { GAME_HEAD_FACE } else { GAME_BODY_FACE }, px, 400);
    let width = Canvas::new(1, 1, false)?.width(text, font);
    let pad = px / 4 + 2;
    let (w, h) = (width.ceil() as u32 + 2 * pad, px * 3 / 2 + 2 * pad);
    let mut canvas = Canvas::new(w, h, false)?;
    let mid = h as f32 / 2.0;
    canvas.text(pad as f32, mid, text, font, [255, 255, 255]);
    let cov = canvas.px().chunks_exact(4).map(|p| p[1]).collect();
    Some(Mask { w, h, mid, left: pad as f32, width, cov })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Rgba = [255, 255, 255, 255];

    /// A text's mask for the tests: a solid box as wide as half its height a letter.
    fn boxes(text: &str, px: u32, _bold: bool) -> Option<Arc<Mask>> {
        let width = (text.len() as u32 * px / 2).max(1);
        Some(Arc::new(Mask { w: width, h: px, mid: px as f32 / 2.0, left: 0.0, width: width as f32, cov: vec![255; (width * px) as usize] }))
    }

    fn at(painted: &Painted, x: u32, y: u32) -> [u8; 4] {
        assert!(x >= painted.at.0 && y >= painted.at.1, "({x}, {y}) is before the picture at {:?}", painted.at);
        let (i, j) = (x - painted.at.0, y - painted.at.1);
        if i >= painted.w || j >= painted.h {
            return [0; 4];
        }
        painted.px[(j * painted.w + i) as usize]
    }

    fn placed(anchor: (f32, f32), shape: Shape) -> Placed {
        Placed { anchor, shape }
    }

    #[test]
    fn a_box_lands_where_its_anchor_and_lengths_say() {
        // 1000 x 1000: the safe area is 40..960, u = 920 pixels.
        let rect = Shape::Rect { x: -0.1, y: -0.1, w: 0.1, h: 0.1, radius: 0.0, outline: 0.0, rgba: WHITE };
        let p = paint(&vec![placed((1.0, 1.0), rect)], (1000, 1000), (1.0, 1.0), &mut boxes).expect("a picture");
        // From 960 - 92 = 868 to 960.
        assert!(p.at.0 <= 868 && p.at.0 >= 860, "{:?}", p.at);
        assert_eq!(at(&p, 900, 900), WHITE);
        assert_eq!(at(&p, 869, 869)[3], 255);
        assert_eq!(at(&p, 866, 900)[3], 0, "left of its edge");
        assert_eq!(at(&p, 900, 961)[3], 0, "below its edge");
        assert!(p.at.0 + p.w <= 1000 && p.at.1 + p.h <= 1000);
    }

    #[test]
    fn a_ring_has_a_hole_and_an_arc_covers_only_its_sweep() {
        let ring = Shape::Arc { x: 0.5, y: 0.5, radius: 0.2, thick: 0.02, start: 0.0, sweep: 360.0, round: false, rgba: WHITE };
        let p = paint(&vec![placed((0.0, 0.0), ring)], (1000, 1000), (1.0, 1.0), &mut boxes).unwrap();
        // The middle is at 40 + 460 = 500; the ring from 500 - 184 to 500 - 165.6.
        assert_eq!(at(&p, 500, 500)[3], 0, "the hole");
        assert_eq!(at(&p, 500, 500 - 175)[3], 255, "on the ring");
        assert_eq!(at(&p, 500 + 175, 500)[3], 255);
        // A quarter from straight up to the right.
        let arc = Shape::Arc { x: 0.5, y: 0.5, radius: 0.2, thick: 0.02, start: 0.0, sweep: 90.0, round: false, rgba: WHITE };
        let p = paint(&vec![placed((0.0, 0.0), arc)], (1000, 1000), (1.0, 1.0), &mut boxes).unwrap();
        let ring_at = |deg: f32| {
            let (dx, dy) = dir(deg);
            ((500.0 + dx * 175.0) as u32, (500.0 + dy * 175.0) as u32)
        };
        let (x, y) = ring_at(45.0);
        assert_eq!(at(&p, x, y)[3], 255, "inside its sweep");
        let (x, y) = ring_at(200.0);
        assert!(x < p.at.0 || y >= p.at.1 + p.h || at(&p, x, y)[3] == 0, "outside its sweep");
        // A sweep the other way is the same quarter from the left.
        let back = Shape::Arc { x: 0.5, y: 0.5, radius: 0.2, thick: 0.02, start: 0.0, sweep: -90.0, round: true, rgba: WHITE };
        let p = paint(&vec![placed((0.0, 0.0), back)], (1000, 1000), (1.0, 1.0), &mut boxes).unwrap();
        let (x, y) = ring_at(-45.0);
        assert_eq!(at(&p, x, y)[3], 255);
    }

    #[test]
    fn later_shapes_lie_over_earlier_ones_and_alpha_blends() {
        let red = Shape::Rect { x: 0.0, y: 0.0, w: 0.2, h: 0.2, radius: 0.0, outline: 0.0, rgba: [255, 0, 0, 255] };
        let half_blue = Shape::Rect { x: 0.05, y: 0.05, w: 0.1, h: 0.1, radius: 0.0, outline: 0.0, rgba: [0, 0, 255, 128] };
        let p = paint(&vec![placed((0.0, 0.0), red), placed((0.0, 0.0), half_blue)], (1000, 1000), (1.0, 1.0), &mut boxes).unwrap();
        let mixed = at(&p, 40 + 92, 40 + 92);
        assert_eq!(mixed[3], 255);
        assert!((120..=135).contains(&mixed[0]) && (120..=135).contains(&mixed[2]), "{mixed:?}");
        assert_eq!(at(&p, 45, 45), [255, 0, 0, 255]);
    }

    #[test]
    fn texts_stand_by_their_alignment() {
        let text = |align| Shape::Text {
            x: 0.0,
            y: 0.0,
            size: 0.05,
            text: "88".into(),
            align,
            valign: Valign::Middle,
            bold: true,
            rgba: WHITE,
        };
        // u = 920, so a line is 46 pixels and "88" a box 46 wide.
        let right = paint(&vec![placed((0.5, 0.5), text(Align::Right))], (1000, 1000), (1.0, 1.0), &mut boxes).unwrap();
        assert_eq!((right.at, right.w, right.h), ((500 - 46, 500 - 23), 46, 46));
        let centre = paint(&vec![placed((0.5, 0.5), text(Align::Center))], (1000, 1000), (1.0, 1.0), &mut boxes).unwrap();
        assert_eq!(centre.at, (500 - 23, 500 - 23));
        let left = paint(&vec![placed((0.5, 0.5), text(Align::Left))], (1000, 1000), (1.0, 1.0), &mut boxes).unwrap();
        assert_eq!(left.at, (500, 500 - 23));
    }

    #[test]
    fn a_squeezed_picture_keeps_circles_round_on_the_screen() {
        // A 21:9 buffer whose game picture is drawn at 3/4 of its width.
        let disc = Shape::Arc { x: 0.0, y: 0.0, radius: 0.1, thick: 0.1, start: 0.0, sweep: 360.0, round: false, rgba: WHITE };
        let p = paint(&vec![placed((0.5, 0.5), disc)], (2000, 1000), (0.75, 1.0), &mut boxes).unwrap();
        // 92 pixels high; 92 picture pixels across are 69 buffer pixels, which the window stretches back.
        let (w, h) = (p.w as f32, p.h as f32);
        assert!((w / h - 0.75).abs() < 0.05, "{w} x {h}");
        // The middle stays the middle.
        assert!(((p.at.0 as f32 + w / 2.0) - 1000.0).abs() < 2.0);
    }

    #[test]
    fn shapes_off_the_output_paint_nothing_and_the_budget_holds() {
        let far = Shape::Rect { x: 3.5, y: 3.5, w: 0.1, h: 0.1, radius: 0.0, outline: 0.0, rgba: WHITE };
        assert!(paint(&vec![placed((1.0, 1.0), far)], (1000, 1000), (1.0, 1.0), &mut boxes).is_none());
        assert!(paint(&Vec::new(), (1000, 1000), (1.0, 1.0), &mut boxes).is_none());
        // Many boxes over the whole output: only as many as one output's pixels are painted.
        let big = Shape::Rect { x: -0.1, y: -0.1, w: 2.0, h: 2.0, radius: 0.0, outline: 0.0, rgba: [255, 255, 255, 10] };
        let layer: Layer = (0..256).map(|_| placed((0.0, 0.0), big.clone())).collect();
        let started = Instant::now();
        let p = paint(&layer, (400, 300), (1.0, 1.0), &mut boxes).unwrap();
        assert!(p.px[0][3] < 40, "about one box's alpha, not 256 of them: {:?}", p.px[0]);
        assert!(started.elapsed().as_secs() < 5);
    }

    /// The real text path: GDI paints the figures white on black, their ink about the line's
    /// middle.
    #[test]
    fn a_text_is_painted_in_the_systems_face_about_its_middle() {
        let m = gdi_mask("88", 40, true).expect("a mask");
        assert_eq!(m.cov.len(), (m.w * m.h) as usize);
        assert!(m.width > 10.0 && m.w as f32 > m.width, "{m:?}");
        let inked: Vec<u32> = (0..m.h).filter(|&y| (0..m.w).any(|x| m.cov[(y * m.w + x) as usize] > 128)).collect();
        let (top, bottom) = (*inked.first().expect("ink"), *inked.last().unwrap());
        let middle = (top + bottom) as f32 / 2.0;
        assert!((middle - m.mid).abs() < 40.0 * 0.2, "ink from row {top} to {bottom}, its middle at {}", m.mid);
        assert!(cached_mask("88", 40, true).is_some_and(|c| *c == m), "the cache gives the same");
    }

    /// What a dashboard costs the painting thread each game tick at 2560 x 1440 (the game's
    /// update thread only hands the list over): a dial with its rings, marks, needle and figures,
    /// and a side panel of bars. Printed; the bound is loose for debug builds.
    #[test]
    fn a_dashboard_list_paints_within_a_tick() {
        let c = |a: u8| [230, 230, 240, a];
        let mut layer = vec![
            placed((1.0, 1.0), Shape::Arc { x: -0.12, y: -0.12, radius: 0.11, thick: 0.11, start: 0.0, sweep: 360.0, round: false, rgba: c(200) }),
            placed((1.0, 1.0), Shape::Arc { x: -0.12, y: -0.12, radius: 0.1, thick: 0.008, start: 225.0, sweep: 270.0, round: true, rgba: c(80) }),
            placed((1.0, 1.0), Shape::Arc { x: -0.12, y: -0.12, radius: 0.1, thick: 0.008, start: 225.0, sweep: 120.0, round: true, rgba: c(255) }),
            placed((1.0, 1.0), Shape::Arc { x: -0.12, y: -0.12, radius: 0.088, thick: 0.004, start: 225.0, sweep: 200.0, round: false, rgba: c(255) }),
            placed((1.0, 1.0), Shape::Line { x: -0.12, y: -0.12, dx: -0.06, dy: 0.02, thick: 0.004, round: true, rgba: c(255) }),
            placed((1.0, 1.0), Shape::Text { x: -0.12, y: -0.1, size: 0.04, text: "123".into(), align: Align::Center, valign: Valign::Middle, bold: true, rgba: c(255) }),
            placed((1.0, 1.0), Shape::Text { x: -0.12, y: -0.14, size: 0.04, text: "4".into(), align: Align::Center, valign: Valign::Middle, bold: true, rgba: c(255) }),
            placed((1.0, 1.0), Shape::Rect { x: -0.34, y: -0.22, w: 0.08, h: 0.2, radius: 0.012, outline: 0.0, rgba: c(200) }),
        ];
        for i in 0..14 {
            let a = (225.0 + i as f32 * 270.0 / 13.0).to_radians();
            let (dx, dy) = (a.sin(), -a.cos());
            layer.push(placed((1.0, 1.0), Shape::Line { x: -0.12 + dx * 0.075, y: -0.12 + dy * 0.075, dx: dx * 0.01, dy: dy * 0.01, thick: 0.002, round: false, rgba: c(200) }));
        }
        for i in 0..4 {
            let y = -0.2 + i as f32 * 0.02;
            layer.push(placed((1.0, 1.0), Shape::Rect { x: -0.33, y, w: 0.06, h: 0.004, radius: 0.002, outline: 0.0, rgba: c(60) }));
            layer.push(placed((1.0, 1.0), Shape::Rect { x: -0.33, y, w: 0.04, h: 0.004, radius: 0.002, outline: 0.0, rgba: c(255) }));
            layer.push(placed((1.0, 1.0), Shape::Text { x: -0.33, y: y - 0.006, size: 0.009, text: "FUEL".into(), align: Align::Left, valign: Valign::Middle, bold: true, rgba: c(160) }));
        }
        let output = (2560, 1440);
        let runs = 20;
        let started = Instant::now();
        for _ in 0..runs {
            assert!(paint(&layer, output, (1.0, 1.0), &mut boxes).is_some());
        }
        let each = started.elapsed().as_secs_f64() * 1000.0 / f64::from(runs);
        eprintln!("a dashboard at 2560x1440: {each:.2} ms a paint (on the painting thread)");
        assert!(each < 200.0, "{each} ms");
    }

    #[test]
    fn a_narrowed_mask_keeps_its_ink() {
        let m = Mask { w: 4, h: 1, mid: 0.5, left: 0.0, width: 4.0, cov: vec![255, 255, 0, 0] };
        let n = narrowed(&m, 0.5);
        assert_eq!((n.w, n.cov.clone()), (2, vec![255, 0]));
        assert_eq!(n.width, 2.0);
    }

    /// The whole hand-over (one test: the layer's state is the process'): the first present
    /// asks, the painting thread paints and puts the picture up; an equal list is not painted
    /// again; lists that come faster than presents are each painted as they come and the newest
    /// is shown, without a present asking for it; an empty list takes the layer away.
    #[test]
    fn each_new_list_is_shown_once_painted_and_an_empty_one_takes_the_layer_away() {
        const OUT: (u32, u32) = (1000, 1000);
        let rect = Shape::Rect { x: 0.0, y: 0.0, w: 0.1, h: 0.1, radius: 0.0, outline: 0.0, rgba: WHITE };
        let slot = &super::super::SLOTS[Place::Mods as usize];
        let number = || slot.panel.lock().unwrap().as_ref().map(|(n, _)| *n);
        // A present: the place's painter, as the overlay calls it.
        let present = || {
            let content = slot.panel.lock().unwrap().as_ref().map(|(_, c)| c.clone())?;
            let Content::Painted(paint) = content else { return None };
            paint(OUT.0, OUT.1)
        };
        // Presents until the picture's left edge is in `x` (10 s at most).
        let shown_at = |x: std::ops::Range<u32>, what: &str| {
            let started = Instant::now();
            loop {
                if let Some(p) = present()
                    && x.contains(&origin().0)
                {
                    return p;
                }
                assert!(started.elapsed().as_secs() < 10, "{what}: shown at {:?}", origin());
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        mods_layer(vec![placed((0.0, 0.0), rect.clone())]);
        assert!(fresh());
        let picture = shown_at(0..41, "the first list");
        assert!(slot.shown.load(Ordering::Acquire));
        assert!(picture.0 >= 92 && picture.1 >= 92 && picture.2.len() == (picture.0 * picture.1) as usize);
        assert!(origin().1 <= 40);

        let first = number();
        mods_layer(vec![placed((0.0, 0.0), rect.clone())]);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(number(), first, "the same list: not painted again");

        // Two lists, no present between them: the painting thread puts the newest up by itself.
        mods_layer(vec![placed((0.5, 0.0), rect.clone())]);
        mods_layer(vec![placed((0.25, 0.0), rect)]);
        let started = Instant::now();
        while number() == first {
            assert!(started.elapsed().as_secs() < 10, "the painting thread puts the picture up");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        shown_at(240..300, "the newest list");

        mods_layer(Vec::new());
        assert!(!slot.shown.load(Ordering::Acquire) && !fresh());
    }
}
