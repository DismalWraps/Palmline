//! A fresh reading for each game tick (`PALMLINE_INPUT_POLL_AT_TICK`, on
//! by default): the tick, after the driver's latency sleep, asks the poll
//! thread for a poll and waits for it at most [`MOST_WAIT`], so the title
//! reads the host's state of that moment instead of one up to a poll
//! period old. The poll thread keeps its period for the time between
//! ticks (menus, loads, a title that never ticks in game).
use std::ffi::OsStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// The longest a tick waits for its poll: one is far shorter (a host read
/// and our mapping), and a slow host must not hold up the frame.
const MOST_WAIT: Duration = Duration::from_millis(2);

/// The poll thread's turns.
pub(super) static FRESH: Fresh = Fresh::new();
/// The poll thread runs (`Hub::start`): a tick has someone to ask.
pub(super) static POLLING: AtomicBool = AtomicBool::new(false);
/// When the newest reading was published (`super::now`, us; 0: none yet).
static PUBLISHED: AtomicU64 = AtomicU64::new(0);

/// Since the last stats line: ticks, the age of the newest reading at
/// them (sum and most, us), fresh polls asked, those in time, the wait.
static TICKS: AtomicU64 = AtomicU64::new(0);
static AGE_SUM: AtomicU64 = AtomicU64::new(0);
static AGE_MOST: AtomicU64 = AtomicU64::new(0);
static ASKED: AtomicU64 = AtomicU64::new(0);
static IN_TIME: AtomicU64 = AtomicU64::new(0);
static WAITED: AtomicU64 = AtomicU64::new(0);

struct Turns {
    /// Polls asked for so far.
    asked: u64,
    /// The newest asked for that a finished poll began after.
    served: u64,
}

pub(super) struct Fresh {
    turns: Mutex<Turns>,
    /// A tick asked.
    wake: Condvar,
    /// A poll finished.
    done: Condvar,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Fresh {
    const fn new() -> Self {
        Fresh {
            turns: Mutex::new(Turns { asked: 0, served: 0 }),
            wake: Condvar::new(),
            done: Condvar::new(),
        }
    }

    /// The poll thread: waits `period`, or less when a tick asks; the turn
    /// to mark [`served`](Self::served) once the poll that follows is done.
    pub(super) fn next_turn(&self, period: Duration) -> u64 {
        let turns = lock(&self.turns);
        let (turns, _) = self
            .wake
            .wait_timeout_while(turns, period, |t| t.asked == t.served)
            .unwrap_or_else(PoisonError::into_inner);
        turns.asked
    }

    /// The poll begun at `turn` is done.
    pub(super) fn served(&self, turn: u64) {
        let mut turns = lock(&self.turns);
        turns.served = turns.served.max(turn);
        drop(turns);
        self.done.notify_all();
    }

    /// A tick asks for a poll and waits for it at most `most`: whether one
    /// begun after the asking finished in that time.
    pub(super) fn ask(&self, most: Duration) -> bool {
        let mut turns = lock(&self.turns);
        turns.asked += 1;
        let mine = turns.asked;
        self.wake.notify_one();
        let (turns, _) = self
            .done
            .wait_timeout_while(turns, most, |t| t.served < mine)
            .unwrap_or_else(PoisonError::into_inner);
        turns.served >= mine
    }
}

/// Whether a value of `PALMLINE_INPUT_POLL_AT_TICK` asks for a fresh
/// reading at each tick; unset or empty: yes.
pub(super) fn wanted_by(value: Option<&OsStr>) -> bool {
    palmline_core::switch::asked_in("PALMLINE_INPUT_POLL_AT_TICK", value).unwrap_or(true)
}

/// Whether ticks ask for a fresh reading in this run, read once.
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = wanted_by(std::env::var_os("PALMLINE_INPUT_POLL_AT_TICK").as_deref());
        let how = if on { "a fresh reading at each game tick" } else { "the poll's period alone" };
        tracing::info!("input: {how} (PALMLINE_INPUT_POLL_AT_TICK)");
        on
    })
}

/// A poll published its reading at `now` (`super::now`).
pub(super) fn published(now: u64) {
    PUBLISHED.store(now.max(1), Ordering::Relaxed);
}

/// Just before a game tick, after the driver's latency sleep.
pub(super) fn before_tick() {
    if !POLLING.load(Ordering::Relaxed) {
        return;
    }
    if on() {
        let asked = Instant::now();
        let in_time = FRESH.ask(MOST_WAIT);
        ASKED.fetch_add(1, Ordering::Relaxed);
        IN_TIME.fetch_add(u64::from(in_time), Ordering::Relaxed);
        WAITED.fetch_add(asked.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
    let published = PUBLISHED.load(Ordering::Relaxed);
    if published != 0 {
        let age = super::now().saturating_sub(published);
        TICKS.fetch_add(1, Ordering::Relaxed);
        AGE_SUM.fetch_add(age, Ordering::Relaxed);
        AGE_MOST.fetch_max(age, Ordering::Relaxed);
    }
}

/// The ticks since the last call, for the input stats line; `None`
/// without any.
pub(super) fn report() -> Option<String> {
    let ticks = TICKS.swap(0, Ordering::Relaxed);
    let sum = AGE_SUM.swap(0, Ordering::Relaxed);
    let most = AGE_MOST.swap(0, Ordering::Relaxed);
    let asked = ASKED.swap(0, Ordering::Relaxed);
    let in_time = IN_TIME.swap(0, Ordering::Relaxed);
    let waited = WAITED.swap(0, Ordering::Relaxed);
    if ticks == 0 {
        return None;
    }
    let ms = |us: u64| us as f64 / 1000.0;
    let fresh = if asked == 0 {
        "no fresh polls (PALMLINE_INPUT_POLL_AT_TICK off)".to_string()
    } else {
        format!(
            "fresh polls {in_time} of {asked} in time, waited {:.2} ms on average",
            ms(waited) / asked as f64
        )
    };
    Some(format!(
        "{ticks} game ticks, the newest reading {:.2} ms old at a tick on average, {:.2} ms at most; {fresh}",
        ms(sum) / ticks as f64,
        ms(most),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn the_switch_is_on_unless_said_off() {
        assert!(wanted_by(None));
        assert!(wanted_by(Some(OsStr::new(""))));
        assert!(wanted_by(Some(OsStr::new("1"))));
        assert!(!wanted_by(Some(OsStr::new("0"))));
        assert!(!wanted_by(Some(OsStr::new("off"))));
    }

    #[test]
    fn a_tick_gets_a_poll_begun_after_it_asked() {
        let fresh = Arc::new(Fresh::new());
        let polls = Arc::new(AtomicU64::new(0));
        let poller = {
            let (fresh, polls) = (fresh.clone(), polls.clone());
            std::thread::spawn(move || {
                for _ in 0..3 {
                    let turn = fresh.next_turn(Duration::from_secs(5));
                    polls.fetch_add(1, Ordering::SeqCst);
                    fresh.served(turn);
                }
            })
        };
        for n in 1..=3 {
            // The poll thread waits out its long period unless asked.
            assert!(fresh.ask(Duration::from_secs(5)), "ask {n}");
            assert_eq!(polls.load(Ordering::SeqCst), n);
        }
        poller.join().unwrap();
    }

    #[test]
    fn a_tick_waits_no_longer_than_it_said() {
        let fresh = Fresh::new();
        let asked = Instant::now();
        assert!(!fresh.ask(Duration::from_millis(2)));
        assert!(asked.elapsed() < Duration::from_secs(1));
        // A poll begun before the asking does not serve it.
        fresh.served(0);
        assert!(!fresh.ask(Duration::from_millis(1)));
        // The poll thread finds the turns asked and serves them all at once.
        let turn = fresh.next_turn(Duration::from_secs(5));
        assert_eq!(turn, 2);
        fresh.served(turn);
        assert!(lock(&fresh.turns).served == 2);
    }

    #[test]
    fn the_poll_thread_keeps_its_period_unasked() {
        let fresh = Fresh::new();
        let started = Instant::now();
        assert_eq!(fresh.next_turn(Duration::from_millis(20)), 0);
        assert!(started.elapsed() >= Duration::from_millis(19));
    }
}
