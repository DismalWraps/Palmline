//! One tracing setup for every binary.
//!
//! Filter with `PALMLINE_LOG` (falls back to `RUST_LOG`), e.g.
//! `PALMLINE_LOG=palmline_loader=trace,info`. A plain release build logs info
//! and above whatever the filter asks for; a build with the `diagnostics`
//! feature can log every level and by default logs the layer's own debug
//! lines too.
//!
//! Lines are formatted on the thread that logs them and written to stderr
//! by a background thread of their own (`palmline-log`), so a slow stderr
//! (a full pipe, a console) never holds up a frame. Its queue is bounded:
//! a line that finds it full is dropped and counted, and the count is said
//! in the log. An error line waits up to 250 ms for its write. Exits call
//! [`flush`] or [`shutdown`] first; `PALMLINE_SYNC_LOG=1` writes every line
//! at once on the thread that logs it.
//!
//! # Levels
//!
//! - `error`: something failed and has consequences the layer cannot
//!   cover (the device is removed, a call with no fallback fails).
//! - `warn`: something went wrong or is not supported and the layer fell
//!   back in a way that may show (a feature refused, a file missing, a view
//!   left null). Once per kind, with a count if it repeats; never for an
//!   expected event.
//! - `info`, what a release build shows: what is running (build, console,
//!   title, device, the settings and switches in effect, the upscaler),
//!   milestones (the world is running, the title exited), and the periodic
//!   frame line with the presents' timing. A few dozen lines at the start,
//!   then a few lines each report.
//! - `debug`, what a diagnostics build shows: the periodic reports of
//!   counters, once-per-kind notes, the debugging switches' states, and
//!   events that come at most a few hundred times a run.
//! - `trace`: one line per object, call or frame beyond that; shown only
//!   when `PALMLINE_LOG` asks for it.
//!
//! # Form
//!
//! - A message starts with its subject and a colon (`copy queue: ...`,
//!   `pipelines: ...`): the thing it is about, in plain words, not the
//!   module, which the target already names.
//! - Then what happened, in plain words. A report says what it counts and
//!   over what (`per frame`, `since the last line`).
//! - Every number has a label and a unit (`sent 12.3 MB/frame`,
//!   `waited 0.4 ms`); identifiers are fields (`hash=...`).
//! - No history and no commentary: no "as before", run names, or why the
//!   code is as it is. That is for comments.
//! - A count that shows a wrong premise when it is not 0 says `expected 0`.
//! - A long report continues on lines indented two spaces; no line much
//!   past 200 characters.

use std::io::{self, BufWriter, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// The most verbose level this build can log.
const CAP: LevelFilter = if cfg!(feature = "diagnostics") {
    LevelFilter::TRACE
} else {
    LevelFilter::INFO
};

/// The filter without `PALMLINE_LOG`: info, and in a diagnostics build the
/// debug lines of the layer's own crates (every target starting `palmline`).
const DEFAULT: &str = if cfg!(feature = "diagnostics") {
    "info,palmline=debug"
} else {
    "info"
};

pub fn init() {
    let filter = filter(
        std::env::var("PALMLINE_LOG").ok(),
        std::env::var("RUST_LOG").ok(),
    );
    let writer = AsyncMakeWriter::new(!crate::switch::on("PALMLINE_SYNC_LOG"));
    let queue = writer.queue.clone();
    if with_writer(filter, writer).try_init().is_ok()
        && let Some(queue) = queue
    {
        let _ = ACTIVE.set(queue);
    }
}

fn with_writer(filter: EnvFilter, writer: AsyncMakeWriter) -> impl tracing::Subscriber + Send + Sync {
    tracing_subscriber::registry().with(CAP).with(filter).with(
        tracing_subscriber::fmt::layer()
            .with_target(true)
            .with_writer(writer),
    )
}

/// Lines the queue holds at most ([`Queue`]); one past them is dropped.
const QUEUE_CAP: usize = 1024;
/// Lines the drainer writes before it flushes stderr.
const BATCH_SIZE: usize = 64;
/// How long [`flush`] and [`shutdown`] wait for the queue to empty.
const FLUSH_TIMEOUT: Duration = Duration::from_millis(500);
/// How long an error line waits for its write.
const ERROR_TIMEOUT: Duration = Duration::from_millis(250);

/// The queue of the subscriber [`init`] installed.
static ACTIVE: OnceLock<Arc<Queue>> = OnceLock::new();

/// Waits up to 500 ms for the lines logged before this call to be written.
/// For an exit that ends the process at once (`TerminateProcess`), a panic
/// hook or the end of `main`. Not in an exception handler ([`wait_drained_lockfree`]).
pub fn flush() {
    if let Some(queue) = ACTIVE.get()
        && queue.submitted.load(Ordering::Relaxed) & DIRECT_MODE == 0
    {
        queue.flush(FLUSH_TIMEOUT);
    }
}

/// Stops queueing (every later line is written at once, on the thread that
/// logs it) and waits up to 500 ms for the queue to empty. For the process's
/// last steps, before other threads are ended. A second call waits no more.
pub fn shutdown() {
    if let Some(queue) = ACTIVE.get() {
        queue.shutdown(FLUSH_TIMEOUT);
    }
}

/// For a crash handler: waits up to `max_ms` (150 at most) for the queued
/// lines to be written, without allocating, locking or sending, as the
/// faulting thread may have been stopped inside any of those.
pub fn wait_drained_lockfree(max_ms: u64) {
    if let Some(queue) = ACTIVE.get() {
        queue.wait_drained(Duration::from_millis(max_ms.min(150)));
    }
}

/// The drainer thread's id, for an exit that ends the other threads: ended
/// in the middle of a write, it would leave stderr's lock taken.
#[cfg(windows)]
pub fn worker_thread_id() -> Option<u32> {
    use std::os::windows::io::AsRawHandle;
    let worker = ACTIVE.get()?.worker.0.as_ref()?;
    // SAFETY: the queue keeps the thread's handle for the process's life.
    let id = unsafe { windows_sys::Win32::System::Threading::GetThreadId(worker.as_raw_handle()) };
    (id != 0).then_some(id)
}

enum LogMsg {
    Line(Vec<u8>),
    /// An error line; its logger takes it back to write itself if the
    /// drainer has not taken it in time.
    Error(Arc<Mutex<Option<Vec<u8>>>>),
    Flush(SyncSender<()>),
}

/// Set in [`Queue::submitted`] by [`shutdown`]: no more lines are queued.
/// Set in the same operation that reads the count, so no line slips in
/// between.
const DIRECT_MODE: u64 = 1 << 63;

struct Queue {
    // Fields drop in order: the channel closes before its reader is joined.
    tx: SyncSender<LogMsg>,
    dropped: Arc<AtomicU64>,
    /// Lines queued (and their reservations), with [`DIRECT_MODE`].
    submitted: AtomicU64,
    /// Lines written by the drainer.
    written: Arc<AtomicU64>,
    worker: ShutdownGuard,
}

struct ShutdownGuard(Option<JoinHandle<()>>);

impl Drop for ShutdownGuard {
    fn drop(&mut self) {
        if let Some(worker) = self.0.take() {
            let _ = worker.join();
        }
    }
}

impl Queue {
    fn start(out: impl Write + Send + 'static) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(QUEUE_CAP);
        let dropped = Arc::new(AtomicU64::new(0));
        let count = dropped.clone();
        let written = Arc::new(AtomicU64::new(0));
        let completed = written.clone();
        let worker = thread::Builder::new()
            .name("palmline-log".into())
            .spawn(move || drain(rx, &count, &completed, out))?;
        Ok(Self { tx, dropped, submitted: AtomicU64::new(0), written, worker: ShutdownGuard(Some(worker)) })
    }

    /// Counts a line about to be queued, unless the queue is shut.
    fn reserve(&self) -> bool {
        self.submitted
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n & DIRECT_MODE == 0).then_some(n + 1))
            .is_ok()
    }

    fn enqueue_line(&self, buf: Vec<u8>) {
        if self.tx.try_send(LogMsg::Line(buf)).is_err() {
            self.submitted.fetch_sub(1, Ordering::Relaxed);
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Spins until the drainer has written what was queued, at most `timeout`.
    fn wait_drained(&self, timeout: Duration) -> bool {
        let mut target = self.submitted.load(Ordering::Relaxed) & !DIRECT_MODE;
        let start = Instant::now();
        while self.written.load(Ordering::Relaxed) < target {
            if start.elapsed() >= timeout {
                return false;
            }
            thread::yield_now();
            // A drop or a taken-back error lowers the count during the wait;
            // lines queued since are not waited for.
            target = target.min(self.submitted.load(Ordering::Relaxed) & !DIRECT_MODE);
        }
        true
    }

    fn shutdown(&self, timeout: Duration) {
        if self.submitted.fetch_or(DIRECT_MODE, Ordering::Relaxed) & DIRECT_MODE == 0 {
            self.wait_drained(timeout);
        }
    }

    /// Asks the drainer to say when it has written what is queued; waits for
    /// a slot and the answer within `timeout` together.
    fn flush(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let (ack, done) = mpsc::sync_channel(1);
        let mut msg = LogMsg::Flush(ack);
        loop {
            match self.tx.try_send(msg) {
                Ok(()) => return done.recv_timeout(deadline.saturating_duration_since(Instant::now())).is_ok(),
                Err(TrySendError::Full(retry)) if Instant::now() < deadline => {
                    msg = retry;
                    thread::sleep(Duration::from_millis(1));
                }
                Err(_) => return false,
            }
        }
    }
}

/// The fmt layer's writer: each line goes to the drainer ([`Queue`]), or to
/// stderr at once without one.
struct AsyncMakeWriter {
    queue: Option<Arc<Queue>>,
}

impl AsyncMakeWriter {
    fn new(queued: bool) -> Self {
        let queue = if queued {
            match Queue::start(io::stderr()) {
                Ok(queue) => Some(Arc::new(queue)),
                Err(error) => {
                    let _ = writeln!(io::stderr(), "logging: no log thread ({error}); lines are written at once");
                    None
                }
            }
        } else {
            None
        };
        Self { queue }
    }

    fn direct(buf: &[u8]) {
        let _ = io::stderr().write_all(buf);
    }

    fn submit(&self, buf: Vec<u8>, urgent: bool) {
        let Some(queue) = &self.queue else {
            return Self::direct(&buf);
        };
        if !queue.reserve() {
            return Self::direct(&buf);
        }
        if !urgent {
            queue.enqueue_line(buf);
            return;
        }
        let pending = Arc::new(Mutex::new(Some(buf)));
        let queued = queue.tx.try_send(LogMsg::Error(pending.clone())).is_ok();
        if !queued || !queue.flush(ERROR_TIMEOUT) {
            let buf = pending.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(buf) = buf {
                // The drainer skips an error taken back.
                Self::direct(&buf);
                queue.submitted.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }
}

impl<'a> MakeWriter<'a> for AsyncMakeWriter {
    type Writer = LineWriter<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        LineWriter { output: self, buf: Vec::with_capacity(256), urgent: false }
    }

    fn make_writer_for(&'a self, meta: &tracing::Metadata<'_>) -> Self::Writer {
        let mut writer = self.make_writer();
        writer.urgent = *meta.level() == tracing::Level::ERROR;
        writer
    }
}

/// One event's line, handed on when the layer lets it go.
struct LineWriter<'a> {
    output: &'a AsyncMakeWriter,
    buf: Vec<u8>,
    urgent: bool,
}

impl Write for LineWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buf.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for LineWriter<'_> {
    fn drop(&mut self) {
        if !self.buf.is_empty() {
            self.output.submit(std::mem::take(&mut self.buf), self.urgent);
        }
    }
}

/// The drainer: writes the lines in the order queued, flushing after each
/// batch, an error line and an asked flush; says how many were dropped.
fn drain(rx: Receiver<LogMsg>, dropped: &AtomicU64, written: &AtomicU64, out: impl Write) {
    let mut out = BufWriter::new(out);
    loop {
        let first = rx.recv().ok();
        let closed = first.is_none();
        let mut ack = None;
        let mut events = 0;
        for msg in first.into_iter().chain(rx.try_iter()).take(BATCH_SIZE) {
            let line = match msg {
                LogMsg::Line(buf) => buf,
                LogMsg::Error(pending) => {
                    let Some(buf) = pending.lock().unwrap_or_else(|e| e.into_inner()).take() else {
                        continue;
                    };
                    events += 1;
                    let _ = out.write_all(&buf);
                    break;
                }
                LogMsg::Flush(done) => {
                    ack = Some(done);
                    break;
                }
            };
            events += 1;
            let _ = out.write_all(&line);
        }
        let count = dropped.swap(0, Ordering::Relaxed);
        if count != 0 {
            let _ = writeln!(out, "logging: dropped {count} lines while stderr was slow");
        }
        let _ = out.flush();
        written.fetch_add(events, Ordering::Relaxed);
        if let Some(done) = ack {
            let _ = done.send(());
        }
        if closed {
            return;
        }
    }
}

/// The filter `PALMLINE_LOG`'s value asks for, else `RUST_LOG`'s, else
/// [`DEFAULT`]. Whitespace goes, as cmd keeps it (`set PALMLINE_LOG=info && ...`
/// stores `"info "`, which the filter would read as a target named `info `)
/// and as a user writes it after commas or around `=`; an empty value, or
/// one with only commas and spaces, is as unset (the filter reads it as no
/// level at all, not even errors). A value that is set but does not parse
/// is reported on stderr (tracing is not installed yet) before [`DEFAULT`]
/// is used.
fn filter(palmline: Option<String>, rust: Option<String>) -> EnvFilter {
    filter_to(palmline, rust, &mut std::io::stderr())
}

/// [`filter`], with the warning for an unparseable value going to `warn`.
/// Write errors are ignored so a closed or detached stderr (a GUI launch
/// without a console) never turns a bad env value into a panic.
fn filter_to(palmline: Option<String>, rust: Option<String>, warn: &mut impl Write) -> EnvFilter {
    let Some((source, v)) = [("PALMLINE_LOG", palmline), ("RUST_LOG", rust)]
        .into_iter()
        .filter_map(|(source, value)| normalize_filter_value(&value?).map(|v| (source, v)))
        .next()
    else {
        return EnvFilter::new(DEFAULT);
    };
    let parsed = if v.split(',').any(is_invalid_bare_numeric_level) {
        Err("invalid bare numeric level".to_owned())
    } else {
        EnvFilter::try_new(&v).map_err(|error| error.to_string())
    };
    match parsed {
        Ok(filter) => filter,
        Err(error) => {
            let shown = truncated_filter_value(&v);
            let _ = writeln!(
                warn,
                "palmline: {source} value {shown:?} could not be parsed ({error}); \
                 using the default filter"
            );
            EnvFilter::new(DEFAULT)
        }
    }
}

/// Each comma-separated directive trimmed, empty ones dropped, rejoined with
/// `,`, or `None` when nothing remains. Trimming before `try_new` matters:
/// upstream splits on `,` and `Directive::parse` slices its input by offsets
/// from the trimmed string, so a leading space after a comma can slice
/// inside a multibyte character and panic. For a directive without `[`,
/// spaces around the first `=` go too; span/field directives upstream
/// already split naively on `,` and are not rescued here.
fn normalize_filter_value(value: &str) -> Option<String> {
    let chunks: Vec<String> = value
        .split(',')
        .map(|chunk| {
            let chunk = chunk.trim();
            if chunk.contains('[') {
                chunk.to_owned()
            } else if let Some(eq) = chunk.find('=') {
                let (target, level) = chunk.split_at(eq);
                format!("{}={}", target.trim_end(), level[1..].trim_start())
            } else {
                chunk.to_owned()
            }
        })
        .filter(|chunk| !chunk.is_empty())
        .collect();
    (!chunks.is_empty()).then(|| chunks.join(","))
}

/// A bare chunk of digits (optionally `-`-led) outside `0`..=`5`, the levels
/// `LevelFilter` parses. Upstream would read it as a dead target at `TRACE`
/// with no warning, unlike `palmline=6`, which fails to parse.
fn is_invalid_bare_numeric_level(chunk: &str) -> bool {
    let digits = chunk.strip_prefix('-').unwrap_or(chunk);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    if chunk.starts_with('-') {
        return true;
    }
    let digits = digits.trim_start_matches('0');
    match digits.as_bytes() {
        [] => false,
        [digit] => *digit > b'5',
        _ => true,
    }
}

fn truncated_filter_value(value: &str) -> String {
    const MAX_CHARS: usize = 200;
    if value.chars().count() <= MAX_CHARS {
        value.to_owned()
    } else {
        let truncated: String = value.chars().take(MAX_CHARS).collect();
        format!("{truncated}…")
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT, filter, filter_to};
    use std::io::Write;
    use tracing_subscriber::filter::LevelFilter;

    fn read(palmline: Option<&str>, rust: Option<&str>) -> String {
        filter(palmline.map(str::to_owned), rust.map(str::to_owned)).to_string()
    }

    #[test]
    fn an_empty_value_is_as_unset() {
        assert_eq!(read(Some(""), None), DEFAULT);
        assert_eq!(read(Some("  "), None), DEFAULT);
        assert_eq!(read(Some(""), Some("warn")), "warn");
        let off = filter(Some(String::new()), None).max_level_hint();
        assert_ne!(
            off,
            Some(LevelFilter::OFF),
            "an empty PALMLINE_LOG must not silence every line"
        );
    }

    #[test]
    fn the_spaces_cmd_keeps_are_not_part_of_the_filter() {
        assert_eq!(read(Some("info "), None), "info");
        assert_eq!(
            read(Some("palmline_loader=trace,info "), None),
            "palmline_loader=trace,info"
        );
        assert_eq!(read(None, Some(" debug\r")), "debug");
    }

    #[test]
    fn palmline_log_wins_over_rust_log() {
        assert_eq!(read(Some("warn"), Some("trace")), "warn");
        assert_eq!(read(None, Some("trace")), "trace");
        assert_eq!(read(None, None), DEFAULT);
    }

    fn read_warning(palmline: Option<&str>, rust: Option<&str>) -> (String, String) {
        let mut buf = Vec::new();
        let f = filter_to(palmline.map(str::to_owned), rust.map(str::to_owned), &mut buf);
        (f.to_string(), String::from_utf8(buf).expect("UTF-8 warning"))
    }

    #[test]
    fn an_unparseable_value_warns_and_falls_back_to_default() {
        let (filter, warning) = read_warning(Some("palmline_gpu=trac"), None);
        assert_eq!(filter, DEFAULT);
        assert!(warning.contains("\"palmline_gpu=trac\""));
        assert!(warning.contains("default filter"));
    }

    #[test]
    fn the_selected_value_is_the_one_reported() {
        // PALMLINE_LOG wins, so a good RUST_LOG does not rescue a bad PALMLINE_LOG.
        let (filter, warning) = read_warning(Some("palmline_gpu=trac"), Some("warn"));
        assert_eq!(filter, DEFAULT);
        assert!(warning.contains("palmline_gpu=trac"));
        // A bad RUST_LOG behind an unset PALMLINE_LOG is reported too.
        let (_, warning) = read_warning(Some(" "), Some("palmline_gpu=trac"));
        assert!(warning.contains("palmline_gpu=trac"));
    }

    #[test]
    fn unset_empty_and_valid_values_do_not_warn() {
        for (palmline, rust) in [
            (None, None),
            (Some(""), None),
            (Some("  "), Some("")),
            (Some("info "), None),
            (None, Some("warn")),
        ] {
            let (_, warning) = read_warning(palmline, rust);
            assert!(warning.is_empty(), "{palmline:?}/{rust:?} warned: {warning}");
        }
    }

    #[test]
    fn the_warning_survives_a_broken_stderr() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        // Must not panic when stderr is closed.
        let f = filter_to(Some("palmline_gpu=trac".into()), None, &mut Broken);
        assert_eq!(f.to_string(), DEFAULT);
    }

    #[test]
    fn spaces_after_commas_do_not_panic_or_discard_a_directive() {
        let (filter, warning) = read_warning(Some("info, palmline=debug"), None);
        assert!(warning.is_empty(), "valid value warned: {warning}");
        assert_eq!(filter, "palmline=debug,info");
        // A leading space before a multibyte character used to slice inside
        // it and panic in upstream parsing; it must simply parse now.
        let (filter, warning) = read_warning(Some("info, é=info"), None);
        assert!(warning.is_empty(), "valid value warned: {warning}");
        assert_eq!(filter, "é=info,info");
    }

    #[test]
    fn spaces_around_equals_are_not_part_of_the_filter() {
        for value in ["palmline =trace", "palmline= trace", "palmline = trace", "palmline=trace ,info"] {
            let (filter, warning) = read_warning(Some(value), None);
            assert!(warning.is_empty(), "{value:?} warned: {warning}");
            if value == "palmline=trace ,info" {
                assert_eq!(filter, "palmline=trace,info", "{value:?}");
            } else {
                assert_eq!(filter, "palmline=trace", "{value:?}");
            }
        }
        let (shown, warning) = read_warning(Some("info, debug"), None);
        assert!(warning.is_empty(), "valid value warned: {warning}");
        assert_eq!(shown, "debug");
        let level = filter(Some("info, debug".into()), None).max_level_hint();
        assert_eq!(level, Some(LevelFilter::DEBUG));
    }

    #[test]
    fn a_comma_only_value_is_as_unset() {
        for value in [",", ",,", " , "] {
            let (filter, warning) = read_warning(Some(value), None);
            assert_eq!(filter, DEFAULT, "{value:?}");
            assert!(warning.is_empty(), "{value:?} warned: {warning}");
        }
        assert_eq!(read(Some(","), Some("warn")), "warn");
        assert_eq!(read(Some("info,"), None), "info");
        let level = filter(Some(",".into()), None).max_level_hint();
        assert_ne!(
            level,
            Some(LevelFilter::OFF),
            "a comma-only PALMLINE_LOG must not silence every line"
        );
    }

    #[test]
    fn bare_numeric_levels_outside_0_to_5_warn_and_fall_back_to_default() {
        for value in ["6", "99", "-1", "info,6"] {
            let (filter, warning) = read_warning(Some(value), None);
            assert_eq!(filter, DEFAULT, "{value:?}");
            assert!(warning.contains("default filter"), "{value:?}: {warning}");
        }
        // Within 0..=5 the numbers are levels themselves: 5 is trace, 0 off.
        assert_eq!(read(Some("5"), None), "trace");
        assert_eq!(read(Some("0"), None), "off");
        let (_, warning) = read_warning(Some("5"), None);
        assert!(warning.is_empty(), "valid value warned: {warning}");
    }

    #[test]
    fn a_bare_typo_word_stays_a_dead_target_at_trace() {
        // Pinned: upstream reads a bare word it does not know as a target at
        // trace, silently. Only the level after `=` (or a bare number) warns.
        let (filter, warning) = read_warning(Some("trac"), None);
        assert!(warning.is_empty(), "pinned behaviour warned: {warning}");
        assert_eq!(filter, "trac=trace");
    }

    #[test]
    fn an_empty_level_stays_trace() {
        // Pinned: upstream reads `a=` as target `a` at trace.
        let (filter, warning) = read_warning(Some("a="), None);
        assert!(warning.is_empty(), "pinned behaviour warned: {warning}");
        assert_eq!(filter, "a=trace");
    }

    #[test]
    fn the_warning_names_the_variable_and_truncates_the_value() {
        let (_, warning) = read_warning(Some("palmline_gpu=trac"), None);
        assert!(warning.contains("PALMLINE_LOG"), "{warning}");
        assert!(warning.contains("error parsing"), "{warning}");
        let (_, warning) = read_warning(None, Some("palmline_gpu=trac"));
        assert!(warning.contains("RUST_LOG"), "{warning}");

        let long = format!("{}=trac", "x".repeat(300));
        let (_, warning) = read_warning(Some(&long), None);
        assert!(!warning.contains(&"x".repeat(201)), "value not truncated");
        assert!(warning.contains('…'), "{warning}");
    }
}

#[cfg(test)]
mod drainer_tests {
    use super::*;

    /// A sink whose first write waits at `gate` twice (the drainer stalled
    /// until the test lets it go), keeping every byte.
    struct Sink {
        gate: Option<Arc<std::sync::Barrier>>,
        bytes: Arc<Mutex<Vec<u8>>>,
    }

    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if let Some(gate) = self.gate.take() {
                gate.wait();
                gate.wait();
            }
            self.bytes.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A queued writer whose drainer is stalled in its first write ("stall").
    fn stalled() -> (AsyncMakeWriter, Arc<std::sync::Barrier>, Arc<Mutex<Vec<u8>>>) {
        let gate = Arc::new(std::sync::Barrier::new(2));
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let queue = Queue::start(Sink { gate: Some(gate.clone()), bytes: bytes.clone() }).unwrap();
        let writer = AsyncMakeWriter { queue: Some(Arc::new(queue)) };
        writer.submit(b"stall\n".to_vec(), false);
        gate.wait();
        (writer, gate, bytes)
    }

    fn text(bytes: &Mutex<Vec<u8>>) -> String {
        String::from_utf8(bytes.lock().unwrap().clone()).unwrap()
    }

    #[test]
    fn a_full_queue_drops_lines_without_blocking_and_says_how_many() {
        let (writer, gate, bytes) = stalled();
        let queue = writer.queue.clone().unwrap();
        let start = Instant::now();
        for _ in 0..QUEUE_CAP + 50 {
            writer.make_writer().write_all(b"info\n").unwrap();
        }
        let took = start.elapsed();
        assert_eq!(queue.dropped.load(Ordering::Relaxed), 50);
        gate.wait();
        assert!(queue.flush(FLUSH_TIMEOUT));
        assert!(took < Duration::from_secs(1), "{took:?}");
        let log = text(&bytes);
        assert_eq!(log.matches("info\n").count(), QUEUE_CAP);
        assert_eq!(log.matches("logging: dropped 50 lines while stderr was slow\n").count(), 1);
        assert!(queue.wait_drained(Duration::ZERO));
    }

    #[test]
    fn an_error_line_waits_a_bounded_time_and_is_written_once() {
        let (writer, gate, bytes) = stalled();
        let queue = writer.queue.clone().unwrap();
        let start = Instant::now();
        // The drainer is stalled: the line is taken back and written at once
        // (to the real stderr here), not by the drainer later.
        writer.submit(b"pending error\n".to_vec(), true);
        assert!(start.elapsed() < ERROR_TIMEOUT + Duration::from_millis(500));
        gate.wait();
        assert!(queue.flush(FLUSH_TIMEOUT));
        assert!(queue.wait_drained(Duration::ZERO));
        assert_eq!(text(&bytes).matches("pending error").count(), 0);
        // With the drainer running, an error line is written by it before
        // the logger goes on.
        writer.submit(b"later error\n".to_vec(), true);
        assert_eq!(text(&bytes).matches("later error").count(), 1);
    }

    #[test]
    fn flush_writes_every_line_queued_before_it() {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let queue = Arc::new(Queue::start(Sink { gate: None, bytes: bytes.clone() }).unwrap());
        let writer = AsyncMakeWriter { queue: Some(queue.clone()) };
        for i in 0..200 {
            writer.submit(format!("line {i}\n").into_bytes(), false);
        }
        assert!(queue.flush(FLUSH_TIMEOUT));
        let log = text(&bytes);
        assert_eq!(log.lines().count(), 200);
        assert!(log.starts_with("line 0\n") && log.ends_with("line 199\n"), "in order");
    }

    #[test]
    fn shutdown_takes_no_more_lines_and_a_second_waits_no_more() {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let queue = Queue::start(Sink { gate: None, bytes: bytes.clone() }).unwrap();
        assert!(queue.reserve());
        queue.enqueue_line(b"before\n".to_vec());
        queue.shutdown(FLUSH_TIMEOUT);
        assert!(text(&bytes).contains("before\n"));
        assert!(!queue.reserve());
        let start = Instant::now();
        queue.shutdown(Duration::from_secs(5));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(queue.submitted.load(Ordering::Relaxed), DIRECT_MODE | 1);
    }

    #[test]
    fn a_subscriber_with_the_writer_hands_its_lines_on() {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let queue = Arc::new(Queue::start(Sink { gate: None, bytes: bytes.clone() }).unwrap());
        let writer = AsyncMakeWriter { queue: Some(queue.clone()) };
        let sub = with_writer(EnvFilter::new("info"), writer);
        tracing::subscriber::with_default(sub, || {
            tracing::debug!("filtered out");
            tracing::info!("drainer: an info line");
            tracing::error!("drainer: an error line");
        });
        assert!(queue.flush(FLUSH_TIMEOUT));
        let log = text(&bytes);
        assert!(log.contains("drainer: an info line"));
        assert!(log.contains("drainer: an error line"));
        assert!(!log.contains("filtered out"));
    }
}
