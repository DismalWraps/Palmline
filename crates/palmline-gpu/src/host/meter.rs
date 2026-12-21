//! The meter: frame times, card times and the figures the performance card shows.

use crate::host::card_clock::pipelines_line;
use windows::Win32::Graphics::Dxgi::IDXGISwapChain3;
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::HWND;

use super::{BUDGET_SPENT, CLAMP_NOTES, MESH_GROUPS, PREPARING, STARTED};
use super::card::CARD_PASSES;
use super::card_clock::{
    COPY_BACK, SUBMISSION_US, busy_text, card_clock_line, card_memory_line, presents_ahead_line,
};
use super::host_if_initialized;
use super::copies::{PRE_SENDS, copy_line};
use super::{ready, sendprep};
use super::retiring::reaper_line;
use super::failure::ON_EVERY_REPORT;
#[cfg(feature = "diagnostics")]
use super::failure::ON_REPORT;
use super::landing::late_line;
use super::scratch::SCRATCH_ON_CARD;

/// The profiler's plots (`palmline_tracy`), at each present: the frame's
/// time and its share of counters, some of which the lines below take
/// every second (`Second`) or every five (`Lines`, diagnostics builds).
/// Each is read at every present and the difference plotted; a counter
/// taken by a line counts from 0 again.
struct Plots {
    connected: bool,
    at: Option<std::time::Instant>,
    last: [u64; PLOTTED],
}

/// [`Plots::read`]'s figures, and those of them the one-second lines take.
const PLOTTED: usize = 17;
const TAKEN_EACH_SECOND: [usize; 7] = [2, 4, 5, 6, 7, 8, 9];
#[cfg(feature = "diagnostics")]
const TAKEN_BY_LINES: [usize; 7] = [10, 11, 12, 13, 14, 15, 16];

impl Plots {
    fn new() -> Plots {
        Self::with_initial(palmline_tracy::ON && palmline_tracy::connected(), Plots::read)
    }

    fn with_initial(connected: bool, read: impl FnOnce() -> [u64; PLOTTED]) -> Plots {
        Plots {
            connected,
            at: None,
            last: if connected { read() } else { [0; PLOTTED] },
        }
    }

    fn read() -> [u64; PLOTTED] {
        let mut v = [0; PLOTTED];
        if !palmline_tracy::ON {
            return v;
        }
        v[0] = crate::draw::drawn();
        v[1] = crate::draw::dispatched();
        v[2] = crate::draw::dropped_now();
        v[3] = STARTED.load(Ordering::Relaxed);
        v[4] = SUBMISSION_US[0].load(Ordering::Relaxed);
        v[5] = SUBMISSION_US[1].load(Ordering::Relaxed);
        for i in 0..2 {
            v[6 + i] = PREPARING[i].load(Ordering::Relaxed);
        }
        v[8] = COPY_BACK[0].load(Ordering::Relaxed);
        v[9] = COPY_BACK[1].load(Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        {
            use crate::copystat::{C, count};
            for (i, c) in [C::Copies, C::CopyBytes, C::Refreshes, C::RefreshBytes, C::RecordCalls, C::RecordNs, C::WatchUs]
                .into_iter()
                .enumerate()
            {
                v[10 + i] = count(c);
            }
        }
        v
    }

    fn advance(
        &mut self,
        connected: bool,
        at: impl FnOnce() -> std::time::Instant,
        read: impl FnOnce() -> [u64; PLOTTED],
    ) -> Option<(Option<f64>, [f64; PLOTTED])> {
        if !connected {
            self.connected = false;
            self.at = None;
            return None;
        }
        let at = at();
        let now = read();
        if !self.connected {
            // Re-seed baselines on connect/reconnect so unmonitored activity never
            // produces an accumulated delta or frame-time spike.
            self.connected = true;
            self.last = now;
            self.at = Some(at);
            return None;
        }
        let d: [f64; PLOTTED] = std::array::from_fn(|i| now[i].saturating_sub(self.last[i]) as f64);
        self.last = now;
        let frame_ms = self
            .at
            .replace(at)
            .map(|before| at.saturating_duration_since(before).as_secs_f64() * 1e3);
        Some((frame_ms, d))
    }

    /// A frame was presented: its plots.
    fn frame(&mut self) {
        if !palmline_tracy::ON {
            return;
        }
        let connected = palmline_tracy::connected();
        let Some((frame_ms, d)) = self.advance(connected, std::time::Instant::now, Plots::read)
        else {
            return;
        };
        if let Some(frame_ms) = frame_ms {
            palmline_tracy::plot!("frame ms", frame_ms);
        }
        palmline_tracy::plot!("draws", d[0]);
        palmline_tracy::plot!("dispatches", d[1]);
        palmline_tracy::plot!("draws dropped", d[2]);
        palmline_tracy::plot!("pipelines being made", crate::pipeline::making() as f64);
        palmline_tracy::plot!("submissions", d[3]);
        palmline_tracy::plot!("submissions: preparing ms", d[4] / 1e3);
        palmline_tracy::plot!("submissions: waiting for the card ms", d[5] / 1e3);
        palmline_tracy::plot!("copies ms", d[6] / 1e6);
        palmline_tracy::plot!("copies MB", d[7] / 1e6);
        palmline_tracy::plot!("copying back ms", d[8] / 1e3);
        palmline_tracy::plot!("copying back MB", d[9] / 1e6);
        #[cfg(feature = "diagnostics")]
        {
            palmline_tracy::plot!("title copies", d[10]);
            palmline_tracy::plot!("title copies MB", d[11] / 1e6);
            palmline_tracy::plot!("refreshes", d[12]);
            palmline_tracy::plot!("refreshes MB", d[13] / 1e6);
            palmline_tracy::plot!("list calls", d[14]);
            palmline_tracy::plot!("list calls ms", d[15] / 1e6);
            palmline_tracy::plot!("write-watch askings ms", d[16] / 1e3);
        }
    }

    /// The counters `which` were taken (set to 0) by a line.
    fn taken(&mut self, which: &[usize]) {
        for &i in which {
            self.last[i] = 0;
        }
    }
}

#[cfg(test)]
mod plots_tests {
    use super::{PLOTTED, Plots};
    use std::time::{Duration, Instant};

    fn counters(base: u64) -> [u64; PLOTTED] {
        std::array::from_fn(|i| base + i as u64)
    }

    #[test]
    fn connected_from_start_emits_frame_1_deltas_and_frame_2_frame_ms() {
        let t0 = Instant::now();
        let mut plots = Plots::with_initial(true, || counters(100));

        let f1 = plots
            .advance(true, || t0 + Duration::from_millis(10), || counters(110))
            .expect("frame 1 emits deltas");
        assert_eq!(f1.0, None);
        assert_eq!(f1.1, [10.0; PLOTTED]);

        let f2 = plots
            .advance(true, || t0 + Duration::from_millis(26), || counters(125))
            .expect("frame 2 emits deltas and frame ms");
        assert!((f2.0.unwrap() - 16.0).abs() < 1e-9);
        assert_eq!(f2.1, [15.0; PLOTTED]);
    }

    #[test]
    fn late_first_connect_seeds_baseline_without_spike() {
        let t0 = Instant::now();
        let mut plots = Plots::with_initial(false, || panic!("disconnected init must not read"));
        assert!(
            plots
                .advance(
                    false,
                    || panic!("disconnected frame must not read clock"),
                    || panic!("disconnected frame must not read"),
                )
                .is_none()
        );

        // Profiler connects after 1,000,000 prior draws: frame seeds baseline only.
        assert!(
            plots
                .advance(true, || t0 + Duration::from_secs(5), || counters(1_000_000))
                .is_none()
        );

        let next = plots
            .advance(true, || t0 + Duration::from_secs(5) + Duration::from_millis(12), || {
                counters(1_000_042)
            })
            .expect("next connected frame emits exact 1-frame deltas");
        assert!((next.0.unwrap() - 12.0).abs() < 1e-9);
        assert_eq!(next.1, [42.0; PLOTTED]);
    }

    #[test]
    fn disconnect_and_reconnect_seeds_baseline_without_spike_or_frame_ms_jump() {
        let t0 = Instant::now();
        let mut plots = Plots::with_initial(true, || counters(50));
        assert!(plots.advance(true, || t0 + Duration::from_millis(16), || counters(60)).is_some());

        // Disconnect clears `at` and skips clock/counter reads.
        assert!(
            plots
                .advance(
                    false,
                    || panic!("disconnected frame must not read clock"),
                    || panic!("must not read"),
                )
                .is_none()
        );

        // Reconnect 10 s and 500,000 draws later: re-seeds cleanly with zero spike.
        let reconnect = t0 + Duration::from_secs(10);
        assert!(plots.advance(true, || reconnect, || counters(500_060)).is_none());

        let next = plots
            .advance(true, || reconnect + Duration::from_millis(8), || counters(500_067))
            .expect("frame after reconnect emits exact deltas");
        assert!((next.0.unwrap() - 8.0).abs() < 1e-9);
        assert_eq!(next.1, [7.0; PLOTTED]);
    }
}

/// The figures of the logged frame-rate line, summed over every second
/// since it was last logged ([`Meter::frame`]): each second adds its totals,
/// so the line is of all those seconds and not of the last one alone.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
struct Headline {
    secs: f64,
    frames: f64,
    /// Per [`HEADLINE_FIGURES`]: the totals.
    sums: [f64; HEADLINE_FIGURES],
    /// The card's busy percent times the seconds it was counted for, and
    /// those seconds.
    busy: f64,
    busy_secs: f64,
}

/// The per-frame figures of the line, in order: ms preparing, ms waiting
/// for the GPU, ms of copies and their MB, ms copying back and its MB,
/// draws, draws dropped, indirect executions.
const HEADLINE_FIGURES: usize = 9;

impl Headline {
    /// A second `secs` long of `frames` frames, with these per-frame
    /// figures and the card's busy percent where it was counted.
    fn add(&mut self, secs: f64, frames: f64, per_frame: [f64; HEADLINE_FIGURES], busy: Option<f64>) {
        self.secs += secs;
        self.frames += frames;
        for (sum, figure) in self.sums.iter_mut().zip(per_frame) {
            *sum += figure * frames;
        }
        if let Some(busy) = busy {
            self.busy += busy * secs;
            self.busy_secs += secs;
        }
    }

    /// Over all its seconds: frames a second, ms a frame, the per-frame
    /// figures, the card's busy percent (if any second counted it).
    fn figures(&self) -> (f64, f64, [f64; HEADLINE_FIGURES], Option<f64>) {
        let frames = self.frames.max(1.0);
        let fps = if self.secs > 0.0 { self.frames / self.secs } else { 0.0 };
        let ms = self.secs * 1000.0 / frames;
        let busy = (self.busy_secs > 0.0).then(|| self.busy / self.busy_secs);
        (fps, ms, self.sums.map(|sum| sum / frames), busy)
    }
}

/// The times between presents of one logged line, in microseconds
/// ([`Meter::intervals_line`]).
#[derive(Debug, PartialEq, Eq)]
struct Intervals {
    count: usize,
    shortest: u32,
    median: u32,
    p95: u32,
    p99: u32,
    longest: u32,
    total: u64,
    /// The change from one time to the next: none with one time alone.
    change: Option<IntervalChange>,
}

#[derive(Debug, PartialEq, Eq)]
struct IntervalChange {
    median: u32,
    p95: u32,
    largest: u32,
}

impl Intervals {
    /// The figures of `times`, which are sorted here; `None` without any. One
    /// time alone has figures too: a present that took as long as the line's
    /// whole stretch is the only one in it.
    fn of(times: &mut [u32]) -> Option<Intervals> {
        let mut steps: Vec<u32> = times.windows(2).map(|w| w[0].abs_diff(w[1])).collect();
        times.sort_unstable();
        steps.sort_unstable();
        let times: &[u32] = times;
        let at = |sorted: &[u32], share: f64| sorted[((sorted.len() - 1) as f64 * share).round() as usize];
        let (&shortest, &longest) = (times.first()?, times.last()?);
        Some(Intervals {
            count: times.len(),
            shortest,
            median: at(times, 0.5),
            p95: at(times, 0.95),
            p99: at(times, 0.99),
            longest,
            total: times.iter().map(|&us| u64::from(us)).sum(),
            change: steps.last().map(|&largest| IntervalChange {
                median: at(&steps, 0.5),
                p95: at(&steps, 0.95),
                largest,
            }),
        })
    }

    /// The logged line.
    #[cfg(test)]
    fn text(&self) -> String {
        self.text_with("")
    }

    /// The logged line, with `extra` (if any) said before the total.
    fn text_with(&self, extra: &str) -> String {
        let ms = |us: u32| f64::from(us) / 1e3;
        let change = match &self.change {
            Some(c) => format!(
                "change from one to the next: median {:.1} ms, 95th percentile {:.1}, largest {:.1}",
                ms(c.median),
                ms(c.p95),
                ms(c.largest)
            ),
            None => "one time alone, so no change to a next".to_owned(),
        };
        format!(
            "times between presents over {} frames: shortest {:.1} ms, median {:.1}, 95th percentile {:.1}, 99th \
             {:.1}, longest {:.1}; {change}; {extra}{}total interval {} us",
            self.count,
            ms(self.shortest),
            ms(self.median),
            ms(self.p95),
            ms(self.p99),
            ms(self.longest),
            if extra.is_empty() { "" } else { "; " },
            self.total,
        )
    }
}

/// The frame rate, logged
/// every few seconds.
pub(super) struct Meter {
    since: std::time::Instant,
    frames: u32,
    /// The frames presented since the last logged line: what the counters
    /// that only that line takes are divided by. `frames` is the last
    /// second's, and the line is logged every fifth second.
    line_frames: u64,
    /// The logged line's figures since it was last logged.
    headline: Headline,
    drawn: u64,
    last_frame_drawn: u64,
    logged: std::time::Instant,
    /// When the frame before was presented, and the times between
    /// presents since the last logged line, in microseconds
    /// ([`Meter::intervals_line`]).
    presented: Option<std::time::Instant>,
    intervals: Vec<u32>,
    /// The drains' totals the last logged line printed from ([`drain_line`]).
    #[cfg(feature = "diagnostics")]
    drains_at_line: crate::texevents::DrainStats,
    /// The caption the window had, once read.
    caption: Option<Vec<u16>>,
    plots: Plots,
}

impl Meter {
    pub(super) fn new() -> Self {
        let now = std::time::Instant::now();
        let drawn = crate::draw::drawn();
        Meter {
            since: now,
            frames: 0,
            line_frames: 0,
            headline: Headline::default(),
            drawn,
            last_frame_drawn: drawn,
            logged: now,
            presented: None,
            intervals: Vec::new(),
            #[cfg(feature = "diagnostics")]
            drains_at_line: crate::texevents::drain_totals(),
            caption: None,
            plots: Plots::new(),
        }
    }

    /// The line of the times between the title's presents since the last
    /// such line, each taken where the present call returned: how even
    /// the frames reach the screen, which the frame line's average does
    /// not say. The title moves its world by the time its frame before took,
    /// so what shows as uneven motion is the change from
    /// one time to the next.
    fn intervals_line(&mut self) {
        let mut times = std::mem::take(&mut self.intervals);
        if let Some(intervals) = Intervals::of(&mut times) {
            let (waits, waited_ms) = crate::pipeline::take_waits_in_play();
            // Pipelines made while the title waited for them, since the start:
            // with the waits beside them, the line says whether a long frame
            // had a pipeline made in play behind it.
            let (made_from_blob, made_compiled) = crate::pipeline::made_in_play();
            tracing::info!(
                "{}",
                intervals.text_with(&format!(
                    "waits for pipelines in play {waits}, {waited_ms} ms; pipelines made in play since the start \
                     {made_from_blob} from their blob, {made_compiled} compiled"
                ))
            );
        }
        times.clear();
        self.intervals = times;
    }

    /// Counts a presented frame.
    pub(crate) fn frame(&mut self, hwnd: HWND, proxy_chain: Option<&IDXGISwapChain3>) {
        // One sample per title frame, independent of generated presents.
        let drawn = crate::draw::drawn();
        crate::pipeline::note_title_frame(drawn.saturating_sub(self.last_frame_drawn));
        self.last_frame_drawn = drawn;
        self.frame_at_with(hwnd, std::time::Instant::now(), proxy_chain);
    }

    /// Counts a frame at `now`, also allowing the meter's interval boundaries
    /// to be tested without depending on how long the test machine takes.
    #[cfg_attr(not(test), allow(dead_code))]
    fn frame_at(&mut self, hwnd: HWND, now: std::time::Instant) {
        self.frame_at_with(hwnd, now, None);
    }

    fn frame_at_with(&mut self, hwnd: HWND, now: std::time::Instant, proxy_chain: Option<&IDXGISwapChain3>) {
        if let Some(before) = self.presented.replace(now) {
            let us = (now - before).as_micros().min(u128::from(u32::MAX)) as u32;
            self.intervals.push(us);
            crate::watch::note_frame_us(u64::from(us));
        }
        #[cfg(feature = "diagnostics")]
        tracing::trace!(target: "palmline_gpu::frame", token = crate::frame::current(), "present: counted");
        #[cfg(feature = "diagnostics")]
        crate::copystat::presented();
        self.frames += 1;
        self.line_frames += 1;
        crate::list::thin_frame(now);
        self.plots.frame();
        crate::overlay::perf::frame(proxy_chain);
        crate::cardzones::frame();
        let elapsed = now.saturating_duration_since(self.since);
        if elapsed < std::time::Duration::from_secs(1) {
            return;
        }
        let drawn = crate::draw::drawn();
        let frames = f64::from(self.frames);
        let fps = frames / elapsed.as_secs_f64();
        let ms = elapsed.as_secs_f64() * 1000.0 / frames;
        let draws = (drawn - self.drawn) as f64 / frames;
        (self.since, self.frames, self.drawn) = (now, 0, drawn);
        // Of a frame, ms preparing submissions and ms waiting for the GPU.
        let [cpu, gpu] = [0, 1].map(|i| {
            SUBMISSION_US[i].swap(0, Ordering::Relaxed) as f64 / 1000.0 / frames
        });
        let [copy_ms, copy_mb] = [0, 1].map(|i| PREPARING[i].swap(0, Ordering::Relaxed) as f64 / 1e6 / frames);
        let [back_ms, back_mb] = [0, 1].map(|i| {
            COPY_BACK[i].swap(0, Ordering::Relaxed) as f64 / [1e3, 1e6][i] / frames
        });
        let dropped = crate::draw::take_dropped() as f64 / frames;
        self.plots.taken(&TAKEN_EACH_SECOND);
        let indirect = crate::list::take_indirect() as f64 / frames;
        let mesh_largest = MESH_GROUPS[0].swap(0, Ordering::Relaxed);
        let mesh_groups = MESH_GROUPS[1].swap(0, Ordering::Relaxed) as f64 / frames;
        let [spent, full] = [0, 1].map(|i| BUDGET_SPENT[i].swap(0, Ordering::Relaxed));
        tracing::debug!(
            "indirect mesh dispatches: the largest group count asked for {mesh_largest} (run: at most 65535), {mesh_groups:.0} groups asked per frame \
             by records clamped for their own draw (alone or replayed); the most of a list's indirect budget one run spent {:.2}%, \
             {full} runs spent all of it (their later records ran empty)",
            spent as f64 * 100.0 / f64::from(1u32 << 27),
        );
        {
            let n = CLAMP_NOTES.each_ref().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames);
            tracing::debug!(
                "indirect records the clamp bounded per frame: for their own execution {:.1}, the counts of {:.2} of them \
                 changed (bounds or budget)",
                n[1],
                n[0],
            );
        }
        {
            let m = |i: usize| crate::shadow::MAPPED[i].load(Ordering::Relaxed);
            let c = |i: usize| SCRATCH_ON_CARD[i].load(Ordering::Relaxed);
            tracing::debug!(
                "buffers in the card's memory that the CPU maps (GPU upload heaps), since the start: windows outside buffers \
                 {} MB alive ({} made, {} left in the PC's memory for room), {} declarations of \
                 shader writes to them (the CPU reads those over the bus); list scratch {} chunks {} MB",
                m(0) >> 20,
                m(1),
                m(2),
                m(3),
                c(0),
                c(1) >> 20
            );
            let r = crate::shadow::MAPPED_READ.each_ref().map(|r| r.swap(0, Ordering::Relaxed) as f64 / 1e6 / frames);
            tracing::debug!(
                "  read by the CPU from copies mapped in the card's memory (write-combined, over the bus; each megabyte \
                 costs some tens of milliseconds), MB per frame: snapshots of declared ranges {:.3}, the compare after \
                 the card {:.3}, the landing's merges {:.3}, diagnostics {:.3}",
                r[0],
                r[1],
                r[3],
                r[4],
            );
        }
        {
            let r = crate::shadow::RACE.each_ref().map(|r| r.swap(0, Ordering::Relaxed));
            tracing::debug!(
                "  shader-written bytes at risk since the last line (each kind warned the first 8 times): declared ranges \
                 released while a flight in the air still declared them {} (diagnostics builds), released twice by one \
                 landing {}, snapshots given back with parts not yet taken {}, compares or merges that \
                 found no snapshot {}, merges left with title memory not there {}; snapshot parts taken {}; \
                 4 KiB pieces of our writes into title memory that failed {}",
                r[0],
                r[1],
                r[2],
                r[4],
                r[5],
                r[6],
                r[7],
            );
        }
        late_line(frames);
        crate::draw::bindsplit::line(frames);
        #[cfg(feature = "diagnostics")]
        crate::queues::line(frames);
        #[cfg(feature = "diagnostics")]
        crate::safecopy::steps_line(frames);
        #[cfg(feature = "diagnostics")]
        crate::fillclose::line(frames);
        #[cfg(feature = "diagnostics")]
        crate::constcheck::line(frames);
        #[cfg(feature = "diagnostics")]
        crate::passrec::line(frames);
        #[cfg(feature = "diagnostics")]
        crate::descriptor::host::drawstat::line(frames);
        #[cfg(feature = "diagnostics")]
        crate::descriptor::stage::line(frames);
        #[cfg(feature = "diagnostics")]
        crate::list::dispatch_x_line(frames);
        #[cfg(feature = "diagnostics")]
        crate::skinstat::line(frames);
        #[cfg(feature = "diagnostics")]
        crate::nullviews::line(frames);
        let busy = card_clock_line(frames, ms);
        self.headline.add(
            elapsed.as_secs_f64(),
            frames,
            [cpu, gpu, copy_ms, copy_mb, back_ms, back_mb, draws, dropped, indirect],
            busy,
        );
        crate::overlay::perf::second(busy, copy_mb);
        crate::overlay::perf::rate_counted(fps);
        crate::pipeline::background_pace_second(fps, elapsed);
        crate::overlay::perf::more(cpu, gpu, draws, dropped);
        crate::hostmem::second();
        crate::sessionwatch::second(elapsed.as_secs_f64(), fps, gpu, draws);
        crate::placedrt::second();
        crate::heaps::second(now);
        crate::heapfeed::line(frames);
        copy_line(frames);
        crate::shadow::back_line(frames);
        {
            let [passes, pieces, compares] = [0, 1, 2].map(|i| CARD_PASSES[i].swap(0, Ordering::Relaxed) as f64 / frames);
            if passes + compares > 0.0 {
                tracing::debug!(
                    "our passes over copies in the card's memory per frame: {passes:.0} hash passes over {pieces:.0} pieces after \
                     ranges were sent up, {compares:.0} compare passes"
                );
            }
        }
        {
            #[cfg(feature = "diagnostics")]
            crate::texture::unfed_line(frames);
            let [changes, waiting, under_way] = [0, 1, 2].map(|i| {
                crate::watch::REMAPS[i].swap(0, Ordering::Relaxed) as f64 / [1.0, 1e3, 1e3][i] / frames
            });
            if changes > 0.0 {
                let [maps, mapped, unmaps, unmapped, cuts, again, faults, late, section, place, singly, joined] =
                    crate::watch::VIEW_CALLS.each_ref().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames);
                tracing::debug!(
                    "changes of title memory's mapping per frame: {changes:.0}, {waiting:.1} ms of them waiting for reads in place, \
                     {under_way:.1} ms under way (each holds the bytes it changes); views mapped {maps:.1} showing {mapped:.1} \
                     pages, taken away {unmaps:.1} showing {unmapped:.1} pages, of them {cuts:.1} for a part only ({again:.1} \
                     pages mapped again) and {joined:.1} to be mapped again as part of a longer view; views that \
                     ended short of the pages asked for: {section:.1} at a page of another section, {place:.1} at a page not at the next place of the section, {singly:.1} pages \
                     mapped one by one over placeholders that would not join; title threads' faults in such a gap: \
                     {faults:.2} waited out, {late:.2} that found the address mapped again; views alive now {}",
                    crate::watch::VIEWS_ALIVE.load(Ordering::Relaxed)
                );
            }
            // The layer's allocator makes no such changes: its own line.
            crate::pager::line(frames);
            crate::mips::line(frames);
            crate::slotfree::line(frames);
            crate::texevents::view_age_line();
            #[cfg(feature = "diagnostics")]
            crate::shows::line();
            #[cfg(feature = "diagnostics")]
            crate::tableslots::line(frames);
        }
        // Passes over the heap's buffer views for shaders that pick them by index.
        let picked = crate::draw::HEAP_BUFFER_PASSES.swap(0, Ordering::Relaxed) as f64 / frames;
        let picked_ms =
            crate::draw::HEAP_BUFFER_MICROS.swap(0, Ordering::Relaxed) as f64 / 1e3 / frames;
        let [picked_views, picked_copies] =
            [0, 1].map(|i| crate::draw::HEAP_PASS_VIEWS[i].swap(0, Ordering::Relaxed) as f64 / frames);
        // Copies between depth textures and their colour twins, each way.
        let [twin_to_depth, twin_to_colour] =
            [2, 3].map(|i| crate::resource::TWINS[i].swap(0, Ordering::Relaxed) as f64 / frames);
        // Depth planes drawn from their twins.
        let planes = crate::resource::PLANES[0].swap(0, Ordering::Relaxed) as f64 / frames;
        // Copies in the card's memory (`crate::shadow::cards`).
        let card = crate::shadow::card_stats();
        #[cfg(feature = "diagnostics")]
        let slow = crate::watch::slow_asks();
        // Over the same frames as the counts above.
        #[cfg(feature = "diagnostics")]
        let drops = crate::pipeline::take_drops();
        if now.saturating_duration_since(self.logged) >= std::time::Duration::from_secs(5) {
            self.logged = now;
            // Counts taken only here span the frames since the last logged
            // line, not the last second's `frames`.
            let line_frames = std::mem::take(&mut self.line_frames) as f64;
            let shown = self.intervals.clone();
            self.intervals_line();
            crate::gameclock::line(&shown);
            presents_ahead_line();
            reaper_line();
            #[cfg(not(feature = "diagnostics"))]
            crate::rr::minute_line();
            #[cfg(feature = "diagnostics")]
            crate::descriptor::makings_line();
            #[cfg(feature = "diagnostics")]
            tracing::debug!(
                "write-watch askings of a millisecond or more: {:.1} a frame, {:.1} ms a frame; the longest asking {:.1} ms",
                slow[0] as f64 / frames,
                slow[1] as f64 / 1e3 / frames,
                slow[2] as f64 / 1e3
            );
            {
                use crate::shadow::SMALL;
                let taken: [f64; 2] = std::array::from_fn(|i| {
                    SMALL[1 + i].swap(0, Ordering::Relaxed) as f64 / line_frames
                });
                let merge: [f64; 4] = std::array::from_fn(|i| {
                    crate::shadow::MERGE_SETTLES[i].swap(0, Ordering::Relaxed) as f64 / line_frames
                });
                tracing::debug!(
                    "small title buffers' copies (under the least size of a copy in the card's memory) alive: {} in the \
                     PC's memory; per frame: {:.0} asked for in the card's memory, {:.0} in the PC's memory only; \
                     settles asked by the merge of title bytes under flights' writes, per frame, by why: not \
                     write-watched {:.2}, the journal could not say {:.2}, no snapshot {:.2}, too many changed runs for \
                     copies in the card's memory {:.2}",
                    SMALL[0].load(Ordering::Relaxed),
                    taken[0],
                    taken[1],
                    merge[0],
                    merge[1],
                    merge[2],
                    merge[3],
                );
            }
            {
                let per_frame = |i: usize| card[i] as f64 / frames;
                tracing::debug!(
                    "host copies in the card's memory: {} copies {} MB, their bytes from before {} MB; per frame: \
                     {:.1} MB sent up in {:.0} ranges, {:.0} pieces compared on the card, {:.0} of them fetched \
                     ({:.1} MB) with {:.1} more waits for the card ({:.1} ms)",
                    card[7],
                    card[8] >> 20,
                    card[9] >> 20,
                    per_frame(0) / 1e6,
                    per_frame(1),
                    per_frame(2),
                    per_frame(3),
                    per_frame(4) / 1e6,
                    per_frame(5),
                    per_frame(6) / 1e3
                );
            }
            crate::made::log(line_frames);
            crate::allocators::log(line_frames);
            let [joined, alone] = PRE_SENDS.each_ref().map(|n| n.swap(0, Ordering::Relaxed) as f64 / line_frames);
            let [ready, opened] = ready::take_asked().map(|n| n as f64 / line_frames);
            let whole = sendprep::take_sent_whole() as f64 / line_frames;
            tracing::debug!(
                "sends ahead of submissions a frame: {joined:.1} with the submission's lists, {alone:.1} in a call of \
                 their own; lists for the layer's sends: {ready:.1} opened ahead, {opened:.1} as they were needed; \
                 submissions not split as the card had enough to run {whole:.1}"
            );
            {
                let why = [0, 1, 2, 3, 4].map(|i| {
                    crate::draw::HEAP_PASS_WHY[i].swap(0, Ordering::Relaxed) as f64 / line_frames
                });
                let freed = [0, 1].map(|i| {
                    crate::descriptor::host::FREED_SLOTS[i].swap(0, Ordering::Relaxed) as f64
                        / line_frames
                });
                // The sweep is a diagnostics build's (`crate::draw`'s pass).
                #[cfg(feature = "diagnostics")]
                let sweep = {
                    let found = [0, 1, 2, 3, 4].map(|i| crate::draw::HEAP_SWEEP_FOUND[i].load(Ordering::Relaxed));
                    format!(
                        "{:.0} as the sweep's share; slots the sweep found changed that none of those had named, so far: {} \
                         whose view had ended, {} whose memory has no copy any more, {} with a copy where there was none, {} \
                         with another copy, {} reading another range of the same copy",
                        why[4], found[0], found[1], found[2], found[3], found[4],
                    )
                };
                #[cfg(not(feature = "diagnostics"))]
                let sweep = "no sweep in this build";
                tracing::debug!(
                    "buffer views picked by index, looked at per frame by what named them: {:.0} written, {:.0} whose \
                     view a release ended, {:.0} whose memory's host copies changed, {:.0} in a pass over all of them, \
                     {sweep}; view slots the title freed per frame: {:.0}, {:.0} of them holding a buffer view (named as \
                     written)",
                    why[0],
                    why[1],
                    why[2],
                    why[3],
                    freed[0],
                    freed[1],
                );
            }
            tracing::debug!(
                "heap buffer views picked by index per frame: {picked:.1} passes, {picked_ms:.1} ms, {picked_views:.0} \
                 buffer views looked at, {picked_copies:.0} host copies refreshed; texture slots written so far: {placed} \
                 placed, {objects} of objects; buffer views left null as the host would refuse them, so far: {refused}",
                placed = crate::descriptor::host::PLACED_TEXTURE_SLOTS.load(Ordering::Relaxed),
                objects = crate::descriptor::host::OBJECT_TEXTURE_SLOTS.load(Ordering::Relaxed),
                refused = crate::descriptor::host::REFUSED_VIEWS.load(Ordering::Relaxed),
            );
            tracing::debug!(
                "depth textures with unordered access, so far: {du0} made, bound as depth {du1} times, cleared as depth \
                 {du2} times, unordered views refused {du3} times; depth twins: {} alive, {} depth textures left without \
                 one; per frame: twin copies {twin_to_depth:.1} into depth textures and {twin_to_colour:.1} into twins, \
                 depth planes drawn from their twins {planes:.1}; depth planes not given back to a twin, so far: {}; \
                 plane pass overflow so far: {ov_heaps} heaps, {ov_views} views",
                crate::resource::TWINS[0].load(Ordering::Relaxed),
                crate::resource::TWINS[1].load(Ordering::Relaxed),
                crate::resource::PLANES[1].load(Ordering::Relaxed),
                du0 = crate::resource::DEPTH_UNORDERED[0].load(Ordering::Relaxed),
                du1 = crate::resource::DEPTH_UNORDERED[1].load(Ordering::Relaxed),
                du2 = crate::resource::DEPTH_UNORDERED[2].load(Ordering::Relaxed),
                du3 = crate::resource::DEPTH_UNORDERED[3].load(Ordering::Relaxed),
                ov_heaps = super::plane::PLANE_OVERFLOW[0].load(Ordering::Relaxed),
                ov_views = super::plane::PLANE_OVERFLOW[1].load(Ordering::Relaxed),
            );
            // Of every second since the last line, not the last one alone.
            let (fps, ms, [cpu, gpu, copy_ms, copy_mb, back_ms, back_mb, draws, dropped, indirect], busy) =
                std::mem::take(&mut self.headline).figures();
            tracing::info!(
                "{fps:.1} fps, {ms:.1} ms/frame ({cpu:.1} ms preparing: copies {copy_ms:.1} ms {copy_mb:.1} MB; {gpu:.1} ms \
                 on the GPU; {back_ms:.1} ms copying back {back_mb:.1} MB), {draws:.0} draws/frame; dropped per frame: \
                 {dropped:.0} without a host pipeline ({making} being made), {indirect:.0} indirect executions; {busy}",
                making = crate::pipeline::making(),
                busy = busy_text(busy),
            );
            if let Some(groups) = host_if_initialized().and_then(|h| h.video_memory_groups()) {
                let line = card_memory_line(groups);
                // Kept for the summary a crashed run ends with.
                palmline_core::runinfo::set("card memory", line.trim_start());
                tracing::info!("{line}");
            }
            crate::reflex::line();
            crate::descriptor::host::guard_line();
            if let Some(line) = pipelines_line(crate::pipeline::since_report()) {
                tracing::info!("{line}");
            }
            #[cfg(feature = "diagnostics")]
            let drains = crate::texevents::drain_totals();
            #[cfg(feature = "diagnostics")]
            if let Some(line) = drain_line(drains.since(std::mem::replace(&mut self.drains_at_line, drains))) {
                tracing::info!("{line}");
            }
            crate::list::record_priority_line();
            crate::cardzones::report();
            crate::shadow::memory_line();
            crate::shadow::owned_copy_stats_line();
            crate::descriptor::fill_line();
            if let Some(report) = ON_EVERY_REPORT.get() {
                report();
            }
            #[cfg(feature = "diagnostics")]
            {
                crate::copystat::log(line_frames);
                let reports = ON_REPORT.lock().unwrap_or_else(|e| e.into_inner()).clone();
                for report in reports {
                    report();
                }
                self.plots.taken(&TAKEN_BY_LINES);
                for (why, n) in drops.iter().take(40) {
                    tracing::debug!(
                        "draws dropped without a host pipeline: {:.1} a frame, {why}",
                        *n as f64 / frames
                    );
                }
            }
        }
        // (Palmline: the caption is the window's name alone, set once where the window is made,
        // `palmline_hle` lifecycle; frame rate, frame time and draws are no longer written into it
        // every second: that cost a text change on the window's thread and a thread of ours.)
        let _ = (&self.caption, hwnd, fps, ms, draws);
    }
}

#[cfg(test)]
mod headline_tests {
    use super::*;

    #[test]
    fn the_build_name_is_never_empty() {
        let name = super::super::present::build_name();
        assert!(!name.is_empty());
        assert_eq!(name, name.trim());
    }

    #[test]
    fn the_logged_line_is_of_every_second_since_the_last_and_not_the_last_alone() {
        // Four seconds in the world at ~31.5 ms and 8,000 draws, then one
        // second of 59 frames and 2 draws (a load screen): the line was
        // "59.4 fps, 2 draws/frame" when it took the last second alone.
        let mut h = Headline::default();
        for _ in 0..4 {
            h.add(1.0, 32.0, [5.0, 0.0, 0.0, 0.2, 0.0, 0.0, 8000.0, 0.0, 0.0], Some(98.0));
        }
        h.add(1.0, 59.0, [3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0], Some(10.0));
        let (fps, ms, figures, busy) = h.figures();
        assert!((fps - 187.0 / 5.0).abs() < 1e-9);
        assert!((ms - 5000.0 / 187.0).abs() < 1e-9);
        // Draws a frame weighted by frames: (4 * 32 * 8000 + 59 * 2) / 187.
        assert!((figures[6] - (4.0 * 32.0 * 8000.0 + 59.0 * 2.0) / 187.0).abs() < 1e-9);
        assert!((figures[0] - (4.0 * 32.0 * 5.0 + 59.0 * 3.0) / 187.0).abs() < 1e-9);
        // Busy weighted by the seconds it was counted.
        assert!((busy.unwrap() - (4.0 * 98.0 + 10.0) / 5.0).abs() < 1e-9);
    }

    #[test]
    fn seconds_without_the_cards_count_leave_busy_unsaid_and_nothing_divides_by_zero() {
        let mut h = Headline::default();
        assert_eq!(h.figures().0, 0.0);
        h.add(1.0, 60.0, [0.0; HEADLINE_FIGURES], None);
        assert_eq!(h.figures().3, None);
        assert!((h.figures().0 - 60.0).abs() < 1e-9);
    }
}

#[cfg(test)]
mod preparing_tests {
    use crate::host::count_wide_wall;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Barrier};

    /// Two wide flushes overlap, and the frame line swaps the counter to
    /// 0 between their jobs finishing and their wall times being counted.
    /// Each flush's jobs sum above or below its wall time (900 ns over
    /// 250 ns; 40 ns under 120 ns) and that sum goes nowhere: only the
    /// wall time is added, once, and neither flush loses or rewrites the
    /// other's. This test pins `count_wide_wall`'s half of that: the
    /// interleaving a snapshot-and-replace of the global counter got
    /// wrong, where both flushes read the same `before`, so the second
    /// replaced the first's wall time instead of adding to it.
    #[test]
    fn overlapping_wide_flushes_each_add_only_their_wall_time() {
        let counter = Arc::new(AtomicU64::new(1_000));
        // Two barriers: `jobs_done` releases the swap once both flushes
        // have summed their jobs, `swapped` releases the wall times once
        // the frame line has taken its snapshot.
        let jobs_done = Arc::new(Barrier::new(3));
        let swapped = Arc::new(Barrier::new(3));
        let flush = |summed_ns: u64, wall: u64| {
            let counter = counter.clone();
            let jobs_done = jobs_done.clone();
            let swapped = swapped.clone();
            std::thread::spawn(move || {
                let summed = AtomicU64::new(0);
                summed.fetch_add(summed_ns, Ordering::Relaxed);
                assert_eq!(summed.load(Ordering::Relaxed), summed_ns);
                jobs_done.wait();
                swapped.wait();
                count_wide_wall(&counter, wall);
            })
        };
        let a = flush(900, 250);
        let b = flush(40, 120);
        jobs_done.wait();
        // The frame line: takes the pre-swap interval (1,000) in full.
        assert_eq!(counter.swap(0, Ordering::Relaxed), 1_000);
        swapped.wait();
        a.join().unwrap();
        b.join().unwrap();
        assert_eq!(counter.load(Ordering::Relaxed), 250 + 120);
    }
}

/// One test run alone in a process of its own: the test binary started again
/// for that test, for tests that read or change process-wide state other tests
/// of the binary also touch.
#[cfg(test)]
pub(crate) mod alone_in_process {
    /// Set, to the test's name, in the process [`start`] starts.
    const MARKER: &str = "TEST_ALONE_OF";

    /// Where the process is the one [`start`] made for the test `name` of
    /// `module` (a `module_path!()`), runs `body`; where there is no marker,
    /// starts that process with `envs` set; a process with the marker set for
    /// another test (or by the caller) fails, so that isolation is never
    /// skipped.
    pub(crate) fn alone(module: &str, name: &str, envs: &[(&str, &str)], body: impl FnOnce()) {
        match std::env::var(MARKER) {
            Ok(of) if of == name => body(),
            Ok(of) => panic!("{MARKER} is {of:?} in the process of test {name:?}"),
            Err(_) => start(module, name, envs),
        }
    }

    /// Starts the test binary for the test `name` of `module` alone, with
    /// `envs` set, and checks it passed.
    pub(super) fn start(module: &str, name: &str, envs: &[(&str, &str)]) {
        let path = module.split_once("::").map_or(module, |(_, rest)| rest);
        let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
            .args(["--exact", &format!("{path}::{name}"), "--test-threads=1", "--include-ignored", "--nocapture"])
            .env(MARKER, name)
            .envs(envs.iter().copied())
            .output()
            .expect("the test binary started again");
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if said.contains("skipped: no host GPU here") {
            eprintln!("skipped: no host GPU here");
        }
        // One test run: a name that matches none passes with 0.
        assert!(out.status.success() && said.contains("1 passed;"), "{said}");
    }
}

#[cfg(test)]
mod meter_tests {
    use super::super::card_clock::{CARD_CLOCK_US, CARD_CLOCK_WATCHED, card_clock_text};
    use std::sync::Arc;
    use std::time::Duration;

    use tracing::span::{Attributes, Id, Record};

    use super::*;
    use super::super::*;

    /// A line logged: its level and its text.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Logged {
        level: tracing::Level,
        text: String,
    }

    /// The texts of `logged`, in order.
    fn texts(logged: &[Logged]) -> Vec<String> {
        logged.iter().map(|l| l.text.clone()).collect()
    }

    /// The texts of the lines of `logged` that are at `level` exactly: what
    /// a test of a line's level and place reads. A thread logs on its own
    /// subscriber, but not only what the test drives: the first call of
    /// `host()` on the thread logs at error if there is no device, between
    /// the lines of the report.
    fn texts_at(logged: &[Logged], level: tracing::Level) -> Vec<String> {
        logged
            .iter()
            .filter(|l| l.level == level)
            .map(|l| l.text.clone())
            .collect()
    }

    /// Keeps every line logged at the level or above (info: what a release
    /// build shows), as it was logged.
    struct Lines(Arc<Mutex<Vec<Logged>>>, tracing::Level);

    impl tracing::Subscriber for Lines {
        fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
            *metadata.level() <= self.1
        }

        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }

        fn record(&self, _: &Id, _: &Record<'_>) {}

        fn record_follows_from(&self, _: &Id, _: &Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            struct Text(String);
            impl tracing::field::Visit for Text {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    if field.name() == "message" {
                        self.0 = format!("{value:?}");
                    }
                }
            }
            let mut text = Text(String::new());
            event.record(&mut text);
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(Logged {
                    level: *event.metadata().level(),
                    text: text.0,
                });
        }

        fn enter(&self, _: &Id) {}

        fn exit(&self, _: &Id) {}
    }

    #[test]
    fn a_capture_has_its_threads_lines_and_texts_at_reads_one_level() {
        let lines = Arc::new(Mutex::new(Vec::new()));
        tracing::subscriber::with_default(Lines(lines.clone(), tracing::Level::INFO), || {
            tracing::info!("first");
            // Another thread logs on its own subscriber, not this one.
            std::thread::spawn(|| tracing::info!("another thread's"))
                .join()
                .expect("a thread that logged");
            // This thread's own lines of other levels are kept as logged.
            tracing::error!("an error on this thread");
            tracing::info!("second");
        });
        let logged = lines.lock().unwrap();
        assert_eq!(
            texts(&logged),
            ["first", "an error on this thread", "second"]
        );
        assert_eq!(texts_at(&logged, tracing::Level::INFO), ["first", "second"]);
        assert_eq!(
            texts_at(&logged, tracing::Level::ERROR),
            ["an error on this thread"]
        );
    }

    /// A message-only window of the system's STATIC class: the meter reads
    /// and sets its caption as it does the title's window, with no display.
    fn window() -> HWND {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
        };
        // SAFETY: a predefined class and NUL-terminated names; the
        // message-only parent, no menu or creation data.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                windows::core::w!("STATIC"),
                windows::core::w!("palmline meter test"),
                WINDOW_STYLE(0),
                0,
                0,
                1,
                1,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .expect("a message-only window")
    }

    /// Presents `frames` frames to `hwnd` over exactly one simulated second;
    /// the last finds `since_logged` since the last logged line. No wall-clock
    /// time spent by the test runner can move a frame across an interval edge.
    fn second(meter: &mut Meter, hwnd: HWND, frames: u32, since_logged: Duration) {
        let start = meter.since;
        for frame in 1..frames {
            let elapsed =
                Duration::from_nanos(1_000_000_000 * u64::from(frame) / u64::from(frames));
            meter.frame_at(hwnd, start + elapsed);
        }
        let now = start + Duration::from_secs(1);
        meter.logged = now
            .checked_sub(since_logged)
            .expect("a clock past the time between logged lines");
        meter.frame_at(hwnd, now);
    }

    /// Runs `body` as the only test of a process of its own (see
    /// [`crate::host::alone_in_process`]), so that no other test, on a device
    /// machine ones that make host objects, send lists and take the card's
    /// clock, bumps the process-wide counters a Meter reads while it runs.
    fn alone(name: &str, body: impl FnOnce()) {
        crate::host::alone_in_process::alone(module_path!(), name, &[], body);
    }

    /// Starts the test binary for the test `name` alone and checks it passed.
    fn start_alone(name: &str) {
        crate::host::alone_in_process::start(module_path!(), name, &[]);
    }

    /// A thread that bumps counters a Meter reads, as device tests of other
    /// modules do, until dropped.
    struct Neighbour(
        Arc<std::sync::atomic::AtomicBool>,
        Option<std::thread::JoinHandle<()>>,
    );

    impl Neighbour {
        fn new() -> Self {
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let thread = std::thread::spawn({
                let (stop, started) = (stop.clone(), started.clone());
                move || {
                    while !stop.load(Ordering::Relaxed) {
                        crate::allocators::skipped();
                        crate::made::at("neighbour", 0);
                        CARD_PASSES[0].fetch_add(1, Ordering::Relaxed);
                        CARD_CLOCK_US[0].fetch_add(1, Ordering::Relaxed);
                        started.store(true, Ordering::Relaxed);
                        std::thread::sleep(Duration::from_micros(100));
                    }
                }
            });
            while !started.load(Ordering::Relaxed) {
                std::thread::yield_now();
            }
            Neighbour(stop, Some(thread))
        }
    }

    impl Drop for Neighbour {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
            if let Some(thread) = self.1.take() {
                let _ = thread.join();
            }
        }
    }

    #[test]
    fn a_neighbour_bumping_the_counters_reaches_a_meter_driven_in_this_process() {
        // The control of the next test: the body, run in a process of its
        // own with the neighbour, is reached (there, so that the neighbour
        // bumps no counter of a test in this process).
        alone(
            "a_neighbour_bumping_the_counters_reaches_a_meter_driven_in_this_process",
            || {
                let _neighbour = Neighbour::new();
                let reached = std::panic::catch_unwind(counters_taken_by_logged_lines_body);
                assert!(
                    reached.is_err(),
                    "a neighbour's counts were not in the lines"
                );
            },
        );
    }

    #[test]
    fn a_neighbour_bumping_the_counters_does_not_reach_a_meter_driven_alone() {
        // Under the lock: the neighbour bumps this process's counters,
        // which no test driving a Meter here reads meanwhile.
        let _serial = serial();
        let _neighbour = Neighbour::new();
        start_alone("counters_taken_by_logged_lines_are_per_frame_since_the_last_line");
    }

    /// The first line that starts with `prefix`.
    fn line(lines: &[String], prefix: &str) -> String {
        lines
            .iter()
            .find(|l| l.starts_with(prefix))
            .cloned()
            .unwrap_or_else(|| panic!("no line {prefix:?} in {lines:#?}"))
    }

    /// Held by a test for as long as it drives a Meter or changes what one
    /// reads: a Meter takes process-wide counters, so two driven at once
    /// under the parallel runner take each other's counts. No test outside
    /// this module may drive one or bump the counters these tests read; the
    /// pipeline waits' counters are bumped by tests in `pipeline::make` too,
    /// so the tests that read those take `make_testing::counted_waits` as well.
    ///
    /// The host is made before it returns (`host()`, once per process): a
    /// Meter's report asks for it, and the first ask logs on the asking
    /// thread, inside whichever test's capture it is: at error with no D3D12
    /// device ("no D3D12 device"), at info with one ("selected
    /// high-performance adapter" and others), which no level filter drops.
    ///
    /// The lock does not keep out tests of other modules, which bump the
    /// same counters on a device machine: a test that reads exact counts
    /// runs alone in a process of its own ([`alone`]).
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        static SERIAL: Mutex<()> = Mutex::new(());
        let held = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _ = host();
        held
    }

    /// The card's clock's thread of each host queue as watching it or not,
    /// until dropped.
    struct Watched([bool; 2]);

    impl Watched {
        fn new(queues: [bool; 2]) -> Self {
            Watched([0, 1].map(|q| CARD_CLOCK_WATCHED[q].swap(queues[q], Ordering::Relaxed)))
        }
    }

    impl Drop for Watched {
        fn drop(&mut self) {
            for (q, was) in self.0.into_iter().enumerate() {
                CARD_CLOCK_WATCHED[q].store(was, Ordering::Relaxed);
            }
        }
    }

    #[test]
    fn the_frame_line_says_how_busy_the_card_was() {
        alone(
            "the_frame_line_says_how_busy_the_card_was",
            the_frame_line_body,
        );
    }

    fn the_frame_line_body() {
        let _serial = serial();
        let lines = Arc::new(Mutex::new(Vec::new()));
        tracing::subscriber::with_default(Lines(lines.clone(), tracing::Level::INFO), || {
            let hwnd = window();
            let mut meter = Meter::new();
            // Nothing of ours queued for 250 ms of each second's 10
            // frames, as far as the clock's threads counted: none watches
            // (no send in this test, so no card's clock), then one of the
            // two, then both.
            for queues in [[false, false], [true, false], [false, true], [true, true]] {
                let _watched = Watched::new(queues);
                CARD_CLOCK_US[0].fetch_add(250_000, Ordering::Relaxed);
                second(&mut meter, hwnd, 10, Duration::from_secs(5));
            }
        });
        let lines = texts(&lines.lock().unwrap());
        let frames: Vec<&String> = lines
            .iter()
            .filter(|l| l.starts_with("10.0 fps, "))
            .collect();
        let [unknown @ .., counted] = &frames[..] else {
            panic!("no frame lines in {lines:#?}")
        };
        assert_eq!(unknown.len(), 3, "{lines:#?}");
        // What the line said before stays as it was, for its readers.
        for frame in &frames {
            assert!(
                frame.contains(" draws/frame; dropped per frame: "),
                "{frame}"
            );
        }
        let tail = " indirect executions; the card's busy share unknown (no card clock)";
        for frame in unknown {
            assert!(frame.ends_with(tail), "{lines:#?}");
        }
        let tail = " indirect executions; the card about 75% busy";
        assert!(counted.ends_with(tail), "{counted}");
    }

    #[test]
    fn the_busy_share_is_said_unknown_without_the_cards_clock() {
        assert_eq!(busy_text(Some(96.6)), "the card about 97% busy");
        assert_eq!(
            busy_text(None),
            "the card's busy share unknown (no card clock)"
        );
    }

    /// Set in the process [`a_debug_second_leaves_the_host_uncreated`]
    /// starts again for itself.
    const UNCREATED_CHILD: &str = "PALMLINE_METER_TEST_UNCREATED_CHILD";

    /// A logged second at debug level, with the card's times asked for,
    /// creates no host device: its lines read the card's figures only from
    /// a host something else made (#1424). The host is made once per
    /// process, so the second is counted in a process of its own.
    #[test]
    fn a_debug_second_leaves_the_host_uncreated() {
        if std::env::var_os(UNCREATED_CHILD).is_some() {
            let lines = Arc::new(Mutex::new(Vec::new()));
            let capture = Lines(lines.clone(), tracing::Level::DEBUG);
            let budget = tracing::subscriber::with_default(capture, || {
                let hwnd = window();
                let mut meter = Meter::new();
                second(&mut meter, hwnd, 10, Duration::from_secs(5));
                // The card's budget part of the host memory line, which a
                // second writes only every 30 seconds, never at the first.
                crate::cardmem::line(&crate::hostmem::now(), 0)
            });
            // The second was logged at debug level, with the card's times.
            let lines = texts(&lines.lock().unwrap());
            line(&lines, "indirect mesh dispatches: ");
            line(&lines, "the card's time by what ran (PALMLINE_CARD_TIMES), ");
            assert!(budget.starts_with("; the card's budget: "), "{budget}");
            assert!(
                HOST.get().is_none(),
                "the logged second created the host device"
            );
            return;
        }
        // This module's path, as the test binary names its tests (`host::meter::meter_tests`).
        let path = module_path!();
        let path = path.split_once("::").map_or(path, |(_, rest)| rest);
        let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
            .args([
                "--exact",
                &format!("{path}::a_debug_second_leaves_the_host_uncreated"),
                "--test-threads=1",
            ])
            .env(UNCREATED_CHILD, "1")
            .env("PALMLINE_CARD_TIMES", "1")
            .output()
            .expect("the test binary started again");
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        // One test run: a name that matches none passes with 0.
        assert!(out.status.success() && said.contains("1 passed;"), "{said}");
    }

    /// The lines logged from the frame line on.
    fn from_the_frame_line(lines: &[String]) -> &[String] {
        let at = lines.iter().position(|l| l.starts_with("10.0 fps, "));
        &lines[at.unwrap_or_else(|| panic!("no frame line in {lines:#?}"))..]
    }

    #[test]
    fn reflex_sleeps_follow_the_frame_line_at_info_while_there_are_any() {
        alone(
            "reflex_sleeps_follow_the_frame_line_at_info_while_there_are_any",
            reflex_follow_body,
        );
    }

    fn reflex_follow_body() {
        let _serial = serial();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let reports =
            tracing::subscriber::with_default(Lines(lines.clone(), tracing::Level::INFO), || {
                let hwnd = window();
                let mut meter = Meter::new();
                let _on = crate::reflex::testing::On::new();
                // Three sleeps before the first report, one before the second
                // (counted since the first only), none before the third.
                [&[2_000, 4_000, 9_000][..], &[1_000], &[]].map(|sleeps| {
                    for &us in sleeps {
                        crate::reflex::testing::slept(us);
                    }
                    second(&mut meter, hwnd, 10, Duration::from_secs(5));
                    texts_at(
                        &std::mem::take(&mut *lines.lock().unwrap()),
                        tracing::Level::INFO,
                    )
                })
            });
        // Only the card's memory, where a device reports it, comes between.
        let after = |report: &[String]| -> Option<String> {
            let mut after = from_the_frame_line(report)[1..].iter();
            after.find(|l| !l.starts_with("  card memory, ")).cloned()
        };
        let said = "  Reflex: 3 sleeps before a game tick since the last line, 5.0 ms on average, the longest 9.0 ms";
        assert_eq!(after(&reports[0]).as_deref(), Some(said), "{reports:#?}");
        let said = "  Reflex: 1 sleeps before a game tick since the last line, 1.0 ms on average, the longest 1.0 ms";
        assert_eq!(after(&reports[1]).as_deref(), Some(said), "{reports:#?}");
        from_the_frame_line(&reports[2]);
        assert!(
            !reports[2].iter().any(|l| l.contains("Reflex")),
            "{reports:#?}"
        );
    }

    #[test]
    fn reflex_sleeps_are_not_said_while_reflex_is_off_nor_later() {
        alone(
            "reflex_sleeps_are_not_said_while_reflex_is_off_nor_later",
            reflex_off_body,
        );
    }

    fn reflex_off_body() {
        let _serial = serial();
        let lines = Arc::new(Mutex::new(Vec::new()));
        tracing::subscriber::with_default(Lines(lines.clone(), tracing::Level::DEBUG), || {
            let hwnd = window();
            let mut meter = Meter::new();
            {
                // On with no game tick: counted for the diagnostics' line only.
                let _on = crate::reflex::testing::On::new();
                second(&mut meter, hwnd, 10, Duration::from_secs(5));
            }
            let on = texts(&std::mem::take(&mut *lines.lock().unwrap()));
            let counted = line(&on, "Reflex since the last line: ");
            let none = "0 sleeps before a game tick, 0.0 ms on average, the longest 0.0 ms;";
            assert!(counted.contains(none), "{counted}");
            assert!(!on.iter().any(|l| l.starts_with("  Reflex")), "{on:#?}");
            // Off: sleeps counted all the same are not said,
            crate::reflex::testing::slept(3_000);
            second(&mut meter, hwnd, 10, Duration::from_secs(5));
            let off = texts(&std::mem::take(&mut *lines.lock().unwrap()));
            from_the_frame_line(&off);
            assert!(!off.iter().any(|l| l.contains("Reflex")), "{off:#?}");
            // nor once it is on again: they are not of the time since
            // the last line.
            let _on = crate::reflex::testing::On::new();
            second(&mut meter, hwnd, 10, Duration::from_secs(5));
        });
        let lines = texts(&lines.lock().unwrap());
        let counted = line(&lines, "Reflex since the last line: ");
        assert!(
            counted.contains("0 sleeps before a game tick, 0.0 ms on average, the longest 0.0 ms;"),
            "{counted}"
        );
        assert!(
            !lines.iter().any(|l| l.starts_with("  Reflex")),
            "{lines:#?}"
        );
    }

    #[test]
    fn the_card_memory_line_says_use_and_budget_in_megabytes() {
        let mb = |n: u64| n << 20;
        assert_eq!(
            card_memory_line([[mb(10_300), mb(9_012), 1, 2], [mb(15_000), mb(312), 3, 4]]),
            "  card memory, the system's count: the card's own in use 9012 MB of a budget of 10300 MB, the PC's \
             shared with the card in use 312 MB of 15000 MB"
        );
        // With the card's memory reserved, the reservation after it.
        assert_eq!(
            card_memory_line([[mb(7_300), mb(6_900), mb(3_650), mb(7_178)], [mb(15_000), mb(312), 3, 4]]),
            "  card memory, the system's count: the card's own in use 6900 MB of a budget of 7300 MB, the PC's \
             shared with the card in use 312 MB of 15000 MB; 7178 MB of the card's own reserved"
        );
    }

    #[test]
    fn the_pipelines_line_says_makes_and_waits_only_while_there_are_any() {
        use crate::pipeline::SinceReport;
        assert_eq!(pipelines_line(SinceReport::default()), None);
        let ended = SinceReport {
            made: 99,
            waits: 107,
            waited_us: 19_267_000,
            longest_us: 2_437_000,
            ..SinceReport::default()
        };
        assert_eq!(
            pipelines_line(ended).as_deref(),
            Some(
                "  pipelines since the last line: 99 made, 107 waits for one ended, 19267.0 ms waited, \
                 the longest 2437.0 ms; under way now: 0 title threads waiting, \
                 0 of them making it, 0 workers making one, 0 queued"
            )
        );
    }

    #[test]
    fn a_report_between_any_two_steps_of_two_waits_takes_each_wait_whole() {
        use crate::pipeline::make_testing::{wait_begins, wait_ends};
        let _serial = serial();
        let _waits = crate::pipeline::make_testing::counted_waits();
        // Two title threads' waits: both begin, then one ends after 6 s and
        // the other after 5.5 s. Each step is one under the waits' lock, so
        // a report falls between two steps; at each place it can fall, the
        // first report has each wait under way or ended with its whole time,
        // and the next report has the rest: (waiting now, waits ended, us
        // waited, the longest).
        let steps = [None, None, Some(6_000_000), Some(5_500_000)];
        let both = (0, 2, 11_500_000, 6_000_000);
        let expected = [
            ((0, 0, 0, 0), both),
            ((1, 0, 0, 0), both),
            ((2, 0, 0, 0), both),
            ((1, 1, 6_000_000, 6_000_000), (0, 1, 5_500_000, 5_500_000)),
            (both, (0, 0, 0, 0)),
        ];
        let step = |s: &Option<u64>| match *s {
            None => wait_begins(),
            Some(us) => wait_ends(us),
        };
        let said =
            |r: crate::pipeline::SinceReport| (r.waiting_now, r.waits, r.waited_us, r.longest_us);
        for (at, (first, next)) in expected.into_iter().enumerate() {
            crate::pipeline::since_report();
            steps[..at].iter().for_each(step);
            let first_said = said(crate::pipeline::since_report());
            steps[at..].iter().for_each(step);
            let next_said = said(crate::pipeline::since_report());
            assert_eq!((first_said, next_said), (first, next), "a report after {at} steps");
        }
    }

    #[test]
    fn two_title_threads_waiting_for_one_pipeline_are_two_waits() {
        use crate::pipeline::make_testing::threads_wait_for_one_pipeline;
        use crate::pipeline::since_report;
        let _serial = serial();
        let _waits = crate::pipeline::make_testing::counted_waits();
        since_report();
        let meanwhile = threads_wait_for_one_pipeline(2, since_report);
        assert_eq!((meanwhile.waiting_now, meanwhile.waits, meanwhile.waited_us), (2, 0, 0));
        let after = since_report();
        assert_eq!((after.waiting_now, after.waits), (0, 2), "{after:?}");
        assert!(
            after.longest_us <= after.waited_us && after.waited_us <= 2 * after.longest_us,
            "{after:?}"
        );
    }

    #[test]
    fn a_wait_within_a_frames_budget_is_a_wait_too() {
        alone("a_wait_within_a_frames_budget_is_a_wait_too", || {
            use crate::pipeline::make_testing::budgeted_wait_for_one_never_made;
            use crate::pipeline::since_report;
            let _serial = serial();
            let _waits = crate::pipeline::make_testing::counted_waits();
            since_report();
            budgeted_wait_for_one_never_made(std::time::Duration::from_millis(3));
            let r = since_report();
            assert_eq!((r.waiting_now, r.making_now, r.waits), (0, 0, 1), "{r:?}");
            assert!(r.waited_us >= 3_000 && r.longest_us == r.waited_us, "{r:?}");
        });
    }

    #[test]
    fn reports_beside_waits_ending_on_other_threads_take_each_wait_whole() {
        alone(
            "reports_beside_waits_ending_on_other_threads_take_each_wait_whole",
            || {
                use crate::pipeline::make_testing::{wait_begins, wait_ends};
                use std::sync::atomic::{AtomicU64, Ordering};
                const THREADS: u64 = 4;
                const EACH: u64 = 20_000;
                const US: u64 = 1_000;
                let _serial = serial();
                let _waits = crate::pipeline::make_testing::counted_waits();
                crate::pipeline::since_report();
                let finished = AtomicU64::new(0);
                let (mut reports, mut ended) = (0u64, 0u64);
                let mut check = |r: crate::pipeline::SinceReport| {
                    assert_eq!(r.waited_us, r.waits * US, "{r:?}");
                    assert_eq!(r.longest_us, if r.waits == 0 { 0 } else { US }, "{r:?}");
                    assert!(r.waiting_now <= THREADS, "{r:?}");
                    reports += 1;
                    ended += r.waits;
                    r
                };
                std::thread::scope(|s| {
                    for _ in 0..THREADS {
                        s.spawn(|| {
                            for _ in 0..EACH {
                                wait_begins();
                                wait_ends(US);
                            }
                            finished.fetch_add(1, Ordering::Relaxed);
                        });
                    }
                    while finished.load(Ordering::Relaxed) < THREADS {
                        check(crate::pipeline::since_report());
                    }
                });
                let last = check(crate::pipeline::since_report());
                assert_eq!(last.waiting_now, 0);
                assert_eq!(ended, THREADS * EACH, "over {reports} reports");
            },
        );
    }

    #[test]
    fn the_pipelines_line_says_a_wait_under_way_before_any_ends() {
        use crate::pipeline::SinceReport;
        // A compile longer than the stretch between two lines: nothing made
        // and no wait ended yet, one title thread waiting for it and one
        // making it, three more queued.
        let under_way = SinceReport {
            waiting_now: 1,
            making_now: 1,
            queued: 3,
            ..SinceReport::default()
        };
        assert_eq!(
            pipelines_line(under_way).as_deref(),
            Some(
                "  pipelines since the last line: 0 made, 0 waits for one ended, 0.0 ms waited, \
                 the longest 0.0 ms; under way now: 1 title threads waiting, 1 of them making it, \
                 0 workers making one, 3 queued"
            )
        );
        // Only the workers busy with the queued ones, no title thread
        // waiting: said too, the compiling apart from the waiting.
        let queued = SinceReport { workers_making: 8, queued: 40, ..SinceReport::default() };
        assert!(pipelines_line(queued).is_some_and(|l| l.ends_with(
            "under way now: 0 title threads waiting, 0 of them making it, \
             8 workers making one, 40 queued"
        )));
    }

    #[test]
    fn the_pipelines_line_splits_in_play_creations_by_blob_and_compile() {
        use crate::pipeline::SinceReport;
        // Two waited for from their blob (3 ms in the driver's call in all),
        // one compiled (250 ms): each figure in its own place.
        let in_play = SinceReport {
            made: 3,
            waits: 3,
            in_play_from_blob: 2,
            in_play_from_blob_us: 3_000,
            in_play_compiled: 1,
            in_play_compiled_us: 250_000,
            ..SinceReport::default()
        };
        assert_eq!(
            pipelines_line(in_play).as_deref(),
            Some(
                "  pipelines since the last line: 3 made, 3 waits for one ended, 0.0 ms waited, \
                 the longest 0.0 ms; under way now: 0 title threads waiting, 0 of them making it, \
                 0 workers making one, 0 queued; in play: 2 from their blob (3.0 ms), \
                 1 compiled (250.0 ms)"
            )
        );
        // Only compiled ones: the blob side still said, as 0.
        let compiled = SinceReport { in_play_compiled: 4, in_play_compiled_us: 1_500, ..SinceReport::default() };
        assert!(pipelines_line(compiled)
            .is_some_and(|l| l.ends_with("; in play: 0 from their blob (0.0 ms), 4 compiled (1.5 ms)")));
        // The relaxed count and duration atomics are read separately. If a
        // creation completes between those reads, keep its duration visible
        // even when this stretch has no count delta.
        let blob_time_only = SinceReport { in_play_from_blob_us: 2_500, ..SinceReport::default() };
        assert!(pipelines_line(blob_time_only)
            .is_some_and(|l| l.ends_with("; in play: 0 from their blob (2.5 ms), 0 compiled (0.0 ms)")));
        let compiled_time_only = SinceReport { in_play_compiled_us: 1_500, ..SinceReport::default() };
        assert!(pipelines_line(compiled_time_only)
            .is_some_and(|l| l.ends_with("; in play: 0 from their blob (0.0 ms), 0 compiled (1.5 ms)")));
        // None in play: the line ends at the queue.
        let none = SinceReport { made: 5, ..SinceReport::default() };
        assert!(pipelines_line(none).is_some_and(|l| l.ends_with("0 queued")));
    }

    #[test]
    #[cfg(feature = "diagnostics")]
    fn the_drain_line_says_what_the_drains_did_and_nothing_while_idle() {
        use crate::texevents::DrainStats;
        // A diagnostics build's line: 12 drains, 45.6 ms; 2 made by the
        // texture-event drains and none for mip handles.
        let busy = DrainStats { drains: 12, drain_ns: 45_600_000, made: 2, ..DrainStats::default() };
        assert_eq!(
            drain_line(busy).as_deref(),
            Some("  texture drains since the last line: 12 ahead of submissions, 45.6 ms; 2 host textures made by them")
        );
        // Made by both: the total, then the mip handles' share of it.
        let both = DrainStats { made: 2, made_handles: 5, ..busy };
        assert!(
            drain_line(both).is_some_and(|l| l.ends_with("; 7 host textures made by them (5 of them for mip handles)")),
            "{:?}",
            drain_line(both)
        );
        // Quiet: nothing ran, or what ran took no counted time and made nothing.
        assert_eq!(drain_line(DrainStats::default()), None, "no drain");
        assert_eq!(drain_line(DrainStats { drains: 40, ..DrainStats::default() }), None, "idle drains");
        // A drain with no counted time that made a texture, by either, still says so.
        let made_only = DrainStats { drains: 1, made: 1, ..DrainStats::default() };
        assert!(drain_line(made_only).is_some_and(|l| l.ends_with("; 1 host textures made by them")));
        let handles_only = DrainStats { drains: 1, made_handles: 1, ..DrainStats::default() };
        assert!(
            drain_line(handles_only)
                .is_some_and(|l| l.ends_with("; 1 host textures made by them (1 of them for mip handles)")),
            "{:?}",
            drain_line(handles_only)
        );
        // Made ahead of the drains: said after what the drains made; those
        // left to the drains only when there were any, each reason by its count.
        let ahead = DrainStats { made_handles: 5, made_ahead: 300, ..busy };
        assert_eq!(
            drain_line(ahead).as_deref(),
            Some(
                "  texture drains since the last line: 12 ahead of submissions, 45.6 ms; 7 host textures made by them \
                 (5 of them for mip handles); 300 made ahead for mip handles"
            )
        );
        let left = DrainStats { ahead_no_place: 3, ahead_no_memory: 1, ..ahead };
        assert!(
            drain_line(left).is_some_and(|l| l.ends_with(
                "; 300 made ahead for mip handles, 4 left to the drains (3 with no place in the queue, 1 the host had \
                 no memory for)"
            )),
            "{:?}",
            drain_line(left)
        );
        let none_ahead = DrainStats { made_handles: 5, ahead_no_place: 2, ..busy };
        assert!(
            drain_line(none_ahead).is_some_and(|l| l.ends_with(
                "; 0 made ahead for mip handles, 2 left to the drains (2 with no place in the queue, 0 the host had \
                 no memory for)"
            )),
            "{:?}",
            drain_line(none_ahead)
        );
        // A build that does not time the drains (no drain counted, no
        // time): the textures alone, and nothing while none was made.
        let untimed = DrainStats { made: 2, made_handles: 5, ..DrainStats::default() };
        assert_eq!(
            drain_line(untimed).as_deref(),
            Some("  texture drains since the last line: 7 host textures made by them (5 of them for mip handles)")
        );
        assert_eq!(drain_line(DrainStats { drain_ns: 9_000, ..DrainStats::default() }), None, "time, no drain");
        // Such a build with textures made ahead and none by the drains: said.
        let ahead_only = DrainStats { made_ahead: 9, ..DrainStats::default() };
        assert_eq!(
            drain_line(ahead_only).as_deref(),
            Some("  texture drains since the last line: 0 host textures made by them; 9 made ahead for mip handles")
        );
    }

    #[test]
    fn the_card_clock_line_says_each_figure_in_its_place() {
        let text = card_clock_text([2.5, 1.3, 30.0, 4.0, 0.5, 0.0], 95.4);
        assert_eq!(
            text,
            "the card's clock per frame: nothing of ours queued 2.5 ms (the card about 95% busy by this count), \
             1.3 ms of that while the submitting thread was working (the card idle behind us), the rest while the \
             title had not submitted; the submitting thread stood waiting for the card 30.0 ms; both host queues had \
             something of ours to run, neither standing at a wait for the other, 4.0 ms; standing at a wait for the \
             other queue: the graphics queue 0.5 ms, the compute queue 0.0 ms"
        );
    }

    #[test]
    fn the_memory_line_ends_with_the_process_commit_then_the_system_commit() {
        let mb = |n: u64| n << 20;
        assert_eq!(
            commit_fields(mb(6_144), Some((mb(21_500), mb(26_169)))),
            "; process commit 6144 MB; system commit 21500 of 26169 MB"
        );
        assert_eq!(commit_fields(mb(6_144), None), "; process commit 6144 MB; system commit unknown");
    }

    #[test]
    fn the_process_and_system_commit_are_read() {
        assert!(private_bytes() > 0);
        let (used, limit) = system_commit().expect("the system's commit");
        assert!(used > 0 && used <= limit, "{used} of {limit}");
    }

    #[test]
    #[ignore = "requires a D3D12 adapter"]
    fn the_card_memory_line_follows_the_frame_line_at_info() {
        let _serial = serial();
        host().expect("a D3D12 device");
        let lines = Arc::new(Mutex::new(Vec::new()));
        tracing::subscriber::with_default(Lines(lines.clone(), tracing::Level::INFO), || {
            let mut meter = Meter::new();
            second(&mut meter, window(), 10, Duration::from_secs(5));
        });
        let lines = texts_at(&lines.lock().unwrap(), tracing::Level::INFO);
        let memory = &from_the_frame_line(&lines)[1];
        let start = "  card memory, the system's count: the card's own in use ";
        assert!(
            memory.starts_with(start) && memory.contains(" MB of a budget of "),
            "{lines:#?}"
        );
    }

    #[test]
    fn counters_taken_by_logged_lines_are_per_frame_since_the_last_line() {
        alone(
            "counters_taken_by_logged_lines_are_per_frame_since_the_last_line",
            counters_taken_by_logged_lines_body,
        );
    }

    fn counters_taken_by_logged_lines_body() {
        let _serial = serial();
        let lines = Arc::new(Mutex::new(Vec::new()));
        tracing::subscriber::with_default(Lines(lines.clone(), tracing::Level::DEBUG), || {
            let hwnd = window();
            let mut meter = Meter::new();
            // 400 of each over the 40 frames of two seconds, the first
            // of which logs no line.
            for _ in 0..400 {
                crate::allocators::skipped();
                crate::made::at("probe", 0);
            }
            crate::shadow::SMALL[1].fetch_add(400, Ordering::Relaxed);
            crate::shadow::SMALL[2].fetch_add(800, Ordering::Relaxed);
            for (i, n) in [40, 80, 120, 160].into_iter().enumerate() {
                crate::shadow::MERGE_SETTLES[i].fetch_add(n, Ordering::Relaxed);
            }
            for (i, n) in [400, 800, 1200, 1600, 2000].into_iter().enumerate() {
                crate::draw::HEAP_PASS_WHY[i].fetch_add(n, Ordering::Relaxed);
            }
            for (i, n) in [400, 800].into_iter().enumerate() {
                crate::descriptor::host::FREED_SLOTS[i].fetch_add(n, Ordering::Relaxed);
            }
            second(&mut meter, hwnd, 30, Duration::ZERO);
            lines.lock().unwrap().clear();
            // Taken every second: 20 passes over the 10 frames of the last.
            CARD_PASSES[0].fetch_add(20, Ordering::Relaxed);
            second(&mut meter, hwnd, 10, Duration::from_secs(5));
            let first = texts(&std::mem::take(&mut *lines.lock().unwrap()));
            for (prefix, want) in [
                ("command allocators a frame:", "held nothing 10.0"),
                ("host objects made a frame: 10.0", "probe at meter.rs"),
                (
                    "small title buffers' copies",
                    "per frame: 10 asked for in the card's memory, 20 in the PC's",
                ),
                (
                    "small title buffers' copies",
                    "not write-watched 1.00, the journal could not say 2.00, no snapshot 3.00",
                ),
                (
                    "small title buffers' copies",
                    "copies in the card's memory 4.00",
                ),
                (
                    "buffer views picked by index, looked at",
                    ": 10 written, 20 whose",
                ),
                (
                    "buffer views picked by index, looked at",
                    "30 whose memory's host copies changed, 40 in a pass",
                ),
                (
                    "buffer views picked by index, looked at",
                    "the title freed per frame: 10, 20 of them",
                ),
                (
                    "our passes over copies in the card's memory per frame:",
                    " 2 hash passes",
                ),
            ] {
                let l = line(&first, prefix);
                assert!(l.contains(want), "{want:?} not in {l}");
            }
            // The next line counts the frames since this one, not all.
            for _ in 0..50 {
                crate::allocators::skipped();
            }
            second(&mut meter, hwnd, 5, Duration::from_secs(5));
        });
        let lines = texts(&lines.lock().unwrap());
        let allocators = line(&lines, "command allocators a frame:");
        assert!(allocators.contains("held nothing 10.0"), "{allocators}");
    }
}

#[cfg(test)]
mod interval_tests {
    use super::{IntervalChange, Intervals};

    #[test]
    fn no_present_gives_no_interval_figures() {
        assert_eq!(Intervals::of(&mut []), None);
    }

    /// A freeze longer than the line's stretch is the only time in it.
    #[test]
    fn a_stall_alone_in_its_stretch_is_reported_without_a_change() {
        let stall = 5_264_000;
        let alone = Intervals::of(&mut [stall]).expect("one time has figures");
        assert_eq!(
            alone,
            Intervals {
                count: 1,
                shortest: stall,
                median: stall,
                p95: stall,
                p99: stall,
                longest: stall,
                total: 5_264_000,
                change: None,
            }
        );
        let text = alone.text();
        assert!(text.starts_with("times between presents over 1 frames: "), "{text}");
        assert!(text.contains("longest 5264.0;"), "{text}");
        // The log's readers take a change's figures from behind these words.
        assert!(!text.contains("; change from one to the next:"), "{text}");
        assert!(text.ends_with("; total interval 5264000 us"), "{text}");
    }

    /// The changes are between neighbours as presented, not as sorted.
    #[test]
    fn several_presents_have_figures_and_changes() {
        let pair = Intervals::of(&mut [40_000, 10_000]).expect("two times have figures");
        assert_eq!((pair.shortest, pair.longest, pair.total), (10_000, 40_000, 50_000));
        assert_eq!(pair.change, Some(IntervalChange { median: 30_000, p95: 30_000, largest: 30_000 }));

        let uneven = Intervals::of(&mut [10_000, 30_000, 20_000]).expect("three times have figures");
        assert_eq!((uneven.count, uneven.median, uneven.longest), (3, 20_000, 30_000));
        assert_eq!(uneven.change.as_ref().map(|c| c.largest), Some(20_000));
        assert!(uneven.text().contains("; change from one to the next: median "), "{}", uneven.text());
    }
}
