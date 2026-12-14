//! The title's threads and the background's workers in the driver at once.
//!
//! In play a title thread that needs a pipeline nobody made yet makes it on
//! its own thread (`super::claims::make_here`), while up to four background
//! workers (`super::background`) create pipelines from their blobs beside
//! it. One such creation took 599 ms in the driver against some 5 to 10 ms
//! for one from its blob at the hold (bg-new2, 2026-12-13, a mesh and pixel
//! pipeline). Whether the workers' creations hold up the title's (a lock in
//! the driver, or the processors) is measured here: each creation a title
//! thread makes in play, with how many background makes were under way when
//! it began, and the background's own creations in the world, are timed and
//! said in the log ([`tick`]).
//!
//! What it found (RTX 5090, the car route, 2026-12-13): no such hold-up. A
//! title thread's creation from its blob took 3.3 ms on average (17 ms at
//! most) with four background creations under way, 4.8 ms (24 ms at most)
//! with the full hold and no background. What is slow is a pipeline with a
//! mesh shader: from its blob it took 15 ms on average and up to 415 ms in
//! the driver, one without 0.3 ms. So the background makes those with a mesh
//! shader first (`super::workers`), and the 599 ms one is made long before a
//! draw needs it. While the background runs in the world a frame took some
//! 3 to 4 ms longer at the same draws a frame; after it, with some 86,000
//! kept resident, as long as with the full hold or with none kept (within
//! 1 ms). Staying back moves the background's work out of the world's load
//! and its first seconds.
//!
//! The background stays back ([`holds_back`]) while a title thread waits
//! for a pipeline, for [`AFTER_TITLE`] after one made one, while the title's
//! own queue has pipelines in it (its world's load), and for [`AFTER_WORLD`]
//! after the render phases were built: a worker starts no new pipeline
//! then, what it is making it finishes. A draw that needs one still queued
//! in the background makes it on its own thread as before.
//!
//! `PALMLINE_PIPELINE_BACKGROUND_YIELD`: on unless `0`, `off`, `false` or
//! `no` (then the workers go on beside the title, timed the same).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::Pending;

/// How long the background stays back after a title thread made one.
pub(super) const AFTER_TITLE: Duration = Duration::from_secs(2);

/// How long the background stays back after the render phases were built
/// (the world's first seconds, where it streams the most).
pub(super) const AFTER_WORLD: Duration = Duration::from_secs(20);

/// How long a background worker that stays back sleeps before it looks again.
pub(super) const LOOK_AGAIN: Duration = Duration::from_millis(20);

/// `PALMLINE_PIPELINE_BACKGROUND_YIELD`: on unless `0`, `off`, `false` or `no`.
pub(super) fn parse_yield(value: Option<&str>) -> bool {
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

fn yield_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_yield(std::env::var("PALMLINE_PIPELINE_BACKGROUND_YIELD").ok().as_deref());
        tracing::info!(
            on,
            after_title_s = AFTER_TITLE.as_secs(),
            after_world_s = AFTER_WORLD.as_secs(),
            "pipelines: the background stays back while the title makes or waits for one, while its own queue has \
             any, and in the world's first seconds (PALMLINE_PIPELINE_BACKGROUND_YIELD=0: it goes on beside them)"
        );
        on
    })
}

/// Milliseconds since this was first asked: the clock of [`BACK_UNTIL`].
fn now_ms() -> u64 {
    static ZERO: OnceLock<Instant> = OnceLock::new();
    u64::try_from(ZERO.get_or_init(Instant::now).elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Until when ([`now_ms`]) the background stays back.
static BACK_UNTIL: AtomicU64 = AtomicU64::new(0);

/// Whether the render phases were built (the world runs).
static IN_WORLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The title's render phases are built: its world begins.
pub(super) fn world_began() {
    IN_WORLD.store(true, Ordering::Relaxed);
    BACK_UNTIL.fetch_max(now_ms() + AFTER_WORLD.as_millis() as u64, Ordering::Relaxed);
}

/// Whether the background stays back: a title thread waits for a pipeline
/// (`title_waiting`), the title's own queue has some that are not stuck
/// (`title_queue`, `stuck`), or `now` is before `until`.
pub(super) fn stays_back(title_waiting: bool, title_queue: u64, stuck: bool, now: u64, until: u64) -> bool {
    title_waiting || (title_queue > 0 && !stuck) || now < until
}

/// Whether a background worker starts no new pipeline now ([`stays_back`]).
pub(super) fn holds_back() -> bool {
    yield_on()
        && stays_back(
            super::waits::IN_WAIT.load(Ordering::Relaxed) > 0,
            super::waits::WAITING.load(Ordering::Relaxed),
            super::hold::stuck(),
            now_ms(),
            BACK_UNTIL.load(Ordering::Relaxed),
        )
}

/// A background worker stayed back for `slept`.
pub(super) fn held_back(slept: Duration) {
    HELD_BACK_US.fetch_add(slept.as_micros() as u64, Ordering::Relaxed);
}

static HELD_BACK_US: AtomicU64 = AtomicU64::new(0);

/// Background makes under way now.
static MAKING: AtomicU64 = AtomicU64::new(0);

/// Count, total and longest of some creations, in microseconds.
struct Timed([AtomicU64; 3]);

impl Timed {
    const fn new() -> Timed {
        Timed([AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)])
    }

    fn add(&self, took: Duration) {
        let us = u64::try_from(took.as_micros()).unwrap_or(u64::MAX);
        self.0[0].fetch_add(1, Ordering::Relaxed);
        self.0[1].fetch_add(us, Ordering::Relaxed);
        self.0[2].fetch_max(us, Ordering::Relaxed);
    }

    /// Count, total ms, longest ms.
    fn read(&self) -> (u64, f64, f64) {
        let [n, total, longest] = &self.0;
        (n.load(Ordering::Relaxed), total.load(Ordering::Relaxed) as f64 / 1e3, longest.load(Ordering::Relaxed) as f64 / 1e3)
    }
}

/// The title's own creations in play from their blobs, in the driver's call:
/// with no background make under way when it began, and with one or more.
static TITLE_ALONE: Timed = Timed::new();
static TITLE_BESIDE: Timed = Timed::new();
/// The title's own creations in play compiled without a blob.
static TITLE_COMPILED: Timed = Timed::new();
/// Title waits for a pipeline a background worker was making.
static WAITED_ON_BACKGROUND: Timed = Timed::new();
/// The background's creations from their blobs in the world, all and those
/// with a mesh shader.
static BACKGROUND_IN_WORLD: Timed = Timed::new();
static BACKGROUND_MESH_IN_WORLD: Timed = Timed::new();
/// The background's creations compiled in the world (no blob, or one the
/// driver refused): what a translator change or a new driver leaves it.
static BACKGROUND_COMPILED_IN_WORLD: Timed = Timed::new();

/// Whether `p` has a mesh shader.
pub(super) fn has_mesh(p: &Pending) -> bool {
    p.shaders.iter().any(|s| s.stage == "mesh")
}

/// A background worker begins to make one.
pub(super) fn background_begins() {
    MAKING.fetch_add(1, Ordering::Relaxed);
    let _ = crate::pipeline::blobs::take_last_driver();
}

/// A background worker made `p`.
pub(super) fn background_ends(p: &Pending) {
    MAKING.fetch_sub(1, Ordering::Relaxed);
    if let Some((from_blob, driver)) = crate::pipeline::blobs::take_last_driver()
        && IN_WORLD.load(Ordering::Relaxed)
    {
        if !from_blob {
            BACKGROUND_COMPILED_IN_WORLD.add(driver);
        } else {
            BACKGROUND_IN_WORLD.add(driver);
            if has_mesh(p) {
                BACKGROUND_MESH_IN_WORLD.add(driver);
            }
        }
    }
}

/// A title thread begins to make one in play: the background makes under
/// way, and when. `None` while the title is held (every thread makes then).
pub(super) fn title_begins() -> Option<(u64, Instant)> {
    if super::hold::warming_up() {
        return None;
    }
    let _ = crate::pipeline::blobs::take_last_driver();
    Some((MAKING.load(Ordering::Relaxed), Instant::now()))
}

/// A title thread made `p` ([`title_begins`]): timed, and the background
/// stays back for [`AFTER_TITLE`].
pub(super) fn title_ends(p: &Pending, began: Option<(u64, Instant)>) {
    let Some((beside, at)) = began else { return };
    BACK_UNTIL.fetch_max(now_ms() + AFTER_TITLE.as_millis() as u64, Ordering::Relaxed);
    let took = at.elapsed();
    let Some((from_blob, driver)) = crate::pipeline::blobs::take_last_driver() else { return };
    match (from_blob, beside > 0) {
        (false, _) => TITLE_COMPILED.add(driver),
        (true, false) => TITLE_ALONE.add(driver),
        (true, true) => TITLE_BESIDE.add(driver),
    }
    // Said for the first 32 and then at each power of two.
    static SAID: AtomicU64 = AtomicU64::new(0);
    let nth = SAID.fetch_add(1, Ordering::Relaxed) + 1;
    if nth <= 32 || nth.is_power_of_two() {
        tracing::info!(
            ms = format_args!("{:.1}", took.as_secs_f64() * 1e3),
            driver_ms = format_args!("{:.1}", driver.as_secs_f64() * 1e3),
            from_blob,
            background_making_at_its_start = beside,
            background_making_at_its_end = MAKING.load(Ordering::Relaxed),
            mesh = has_mesh(p),
            nth,
            pso = %p.key,
            "pipelines: a title thread made one in play"
        );
    }
}

/// A title thread waited `waited` for a pipeline that the worker `maker`
/// (`super::priority::worker_id`, 0: none) was making.
pub(super) fn title_waited(waited: Duration, maker: u32) {
    if maker > 0 && super::workers::is_background_slot(maker as usize - 1) && !super::hold::warming_up() {
        WAITED_ON_BACKGROUND.add(waited);
    }
}

/// Says the counts every [`SAY_EVERY`] when they changed (called by the
/// progress thread every quarter second).
pub(super) fn tick() {
    const SAY_EVERY: Duration = Duration::from_secs(30);
    static SAID: std::sync::Mutex<Option<(Instant, [u64; 6])>> = std::sync::Mutex::new(None);
    let alone = TITLE_ALONE.read();
    let beside = TITLE_BESIDE.read();
    let compiled = TITLE_COMPILED.read();
    let waited = WAITED_ON_BACKGROUND.read();
    let world = BACKGROUND_IN_WORLD.read();
    let mesh = BACKGROUND_MESH_IN_WORLD.read();
    let background_compiled = BACKGROUND_COMPILED_IN_WORLD.read();
    // (The background's counts too: a line while only it makes them.)
    let counts = [alone.0, beside.0, compiled.0, waited.0, world.0, background_compiled.0];
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.is_some_and(|(at, last)| at.elapsed() < SAY_EVERY || last == counts) || counts == [0; 6] {
        return;
    }
    *said = Some((Instant::now(), counts));
    let f = |t: (u64, f64, f64)| format!("{} {:.0} ms longest {:.1}", t.0, t.1, t.2);
    tracing::info!(
        title_from_blob_alone = %f(alone),
        title_from_blob_beside_the_background = %f(beside),
        title_compiled = %f(compiled),
        title_waited_on_a_background_worker = %f(waited),
        background_from_blob_in_the_world = %f(world),
        background_mesh_from_blob_in_the_world = %f(mesh),
        background_compiled_in_the_world = %f(background_compiled),
        background_held_back_s = format_args!("{:.1}", HELD_BACK_US.load(Ordering::Relaxed) as f64 / 1e6),
        "pipelines in play: the title's own creations (in the driver's call; alone: no background make under way when \
         it began), its waits for a background worker, and the background's creations in the world"
    );
}

#[cfg(test)]
mod tests {
    use super::{parse_yield, stays_back};

    #[test]
    fn the_yield_switch_is_on_unless_turned_off() {
        assert!(parse_yield(None));
        assert!(parse_yield(Some("1")));
        for off in ["0", "off", "False", " no "] {
            assert!(!parse_yield(Some(off)), "{off}");
        }
    }

    #[test]
    fn the_background_stays_back_for_the_title() {
        assert!(!stays_back(false, 0, false, 10_000, 9_000));
        assert!(stays_back(true, 0, false, 10_000, 0));
        assert!(stays_back(false, 3, false, 10_000, 0));
        // A queue that is stuck holds nothing back.
        assert!(!stays_back(false, 3, true, 10_000, 0));
        assert!(stays_back(false, 0, false, 10_000, 10_001));
    }
}
