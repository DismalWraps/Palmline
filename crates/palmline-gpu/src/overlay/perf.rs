//! The performance panel, in the output's top left corner
//! ([`super::show_in_corner`]), laid out after VIctory-RT's panel in the
//! launcher's colours. Compact: the title's frame rate (in the colour of
//! its pace; with the rate frame generation presents at, while it runs, in
//! brackets) and frame time over the last second, what holds the frame (the
//! card, preparing submissions, the title's 30 fps step or its own
//! threads), the slowest hundredth of the last minute's frames, a graph of
//! the last frames' times, how busy the card is, the submitting thread's
//! preparing against 33.3 ms, a bar per logical processor of its busy
//! share, the card's memory in use against its budget, the process's
//! memory, draws and dropped draws, and the card's name. With details: the
//! slowest thousandth and the longest frame, how even the last second's
//! frames were, waiting for the card, what a frame copies, the card's
//! memory (use / the limit of the kept textures / budget) and what of it
//! each of the layer's pools holds (`crate::hostmem`), the PC's memory
//! shared with the card, and the host pipelines made. Pipelines being made
//! show in both. Shown compact from the start, hidden from the start with
//! `PALMLINE_PERF_OVERLAY=0`; F3 (`palmline_hle`'s gameinput) shows or hides
//! it, F9 adds the details or takes them away (showing it if it is hidden).
//!
//! Hidden, a present reads one atomic here. Shown, each of the title's
//! frames at the host's present notes its time ([`frame`]), and four times a
//! second the panel is made anew from counts kept elsewhere: atomics, the
//! frame line's per-second figures ([`second`]) and the system's memory
//! queries; no lock of the submission path is taken.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// Toggles of the panel so far, odd while it shows; [`UNREAD`] until the
/// environment was read.
static TOGGLES: AtomicU32 = AtomicU32::new(UNREAD);
const UNREAD: u32 = u32::MAX;

/// [`TOGGLES`], read from the environment the first time.
fn toggles() -> u32 {
    let t = TOGGLES.load(Ordering::Acquire);
    if t != UNREAD {
        return t;
    }
    let on = std::env::var("PALMLINE_PERF_OVERLAY").map_or(true, |v| v.trim() != "0");
    let _ = TOGGLES.compare_exchange(UNREAD, u32::from(on), Ordering::AcqRel, Ordering::Acquire);
    TOGGLES.load(Ordering::Acquire)
}

/// Whether the panel shows its details (the rarer lows, the card's memory
/// by its parts, the pipelines) under its compact rows.
static DETAILS: AtomicBool = AtomicBool::new(false);

/// Whether the foreground window is one of ours.
pub(crate) fn in_front() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut pid = 0u32;
    // SAFETY: plain queries of the foreground window.
    unsafe {
        let window = GetForegroundWindow();
        !window.is_invalid() && GetWindowThreadProcessId(window, Some(&mut pid)) != 0 && pid == std::process::id()
    }
}

/// F3: shows the panel if it is hidden, hides it if it shows.
pub fn toggle() {
    toggles();
    // Under the sampler's lock, so that a panel being made as it is hidden
    // is not shown after.
    let _sampler = sampler::lock();
    if TOGGLES.fetch_add(1, Ordering::AcqRel).wrapping_add(1) % 2 == 0 {
        super::hide_corner();
    }
}

/// F9: adds the details under the compact rows or takes them away; shows
/// the panel with them if it is hidden.
pub fn toggle_details() {
    toggles();
    let _sampler = sampler::lock();
    if TOGGLES.load(Ordering::Acquire) % 2 == 0 {
        DETAILS.store(true, Ordering::Relaxed);
        TOGGLES.fetch_add(1, Ordering::AcqRel);
        return;
    }
    DETAILS.fetch_xor(true, Ordering::Relaxed);
}

/// What the panel shows, as the settings menu's `panel_shown` row names it: nothing, the compact
/// rows, or the compact rows with the details.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    Off = 0,
    Small = 1,
    Medium = 2,
}

impl Size {
    /// The size of the menu's row `n` (0 off, 1 compact, 2 with details).
    pub fn of(n: u32) -> Size {
        match n % 3 {
            1 => Size::Small,
            2 => Size::Medium,
            _ => Size::Off,
        }
    }
}

/// What the panel shows now (F3 and F9 change it too).
pub fn size() -> Size {
    if toggles() % 2 == 0 {
        Size::Off
    } else if DETAILS.load(Ordering::Relaxed) {
        Size::Medium
    } else {
        Size::Small
    }
}

/// Shows the panel at `size` from now on (the settings menu), as F3 and F9 would.
pub fn set_size(size: Size) {
    let shown = toggles() % 2 == 1;
    let _sampler = sampler::lock();
    DETAILS.store(size == Size::Medium, Ordering::Relaxed);
    if shown != (size != Size::Off) {
        if TOGGLES.fetch_add(1, Ordering::AcqRel).wrapping_add(1) % 2 == 0 {
            super::hide_corner();
        }
    }
}

/// Frame generation now: frames shown for each of the title's (0: off), its name, and whether it
/// is AMD's (one added to each).
pub(super) fn generation() -> (u32, &'static str, bool) {
    if crate::slfg::live() {
        let n = crate::slfg::shown_per_frame();
        return if n > 1 { (n, "DLSS", false) } else { (0, "", false) };
    }
    match crate::dlssfg::running() {
        Some(g) => (
            crate::dlssfg::generated_each() + 1,
            g.name(),
            matches!(g, crate::dlssfg::Generator::Fsr | crate::dlssfg::Generator::Ditto),
        ),
        None => (0, "", false),
    }
}

/// Swap chain presents so far, on either path (the title's frames, and
/// frame generation's own with them).
static PRESENTS: AtomicU64 = AtomicU64::new(0);

/// A swap chain present was made.
pub(crate) fn presented() {
    PRESENTS.fetch_add(1, Ordering::Relaxed);
}

/// Additional swap chain presents made by a frame generator (such as
/// Streamline DLSS-G) on top of the title's own present.
pub(crate) fn presented_more(count: u64) {
    add_generated(&PRESENTS, count);
}

fn add_generated(counter: &AtomicU64, count: u64) {
    if count > 0 {
        counter.fetch_add(count, Ordering::Relaxed);
    }
}

/// The presents counted so far.
#[cfg(test)]
pub(crate) fn presents() -> u64 {
    PRESENTS.load(Ordering::Relaxed)
}

/// The frame line's figures of its last second, as f32 bits (NaN before
/// the first): the card's busy share in percent (NaN too while it is not
/// known), and the megabytes of title memory a frame copied.
static BUSY: AtomicU32 = AtomicU32::new(u32::MAX);
static COPIED: AtomicU32 = AtomicU32::new(u32::MAX);

/// The title's frames a second as the frame line last counted them, as f32
/// bits, and when: milliseconds after [`RATE_START`] plus one (0: never).
static RATE: AtomicU32 = AtomicU32::new(0);
static RATE_AT: AtomicU64 = AtomicU64::new(0);
static RATE_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
/// A rate older than this is no longer the game's now (a loading screen, the game's own menu).
const RATE_FRESH_MS: u64 = 3000;

fn rate_clock() -> u64 {
    RATE_START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

/// The title's frames a second just counted (`host`'s meter, once a second).
pub(crate) fn rate_counted(fps: f64) {
    RATE.store((fps as f32).to_bits(), Ordering::Relaxed);
    RATE_AT.store(rate_clock(), Ordering::Relaxed);
}

/// The title's frame rate of the last counted second, shown or not (for a
/// mod's menu, through the program's bridge); `None` before the first or
/// when none was counted for a few seconds. Two atomics read.
pub fn rate() -> Option<f32> {
    let at = RATE_AT.load(Ordering::Relaxed);
    if at == 0 || rate_clock().saturating_sub(at) > RATE_FRESH_MS {
        return None;
    }
    Some(f32::from_bits(RATE.load(Ordering::Relaxed))).filter(|f| f.is_finite() && *f > 0.0)
}

/// The frame line's figures of the second just counted (`host`'s meter).
pub(crate) fn second(busy_percent: Option<f64>, copied_mb: f64) {
    BUSY.store((busy_percent.unwrap_or(f64::NAN) as f32).to_bits(), Ordering::Relaxed);
    COPIED.store((copied_mb as f32).to_bits(), Ordering::Relaxed);
}

/// The frame line's per-frame figures of its last second, as f32 bits (NaN
/// before the first): milliseconds the submitting thread spent preparing
/// submissions and waiting for the card, the draws, and the draws dropped.
static PREP: AtomicU32 = AtomicU32::new(u32::MAX);
static WAIT: AtomicU32 = AtomicU32::new(u32::MAX);
static DRAWS: AtomicU32 = AtomicU32::new(u32::MAX);
static DROPPED: AtomicU32 = AtomicU32::new(u32::MAX);

pub(crate) use sampler::frame;
pub(super) use sampler::PresentCount;

/// The frame line's per-frame figures of the second just counted (`host`'s
/// meter): preparing and waiting in milliseconds, draws and dropped draws.
pub(crate) fn more(prep_ms: f64, wait_ms: f64, draws: f64, dropped: f64) {
    for (to, v) in [(&PREP, prep_ms), (&WAIT, wait_ms), (&DRAWS, draws), (&DROPPED, dropped)] {
        to.store((v as f32).to_bits(), Ordering::Relaxed);
    }
}

/// The busy share of each of the PC's logical processors since the last
/// call, from the system's per-processor times.
mod cores {
    /// Idle and whole time of each processor at the last reading.
    pub(super) type Times = Vec<(i64, i64)>;

    #[cfg(windows)]
    pub(super) fn read() -> Times {
        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct Each {
            idle: i64,
            kernel: i64,
            user: i64,
            dpc: i64,
            interrupt: i64,
            interrupts: u32,
        }
        #[link(name = "ntdll")]
        unsafe extern "system" {
            fn NtQuerySystemInformation(class: u32, out: *mut core::ffi::c_void, length: u32, returned: *mut u32) -> i32;
        }
        let mut each = vec![Each::default(); 256];
        let mut returned = 0u32;
        let length = (each.len() * size_of::<Each>()) as u32;
        // Class 8: SystemProcessorPerformanceInformation; the kernel time
        // holds the idle time.
        let status = unsafe { NtQuerySystemInformation(8, each.as_mut_ptr().cast(), length, &mut returned) };
        if status < 0 {
            return Vec::new();
        }
        each.truncate(returned as usize / size_of::<Each>());
        each.iter().map(|e| (e.idle, e.kernel + e.user)).collect()
    }

    #[cfg(not(windows))]
    pub(super) fn read() -> Times {
        Vec::new()
    }

    /// Each processor's busy share between two readings, 0 to 255.
    pub(super) fn busy(before: &Times, now: &Times) -> Vec<u8> {
        before
            .iter()
            .zip(now)
            .map(|(&(i0, t0), &(i1, t1))| {
                let whole = (t1 - t0).max(1) as f64;
                let idle = (i1 - i0).max(0) as f64;
                ((1.0 - idle / whole).clamp(0.0, 1.0) * 255.0).round() as u8
            })
            .collect()
    }
}

mod sampler {
    use std::collections::VecDeque;
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use super::super::{Band, Panel, Row, Span, Tone};
    use crate::hostmem::{Place, Pool};
    use super::{BUSY, COPIED, DETAILS, DRAWS, DROPPED, Ordering, PREP, PRESENTS, TOGGLES, WAIT, cores, toggles};
    use windows::Win32::Graphics::Dxgi::IDXGISwapChain3;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(in super::super) enum PresentCount {
        Layer(u64),
        Proxy(u32),
    }

    impl PresentCount {
        pub(in super::super) fn sample(proxy_chain: Option<&IDXGISwapChain3>) -> Self {
            // FidelityFX forwards this to the underlying DXGI swap chain,
            // whose count includes the proxy's internally paced presents.
            if let Some(chain) = proxy_chain {
                // SAFETY: the presenter holds the live swap chain.
                if let Ok(count) = unsafe { chain.GetLastPresentCount() } {
                    return Self::Proxy(count);
                }
            }
            Self::Layer(PRESENTS.load(Ordering::Relaxed))
        }

        pub(in super::super) fn since(self, previous: Self) -> Option<u64> {
            match (self, previous) {
                (Self::Layer(now), Self::Layer(before)) => now.checked_sub(before),
                (Self::Proxy(now), Self::Proxy(before)) => {
                    let delta = now.wrapping_sub(before);
                    // Accept a counter wrap, and discard samples across a reset.
                    (delta <= i32::MAX as u32).then_some(u64::from(delta))
                }
                _ => None,
            }
        }
    }

    /// The panel's width in characters. The graph has a bar for each three
    /// pixels of it before scaling ([`GRAPH`] frames).
    const COLUMNS: u16 = 30;
    /// The last frames' times kept: as many as VIctory-RT's card kept (600:
    /// its bars fill the graph at any output size; 120 filled two thirds of
    /// it at 4K).
    const GRAPH: usize = 600;
    /// How often the panel is made anew.
    const REFRESH: Duration = Duration::from_millis(250);
    /// The frames the rate and the time are of: the last second's.
    const RATE_OVER_MS: f32 = 1000.0;
    /// The frames the lows and the longest frame are of: the last minute's.
    const LOWS_OVER_MS: f32 = 60_000.0;
    /// The lows have a figure from this many frames on.
    const LOWS_LEAST: usize = 100;
    /// The samples of the presents' count the presented rate is over (the
    /// last second's, at [`REFRESH`]).
    const PRESENT_SAMPLES: usize = 5;

    /// What the panel is made from, kept while it shows.
    pub(super) struct Sampler {
        /// The [`TOGGLES`] it was started at: shown again, it starts anew.
        toggles: u32,
        last: Instant,
        /// The last frames' times, milliseconds, oldest first.
        times: VecDeque<f32>,
        /// The times of the last [`LOWS_OVER_MS`] of frames, oldest first,
        /// and their sum.
        minute: VecDeque<f32>,
        minute_ms: f32,
        refreshed: Option<Instant>,
        /// The presents' count at the last refreshes, oldest first.
        presents: VecDeque<(Instant, PresentCount)>,
        /// The processors' times at the last core reading, and their busy
        /// shares since the one before.
        core_times: cores::Times,
        core_busy: Vec<u8>,
        core_read: Option<Instant>,
        /// What VIctory-RT's card says, as of the last refresh.
        said: super::super::vpanel::Said,
    }

    /// Whether palmline's own panel is asked for (`PALMLINE_PERF_PANEL=palmline`) in
    /// place of VIctory-RT's card.
    fn palmline_style() -> bool {
        static PALMLINE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *PALMLINE.get_or_init(|| std::env::var("PALMLINE_PERF_PANEL").is_ok_and(|v| v.trim().eq_ignore_ascii_case("palmline")))
    }

    impl Sampler {
        /// The processors' busy shares, 0 to 1.
        fn cores_shown(&self) -> Vec<f32> {
            self.core_busy.iter().map(|&b| f32::from(b) / 255.0).collect()
        }

        /// Shows VIctory-RT's card for this frame.
        fn show_card(&self) {
            super::super::vpanel::show(self.times.clone(), self.said.clone(), self.cores_shown());
        }

        /// What VIctory-RT's card says now.
        fn said(&self) -> super::super::vpanel::Said {
            let read = |v: &std::sync::atomic::AtomicU32| f64::from(f32::from_bits(v.load(Ordering::Relaxed)));
            let (mut n, mut sum) = (0u32, 0.0f32);
            for &ms in self.times.iter().rev() {
                if sum >= 500.0 {
                    break;
                }
                (n, sum) = (n + 1, sum + ms);
            }
            let mut slowest: Vec<f32> = self.minute.iter().rev().take(600).copied().collect();
            slowest.sort_by(|a, b| b.total_cmp(a));
            let low = |share: f32| {
                if slowest.len() < LOWS_LEAST {
                    return 0.0;
                }
                let k = ((slowest.len() as f32 * share).ceil() as usize).max(1);
                slowest[..k].iter().sum::<f32>() / k as f32
            };
            // How even: the differences between neighbouring frames' times.
            let recent: Vec<f32> = self.times.iter().rev().take(61).copied().collect();
            let mut steps: Vec<f32> = recent.windows(2).map(|w| (w[0] - w[1]).abs()).collect();
            let even = (steps.len() >= 10).then(|| {
                let mean = steps.iter().sum::<f32>() / steps.len() as f32;
                steps.sort_by(f32::total_cmp);
                (mean, steps[(steps.len() * 95 / 100).min(steps.len() - 1)])
            });
            // The host as something else made it: a frame's figures never make it (a meter's
            // test, a present ahead of the device).
            let groups = crate::host::host_if_initialized().and_then(|h| h.video_memory_groups());
            let a = crate::hostmem::now();
            let mut pools: Vec<(String, u64, [u8; 3])> = Vec::new();
            let mut small = 0u64;
            for (p, bytes) in a.largest(Place::Card) {
                if bytes >= 32 << 20 {
                    pools.push((p.name().to_owned(), bytes, colour(p)));
                } else {
                    small += bytes;
                }
            }
            if small > 0 {
                pools.push((palmline_core::i18n::text("perf.smaller_pools").to_owned(), small, OTHER));
            }
            let [made, loaded, _making, waiting] = crate::pipeline::host_counts();
            let busy = read(&BUSY);
            super::super::vpanel::Said {
                ms: if n > 0 { f64::from(sum / n as f32) } else { 0.0 },
                card: if busy.is_nan() { f64::NAN } else { busy / 100.0 },
                submit: read(&PREP).max(0.0),
                draws: read(&DRAWS).max(0.0),
                dropped: read(&DROPPED).max(0.0),
                card_name: crate::host::host_if_initialized()
                    .and_then(|h| h.card_name())
                    .map_or_else(|| "graphics card".to_owned(), |n| super::super::vpanel::plain(&n)),
                video: groups.map_or([0, 0], |g| [g[0][0], g[0][1]]),
                // The private bytes, one counter: `private_resident` walks the
                // working set, several ms at 30 GB, on the frame's path every
                // refresh (larp's fix of the same panel row).
                ours: crate::host::private_bytes(),
                low: low(0.01),
                low_thousandth: low(0.001),
                longest: slowest.first().copied().unwrap_or(0.0),
                even,
                details: DETAILS.load(Ordering::Relaxed),
                copied: read(&COPIED).max(0.0),
                wait: read(&WAIT).max(0.0),
                pipelines: made + loaded,
                compiling: waiting,
                batch: (waiting > 0).then(|| crate::pipeline::batch_lines(crate::pipeline::batch())),
                pools,
                heaps_free: a.free[Place::Card as usize],
                layer_pc: a.total(Place::Pc),
                shared: groups.map_or([0, 0], |g| [g[1][0], g[1][1]]),
            }
        }
    }

    /// How often the processors' busy shares are read: often enough to
    /// follow, seldom enough that a reading is not noise.
    const CORES_EVERY: Duration = Duration::from_secs(1);

    /// The card's name, without its maker's marks, read once the host is made (by something
    /// else: the panel never makes it); `None` before, and not kept.
    fn card_name() -> Option<&'static str> {
        static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        if let Some(name) = NAME.get() {
            return name.as_deref();
        }
        let host = crate::host::host_if_initialized()?;
        NAME.get_or_init(|| {
            let name = host.card_name()?;
            let mut plain = name;
            for mark in ["(R)", "(TM)", "(r)", "(tm)", "NVIDIA ", "AMD ", "Intel ", "Graphics"] {
                plain = plain.replace(mark, "");
            }
            let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
            (!plain.is_empty()).then_some(plain)
        })
        .as_deref()
    }

    static SAMPLER: Mutex<Option<Sampler>> = Mutex::new(None);

    pub(super) fn lock() -> MutexGuard<'static, Option<Sampler>> {
        SAMPLER.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One of the title's frames reached the host's present (on either
    /// path).
    pub(crate) fn frame(proxy_chain: Option<&IDXGISwapChain3>) {
        super::super::bench::frame();
        if toggles() % 2 == 0 {
            return;
        }
        let mut held = lock();
        let t = TOGGLES.load(Ordering::Acquire);
        if t % 2 == 0 {
            return;
        }
        let now = Instant::now();
        if held.as_ref().is_none_or(|s| s.toggles != t) {
            *held = Some(Sampler {
                toggles: t,
                last: now,
                times: VecDeque::with_capacity(GRAPH + 1),
                minute: VecDeque::new(),
                minute_ms: 0.0,
                refreshed: None,
                presents: VecDeque::with_capacity(PRESENT_SAMPLES + 1),
                core_times: Vec::new(),
                core_busy: Vec::new(),
                core_read: None,
                said: Default::default(),
            });
        }
        let s = held.as_mut().expect("made above");
        if s.refreshed.is_some() {
            let ms = now.duration_since(s.last).as_secs_f32() * 1000.0;
            s.times.push_back(ms);
            if s.times.len() > GRAPH {
                s.times.pop_front();
            }
            s.minute.push_back(ms);
            s.minute_ms += ms;
            while s.minute.len() > 1 && s.minute_ms - s.minute[0] >= LOWS_OVER_MS {
                s.minute_ms -= s.minute.pop_front().unwrap_or(0.0);
            }
        }
        s.last = now;
        let card = !palmline_style();
        if s.refreshed.is_some_and(|at| now.duration_since(at) < REFRESH) {
            // VIctory-RT's card: this frame's bars on the latest words.
            if card {
                s.show_card();
            }
            return;
        }
        s.refreshed = Some(now);
        let count = PresentCount::sample(proxy_chain);
        // Start a new measurement when AMD's proxy takes or releases presentation.
        if s.presents.back().is_some_and(|&(_, last)| count.since(last).is_none()) {
            s.presents.clear();
        }
        s.presents.push_back((now, count));
        if s.presents.len() > PRESENT_SAMPLES {
            s.presents.pop_front();
        }
        if s.core_read.is_none_or(|at| now.duration_since(at) >= CORES_EVERY) {
            let times = cores::read();
            if s.core_times.len() == times.len() {
                s.core_busy = cores::busy(&s.core_times, &times);
            }
            s.core_times = times;
            s.core_read = Some(now);
        }
        if card {
            s.said = s.said();
            super::super::vpanel::ask(s.said.clone(), s.cores_shown());
            s.show_card();
        } else {
            super::super::show_in_corner(s.panel());
        }
    }

    fn span(column: u16, text: impl Into<String>, tone: Tone) -> Span {
        Span {
            column,
            text: text.into(),
            tone,
        }
    }

    /// A span that ends at the panel's right edge.
    fn right(text: impl Into<String>, tone: Tone) -> Span {
        let text = text.into();
        span(COLUMNS.saturating_sub(palmline_core::i18n::display_width(&text) as u16), text, tone)
    }

    /// A row of a label at the left and its value at the right.
    fn line(label: &str, value: impl Into<String>, tone: Tone) -> Row {
        Row {
            band: Band::Plain,
            spans: vec![span(0, label, Tone::Dim), right(value, tone)],
        }
    }

    /// A frame time as the rate it makes and itself, in the columns every
    /// such row shares: "<rate> fps  <time> ms", the time with a decimal
    /// under 100 ms.
    fn rate_and_time(ms: f32) -> String {
        let time = if ms < 99.95 { format!("{ms:.1}") } else { format!("{ms:.0}") };
        format!("{:>3.0} fps {time:>6} ms", 1000.0 / ms.max(0.001))
    }

    fn gb(bytes: u64) -> f64 {
        bytes as f64 / f64::from(1u32 << 30)
    }

    /// A size as the pools' rows give it: GB with a decimal from 1 GB on,
    /// else MB.
    fn size(bytes: u64) -> String {
        if bytes >= 1 << 30 { format!("{:.1} GB", gb(bytes)) } else { format!("{} MB", bytes >> 20) }
    }

    /// A pool's colour, distinct from the others' on the panel's dark
    /// ground.
    fn colour(pool: Pool) -> [u8; 3] {
        match pool {
            Pool::Streamed => [86, 156, 255],
            Pool::Textures => [255, 146, 72],
            Pool::Copies => [96, 206, 124],
            Pool::FedHeap => [236, 206, 76],
            Pool::Geometry => [184, 124, 255],
            Pool::RayTracing => [255, 98, 124],
            Pool::Bind => [80, 214, 214],
            Pool::FrameGen => [244, 124, 206],
            Pool::Sharpen => [140, 232, 176],
            Pool::RayReconstruction => [255, 200, 255],
            Pool::Upload => [168, 196, 92],
            Pool::ReadBack => [204, 164, 126],
            Pool::Diagnostics => [164, 164, 196],
            Pool::AliasPool => [226, 232, 120],
        }
    }

    /// The rate frame generation presents at, in the head.
    const GENERATED: [u8; 3] = [132, 204, 148];

    /// A rate under 26 fps (the launcher's pink, a shade redder).
    const SLOW: [u8; 3] = [0xff, 0x4d, 0x6a];

    /// The free space of the layer's heaps, what is under [`ROW_LEAST`]
    /// together, and the card's memory no pool names.
    const FREE: [u8; 3] = [112, 132, 162];
    const OTHER: [u8; 3] = [136, 140, 150];
    const UNNAMED: [u8; 3] = [84, 92, 110];

    /// A pool with less than this on the card has no row of its own.
    const ROW_LEAST: u64 = 64 << 20;

    /// The target can be below the system budget, especially with a launch
    /// cap. Crossing it need not mean the system budget has run out.
    fn vram(rows: &mut Vec<Row>, budget: u64, used: u64, target: Option<u64>) {
        if budget == 0 {
            rows.push(line("VRAM", format!("{:.1} GiB", gb(used)), Tone::Value));
            return;
        }
        let tone = if used > budget { Tone::Fixed } else { Tone::Value };
        rows.push(line("VRAM", format!("{:.1} / {:.1} GiB", gb(used), gb(budget)), tone));
        if let Some(target) = target {
            rows.push(line(
                palmline_core::i18n::text("perf.vram_target"),
                format!("{:.1} GiB", gb(target)),
                if used > target { Tone::Fixed } else { Tone::Value },
            ));
        }
        // Round down to whole MiB so even a small overrun stays negative.
        let left = (i128::from(budget) - i128::from(used)) >> 20;
        rows.push(line(palmline_core::i18n::text("perf.budget_left"), format!("{left} MiB"), tone));
    }

    #[test]
    fn vram_distinguishes_the_target_from_the_system_budget() {
        let mut rows = Vec::new();
        vram(&mut rows, 8 << 30, 7 << 30, Some(6 << 30));
        assert_eq!(rows[0].spans[1].text, "7.0 / 8.0 GiB");
        assert_eq!(rows[1].spans[1].text, "6.0 GiB");
        assert_eq!(rows[1].spans[1].tone, Tone::Fixed);
        assert_eq!(rows[2].spans[1].text, "1024 MiB");
        assert_eq!(rows[2].spans[1].tone, Tone::Value);

        for (used, left, tone) in [(1 << 30, "0 MiB", Tone::Value), ((1 << 30) + 1, "-1 MiB", Tone::Fixed)] {
            rows.clear();
            vram(&mut rows, 1 << 30, used, None);
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[1].spans[1].text, left);
            assert_eq!(rows[1].spans[1].tone, tone);
        }
        rows.clear();
        vram(&mut rows, 0, 1 << 30, None);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].spans[1].text, "1.0 GiB");
    }

    /// The card's memory by the layer's pools, under the `VRAM` rows: a bar
    /// of the pools and the free space of the layer's heaps stacked,
    /// largest first, and the memory no pool names after them, on a scale
    /// whose whole width is the larger of `budget` and `used` (or of what
    /// the pools hold), with a mark at the budget; then, largest first, a
    /// row for each of these of [`ROW_LEAST`] or more, its name in its
    /// colour and its size, with a bar of its share of the same scale
    /// under it; the smaller ones, whatever they are, in one row.
    fn memory(rows: &mut Vec<Row>, budget: u64, used: u64) {
        let a = crate::hostmem::now();
        let mut parts: Vec<(&str, u64, [u8; 3])> =
            a.largest(Place::Card).into_iter().map(|(p, bytes)| (p.name(), bytes, colour(p))).collect();
        if a.free[Place::Card as usize] > 0 {
            parts.push((palmline_core::i18n::text("perf.heaps_free"), a.free[Place::Card as usize], FREE));
        }
        parts.sort_by_key(|&(_, bytes, _)| std::cmp::Reverse(bytes));
        let named = a.total(Place::Card);
        let unnamed = used.saturating_sub(named);
        let scale = budget.max(used).max(named).max(1);
        let share = |bytes: u64| (u128::from(bytes) * u128::from(u16::MAX) / u128::from(scale)) as u16;
        let meter = |parts: Vec<(u16, [u8; 3])>, mark: Option<u16>, thick: u8| Row {
            band: Band::Meter { parts, mark, thick },
            spans: Vec::new(),
        };
        let stacked = parts.iter().map(|&(_, bytes, c)| (share(bytes), c)).chain([(share(unnamed), UNNAMED)]).collect();
        rows.push(meter(stacked, Some(share(budget)), 4));
        if unnamed > 0 {
            let at = parts.iter().position(|p| p.1 < unnamed).unwrap_or(parts.len());
            parts.insert(at, (palmline_core::i18n::text("perf.unnamed_vram"), unnamed, UNNAMED));
        }
        let small: u64 = parts.iter().filter(|p| p.1 < ROW_LEAST).map(|p| p.1).sum();
        parts.retain(|p| p.1 >= ROW_LEAST);
        if small > 0 {
            parts.push((palmline_core::i18n::text("perf.smaller_pools"), small, OTHER));
        }
        for (name, bytes, c) in parts {
            // The remainder's name in the panel's dim tone: its colour is
            // dimmer, as its bar's place is.
            let tone = if c == UNNAMED { Tone::Dim } else { Tone::Rgb(c) };
            let spans = vec![span(0, name, tone), right(size(bytes), Tone::Text)];
            rows.push(Row { band: Band::Plain, spans });
            rows.push(meter(vec![(share(bytes), c)], None, 2));
        }
    }

    fn memory_usage_text(used: u64, total: u64) -> String {
        format!("{:.1} / {:.1} GB", gb(used), gb(total))
    }

    /// Available and total physical RAM, sampled only when the F9 panel refreshes.
    fn physical_memory() -> Option<(u64, u64)> {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

        // SAFETY: MEMORYSTATUSEX is plain data filled by the Win32 call.
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: dwLength is initialized to the exact structure size.
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) } != 0;
        ok.then_some((status.ullAvailPhys, status.ullTotalPhys))
    }

    impl Sampler {
        fn panel(&self) -> Panel {
            // The title's frames: the last second's rate, large, and its
            // frame time; after the rate, in brackets, what the swap chain
            // was given while frame generation runs.
            let each = crate::dlssfg::generated_each();
            let shown = match (self.presents.front(), self.presents.back()) {
                (Some(&(t0, c0)), Some(&(t1, c1))) if each > 0 && t1 > t0 => {
                    c1.since(c0).map(|count| count as f64 / t1.duration_since(t0).as_secs_f64())
                }
                _ => None,
            };
            let (mut n, mut sum) = (0u32, 0.0f32);
            for &ms in self.times.iter().rev() {
                if sum >= RATE_OVER_MS {
                    break;
                }
                (n, sum) = (n + 1, sum + ms);
            }
            let longest = self.times.iter().copied().fold(0.0f32, f32::max);
            let rate = if n > 0 { n as f32 * 1000.0 / sum } else { f32::NAN };
            // The rate in the colour of its pace, as VIctory-RT's panel had
            // it: the title's 30 held, near it, or below 26.
            let pace = |r: f32| {
                if r >= 29.0 {
                    Tone::Now
                } else if r >= 26.0 {
                    Tone::Later
                } else {
                    Tone::Rgb(SLOW)
                }
            };
            let mut head = Vec::new();
            if n > 0 {
                let shown_rate = format!("{rate:.0}");
                let mut after = shown_rate.chars().count() as u16 * 2 + 1;
                head.push(span(0, shown_rate, pace(rate)));
                if let Some(shown) = shown {
                    let shown = format!("({shown:.0})");
                    let width = shown.chars().count() as u16;
                    head.push(span(after, shown, Tone::Rgb(GENERATED)));
                    after += width + 1;
                }
                head.push(span(after, "fps", Tone::Dim));
                head.push(right(format!("{:.1} ms", sum / n as f32), Tone::Value));
            } else {
                head.push(span(0, "-", Tone::Dim));
                head.push(span(3, "fps", Tone::Dim));
            }
            let mut rows = vec![Row { band: Band::Head, spans: head }];
            // What holds the frame: the card while it is nearly always
            // busy, the submitting thread while preparing takes most of a
            // 30 fps frame, the title's own 30 fps step while the rate
            // holds it, else the title's own threads.
            let [busy, copied] = [&BUSY, &COPIED].map(|v| f32::from_bits(v.load(Ordering::Relaxed)));
            let [prep, wait, draws, dropped] =
                [&PREP, &WAIT, &DRAWS, &DROPPED].map(|v| f32::from_bits(v.load(Ordering::Relaxed)));
            if !busy.is_nan() && !prep.is_nan() && !rate.is_nan() {
                let (key, tone) = if busy >= 90.0 {
                    ("perf.holds_card", Tone::Fixed)
                } else if prep >= 30.0 {
                    ("perf.holds_prep", Tone::Fixed)
                } else if rate >= 29.0 {
                    ("perf.holds_title", Tone::Now)
                } else {
                    ("perf.holds_threads", Tone::Later)
                };
                rows.push(line(palmline_core::i18n::text("perf.holds"), palmline_core::i18n::text(key), tone));
            }
            // The last minute's frames: the slowest hundredth and the
            // slowest thousandth of them, each as the mean of those
            // frames' times (at least one frame), and the longest.
            let mut slowest: Vec<f32> = self.minute.iter().copied().collect();
            slowest.sort_by(|a, b| b.total_cmp(a));
            let low = |share: f32| {
                let k = ((slowest.len() as f32 * share).ceil() as usize).max(1);
                slowest[..k].iter().sum::<f32>() / k as f32
            };
            let lows = slowest.len() >= LOWS_LEAST;
            if lows {
                let ms = low(0.01);
                rows.push(line(palmline_core::i18n::text("perf.1pct_low"), rate_and_time(ms), pace(1000.0 / ms)));
            } else {
                rows.push(line(palmline_core::i18n::text("perf.1pct_low"), "-", Tone::Dim));
            }
            // The frames' times, a bar each, the top of the graph the
            // longest (at least 33.3 ms, a frame at 30 fps); one more than
            // half again as long as the median is a hitch.
            let mut sorted: Vec<f32> = self.times.iter().copied().collect();
            sorted.sort_by(f32::total_cmp);
            let median = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);
            let top = longest.max(1000.0 / 30.0);
            let bars = self
                .times
                .iter()
                .map(|&ms| {
                    let tone = if ms > 1.5 * median { Tone::Fixed } else { Tone::Value };
                    ((ms / top * 255.0).clamp(0.0, 255.0) as u8, tone)
                })
                .collect();
            rows.push(Row { band: Band::Bars(bars), spans: Vec::new() });
            // The card's share of the frame and the submitting thread's
            // preparing against the title's 33.3 ms.
            if !busy.is_nan() {
                let tone = if busy >= 90.0 { Tone::Fixed } else { Tone::Value };
                rows.push(line("GPU", format!("{busy:.0}%"), tone));
            }
            if !prep.is_nan() {
                let tone = if prep >= 30.0 { Tone::Fixed } else { Tone::Value };
                rows.push(line(palmline_core::i18n::text("perf.prep"), format!("{prep:.1} / 33.3 ms"), tone));
            }
            // The PC's processors, a bar each of its busy share; three
            // quarters busy or more is marked.
            if !self.core_busy.is_empty() {
                let most = self.core_busy.iter().copied().max().unwrap_or(0);
                rows.push(line(
                    palmline_core::i18n::text("perf.cores"),
                    format!("{}  max {:.0}%", self.core_busy.len(), f32::from(most) / 2.55),
                    Tone::Value,
                ));
                let bars = self
                    .core_busy
                    .iter()
                    .map(|&b| (b.max(4), if b >= 192 { Tone::Fixed } else { Tone::Value }))
                    .collect();
                rows.push(Row { band: Band::Bars(bars), spans: Vec::new() });
            }
            // Memory: the card's own memory in use against its budget, and
            // the process's committed private memory (`crate::host::private_bytes`:
            // one counter, no walk of the working set on the frame's path).
            let groups = crate::host::host_if_initialized().and_then(|h| h.video_memory_groups());
            let over = |group: [u64; 4]| if group[1] > group[0] { Tone::Fixed } else { Tone::Value };
            if let Some(g) = groups {
                rows.push(line("VRAM", format!("{:.1} / {:.1} GB", gb(g[0][1]), gb(g[0][0])), over(g[0])));
            }
            rows.push(line("Commit", format!("{:.1} GB", gb(crate::host::private_bytes())), Tone::Value));
            if !draws.is_nan() {
                let tone = if dropped > 0.0 { Tone::Fixed } else { Tone::Value };
                rows.push(line(palmline_core::i18n::text("perf.draws"), format!("{draws:.0} / {dropped:.0}"), tone));
            }
            if let Some(name) = card_name() {
                rows.push(Row { band: Band::Plain, spans: vec![span(0, name, Tone::Dim)] });
            }
            // The details, shown with the second press of F9: the rarer
            // lows, how even the frames were, what a frame copies and
            // waits for, what the card's memory holds and how much of it
            // each part eats, and the pipelines.
            if DETAILS.load(Ordering::Relaxed) {
                rows.push(Row { band: Band::Rule, spans: Vec::new() });
                if lows {
                    rows.push(line(palmline_core::i18n::text("perf.01pct_low"), rate_and_time(low(0.001)), pace(1000.0 / low(0.001))));
                    rows.push(line(palmline_core::i18n::text("perf.longest"), rate_and_time(slowest[0]), Tone::Dim));
                } else {
                    for key in ["perf.01pct_low", "perf.longest"] {
                        rows.push(line(palmline_core::i18n::text(key), "-", Tone::Dim));
                    }
                }
                // How even the last second's frames were: their spread
                // around their mean.
                if n > 1 {
                    let mean = sum / n as f32;
                    let spread = (self.times.iter().rev().take(n as usize).map(|&ms| (ms - mean) * (ms - mean)).sum::<f32>()
                        / n as f32)
                        .sqrt();
                    let tone = if spread > 4.0 { Tone::Fixed } else { Tone::Value };
                    rows.push(line(palmline_core::i18n::text("perf.spread"), format!("± {spread:.1} ms"), tone));
                }
                if !wait.is_nan() {
                    rows.push(line(palmline_core::i18n::text("perf.wait"), format!("{wait:.1} ms"), Tone::Value));
                }
                if !copied.is_nan() {
                    rows.push(line(palmline_core::i18n::text("perf.copied"), format!("{copied:.0} MB/frame"), Tone::Value));
                }
                // The card's memory: in use, the target the layer aims to
                // stay under (`crate::cardmem`) and the budget, then that
                // memory by the layer's pools ([`memory`]); and the PC's
                // memory shared with the card once it is used.
                if let Some(g) = groups {
                    let target = crate::cardmem::figures().map_or(g[0][0], |f| f.target());
                    rows.push(line("VRAM", format!("{:.1} / {:.1} / {:.1} GB", gb(g[0][1]), gb(target), gb(g[0][0])), over(g[0])));
                    memory(&mut rows, g[0][0], g[0][1]);
                    if g[1][1] >= 1 << 29 {
                        rows.push(line(
                            palmline_core::i18n::text("perf.shared"),
                            format!("{:.1} / {:.1} GB", gb(g[1][1]), gb(g[1][0])),
                            over(g[1]),
                        ));
                    }
                }
            }
            // Host pipelines made and loaded so far (details); and, while any
            // is queued or being made, the batch's, always.
            let [made, loaded, _, waiting] = crate::pipeline::host_counts();
            if DETAILS.load(Ordering::Relaxed) {
                rows.push(line(palmline_core::i18n::text("perf.pipelines"), format!("{}", made + loaded), Tone::Value));
            }
            // The batch: those loaded from their blobs (or passed over as on
            // disk) apart from those the driver compiles, which is what
            // takes long; a count of all as "compiling" read as tens of
            // thousands of compiles at a start that compiled next to none.
            if waiting > 0 {
                let b = crate::pipeline::batch();
                let grouped = crate::pipeline::grouped;
                let value = format!("{} / {}", grouped(b.loaded), grouped(b.of));
                let fits = |label: &str| {
                    palmline_core::i18n::display_width(label) + 1 + palmline_core::i18n::display_width(&value)
                        <= usize::from(COLUMNS)
                };
                let label = palmline_core::i18n::text("perf.pipelines_loaded");
                let label = if fits(label) { label } else { palmline_core::i18n::text("perf.loaded") };
                rows.push(line(label, value, Tone::Fixed));
                rows.push(line(palmline_core::i18n::text("perf.pipelines_built"), grouped(b.built), Tone::Fixed));
            }
            Panel { columns: COLUMNS, rows }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{PresentCount, memory_usage_text, physical_memory};

        #[test]
        fn memory_usage_text_shows_used_and_total_in_gib() {
            const GIB: u64 = 1 << 30;
            assert_eq!(memory_usage_text(8 * GIB, 32 * GIB), "8.0 / 32.0 GB");
        }

        #[test]
        fn physical_memory_reports_sane_totals() {
            let (available, total) =
                physical_memory().expect("GlobalMemoryStatusEx should report physical memory");
            assert!(total > 0);
            assert!(available <= total);
        }

        #[test]
        fn present_count_handles_wrap_and_source_switch() {
            assert_eq!(PresentCount::Layer(10).since(PresentCount::Layer(4)), Some(6));
            assert_eq!(PresentCount::Layer(4).since(PresentCount::Layer(10)), None);
            assert_eq!(PresentCount::Proxy(2).since(PresentCount::Proxy(u32::MAX - 1)), Some(4));
            assert_eq!(PresentCount::Proxy(5).since(PresentCount::Proxy(10)), None);
            assert_eq!(PresentCount::Proxy(5).since(PresentCount::Layer(5)), None);
            assert_eq!(PresentCount::Layer(5).since(PresentCount::Proxy(5)), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presented_more_tracks_generated_swapchain_presents() {
        let counter = AtomicU64::new(1);
        add_generated(&counter, 0);
        assert_eq!(counter.load(Ordering::Relaxed), 1);
        add_generated(&counter, 2);
        assert_eq!(counter.load(Ordering::Relaxed), 1 + 2);
    }
}

/// Frame times (ms) for the 1% low, 0.1% low, and longest frame. Both F9
/// panels use the mean duration of the slowest fraction of title frames.
pub(super) fn frame_lows(times: impl ExactSizeIterator<Item = f32>) -> Option<[f32; 3]> {
    let count = times.len();
    if count < 100 {
        return None;
    }
    let mut samples: Vec<_> = times.collect();
    let one = count.div_ceil(100);
    let tenth = count.div_ceil(1000);
    let descending = |a: &f32, b: &f32| b.total_cmp(a);
    samples.select_nth_unstable_by(one - 1, descending);
    let tail = &mut samples[..one];
    tail.sort_unstable_by(descending);
    Some([tail.iter().sum::<f32>() / one as f32, tail[..tenth].iter().sum::<f32>() / tenth as f32, tail[0]])
}

#[cfg(test)]
#[test]
fn frame_lows_match_the_sorted_tail_across_cutoffs_and_ties() {
    for n in [0usize, 99, 100, 101, 200, 999, 1000, 1001, 3600] {
        let mut times: Vec<_> = (0..n).map(|i| (i * 37 % 53 + 5) as f32).collect();
        let got = frame_lows(times.iter().copied());
        if n < 100 {
            assert_eq!(got, None);
            continue;
        }
        times.sort_by(|a, b| b.total_cmp(a));
        let mean = |k: usize| times[..k].iter().sum::<f32>() / k as f32;
        assert_eq!(got, Some([mean(n.div_ceil(100)), mean(n.div_ceil(1000)), times[0]]));
    }
}

