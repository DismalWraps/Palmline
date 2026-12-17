//! The benchmark: Shift+F9 (`palmline_hle`'s gameinput) starts a run, a
//! three-second count and then every frame of the title for
//! `PALMLINE_BENCH_SECONDS` (60 unless set; played as you like, or standing
//! still); Shift+F9 again ends it without a result. The result answers one
//! question first, whether the title held a steady 30 ("Steady 30 FPS":
//! an average of 29.5 or more and a 1% low of 28 or more; "Almost steady"
//! from an average of 28.5; else "Under 30 FPS"), then gives the average,
//! the 1% low and the longest frame. It shows as a card in the game's menu
//! look ([`super::look::card`]) in the bottom left corner
//! ([`super::show_at_top`]) while the run goes and for a while after,
//! painted anew once a second at most, and is written to `logs\benchmark-<time>.txt` and
//! `logs\benchmark-latest.txt` beside the program (`PALMLINE_BENCH_DIR`
//! names another folder), which `palmline zip-logs` takes along.
//!
//! Only the title's own frames are counted (the host's present of each,
//! as the performance panel counts them, [`super::perf`]): pictures frame
//! generation adds are never counted, and a run with it on says so.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use palmline_core::i18n::{format, text};

use super::look::Rgb;
use super::look::card::Card;

/// A finished run.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Outcome {
    pub seconds: f32,
    pub frames: u64,
    pub avg_fps: f32,
    pub low1_fps: f32,
    pub low01_fps: f32,
    pub longest_ms: f32,
    /// Frame generation ran during the run (its pictures not counted).
    pub generated: bool,
}

/// The one-line answer of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Steady,
    Almost,
    Under,
}

impl Verdict {
    /// The title's 30 held: an average of 29.5 or more and a 1% low of 28
    /// or more; almost, with an average of 28.5 or more.
    pub(crate) fn of(avg_fps: f32, low1_fps: f32) -> Verdict {
        if avg_fps >= 29.5 && low1_fps >= 28.0 {
            Verdict::Steady
        } else if avg_fps >= 28.5 {
            Verdict::Almost
        } else {
            Verdict::Under
        }
    }

    fn key(self) -> &'static str {
        match self {
            Verdict::Steady => "perf.bench_steady",
            Verdict::Almost => "perf.bench_almost",
            Verdict::Under => "perf.bench_under",
        }
    }

    fn file_word(self) -> &'static str {
        match self {
            Verdict::Steady => "steady",
            Verdict::Almost => "almost",
            Verdict::Under => "under",
        }
    }

    /// The colours of the performance panel's pace.
    fn rgb(self) -> Rgb {
        match self {
            Verdict::Steady => super::palette::NOW,
            Verdict::Almost => super::palette::LATER,
            Verdict::Under => [0xff, 0x4d, 0x6a],
        }
    }
}

enum Phase {
    Idle,
    /// The count before the run: the second shown last.
    Counting { until: Instant, length: Duration, shown: u64 },
    Running { from: Instant, length: Duration, last: Instant, times: Vec<f32>, generated: bool, said: u64 },
    Done { hide_at: Instant },
}

static PHASE: Mutex<Phase> = Mutex::new(Phase::Idle);

const COUNT: Duration = Duration::from_secs(3);
const SHOW_RESULT: Duration = Duration::from_secs(15);

/// `PALMLINE_BENCH_SECONDS`: 10 to 600, 60 unless set.
fn length() -> Duration {
    let seconds = std::env::var("PALMLINE_BENCH_SECONDS").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(60);
    Duration::from_secs(seconds.clamp(10, 600))
}

/// Shift+F9: starts a run, or ends the one counting or running without a
/// result, or takes a result away.
pub fn toggle() {
    let mut phase = PHASE.lock().unwrap_or_else(|e| e.into_inner());
    match *phase {
        Phase::Idle => {
            let length = length();
            *phase = Phase::Counting { until: Instant::now() + COUNT, length, shown: COUNT.as_secs() };
            tracing::info!(seconds = length.as_secs(), "benchmark: started");
            drop(phase);
            super::show_at_top(counting_card(COUNT.as_secs()));
        }
        _ => {
            if matches!(*phase, Phase::Counting { .. } | Phase::Running { .. }) {
                tracing::info!("benchmark: ended without a result");
            }
            *phase = Phase::Idle;
            drop(phase);
            super::hide_top();
        }
    }
}

/// One of the title's frames reached the host's present.
pub(crate) fn frame() {
    let mut guard = PHASE.lock().unwrap_or_else(|e| e.into_inner());
    if matches!(*guard, Phase::Idle) {
        return;
    }
    let now = Instant::now();
    let generating = crate::dlssfg::running().is_some();
    match &mut *guard {
        Phase::Idle => {}
        Phase::Counting { until, length, shown } => {
            if now >= *until {
                let length = *length;
                *guard = Phase::Running {
                    from: now,
                    length,
                    last: now,
                    times: Vec::with_capacity(length.as_secs() as usize * 120),
                    generated: generating,
                    said: u64::MAX,
                };
            } else {
                // A new card only when the second shown changes.
                let left = (*until - now).as_secs() + 1;
                if left != *shown {
                    *shown = left;
                    drop(guard);
                    super::show_at_top(counting_card(left));
                }
            }
        }
        Phase::Running { from, length, last, times, generated, said } => {
            times.push((now - *last).as_secs_f32() * 1000.0);
            *last = now;
            *generated |= generating;
            let elapsed = now - *from;
            if elapsed >= *length {
                let outcome = outcome(times, elapsed.as_secs_f32(), *generated);
                *guard = Phase::Done { hide_at: now + SHOW_RESULT };
                drop(guard);
                let saved = save(&outcome);
                let verdict = Verdict::of(outcome.avg_fps, outcome.low1_fps);
                tracing::info!(
                    seconds = format_args!("{:.1}", outcome.seconds),
                    frames = outcome.frames,
                    avg_fps = format_args!("{:.1}", outcome.avg_fps),
                    low1_fps = format_args!("{:.1}", outcome.low1_fps),
                    low01_fps = format_args!("{:.1}", outcome.low01_fps),
                    longest_ms = format_args!("{:.1}", outcome.longest_ms),
                    frame_generation = outcome.generated,
                    verdict = verdict.file_word(),
                    saved = ?saved.as_ref().map(|p| p.display().to_string()),
                    "benchmark: done (the title's frames only)"
                );
                super::show_at_top(result_card(&outcome, saved.map_err(|e| e.to_string())));
                return;
            }
            let second = elapsed.as_secs();
            if second != *said {
                *said = second;
                let fps = times.len() as f32 / elapsed.as_secs_f32().max(0.001);
                let left = length.saturating_sub(elapsed).as_secs() + 1;
                let done = (elapsed.as_secs_f32() / length.as_secs_f32()).clamp(0.0, 1.0);
                drop(guard);
                super::show_at_top(running_card(fps, left, done));
            }
        }
        Phase::Done { hide_at } => {
            if now >= *hide_at {
                *guard = Phase::Idle;
                drop(guard);
                super::hide_top();
            }
        }
    }
}

/// The figures of a run of `seconds` whose frames took `times` (ms).
fn outcome(times: &[f32], seconds: f32, generated: bool) -> Outcome {
    let frames = times.len() as u64;
    let avg_fps = frames as f32 / seconds.max(0.001);
    let longest = times.iter().copied().fold(0.0f32, f32::max);
    let lows = super::perf::frame_lows(times.iter().copied()).unwrap_or([longest; 3]);
    let fps = |ms: f32| if ms > 0.0 { 1000.0 / ms } else { avg_fps };
    Outcome {
        seconds,
        frames,
        avg_fps,
        low1_fps: fps(lows[0]),
        low01_fps: fps(lows[1]),
        longest_ms: lows[2],
        generated,
    }
}

/// The local time as `<date>_<time>`.
fn stamp() -> String {
    let mut t = windows_sys::Win32::Foundation::SYSTEMTIME::default();
    // SAFETY: a plain query into a structure of ours.
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    format!("{:04}{:02}{:02}_{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// The run's file text.
fn file_text(o: &Outcome, when: &str) -> String {
    format!(
        "# Palmline benchmark (the title's frames only; frame generation never counted)\nwhen={when}\nverdict={}\nseconds={:.1}\nframes={}\navg_fps={:.1}\nlow1_fps={:.1}\nlow01_fps={:.1}\nlongest_ms={:.1}\nframe_generation_on={}\n",
        Verdict::of(o.avg_fps, o.low1_fps).file_word(),
        o.seconds,
        o.frames,
        o.avg_fps,
        o.low1_fps,
        o.low01_fps,
        o.longest_ms,
        o.generated,
    )
}

/// Writes the run beside the program's logs; the latest's path.
fn save(o: &Outcome) -> std::io::Result<PathBuf> {
    let dir = match std::env::var_os("PALMLINE_BENCH_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => std::env::current_exe()?
            .parent()
            .ok_or_else(|| std::io::Error::other("the program's folder is not known"))?
            .join("logs"),
    };
    std::fs::create_dir_all(&dir)?;
    let when = stamp();
    let text = file_text(o, &when);
    std::fs::write(dir.join(format!("benchmark-{when}.txt")), &text)?;
    let latest = dir.join("benchmark-latest.txt");
    std::fs::write(&latest, &text)?;
    Ok(latest)
}

/// The key that ends a run and takes a result away, at the card's foot.
const KEY: &str = "Shift+F9";

/// A card of the benchmark: its name over what it says.
fn card(title: String) -> Card {
    Card { kicker: text("perf.bench_title").to_owned(), title, ..Card::default() }
}

fn counting_card(left: u64) -> Card {
    Card { keys: vec![(text("perf.bench_end").to_owned(), KEY.to_owned())], ..card(format("perf.bench_starts", &[&left])) }
}

fn running_card(fps: f32, left: u64, done: f32) -> Card {
    Card {
        bar: Some(done),
        notes: vec![format("perf.bench_left", &[&left])],
        keys: vec![(text("perf.bench_end").to_owned(), KEY.to_owned())],
        ..card(format("perf.bench_fps", &[&format!("{fps:.0}")]))
    }
}

fn result_card(o: &Outcome, saved: Result<PathBuf, String>) -> Card {
    let verdict = Verdict::of(o.avg_fps, o.low1_fps);
    let mut notes = Vec::new();
    if o.generated {
        notes.push(text("perf.bench_fg").to_owned());
    }
    notes.push(match saved {
        Ok(path) => format("perf.bench_saved", &[&path.display()]),
        Err(why) => format("perf.bench_not_saved", &[&why]),
    });
    Card {
        title_rgb: Some(verdict.rgb()),
        lines: vec![
            (text("perf.bench_avg").to_owned(), format!("{:.1}", o.avg_fps)),
            (text("perf.1pct_low").to_owned(), format!("{:.1}", o.low1_fps)),
            (text("perf.longest").to_owned(), format!("{:.0} ms", o.longest_ms)),
        ],
        notes,
        keys: vec![(text("look.button.close").to_owned(), KEY.to_owned())],
        ..card(text(verdict.key()).to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::{Outcome, Verdict, counting_card, file_text, outcome, result_card, running_card};

    #[test]
    fn the_verdict_asks_for_an_average_of_29_5_and_a_1_percent_low_of_28() {
        assert_eq!(Verdict::of(30.0, 29.0), Verdict::Steady);
        assert_eq!(Verdict::of(29.5, 28.0), Verdict::Steady);
        assert_eq!(Verdict::of(29.9, 27.9), Verdict::Almost);
        assert_eq!(Verdict::of(28.5, 20.0), Verdict::Almost);
        assert_eq!(Verdict::of(28.4, 28.4), Verdict::Under);
        assert_eq!(Verdict::of(f32::NAN, 30.0), Verdict::Under);
    }

    #[test]
    fn a_steady_run_reads_as_steady_and_one_long_frame_shows_as_the_longest() {
        let mut times = vec![33.3f32; 1800];
        let o = outcome(&times, 60.0, false);
        assert_eq!(o.frames, 1800);
        assert!((o.avg_fps - 30.0).abs() < 0.01);
        assert_eq!(Verdict::of(o.avg_fps, o.low1_fps), Verdict::Steady);
        times[900] = 250.0;
        let o = outcome(&times, 60.2, false);
        assert_eq!(o.longest_ms, 250.0);
        // One frame of 250 ms in the slowest 18 pulls the 1% low under 28.
        assert!(o.low1_fps < 28.0, "{}", o.low1_fps);
        assert_eq!(Verdict::of(o.avg_fps, o.low1_fps), Verdict::Almost);
    }

    #[test]
    fn the_file_says_frame_generation_is_not_counted() {
        let o = Outcome {
            seconds: 60.0,
            frames: 1500,
            avg_fps: 25.0,
            low1_fps: 20.0,
            low01_fps: 18.0,
            longest_ms: 80.0,
            generated: true,
        };
        let text = file_text(&o, "20261212_120000");
        assert!(text.contains("verdict=under\n"));
        assert!(text.contains("frame_generation_on=true\n"));
        assert!(text.contains("frame generation never counted"));
    }

    /// Each of the run's cards names the benchmark, says what it is at and is painted; the
    /// result's names where it was saved and that frame generation was not counted.
    #[test]
    fn every_card_of_a_run_is_painted_in_the_menus_look() {
        let o = Outcome { seconds: 60.0, frames: 1800, avg_fps: 30.0, low1_fps: 29.0, low01_fps: 28.0, longest_ms: 40.0, generated: true };
        let cards = [
            counting_card(3),
            running_card(31.4, 42, 0.3),
            result_card(&o, Ok(std::path::PathBuf::from("logs/benchmark-latest.txt"))),
        ];
        for c in &cards {
            assert!(!c.kicker.is_empty() && !c.title.is_empty(), "{c:?}");
            assert!(crate::overlay::look::card::paint(c, 1920, 1080).is_some(), "{c:?}");
        }
        assert_eq!(cards[1].bar, Some(0.3));
        assert!(cards[2].notes.iter().any(|n| n.contains("benchmark-latest.txt")));
        assert_eq!(cards[2].notes.len(), 2, "the frame generation note and the file");
    }
}
