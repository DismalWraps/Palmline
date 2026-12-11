// Palmline, based on worldsmith by worldsmithh (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md. Changed for palmline integration (the palmline runtime's built-in menu): see UPSTREAM.md.

//! The footer's performance line: the launcher's own frame rate, read from its log, and this process's RAM.

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The frame rate in one launcher log line such as
/// `... larp_gpu::host: 13.9 fps, 71.9 ms/frame ...` (colour codes allowed).
pub fn parse_fps(line: &str) -> Option<f32> {
    let clean = strip_colour(line);
    let rest = clean.split_once("larp_gpu::host")?.1.trim_start_matches(':').trim_start();
    let (num, tail) = rest.split_once(' ')?;
    tail.starts_with("fps").then(|| num.parse().ok()).flatten()
}

fn strip_colour(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            it.by_ref().find(|d| d.is_ascii_alphabetic());
        } else {
            out.push(c);
        }
    }
    out
}

/// `<launcher>\logs\play.log`, from this process's `<launcher>\bin\<exe>`.
fn log_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.parent()?.join("logs").join("play.log"))
}

/// The last frame rate in the log, if the log was written in the last 20 seconds.
fn last_fps() -> Option<f32> {
    // Inside the palmline runtime: its own frame rate (there is no launcher log to read).
    if crate::bridge::available() {
        return crate::bridge::fps();
    }
    let path = log_path()?;
    let mut f = std::fs::File::open(path).ok()?;
    let meta = f.metadata().ok()?;
    if meta.modified().ok()?.elapsed().map_or(true, |age| age > Duration::from_secs(20)) {
        return None;
    }
    let len = meta.len();
    f.seek(SeekFrom::Start(len.saturating_sub(16 * 1024))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    String::from_utf8_lossy(&buf).lines().rev().find_map(parse_fps)
}

/// This process's private memory, in bytes.
fn ram_bytes() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut c).cast::<PROCESS_MEMORY_COUNTERS>(), c.cb) == 0 {
            return 0;
        }
        c.PrivateUsage as u64
    }
}

/// "RAM 9.6 GB", or "RAM 312 MB" under 1 GB; `comma` writes the decimal comma.
fn ram_text(bytes: u64, comma: bool) -> String {
    if bytes < 1 << 30 {
        return format!("RAM {} MB", bytes >> 20);
    }
    let t = format!("{:.1}", bytes as f64 / (1u64 << 30) as f64);
    format!("RAM {} GB", if comma { t.replace('.', ",") } else { t })
}

/// "14 FPS · RAM 9.6 GB", or only the RAM part when there is no launcher log.
/// Reads the log at most once a second.
pub fn status() -> String {
    static CACHE: Mutex<Option<(Instant, String)>> = Mutex::new(None);
    let mut c = CACHE.lock().unwrap();
    if let Some((at, s)) = c.as_ref()
        && at.elapsed() < Duration::from_secs(1)
    {
        return s.clone();
    }
    let ram = ram_text(ram_bytes(), matches!(crate::lang::code(), "pl" | "ru" | "tr"));
    let s = match last_fps() {
        Some(f) => format!("{} FPS \u{00b7} {ram}", f.round() as u32),
        None => ram,
    };
    *c = Some((Instant::now(), s.clone()));
    s
}

/// Run times of one piece of work over the current second.
#[derive(Default)]
struct Span {
    n: u64,
    sum: u64,
    max: u64,
}

impl Span {
    fn add(&mut self, us: u64) {
        (self.n, self.sum, self.max) = (self.n + 1, self.sum + us, self.max.max(us));
    }

    fn report(&mut self, what: &str) -> Option<String> {
        let s = std::mem::take(self);
        (s.n > 0).then(|| format!("{what} {}x mean {} us max {} us", s.n, s.sum / s.n, s.max))
    }
}

pub const TICK: usize = 0;
pub const DRAW: usize = 1;
pub const RENDER: usize = 2;
const SPAN_NAMES: [&str; 3] = ["menu tick", "overlay draw", "of which render"];

/// Runs `f`; with `palmline.dev` present, also logs its mean and max time once a second.
pub fn timed<R>(slot: usize, f: impl FnOnce() -> R) -> R {
    if !crate::log::dev() {
        return f();
    }
    static SPANS: Mutex<[Span; 3]> = Mutex::new([const { Span { n: 0, sum: 0, max: 0 } }; 3]);
    static SINCE: Mutex<Option<Instant>> = Mutex::new(None);
    let t = Instant::now();
    let r = f();
    let us = t.elapsed().as_micros() as u64;
    let mut spans = SPANS.lock().unwrap();
    spans[slot].add(us);
    let mut since = SINCE.lock().unwrap();
    if since.is_none_or(|s| s.elapsed() >= Duration::from_secs(1)) {
        *since = Some(Instant::now());
        let line: Vec<String> = spans.iter_mut().zip(SPAN_NAMES).filter_map(|(s, n)| s.report(n)).collect();
        if !line.is_empty() {
            crate::log!("perf: {}", line.join("; "));
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_launcher_fps_line() {
        let line = "\u{1b}[2m2026-12-06T19:17:51.937885Z\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m \u{1b}[2mlarp_gpu::host\u{1b}[0m\u{1b}[2m:\u{1b}[0m 13.9 fps, 71.9 ms/frame (0.2 ms preparing: copies 0.0 ms 0.0 MB), 1 draws";
        assert_eq!(parse_fps(line), Some(13.9));
        assert_eq!(parse_fps("larp_gpu::host: 44.6 fps, 22.4 ms/frame"), Some(44.6));
        assert_eq!(parse_fps("larp_gpu::host: times between presents p50 33.3 ms"), None);
        assert_eq!(parse_fps("other::module: 13.9 fps, 71.9 ms/frame"), None);
        assert_eq!(parse_fps(""), None);
    }

    #[test]
    fn timings_report_mean_and_max() {
        let mut s = Span::default();
        assert_eq!(s.report("tick"), None, "nothing measured, nothing to say");
        for us in [100, 300, 50, 350] {
            s.add(us);
        }
        assert_eq!(s.report("tick").as_deref(), Some("tick 4x mean 200 us max 350 us"));
        assert_eq!(s.report("tick"), None, "a report starts the next second afresh");
    }

    #[test]
    fn small_ram_is_shown_in_mb() {
        assert_eq!(ram_text(312 << 20, false), "RAM 312 MB");
        assert_eq!(ram_text(5 << 20, false), "RAM 5 MB");
        assert_eq!(ram_text(9_663_676_416, false), "RAM 9.0 GB");
        assert_eq!(ram_text(9_663_676_416, true), "RAM 9,0 GB", "decimal comma");
        assert_eq!(ram_text(1 << 30, false), "RAM 1.0 GB");
    }

    #[test]
    fn status_without_a_log_shows_ram_only() {
        let s = status();
        assert!(s.starts_with("RAM ") && (s.ends_with("GB") || s.ends_with("MB")) && !s.contains("FPS"), "{s}");
    }
}
