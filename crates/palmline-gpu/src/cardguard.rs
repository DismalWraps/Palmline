//! The card guard: when the card's memory in use goes past its budget, the
//! layer gives up what it holds for no picture of its own and drops texture
//! detail, rather than leave the system to page the frame's own memory or the
//! device to be removed.
//!
//! **Why.** Three tester runs went 4 to 9 GB past their budget within a
//! minute and did not come back: an RX 9070 XT (budget 15.4 GB, 151 minutes
//! steady, then 18.9 GB in use, 6-8 fps and the device removed 30 s later),
//! an Arc B580 (11.3 GB budget, 20 GB in use, 0.1 fps until the title's
//! watchdog) and an Arc B570 (9.1 GB budget, 13.4 GB). Each time the title
//! made its render targets again at a change of its settings, and let the old
//! ones go: 3.6, 5.2 and 5.8 GB in under a minute. Off NVIDIA a let-go title
//! texture's host copy stands 180 frames (`crate::host` `retire_title_texture`,
//! `PALMLINE_TEXTURE_GRACE`), 30 while the card is past its target; at the
//! frame rates such a change brings (2 frames in 54 s on the 9070 XT, 26 in
//! 53 s on the B580) none of them was freed before the end. Counted in frames
//! the grace does not end while frames do not come; and the streaming
//! pressure, which thins streamed textures, runs only on cards under 10 GiB
//! and steps by frames as well.
//!
//! **What it does.** A level ([`Level`]) is stepped at every look at the card
//! (`crate::cardmem`'s, once a frame) and once a second by a thread of its
//! own, so it moves while no frame comes. By the level:
//! - [`Level::Tight`], the use past the layer's target and within the budget:
//!   a let-go title texture's copy stands `PALMLINE_TEXTURE_GRACE_FULL` frames
//!   at most (as before). Nothing on the screen changes.
//! - [`Level::Over`], the use past the budget for [`RAISE_MS`]: the copies
//!   stand [`OVER_GRACE_FRAMES`] frames or [`OVER_GRACE_MS`], whichever ends
//!   first; streamed
//!   textures in the far and middle bands one level below the title's choice,
//!   on every card ([`pressure_floor`], the streaming pressure's level 2).
//! - [`Level::Ceiling`], the use past the budget by [`far_over`] (a sixteenth,
//!   at least 512 MB), or past it [`OVER_TO_CEILING_MS`] at the Over level:
//!   the copies go as soon as the submissions that may read them have
//!   finished; streamed textures two levels down in every band (level 4).
//!
//! A level comes down one at a time, once the use has stayed under its line
//! (the budget for Ceiling, the target for Over and Tight) for its calm
//! ([`calm_ms`]); a level taken again within [`BOUNCE_MS`] of coming down
//! doubles its calm, up to [`MOST_BOUNCES`] times, and a lowering that holds
//! that long halves it again. Coming down brings the detail back: the title
//! streams the levels in again by its own jobs.
//!
//! What it cannot drop is the title's own live targets and buffers, ray
//! tracing's structures and the driver's own memory: where those alone are
//! past the budget it says so (the line of [`Level::Ceiling`]) and the F1
//! menu's texture detail row says the card is past its budget.
//!
//! `PALMLINE_CARD_GUARD=0` turns it off: the grace and the streaming pressure
//! are then as before it. Budgets of 0 (none reported) never raise it. The
//! figures are the system's (DXGI's `QueryVideoMemoryInfo`, under Wine
//! vkd3d-proton's), with the budget `crate::cardmem` goes by.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};

/// How hard the guard acts, by how far the card's use is past its lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub(crate) enum Level {
    /// Within the target, or no figures: nothing done.
    Clear = 0,
    /// Past the target, within the budget: the grace is shortened.
    Tight = 1,
    /// Past the budget: copies freed within ten frames or a second, far
    /// textures thinned.
    Over = 2,
    /// Far past the budget: copies freed at once, every band thinned.
    Ceiling = 3,
}

impl Level {
    fn of(n: u8) -> Level {
        match n {
            1 => Level::Tight,
            2 => Level::Over,
            3 => Level::Ceiling,
            _ => Level::Clear,
        }
    }

    fn down(self) -> Level {
        Level::of((self as u8).saturating_sub(1))
    }

    /// Its name in the log line.
    fn name(self) -> &'static str {
        match self {
            Level::Clear => "clear",
            Level::Tight => "tight",
            Level::Over => "over",
            Level::Ceiling => "ceiling",
        }
    }

    /// What it does, for the log line.
    fn does(self) -> &'static str {
        match self {
            Level::Clear => "let-go title textures keep their whole grace, streamed textures as the title chooses",
            Level::Tight => "let-go title textures stand at most PALMLINE_TEXTURE_GRACE_FULL frames",
            Level::Over => {
                "let-go title textures stand ten frames or a second at most; far and middle streamed textures one level \
                 down on every card"
            }
            Level::Ceiling => {
                "let-go title textures freed once their submissions finish; streamed textures two levels down in \
                 every band"
            }
        }
    }
}

/// One look at the card, in bytes, at `at_ms` (milliseconds on any clock
/// that does not go back).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Look {
    pub(crate) at_ms: u64,
    pub(crate) used: u64,
    pub(crate) budget: u64,
    pub(crate) target: u64,
}

/// How long the use must stay past the budget before [`Level::Over`]: the
/// system's budget moves by a few hundred MB from one look to the next, and a
/// single look past it is no reason to thin anything.
pub(crate) const RAISE_MS: u64 = 1500;
/// How long [`Level::Over`] may hold the use past the budget before
/// [`Level::Ceiling`].
pub(crate) const OVER_TO_CEILING_MS: u64 = 20_000;
/// The calm of [`Level::Ceiling`] (the use at or under the budget) and of
/// [`Level::Over`] (at or under the target) before a level comes down;
/// [`Level::Tight`] comes down as soon as the use is under the target.
const CEILING_CALM_MS: u64 = 10_000;
const OVER_CALM_MS: u64 = 20_000;
/// A level taken again this soon after it came down doubles its calm; a
/// lowering that holds this long halves it again.
pub(crate) const BOUNCE_MS: u64 = 60_000;
pub(crate) const MOST_BOUNCES: u32 = 3;
/// The least of [`far_over`].
const FAR_LEAST: u64 = 512 << 20;
/// At [`Level::Over`] a let-go copy stands this many frames or this long,
/// whichever ends first: a third of a second at 30 frames a second still
/// covers a read of the next frames, and a second bounds it where the frames
/// stand still.
pub(crate) const OVER_GRACE_FRAMES: u64 = 10;
pub(crate) const OVER_GRACE_MS: u64 = 1000;

/// How far past the `budget` the use goes before [`Level::Ceiling`] at once:
/// a sixteenth of it, at least [`FAR_LEAST`].
pub(crate) fn far_over(budget: u64) -> u64 {
    (budget / 16).max(FAR_LEAST)
}

/// The calm a `level` asks for before it comes down, with `bounces`.
fn calm_ms(level: Level, bounces: u32) -> u64 {
    let base = match level {
        Level::Ceiling => CEILING_CALM_MS,
        Level::Over => OVER_CALM_MS,
        Level::Tight | Level::Clear => 0,
    };
    base << bounces.min(MOST_BOUNCES)
}

/// The guard's state: the level and the times its lines were crossed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Guard {
    pub(crate) level: Level,
    /// Since when the use has been past the budget (`None`: it is not).
    over_since: Option<u64>,
    /// Since when the level has been [`Level::Over`].
    level_since: u64,
    /// Since when the use has been under the current level's line.
    calm_since: Option<u64>,
    /// When the level last came down from [`Level::Over`] or above (the
    /// levels that change the picture), while that lowering has not yet held
    /// [`BOUNCE_MS`] nor been undone.
    lowered: Option<u64>,
    pub(crate) bounces: u32,
}

impl Guard {
    pub(crate) const NEW: Guard =
        Guard { level: Level::Clear, over_since: None, level_since: 0, calm_since: None, lowered: None, bounces: 0 };

    /// Steps by one look; the new level if it changed.
    pub(crate) fn step(&mut self, l: Look) -> Option<Level> {
        if l.budget == 0 {
            // No figures to go by: nothing is held against them.
            let was = std::mem::replace(self, Guard::NEW);
            return (was.level != Level::Clear).then_some(Level::Clear);
        }
        let now = l.at_ms;
        // A lowering that held: its doubling is taken back.
        if let Some(at) = self.lowered
            && now.saturating_sub(at) >= BOUNCE_MS
        {
            self.lowered = None;
            self.bounces = self.bounces.saturating_sub(1);
        }
        let past_budget = l.used > l.budget;
        self.over_since = if past_budget { Some(self.over_since.unwrap_or(now)) } else { None };
        let held_over = self.over_since.is_some_and(|since| now.saturating_sub(since) >= RAISE_MS);
        let wanted = if l.used > l.budget.saturating_add(far_over(l.budget)) {
            Level::Ceiling
        } else if let Some(since) = self.over_since.filter(|_| held_over) {
            // Past the budget all along since over was taken (or since it
            // went past again): the thinning did not fit it.
            if self.level >= Level::Over && now.saturating_sub(since.max(self.level_since)) >= OVER_TO_CEILING_MS {
                Level::Ceiling
            } else {
                Level::Over
            }
        } else if l.used > l.target {
            Level::Tight
        } else {
            Level::Clear
        };
        if wanted > self.level {
            if wanted >= Level::Over
                && let Some(at) = self.lowered.take()
                && now.saturating_sub(at) < BOUNCE_MS
            {
                self.bounces = (self.bounces + 1).min(MOST_BOUNCES);
            }
            return Some(self.set(wanted, now));
        }
        // The line under which the level may come down.
        let line = match self.level {
            Level::Ceiling => l.budget,
            Level::Over | Level::Tight => l.target,
            Level::Clear => return None,
        };
        if l.used > line {
            self.calm_since = None;
            return None;
        }
        let since = *self.calm_since.get_or_insert(now);
        if now.saturating_sub(since) < calm_ms(self.level, self.bounces) {
            return None;
        }
        let from = self.level;
        if from >= Level::Over {
            self.lowered = Some(now);
        }
        Some(self.set(from.down(), now))
    }

    fn set(&mut self, level: Level, now: u64) -> Level {
        if level != self.level {
            self.level_since = now;
        }
        self.level = level;
        self.calm_since = None;
        level
    }
}

/// How long a let-go title texture's host copy stands, at a level
/// ([`hold_for`]): `frames` after the frame it was let go in, or `or_ms` after
/// that moment where it is set, whichever ends first. Either way only once the
/// submissions running when it was let go have finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Hold {
    pub(crate) frames: u64,
    pub(crate) or_ms: Option<u64>,
}

impl Hold {
    /// Whether a copy let go in frame `frame` at `at_ms` is past it at frame
    /// `now` and `now_ms`.
    pub(crate) fn past(self, frame: u64, at_ms: u64, now: u64, now_ms: u64) -> bool {
        frame.saturating_add(self.frames) <= now || self.or_ms.is_some_and(|ms| now_ms.saturating_sub(at_ms) >= ms)
    }
}

/// The hold of a let-go copy at `level`, with the whole grace `grace` and the
/// one for a card past its target `full` (both in frames).
pub(crate) fn hold_for(level: Level, grace: u64, full: u64) -> Hold {
    match level {
        Level::Clear => Hold { frames: grace, or_ms: None },
        Level::Tight => Hold { frames: grace.min(full), or_ms: None },
        Level::Over => Hold { frames: grace.min(full).min(OVER_GRACE_FRAMES), or_ms: Some(OVER_GRACE_MS) },
        Level::Ceiling => Hold { frames: 0, or_ms: Some(0) },
    }
}

/// The streaming pressure's level the guard holds at least
/// (`crate::cardmem` `band_drop`): 2 past the budget (far and middle bands one
/// level down), 4 far past it (every band two levels down).
pub(crate) fn pressure_floor(level: Level) -> u32 {
    match level {
        Level::Clear | Level::Tight => 0,
        Level::Over => 2,
        Level::Ceiling => crate::cardmem::MOST_PRESSURE,
    }
}

/// Whether the guard runs: `PALMLINE_CARD_GUARD=0` (or another off word)
/// turns it off. On unless set.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::cardmem::on_unless_off("PALMLINE_CARD_GUARD");
        if !on {
            tracing::info!("card guard: off (PALMLINE_CARD_GUARD=0); the card's memory past its budget is left to the system");
        }
        on
    })
}

/// [`Guard::level`] for readers on any thread.
static LEVEL: AtomicU8 = AtomicU8::new(Level::Clear as u8);
/// How far past the budget the last look found the use, in bytes.
static OVER_BY: AtomicU64 = AtomicU64::new(0);
/// Let-go title textures freed before their whole grace, and their bytes,
/// since the last line of a change ([`freed_early`]).
static FREED: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static GUARD: Mutex<Guard> = Mutex::new(Guard::NEW);

/// The level now; [`Level::Clear`] with the guard off.
pub(crate) fn level() -> Level {
    Level::of(LEVEL.load(Relaxed))
}

/// The hold of a let-go copy now ([`hold_for`]). With the guard off, as before
/// it: the shortened grace while the last look found the use at or past the
/// target (`tight`).
pub(crate) fn hold(grace: u64, full: u64, tight: bool) -> Hold {
    if on() {
        hold_for(level(), grace, full)
    } else {
        hold_for(if tight { Level::Tight } else { Level::Clear }, grace, full)
    }
}

/// A let-go title texture of `bytes` freed before its whole grace.
pub(crate) fn freed_early(bytes: u64) {
    FREED[0].fetch_add(1, Relaxed);
    FREED[1].fetch_add(bytes, Relaxed);
}

/// The F1 menu's line while the card is past its budget: empty otherwise.
pub(crate) fn status() -> String {
    if level() < Level::Over {
        return String::new();
    }
    let mb = (OVER_BY.load(Relaxed) >> 20).to_string();
    palmline_core::i18n::format("status.card_guard_over", &[&mb])
}

/// Steps the guard by a look with `figures` (`crate::cardmem`, after each
/// look; its lock not held). Starts the guard's own thread at the first.
pub(crate) fn see(figures: Option<crate::cardmem::Figures>) {
    if !on() {
        return;
    }
    start();
    let look = figures.map_or(Look { at_ms: now_ms(), used: 0, budget: 0, target: 0 }, |f| Look {
        at_ms: now_ms(),
        used: f.used,
        budget: f.budget,
        target: f.target(),
    });
    let Ok(mut g) = GUARD.try_lock() else { return };
    OVER_BY.store(look.used.saturating_sub(look.budget), Relaxed);
    let Some(level) = g.step(look) else { return };
    LEVEL.store(level as u8, Relaxed);
    let bounces = g.bounces;
    drop(g);
    let [n, bytes] = [FREED[0].swap(0, Relaxed), FREED[1].swap(0, Relaxed)];
    let mb = |b: u64| b >> 20;
    let line = format!(
        "card guard: {} (the card's use {} MB, its budget {} MB, the target {} MB): {}; since the last change {n} let-go \
         title textures freed before their whole grace ({} MB){} (PALMLINE_CARD_GUARD=0 turns this off)",
        level.name(),
        mb(look.used),
        mb(look.budget),
        mb(look.target),
        level.does(),
        mb(bytes),
        if bounces > 0 { format!("; the calm before a lowering doubled {bounces} times") } else { String::new() },
    );
    if level >= Level::Over {
        tracing::warn!("{line}");
    } else {
        tracing::info!("{line}");
    }
    // The copies past their new hold are freed by the guard's thread within
    // its tick, or by the next submission that finishes: not here, where the
    // caller of the look may hold a lock their release takes.
}

/// Milliseconds on the host's clock.
fn now_ms() -> u64 {
    crate::host::now_ms()
}

/// How often the guard's thread looks at the card.
const TICK_MS: u64 = 1000;

/// Starts, once, the thread that steps the guard while no frame comes: a look
/// a second (one call to the system's figures), and at [`Level::Over`] or
/// above the let-go copies past their hold freed.
fn start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let spawned = std::thread::Builder::new().name("palmline-card-guard".into()).spawn(|| {
            loop {
                std::thread::sleep(std::time::Duration::from_millis(TICK_MS));
                // The look steps the guard ([`see`]).
                let _ = crate::cardmem::figures();
                if level() >= Level::Over {
                    crate::host::bury_late_now();
                }
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "card guard: no thread of its own; it steps at the frames' looks alone");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;

    /// A look at `ms` with `used_mb` in use of a budget of `budget_mb` and
    /// the usual target (a sixteenth under).
    fn look(ms: u64, used_mb: u64, budget_mb: u64) -> Look {
        let budget = budget_mb * MB;
        Look { at_ms: ms, used: used_mb * MB, budget, target: budget - budget / 16 }
    }

    /// Steps `g` once a second from `from_s` to `to_s` (inclusive) at `used`.
    fn hold_at(g: &mut Guard, from_s: u64, to_s: u64, used_mb: u64, budget_mb: u64) -> Vec<(u64, Level)> {
        (from_s..=to_s).filter_map(|s| g.step(look(s * 1000, used_mb, budget_mb)).map(|l| (s, l))).collect()
    }

    #[test]
    fn within_the_target_nothing_moves() {
        let mut g = Guard::NEW;
        assert!(hold_at(&mut g, 0, 600, 13_000, 15_000).is_empty());
        assert_eq!(g.level, Level::Clear);
        assert_eq!(pressure_floor(g.level), 0);
        assert_eq!(hold_for(g.level, 180, 30), Hold { frames: 180, or_ms: None });
    }

    #[test]
    fn past_the_target_within_the_budget_only_shortens_the_grace() {
        let mut g = Guard::NEW;
        // Target 14062 of 15000.
        assert_eq!(g.step(look(0, 14_500, 15_000)), Some(Level::Tight));
        assert!(hold_at(&mut g, 1, 300, 14_900, 15_000).is_empty());
        assert_eq!(pressure_floor(g.level), 0, "no texture is thinned within the budget");
        assert_eq!(hold_for(g.level, 180, 30).frames, 30);
        // Under the target: down at once (nothing to bring back).
        assert_eq!(g.step(look(301_000, 13_900, 15_000)), Some(Level::Clear));
    }

    #[test]
    fn a_single_look_past_the_budget_is_no_reason() {
        let mut g = Guard::NEW;
        assert_eq!(g.step(look(0, 15_100, 15_000)), Some(Level::Tight));
        assert_eq!(g.step(look(1000, 14_900, 15_000)), None);
        assert_eq!(g.step(look(2000, 15_100, 15_000)), None);
        assert_eq!(g.step(look(3000, 14_900, 15_000)), None);
        assert_eq!(g.level, Level::Tight);
        // Past it for RAISE_MS: over.
        assert_eq!(g.step(look(4000, 15_100, 15_000)), None);
        assert_eq!(g.step(look(4000 + RAISE_MS, 15_100, 15_000)), Some(Level::Over));
        assert_eq!(pressure_floor(g.level), 2);
    }

    #[test]
    fn far_past_the_budget_is_the_ceiling_at_once() {
        let mut g = Guard::NEW;
        // 15000 + 937 (a sixteenth).
        assert_eq!(g.step(look(0, 15_900, 15_000)), Some(Level::Tight), "937 MB: not yet far");
        let mut g = Guard::NEW;
        assert_eq!(g.step(look(0, 16_000, 15_000)), Some(Level::Ceiling));
        assert_eq!(pressure_floor(g.level), 4);
        assert_eq!(hold_for(g.level, 180, 30), Hold { frames: 0, or_ms: Some(0) });
        // A small card: at least 512 MB.
        assert_eq!(far_over(7 * GB), 512 * MB);
        assert_eq!(far_over(16 * GB), GB);
    }

    #[test]
    fn over_that_does_not_fit_becomes_the_ceiling() {
        let mut g = Guard::NEW;
        let changes = hold_at(&mut g, 0, 40, 15_300, 15_000);
        assert_eq!(changes[0], (0, Level::Tight));
        assert_eq!(changes[1], (2, Level::Over), "past the budget 1.5 s");
        assert_eq!(changes[2], (22, Level::Ceiling), "20 s at over and still past it");
        assert_eq!(changes.len(), 3);
    }

    #[test]
    fn over_that_fitted_for_a_while_starts_its_count_again() {
        let mut g = Guard::NEW;
        hold_at(&mut g, 0, 2, 15_300, 15_000);
        assert_eq!(g.level, Level::Over);
        // The thinning fitted: within the budget, over the target, for minutes.
        assert!(hold_at(&mut g, 3, 300, 14_800, 15_000).is_empty());
        // Past the budget again: over holds it 20 s before the ceiling.
        let changes = hold_at(&mut g, 301, 330, 15_300, 15_000);
        assert_eq!(changes, vec![(321, Level::Ceiling)]);
    }

    #[test]
    fn levels_come_down_one_at_a_time_after_their_calm() {
        let mut g = Guard::NEW;
        g.step(look(0, 17_000, 15_000));
        assert_eq!(g.level, Level::Ceiling);
        // At the budget's line but over the target: the ceiling comes down to over after 10 s.
        let changes = hold_at(&mut g, 1, 60, 14_500, 15_000);
        assert_eq!(changes, vec![(11, Level::Over)]);
        // Over stays while past the target.
        assert_eq!(g.level, Level::Over);
        // Under the target: over comes down after 20 s, then tight at once.
        let changes = hold_at(&mut g, 61, 120, 13_500, 15_000);
        assert_eq!(changes, vec![(81, Level::Tight), (82, Level::Clear)]);
    }

    #[test]
    fn a_level_taken_again_soon_doubles_its_calm() {
        let mut g = Guard::NEW;
        assert_eq!(hold_at(&mut g, 0, 2, 15_300, 15_000).last(), Some(&(2, Level::Over)));
        assert_eq!(hold_at(&mut g, 3, 30, 13_500, 15_000), vec![(23, Level::Tight), (24, Level::Clear)]);
        // The detail came back and the card is past its budget again 10 s later.
        assert_eq!(hold_at(&mut g, 34, 36, 15_300, 15_000).last(), Some(&(36, Level::Over)));
        assert_eq!(g.bounces, 1);
        // Now 40 s of calm.
        let changes = hold_at(&mut g, 37, 100, 13_500, 15_000);
        assert_eq!(changes[0], (77, Level::Tight));
        // A lowering that holds a minute takes the doubling back.
        hold_at(&mut g, 101, 140, 13_500, 15_000);
        assert_eq!(g.bounces, 0);
    }

    #[test]
    fn the_doubling_has_a_most() {
        let mut g = Guard::NEW;
        let mut s = 0;
        for _ in 0..6 {
            while g.level < Level::Over {
                g.step(look(s * 1000, 15_300, 15_000));
                s += 1;
            }
            while g.level > Level::Clear {
                g.step(look(s * 1000, 13_500, 15_000));
                s += 1;
            }
        }
        assert_eq!(g.bounces, MOST_BOUNCES);
        assert_eq!(calm_ms(Level::Over, g.bounces), OVER_CALM_MS * 8);
    }

    #[test]
    fn no_budget_is_no_pressure() {
        let mut g = Guard::NEW;
        g.step(look(0, 17_000, 15_000));
        assert_eq!(g.step(Look { at_ms: 1000, used: 17 * GB, budget: 0, target: 0 }), Some(Level::Clear));
        assert_eq!(g.step(Look { at_ms: 2000, used: 17 * GB, budget: 0, target: 0 }), None);
    }

    #[test]
    fn holds_end_by_frames_or_by_time() {
        // Whole grace: 180 frames, however long.
        let h = hold_for(Level::Clear, 180, 30);
        assert!(!h.past(100, 0, 279, 3_600_000));
        assert!(h.past(100, 0, 280, 0));
        // Over: ten frames, or a second with fewer.
        let h = hold_for(Level::Over, 180, 30);
        assert!(!h.past(100, 5000, 109, 5999));
        assert!(h.past(100, 5000, 100, 6000));
        assert!(h.past(100, 5000, 110, 5001));
        // NVIDIA's grace of 0 stays 0 at every level.
        assert_eq!(hold_for(Level::Over, 0, 30).frames, 0);
        assert!(hold_for(Level::Tight, 0, 30).past(5, 0, 5, 0));
        // Ceiling: at once.
        assert!(hold_for(Level::Ceiling, 180, 30).past(100, 5000, 100, 5000));
    }

    /// Replays a card-memory trace made from a run's log (`PALMLINE_GUARD_TRACE`, a CSV of
    /// `t_ms,used_mb,budget_mb,streamed_mb,frame,letgo_mb,small`: the meter's samples of the
    /// card's use and budget, the frames, the streamed textures' pool, and bursts of title
    /// textures let go) through the guard, once a second, and prints what it would have done.
    ///
    /// The model: the logged use, less the let-go copies the guard freed before the log's whole
    /// grace (`PALMLINE_GUARD_GRACE` frames, 180) freed them, less the streamed textures thinned
    /// past the log's own on a card of 10 GiB or more (a texture one level down keeps a quarter of
    /// its bytes, two levels a sixteenth; the near band holds 40% of the banded bytes, 30% of the
    /// pool has no bands; the pool follows the level with a time constant of
    /// `PALMLINE_GUARD_TAU_S`, 60 s). A small card's own streaming pressure is taken to have been
    /// at the guard's floor already. Not a test of the code's correctness: run with
    /// `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn replay_a_trace() {
        let Some(path) = std::env::var_os("PALMLINE_GUARD_TRACE") else { return };
        let grace: u64 = std::env::var("PALMLINE_GUARD_GRACE").ok().and_then(|v| v.parse().ok()).unwrap_or(180);
        let tau: f64 = std::env::var("PALMLINE_GUARD_TAU_S").ok().and_then(|v| v.parse().ok()).unwrap_or(60.0);
        let text = std::fs::read_to_string(path).unwrap();
        // (t, used, budget, streamed, frame, letgo, small), MB and ms.
        let rows: Vec<[u64; 7]> = text
            .lines()
            .skip(1)
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let v: Vec<u64> = l.split(',').map(|x| x.trim().parse().unwrap()).collect();
                [v[0], v[1], v[2], v[3], v[4], v[5], v[6]]
            })
            .collect();
        let small = rows.iter().any(|r| r[6] != 0);
        let meters: Vec<&[u64; 7]> = rows.iter().filter(|r| r[5] == 0).collect();
        let target_of = |budget: u64| {
            if small {
                (budget - (budget / 32).max(160 * MB)).min(budget / 100 * 85)
            } else {
                budget - (budget / 16).max(256 * MB)
            }
        };
        // Let-go copies: (t, frame, bytes, freed by the guard at, freed by the log at).
        struct LetGo {
            t: u64,
            frame: u64,
            bytes: u64,
            guard: Option<u64>,
            log: Option<u64>,
        }
        let mut copies: Vec<LetGo> = rows
            .iter()
            .filter(|r| r[5] != 0)
            .map(|r| LetGo { t: r[0], frame: r[4], bytes: r[5] * MB, guard: None, log: None })
            .collect();
        for c in &mut copies {
            c.log = meters.iter().find(|m| m[0] >= c.t && m[4] >= c.frame + grace).map(|m| m[0]);
        }
        let end = rows.last().unwrap()[0];
        let mut g = Guard::NEW;
        let (mut saving, mut peak_saving) = (0f64, 0f64);
        let mut worst = [0i64; 2];
        let mut secs_over = [0u64; 2];
        let mut secs_far = [0u64; 2];
        let mut freed_bytes = 0u64;
        let mut last_print = 0u64;
        println!("  t s | logged MB | modelled MB | budget | level   | floor | let-go freed MB | thinned MB");
        let mut t = 0u64;
        while t <= end {
            let Some(m) = meters.iter().rev().find(|m| m[0] <= t).or(meters.first()) else { break };
            let (used, budget, streamed, frame) = (m[1] * MB, m[2] * MB, m[3] * MB, m[4]);
            let held_off: u64 = copies
                .iter()
                .filter(|c| c.guard.is_some_and(|g| g <= t) && c.log.is_none_or(|l| l > t))
                .map(|c| c.bytes)
                .sum();
            let modelled = used.saturating_sub(held_off).saturating_sub(saving as u64);
            let changed = g.step(Look { at_ms: t, used: modelled, budget, target: target_of(budget) });
            let hold = hold_for(g.level, grace, 30);
            for c in copies.iter_mut().filter(|c| c.t <= t && c.guard.is_none()) {
                if hold.past(c.frame, c.t, frame, t) && c.log.is_none_or(|l| l > t) {
                    c.guard = Some(t);
                    freed_bytes += c.bytes;
                }
            }
            if !small {
                let keep = match pressure_floor(g.level) {
                    0 => 1.0,
                    2 => 0.3 + 0.7 * (0.4 + 0.6 * 0.25),
                    _ => 0.3 + 0.7 * 0.0625,
                };
                let aim = streamed as f64 * (1.0 - keep);
                saving += (aim - saving) * (1.0 - (-1.0 / tau).exp());
                peak_saving = peak_saving.max(saving);
            }
            for (i, u) in [used, modelled].into_iter().enumerate() {
                worst[i] = worst[i].max(u as i64 - budget as i64);
                secs_over[i] += u64::from(u > budget);
                secs_far[i] += u64::from(u > budget + far_over(budget));
            }
            if changed.is_some() || t >= last_print + 60_000 || t == end / 1000 * 1000 {
                last_print = t;
                println!(
                    "{:>6} | {:>9} | {:>11} | {:>6} | {:<7} | {:>5} | {:>15} | {:>10}",
                    t / 1000,
                    used / MB,
                    modelled / MB,
                    budget / MB,
                    g.level.name(),
                    pressure_floor(g.level),
                    freed_bytes / MB,
                    (saving as u64) / MB
                );
            }
            t += 1000;
        }
        println!(
            "summary: past the budget at most {} MB logged, {} MB modelled; seconds past it {} logged, {} modelled; \
             seconds far past it (a sixteenth, at least 512 MB) {} logged, {} modelled; let-go copies freed early {} MB; \
             streamed textures thinned at most {} MB",
            worst[0] / MB as i64,
            worst[1] / MB as i64,
            secs_over[0],
            secs_over[1],
            secs_far[0],
            secs_far[1],
            freed_bytes / MB,
            peak_saving as u64 / MB
        );
    }

    #[test]
    fn with_the_guard_off_the_grace_is_as_before() {
        // `hold` reads the switch; the rule it falls back on is hold_for's.
        assert_eq!(hold_for(Level::Tight, 180, 30), Hold { frames: 30, or_ms: None });
        assert_eq!(hold_for(Level::Clear, 180, 30), Hold { frames: 180, or_ms: None });
        if std::env::var_os("PALMLINE_CARD_GUARD").is_none() {
            assert!(on());
        }
    }
}
