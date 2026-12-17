//! The pacer: the thread that shows the pictures that wait, each at its
//! time, the steps between them, and what it showed ([`ShownMeter`]).

use crate::dlssfg::presenting::anchor_deadlines;
use std::sync::atomic::Ordering::Release;
use windows::Win32::Foundation::HANDLE;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::System::Threading::{
    CreateEventW, ResetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

use super::DROPPED;
use super::asking::{generated_each, held};
use super::midframe::{TARGET as MIDFRAME_TARGET, disarm, midframe_on};
use super::presenting::{PRESENTING, Shown, WAITING, pacer_wake_event, take_due};
use std::ffi::c_void;

/// Whether the steps between shown pictures start when the card has made
/// the first generated one (`PALMLINE_FG_PACE_MADE`, on unless an off word turns
/// it off) or at the title's present, as before.
pub(super) fn pace_from_made() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| pace_from_made_value(std::env::var_os("PALMLINE_FG_PACE_MADE").as_deref()))
}

/// [`pace_from_made`] of a value already read.
fn pace_from_made_value(value: Option<&std::ffi::OsStr>) -> bool {
    palmline_core::switch::asked_in("PALMLINE_FG_PACE_MADE", value).unwrap_or(true)
}

#[cfg(test)]
#[test]
fn pacing_from_the_made_picture_is_on_until_an_off_word_turns_it_off() {
    let on = |value: Option<&str>| pace_from_made_value(value.map(std::ffi::OsStr::new));
    assert!(on(None), "unset");
    assert!(on(Some("")), "empty keeps the default");
    assert!(on(Some("sometimes")), "no switch word keeps the default");
    assert!(on(Some("1")));
    for off in ["0", "0 ", "off", "False", "no", "\"0\""] {
        assert!(!on(Some(off)), "{off:?} turns it off");
    }
}

/// Whole-millisecond timeout for the event-driven pacer wait, capped at 250 ms.
/// Returns `None` for sub-millisecond remainders (< 1 ms) so we never force a
/// >= 1 ms blocking kernel wait that overshoots the quarter-frame deadline.
fn pacer_wait_ms(remaining: Duration) -> Option<u32> {
    let ms = remaining.as_millis();
    if ms == 0 {
        None
    } else {
        Some(ms.min(250) as u32)
    }
}

/// [`Presenting::anchor`]: the first generated picture the pacer waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Anchor {
    /// Our fence's value behind the picture.
    pub(crate) value: u64,
    /// The title's present: the times of the pictures that wait count from
    /// here.
    pub(crate) since: Instant,
    /// When the picture went onto the card's queue, a generation's
    /// preparation after `since`. How deep the queue is, which is how long
    /// the card took to make it, counts from here: counted from the
    /// present, a slow preparation ahead of an idle card reads as a deep
    /// queue.
    pub(crate) sent: Instant,
}

/// How long the card took to make the anchor's picture, of the `took` since
/// the title's present: what is left after the time it was prepared in.
fn queue_time(took: Duration, anchor: &Anchor) -> Duration {
    took.saturating_sub(anchor.sent.saturating_duration_since(anchor.since))
}

/// [`Presenting::let_go_of_anchor`] on its parts: the picture an `anchor`
/// waits for is counted once, as shown `now`; none without an anchor.
pub(crate) fn let_go_of(anchor: &mut Option<Anchor>, meter: &mut ShownMeter, now: Instant) {
    if anchor.take().is_some() {
        meter.shown(Shown::Generated(0), 0, now);
    }
}

/// How [`pacer`] waits, `took` into a wait for the first generated picture
/// capped at `most`.
#[derive(Debug, PartialEq, Eq)]
enum AnchorWait {
    /// On the fence's event `fence` and the wake event `wake`, at most `ms`
    /// milliseconds (on the condvar if the fence cannot be armed).
    Event {
        ms: u32,
        fence: HANDLE,
        wake: HANDLE,
    },
    /// On the fence by polling, until `most` (under a millisecond is left),
    /// and on the wake event `wake`.
    Spin { wake: HANDLE },
    /// On the condvar ([`anchor_poll`]; Windows rounds its timeout up to a
    /// whole millisecond).
    Poll,
}

/// [`AnchorWait`] for a wait `took` into its cap `most`: on the `events`
/// (the fence's and the wake event, where both were made) while the cap is
/// ahead and the midframe pacer times no completions (`observing`), polling
/// the fence for a last fraction of a millisecond, and on the condvar
/// otherwise.
fn anchor_wait(
    took: Duration,
    most: Duration,
    observing: bool,
    events: Option<(HANDLE, HANDLE)>,
) -> AnchorWait {
    let Some((fence, wake)) = events.filter(|_| took < most && !observing) else {
        return AnchorWait::Poll;
    };
    match pacer_wait_ms(most - took) {
        Some(ms) => AnchorWait::Event { ms, fence, wake },
        None => AnchorWait::Spin { wake },
    }
}

/// How long [`pacer`] sleeps before it looks at the first generated picture
/// again when no fence event can wake it: the time left under `most`, at
/// most half a millisecond, and half a millisecond once `most` has passed
/// (a wait armed for the midframe pacer goes on past it).
fn anchor_poll(most: Duration, took: Duration) -> Duration {
    let half_ms = Duration::from_micros(500);
    match most.checked_sub(took) {
        Some(left) if !left.is_zero() => left.min(half_ms),
        _ => half_ms,
    }
}

/// Clamps a measured title frame step before smoothing into `Presenting::interval`.
pub(super) fn clamp_step(step: Duration) -> Duration {
    step.clamp(Duration::from_millis(4), Duration::from_millis(160))
}

/// Maximum fence-wait / schedule-shift budget for `pacer()`'s anchor.
///
/// `present()` queues `Shown::Kept` at `interval * each / (each + 1)` after the
/// title's present, and `pacer()` adds the anchor shift to every waiting entry.
/// Capping the shift at `interval / (each + 1)` minus a small margin keeps
/// `Kept` strictly ahead of the next title present at 2x, 3x, and 4x.
pub(crate) fn anchor_wait_cap(interval: Duration, each: u32) -> Duration {
    let slot = interval / (each.max(1) + 1);
    let margin = Duration::from_millis(1).min(slot / 4);
    slot.saturating_sub(margin)
}

/// Safety fallback deadline for midframe-paced `Kept(N)` once `Gen(N)` completes
/// on the GPU at `since + took` (`took >= step / 2`).
///
/// While GPU-bound, `graphics_submitted()` normally injects `Kept(N)` earlier at
/// the 50% command-list mark of frame N+1. If the CPU stalls before reaching that
/// mark, holding `Kept(N)` past `Gen_completed + step` (`since + took + step`)
/// cannot improve pacing and only leaves the GPU idle until the stall clears.
fn midframe_safety_deadline(since: Instant, took: Duration, step: Duration) -> Instant {
    since + took + step
}

/// With the midframe point armed, where the pictures that wait go once the
/// first generated one is made, `took` after the title's present and
/// `queued` after it went onto the queue ([`queue_time`]). True: a short
/// queue, and the caller disarms the point.
fn armed_deadlines(
    waiting: &mut std::collections::VecDeque<(Instant, Shown)>,
    since: Instant,
    took: Duration,
    queued: Duration,
    step: Duration,
) -> bool {
    if queued < step / 2 {
        // A short card queue (bound by the CPU, capped, a menu): the timer
        // steps pace it.
        for (at, _) in waiting.iter_mut() {
            *at += took;
        }
        true
    } else {
        // Bound by the card: the title's picture goes at the midframe
        // point; the timer, a step behind the generated picture made, only
        // in case the next frame's lists stop before it.
        let safety = midframe_safety_deadline(since, took, step);
        for (at, _) in waiting.iter_mut() {
            *at = safety;
        }
        false
    }
}

/// How long the pacer waits for the first generated picture: `most`, the
/// cap; armed, at least four title frames and 250 ms, so a deep card queue
/// is seen through, and then the safety time of [`armed_deadlines`].
fn anchor_wait_limit(interval: Duration, most: Duration, mid_armed: bool) -> Duration {
    if mid_armed {
        interval.saturating_mul(4).max(most).max(Duration::from_millis(250))
    } else {
        most
    }
}

/// What frame generation showed ([`Presenting::show`]), for a line every 5 s (release builds
/// too): how even the pictures reach the screen with frame generation on, which the title's
/// present times (the host's line) do not say. Kept in [`Presenting`], under the lock both
/// showing paths already hold: no lock of its own.
pub(super) struct ShownMeter {
    since: Instant,
    pub(super) last: Option<Instant>,
    /// Microseconds from the picture shown before, ending on a generated picture / on the
    /// title's own. Kept apart: short steps into one kind and long into the other are the
    /// uneven pacing players see (#1479, #607), which one list of all steps hides.
    into_generated: Vec<u32>,
    into_kept: Vec<u32>,
    skipped: u64,
    /// Microseconds from the title's present until the card had made the first generated
    /// picture ([`pacer`]'s anchor), and how many waits for it ended at the cap instead.
    made_after: Vec<u32>,
    capped: u32,
    /// With the card's time summed (`PALMLINE_CARD_TIMES`): where each picture
    /// put into the window ended on the card's clock, and whether it was a
    /// generated one ([`Presenting::land`]). The steps between them are how
    /// evenly the pictures reached the window on the card, which the times
    /// on our side above guess at only (a wait at the cap counts its
    /// picture as shown at the cap).
    on_card: Vec<(u64, bool)>,
}

impl ShownMeter {
    const EVERY: Duration = Duration::from_secs(5);

    pub(super) fn new() -> Self {
        ShownMeter {
            since: Instant::now(),
            last: None,
            into_generated: Vec::new(),
            into_kept: Vec::new(),
            skipped: 0,
            made_after: Vec::new(),
            capped: 0,
            on_card: Vec::new(),
        }
    }

    /// The list that put `shown` into the window ended at `end` on the
    /// card's clock (the graphics queue's).
    pub(crate) fn on_card(&mut self, shown: Shown, end: u64) {
        self.on_card.push((end, matches!(shown, Shown::Generated(_))));
    }

    /// The steps between the pictures put into the window, on the card's
    /// clock at `hz`: their median, 95th percentile, median into a generated
    /// one and into the title's, and how many were under a quarter of the
    /// average step (two pictures reaching the window almost together; the
    /// median would hide them when every other step is one). None with fewer
    /// than two.
    fn on_card_summary(&mut self, hz: u64) -> Option<String> {
        if self.on_card.len() < 2 || hz == 0 {
            return None;
        }
        let us = |ticks: u64| (u128::from(ticks) * 1_000_000 / u128::from(hz)).min(u128::from(u32::MAX)) as u32;
        let (mut all, mut into_gen, mut into_kept) = (Vec::new(), Vec::new(), Vec::new());
        for pair in self.on_card.windows(2) {
            let ((before, _), (end, generated)) = (pair[0], pair[1]);
            let step = us(end.saturating_sub(before));
            all.push(step);
            if generated { into_gen.push(step) } else { into_kept.push(step) }
        }
        let average = all.iter().map(|&u| f64::from(u)).sum::<f64>() / all.len() as f64;
        let short = all.iter().filter(|&&u| f64::from(u) < average / 4.0).count();
        let median = percentile(&mut all, 0.5);
        Some(format!(
            "; on the card's clock, {} pictures into the window: between them median {median:.1} ms, 95th percentile {:.1}, \
             median into a generated one {:.1} ms, into the title's {:.1} ms, {short} of {} steps under a quarter of the average",
            self.on_card.len(),
            percentile(&mut all, 0.95),
            percentile(&mut into_gen, 0.5),
            percentile(&mut into_kept, 0.5),
            all.len()
        ))
    }

    /// [`pacer`]'s wait for the first generated picture, from the title's present at `since`,
    /// ended after `took`: made, or at the cap. That picture's Present call was made at the
    /// title's present, but it can reach the screen only once made: it is counted as shown
    /// then (at the cap, when the wait gave up), not at its call. Taken at its call instead,
    /// it looks shown right after the title's picture before it, and the title's picture
    /// long after it, however evenly the screen shows them.
    fn anchored(&mut self, made: bool, since: Instant, took: Duration) {
        if made {
            self.made_after.push(took.as_micros().min(u128::from(u32::MAX)) as u32);
        } else {
            self.capped += 1;
        }
        self.shown(Shown::Generated(0), 0, since + took);
    }

    /// One picture shown at `now`, after `skipped` that were late and left out.
    pub(super) fn shown(&mut self, shown: Shown, skipped: u64, now: Instant) {
        self.skipped += skipped;
        if let Some(before) = self.last.replace(now) {
            // A made time can fall before a late picture counted at its call: no panic, 0.
            let us = now.saturating_duration_since(before).as_micros().min(u128::from(u32::MAX)) as u32;
            match shown {
                Shown::Generated(_) => self.into_generated.push(us),
                Shown::Kept => self.into_kept.push(us),
            }
        }
        if now.duration_since(self.since) >= Self::EVERY {
            if let Some(line) = self.summary(now.duration_since(self.since)) {
                tracing::info!("{line}");
            }
            self.since = now;
            self.into_generated.clear();
            self.into_kept.clear();
            self.skipped = 0;
            self.made_after.clear();
            self.capped = 0;
            // The last one is the first step's start in the next line.
            let last = self.on_card.last().copied();
            self.on_card.clear();
            self.on_card.extend(last);
        }
    }

    /// The line for what was counted over `over`; none when nothing generated was shown.
    fn summary(&mut self, over: Duration) -> Option<String> {
        if self.into_generated.is_empty() {
            return None;
        }
        let (g, k) = (self.into_generated.len(), self.into_kept.len());
        let shown = (g + k) as f64 / over.as_secs_f64().max(1e-3);
        let gen_median = percentile(&mut self.into_generated, 0.5);
        let kept_median = percentile(&mut self.into_kept, 0.5);
        let mut all: Vec<u32> = self.into_generated.iter().chain(&self.into_kept).copied().collect();
        let (median, p95, p99, longest) =
            (percentile(&mut all, 0.5), percentile(&mut all, 0.95), percentile(&mut all, 0.99), percentile(&mut all, 1.0));
        let waits = self.made_after.len() as u32 + self.capped;
        let made = if waits == 0 {
            String::new()
        } else if self.made_after.is_empty() {
            // No wait completed within the cap, so there is no completion to
            // median: reporting the empty percentile's 0 would read as the
            // fastest window instead of the most capped one.
            format!(
                "; no first generated picture was made within the cap: {} of {waits} waits for it ended at the cap, \
                 so there is no completion median",
                self.capped
            )
        } else {
            format!(
                "; the first generated picture made {:.1} ms after the title's present (median of {} completed waits), {} of {waits} waits for it \
                 ended at the cap",
                percentile(&mut self.made_after, 0.5),
                self.made_after.len(),
                self.capped
            )
        };
        let hz = crate::host::host_if_initialized()
            .and_then(|h| h.queue_clock(crate::queues::GRAPHICS))
            .map_or(0, |(_, hz)| hz);
        let card = self.on_card_summary(hz).unwrap_or_default();
        Some(format!(
            "frame generation shown: {shown:.1} pictures/s ({g} generated, {k} the title's, {} late and left out); \
             between shown pictures median {median:.1} ms, 95th percentile {p95:.1}, 99th {p99:.1}, longest {longest:.1}; \
             median into a generated one {gen_median:.1} ms, into the title's {kept_median:.1} ms{made}{card}",
            self.skipped
        ))
    }
}

/// The `share` (0..=1) percentile of `v` in ms, in O(n) (`select_nth_unstable`, no sort);
/// reorders `v`. 0 for none.
fn percentile(v: &mut [u32], share: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let at = ((v.len() - 1) as f64 * share.clamp(0.0, 1.0)).round() as usize;
    f64::from(*v.select_nth_unstable(at).1) / 1e3
}

#[cfg(test)]
#[test]
fn the_card_clock_steps_tell_even_pictures_from_pairs() {
    // 1 MHz card clock: ticks are microseconds.
    let even = |meter: &mut ShownMeter| {
        for i in 0..8u64 {
            meter.on_card(if i % 2 == 0 { Shown::Generated(0) } else { Shown::Kept }, i * 16_000);
        }
    };
    let mut meter = ShownMeter::new();
    even(&mut meter);
    let line = meter.on_card_summary(1_000_000).unwrap();
    assert!(line.contains("median 16.0 ms"), "{line}");
    assert!(line.contains("0 of 7 steps under a quarter of the average"), "{line}");

    // The title's picture 2 ms after the generated one, then 30 ms to the next.
    let mut meter = ShownMeter::new();
    let mut t = 0;
    for i in 0..8u64 {
        let (shown, step) = if i % 2 == 0 { (Shown::Generated(0), 2_000) } else { (Shown::Kept, 30_000) };
        meter.on_card(shown, t);
        t += step;
    }
    let line = meter.on_card_summary(1_000_000).unwrap();
    assert!(line.contains("median into a generated one 30.0 ms, into the title's 2.0 ms"), "{line}");
    assert!(line.contains("4 of 7 steps under a quarter of the average"), "{line}");

    // Fewer than two pictures, or no clock: nothing to say.
    let mut meter = ShownMeter::new();
    meter.on_card(Shown::Kept, 5);
    assert!(meter.on_card_summary(1_000_000).is_none());
    assert!(meter.on_card_summary(0).is_none());
}

#[cfg(test)]
#[test]
fn a_picture_let_go_of_is_counted_once() {
    let t = Instant::now();
    let mut meter = ShownMeter::new();
    meter.shown(Shown::Kept, 0, t);
    let mut anchor = Some(Anchor { value: 1, since: t, sent: t });
    let_go_of(&mut anchor, &mut meter, t + Duration::from_millis(5));
    assert_eq!((anchor, meter.into_generated.len()), (None, 1));
    // No anchor: nothing to count.
    let_go_of(&mut anchor, &mut meter, t + Duration::from_millis(9));
    assert_eq!(meter.into_generated.len(), 1);
}

#[cfg(test)]
#[test]
fn the_anchor_wait_is_on_the_events_only_while_the_cap_is_ahead_and_nothing_is_timed() {
    let ms = Duration::from_millis;
    let us = Duration::from_micros;
    let (fence, wake) = (HANDLE(1 as *mut c_void), HANDLE(2 as *mut c_void));
    let events = Some((fence, wake));
    assert_eq!(
        anchor_wait(ms(1), ms(10), false, events),
        AnchorWait::Event { ms: 9, fence, wake }
    );
    assert_eq!(
        anchor_wait(us(9_500), ms(10), false, events),
        AnchorWait::Spin { wake }
    );
    // Past the cap (a midframe-armed wait), while the midframe pacer times
    // completions, or without events: the condvar.
    assert_eq!(anchor_wait(ms(10), ms(10), false, events), AnchorWait::Poll);
    assert_eq!(anchor_wait(ms(12), ms(10), false, events), AnchorWait::Poll);
    assert_eq!(anchor_wait(ms(1), ms(10), true, events), AnchorWait::Poll);
    assert_eq!(anchor_wait(ms(1), ms(10), false, None), AnchorWait::Poll);
}

#[cfg(test)]
#[test]
fn the_anchor_poll_never_underflows_or_spins() {
    let ms = Duration::from_millis;
    let us = Duration::from_micros;
    assert_eq!(anchor_poll(ms(10), ms(1)), us(500));
    assert_eq!(anchor_poll(ms(10), us(9_800)), us(200));
    // At and past the cap (a midframe-armed wait): a real sleep, no panic.
    assert_eq!(anchor_poll(ms(10), ms(10)), us(500));
    assert_eq!(anchor_poll(ms(10), ms(12)), us(500));
}

#[cfg(test)]
#[test]
fn shown_meter_tells_uneven_pacing_from_even() {
    let t = Instant::now();
    let ms = |n: u64| Duration::from_millis(n);
    // Even 2x at 40 fps shown: 12.5 ms each way.
    let mut even = ShownMeter::new();
    even.since = t;
    let mut at = t;
    for i in 0..40 {
        at += Duration::from_micros(12_500);
        even.shown(if i % 2 == 0 { Shown::Generated(0) } else { Shown::Kept }, 0, at);
    }
    let line = even.summary(ms(500)).unwrap();
    assert!(line.contains("median into a generated one 12.5 ms, into the title's 12.5 ms"), "{line}");
    // The #1479 pattern: the generated picture 2 ms after the title's, then 23 ms to the next.
    let mut uneven = ShownMeter::new();
    uneven.since = t;
    let mut at = t;
    for _ in 0..20 {
        at += ms(23);
        uneven.shown(Shown::Kept, 0, at);
        at += ms(2);
        uneven.shown(Shown::Generated(0), 0, at);
    }
    let line = uneven.summary(ms(500)).unwrap();
    assert!(line.contains("median into a generated one 2.0 ms, into the title's 23.0 ms"), "{line}");
    // What this machine showed (FSR 2x, title frames 30 ms apart): the generated picture's
    // Present call right at the title's present, 1 ms after the title's picture before it, but
    // made 14 ms later. Counted when made, the steps are 15 and 15 ms, not 1 and 29.
    let mut made = ShownMeter::new();
    made.since = t;
    let mut present = t;
    for _ in 0..20 {
        made.anchored(true, present, ms(14));
        made.shown(Shown::Kept, 0, present + ms(29));
        present += ms(30);
    }
    let line = made.summary(ms(600)).unwrap();
    assert!(line.contains("median into a generated one 15.0 ms, into the title's 15.0 ms"), "{line}");
    assert!(line.contains("made 14.0 ms after the title's present (median of 20 completed waits), 0 of 20 waits"), "{line}");
    // Every wait ended at the cap: no completed wait behind a median, so the
    // line says there is none instead of reporting 0.0 ms for it.
    let mut all_capped = ShownMeter::new();
    all_capped.since = t;
    let mut at = t;
    all_capped.shown(Shown::Kept, 0, at);
    for _ in 0..2 {
        all_capped.anchored(false, at, ms(24));
        at += ms(50);
        all_capped.shown(Shown::Kept, 0, at);
    }
    let line = all_capped.summary(ms(100)).unwrap();
    assert!(line.contains("no completion median"), "{line}");
    assert!(line.contains("2 of 2 waits for it ended at the cap"), "{line}");
    assert!(!line.contains("made 0.0 ms"), "{line}");
    // One completion behind the median, one wait at the cap: the line names both counts.
    let mut mixed = ShownMeter::new();
    mixed.since = t;
    mixed.shown(Shown::Kept, 0, t);
    mixed.anchored(true, t, ms(14));
    mixed.anchored(false, t + ms(50), ms(24));
    mixed.shown(Shown::Kept, 0, t + ms(100));
    let line = mixed.summary(ms(100)).unwrap();
    assert!(line.contains("made 14.0 ms after the title's present (median of 1 completed waits), 1 of 2 waits"), "{line}");
    // Nothing generated: no line.
    let mut off = ShownMeter::new();
    off.shown(Shown::Kept, 0, t + ms(16));
    off.shown(Shown::Kept, 0, t + ms(33));
    assert!(off.summary(ms(33)).is_none());
    // Percentiles without sorting.
    let mut v = vec![5000, 1000, 3000, 2000, 4000];
    assert_eq!(percentile(&mut v, 0.0), 1.0);
    assert_eq!(percentile(&mut v, 0.5), 3.0);
    assert_eq!(percentile(&mut v, 1.0), 5.0);
}

/// The thread that shows the pictures that wait, each at its time.
pub(super) fn pacer() {
    crate::host::frame_thread();
    let Some(host) = crate::host::host() else { return };
    // SAFETY: per-thread auto-reset event for fence completion waits.
    let fence_event = unsafe { CreateEventW(None, false, false, None) }.ok();
    let wake_event = pacer_wake_event();
    let mut presenting = held(&PRESENTING);
    loop {
        if let Some(p) = presenting.as_mut() {
            p.land();
            if midframe_on() {
                let step = p.interval / (generated_each().max(1) + 1);
                p.mid.drain(&p.fence, step);
            }
        }
        // The first generated picture not yet made: once the card has made
        // it, the pictures that wait move by the time that took, so that
        // each follows the one before by a whole step. Waits via GPU fence
        // completion event (falling back to 500 us wait only if unavailable);
        // waited for and shifted by at most `anchor_wait_cap`
        // (`interval / (each + 1) - margin`), so the title's own picture
        // (`Kept`, queued at `interval * each / (each + 1)`) always stays
        // strictly ahead of its next present across 2x, 3x, and 4x.
        // From 4x up, `anchor_deadlines` keeps `Kept` at its own time
        // and fits the generated pictures before it.
        if let Some(p) = presenting.as_mut()
            && let Some(anchor) = p.anchor
        {
            let Anchor { value, since, .. } = anchor;
            let completed = crate::completion::read(&p.fence);
            let made = crate::completion::reached(completed, value);
            // A removed device's fence: not made, and nothing to wait for.
            let lost = completed == crate::completion::LOST;
            let took = since.elapsed();
            // The queue's depth counts from when the picture was sent;
            // `took`, from the title's present, moves the pictures' times.
            let queued = queue_time(took, &anchor);
            let each = (p.waiting.len() as u32).max(generated_each()).max(1);
            let most = anchor_wait_cap(p.interval, each);
            // Armed (`PALMLINE_FG_MIDFRAME`), the anchor waits longer than
            // the cap for the picture to be made ([`anchor_wait_limit`]).
            let mid_armed = midframe_on() && MIDFRAME_TARGET.load(std::sync::atomic::Ordering::Acquire) != 0;
            let limit = anchor_wait_limit(p.interval, most, mid_armed);
            if made || lost || took >= limit {
                p.anchor = None;
                p.meter.anchored(made, since, took);
                let step = p.interval / (each + 1);
                if midframe_on() && each == 1 {
                    p.mid.note_queue_depth(queued, step);
                }
                if mid_armed {
                    if !made && !lost {
                        tracing::warn!(
                            fence = value,
                            waited = ?took,
                            "frame generation: timed out waiting for the first generated picture"
                        );
                    }
                    if armed_deadlines(&mut p.waiting, since, took, queued, step) {
                        disarm();
                    }
                } else {
                    anchor_deadlines(&mut p.waiting, since, took.min(most));
                }
            } else if let (Some(fe), Some(we)) = (fence_event, wake_event) {
                let remaining = limit.saturating_sub(took).max(Duration::from_millis(1));
                let fence = p.fence.clone();
                if let Some(wait_ms) = pacer_wait_ms(remaining) {
                    // SAFETY: live fence and event handles; reset any stale signal and drop lock before blocking.
                    let armed = unsafe {
                        let _ = ResetEvent(fe);
                        fence.SetEventOnCompletion(value, fe)
                    }
                    .is_ok();
                    if armed {
                        drop(presenting);
                        let handles = [fe, we];
                        // SAFETY: valid event handles with finite wait.
                        unsafe { WaitForMultipleObjects(&handles, false, wait_ms) };
                        presenting = held(&PRESENTING);
                        continue;
                    }
                    presenting = WAITING
                        .wait_timeout(presenting, remaining.min(Duration::from_micros(500)))
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                    continue;
                }
                // Sub-millisecond remainder (< 1 ms): avoid forcing a >= 1 ms blocking wait
                // past `limit`; poll with a zero-timeout wake check + bounded cooperative yield.
                let deadline = since + limit;
                drop(presenting);
                while Instant::now() < deadline {
                    // SAFETY: our fence and live wake event handle; 0 ms timeout never blocks.
                    let completed = crate::completion::read(&fence);
                    if crate::completion::reached(completed, value)
                        || completed == crate::completion::LOST
                        || unsafe { WaitForSingleObject(we, 0) } == WAIT_OBJECT_0
                    {
                        break;
                    }
                    std::thread::yield_now();
                }
                presenting = held(&PRESENTING);
                continue;
            } else {
                presenting = WAITING
                    .wait_timeout(presenting, limit.saturating_sub(took).clamp(Duration::from_micros(100), Duration::from_micros(500)))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
                continue;
            }
        }
        let due = presenting.as_ref().and_then(|p| p.waiting.front().map(|(at, _)| *at));
        // Presents whose card completion the midframe pacer still reads.
        let observing = midframe_on() && presenting.as_ref().is_some_and(|p| !p.mid.observe.is_empty());
        presenting = match due {
            None if observing => {
                WAITING.wait_timeout(presenting, Duration::from_micros(500)).unwrap_or_else(|e| e.into_inner()).0
            }
            None => WAITING.wait(presenting).unwrap_or_else(|e| e.into_inner()),
            Some(at) => {
                let now = Instant::now();
                if at > now {
                    let wait = if observing { (at - now).min(Duration::from_micros(500)) } else { at - now };
                    WAITING.wait_timeout(presenting, wait).unwrap_or_else(|e| e.into_inner()).0
                } else {
                    if let Some(p) = presenting.as_mut()
                        && let Some((shown, skipped)) = take_due(&mut p.waiting, now)
                    {
                        if skipped != 0 { DROPPED.fetch_add(skipped, Relaxed); }
                        let _zone = palmline_tracy::zone!("frame generation: show a waiting picture");
                        p.meter.skipped += skipped;
                        let before = p.sent;
                        p.show(host, shown);
                        if midframe_on() {
                            disarm();
                            // Only the title's picture at 2x pairs with the
                            // generated one the pacer's split is made of.
                            if p.sent > before && generated_each() == 1 && matches!(shown, Shown::Kept) {
                                p.mid.watch(p.sent, Instant::now(), false, false);
                            }
                        }
                    }
                    presenting
                }
            }
        };
    }
}

#[cfg(test)]
mod pacer_wait_tests {
    use super::*;

    #[test]
    fn sub_ms_remainder_does_not_round_up_to_one_ms() {
        assert_eq!(pacer_wait_ms(Duration::ZERO), None);
        assert_eq!(pacer_wait_ms(Duration::from_micros(1)), None);
        assert_eq!(pacer_wait_ms(Duration::from_micros(999)), None);
        assert_eq!(pacer_wait_ms(Duration::from_millis(1)), Some(1));
        assert_eq!(pacer_wait_ms(Duration::from_micros(15_900)), Some(15));
        assert_eq!(pacer_wait_ms(Duration::from_millis(500)), Some(250));
    }
}

#[cfg(test)]
mod pacing_tests {
    use super::{Duration, Instant, anchor_wait_cap, clamp_step, midframe_safety_deadline};

    #[test]
    fn clamp_step_bounds_low_fps_and_spikes() {
        assert_eq!(clamp_step(Duration::from_millis(1)), Duration::from_millis(4));
        assert_eq!(clamp_step(Duration::from_micros(33_333)), Duration::from_micros(33_333));
        assert_eq!(clamp_step(Duration::from_micros(66_667)), Duration::from_micros(66_667));
        assert_eq!(clamp_step(Duration::from_millis(120)), Duration::from_millis(120));
        assert_eq!(clamp_step(Duration::from_millis(250)), Duration::from_millis(160));
    }

    #[test]
    fn anchor_wait_cap_keeps_kept_before_next_present() {
        // 15 FPS (~66.7 ms), 30 FPS (~33.3 ms), 60 FPS (~16.7 ms), and clamped 160 ms.
        for interval in [
            Duration::from_micros(16_667),
            Duration::from_micros(33_333),
            Duration::from_micros(66_667),
            Duration::from_millis(160),
        ] {
            for each in 1..=3 {
                let step = interval / (each + 1);
                let cap = anchor_wait_cap(interval, each);
                let kept_at = step * each + cap;
                assert!(
                    kept_at < interval,
                    "each={each} interval={interval:?}: kept_at={kept_at:?} must stay < interval"
                );
                assert!(cap > Duration::ZERO, "each={each} interval={interval:?}: cap must be positive");
            }
        }
        // Verify concrete 2x caps at 15 FPS and 30 FPS (slot - 1 ms margin).
        assert_eq!(anchor_wait_cap(Duration::from_millis(66), 1), Duration::from_millis(32));
        assert_eq!(anchor_wait_cap(Duration::from_millis(34), 1), Duration::from_millis(16));
        // At 4x (each=3), cap stays below 1/4 interval so 4x never overflows the next present.
        assert_eq!(anchor_wait_cap(Duration::from_millis(64), 3), Duration::from_millis(15));
    }
}

#[cfg(test)]
mod armed_tests {
    use std::collections::VecDeque;
    use std::time::{Duration, Instant};

    use super::{Anchor, Shown, anchor_deadlines, anchor_wait_cap, anchor_wait_limit, armed_deadlines, queue_time};
    use crate::dlssfg::midframe::Midframe;

    #[test]
    fn the_armed_wait_is_bounded_and_the_plain_one_keeps_its_cap() {
        let interval = Duration::from_millis(33);
        let most = anchor_wait_cap(interval, 1);
        assert_eq!(anchor_wait_limit(interval, most, false), most);
        let limit = anchor_wait_limit(interval, most, true);
        assert_eq!(limit, Duration::from_millis(250));
        assert!(limit > most);
        assert_eq!(
            anchor_wait_limit(Duration::from_millis(100), Duration::from_millis(45), true),
            Duration::from_millis(400)
        );
        assert_eq!(anchor_wait_limit(interval, Duration::from_millis(500), true), Duration::from_millis(500));
    }

    /// A 32 ms title frame at 2x (16 ms steps) whose generated picture took
    /// 6.5 ms to prepare: sent 6.5 ms after the title's present, made by an
    /// idle card 1 ms later. The queue is short, and the title's picture
    /// follows the generated one by a step.
    #[test]
    fn preparation_time_is_not_queue_time() {
        let us = Duration::from_micros;
        let step = us(16_000);
        let present = Instant::now();
        let anchor = Anchor { value: 7, since: present, sent: present + us(6_500) };
        let made_at = us(7_500);
        let kept = |waiting: &VecDeque<(Instant, Shown)>| waiting.back().unwrap().0.duration_since(present);
        let waits = || VecDeque::from([(present + step, Shown::Kept)]);
        // Unarmed, the pacer looks at 9.5 ms.
        let mut waiting = waits();
        anchor_deadlines(&mut waiting, present, us(9_500).min(anchor_wait_cap(step * 2, 1)));
        assert!(kept(&waiting) >= made_at + step);
        // Armed, at 7.5 ms: 1 ms on the queue, short, and the timer shows it.
        let mut waiting = waits();
        let queued = queue_time(made_at, &anchor);
        assert_eq!(queued, us(1_000));
        assert!(armed_deadlines(&mut waiting, present, made_at, queued, step), "short: disarmed");
        assert_eq!(kept(&waiting), us(23_500));
        let mut mid = Midframe::new();
        mid.note_queue_depth(queued, step);
        assert_eq!(mid.target_for_present(100), 0, "and the next frame starts disarmed");
    }

    /// The same preparation ahead of a busy card: made 10 ms after it was
    /// sent. Deep: armed still, the safety a step behind the picture made.
    #[test]
    fn a_deep_queue_stays_deep_behind_a_preparation() {
        let us = Duration::from_micros;
        let step = us(16_000);
        let present = Instant::now();
        let anchor = Anchor { value: 7, since: present, sent: present + us(6_500) };
        let took = us(16_500);
        let queued = queue_time(took, &anchor);
        assert_eq!(queued, us(10_000));
        let mut waiting = VecDeque::from([(present + step, Shown::Kept)]);
        assert!(!armed_deadlines(&mut waiting, present, took, queued, step), "deep: armed still");
        assert_eq!(waiting.back().unwrap().0.duration_since(present), took + step);
        let mut mid = Midframe::new();
        mid.note_queue_depth(queued, step);
        assert_eq!(mid.target_for_present(100), 100);
        // Sent with no preparation: both times are the same.
        let at_once = Anchor { value: 8, since: present, sent: present };
        assert_eq!(queue_time(us(3_000), &at_once), us(3_000));
        // A clock read out of order never underflows.
        let odd = Anchor { value: 9, since: present + us(5), sent: present };
        assert_eq!(queue_time(us(3_000), &odd), us(3_000));
        assert_eq!(queue_time(us(1_000), &anchor), Duration::ZERO);
    }
}
