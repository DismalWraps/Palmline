//! Host pipelines made before the title starts (`palmline warm`): every
//! one a start would make while it holds the title at its menu
//! (`super::make::listed`), so that the start finds each one's blob on disk
//! (`super::blobs`) and passes it over or creates it from its blob, and
//! compiles none.
//!
//! What a start makes: every creation the PC's own runs listed
//! (`super::created`), with the quad mask variants their draws asked for,
//! and the pipelines of the program's own map (`super::created::map`), for
//! a PC whose runs listed nothing yet (the title creates those at its
//! start, and the start makes each one then). A shader comes from the
//! cache of translations by its hash (`crate::shader_index`, which
//! `palmline shaders` fills from the game's files), else from the
//! container the PC's runs kept (`super::created::SHADERS_FILE`); a
//! pipeline with a shader from neither is counted and left out.
//!
//! First each pipeline is looked up ([`super::blobs::look_up`]): its name
//! on disk is that of all its host description holds, which takes its
//! shaders' translations and its root signature, not the driver's compile.
//! Those without an entry are then made as a start makes them
//! (`HostPipeline::new`), on threads of their own, and released; the blobs'
//! writer puts their entries on disk.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::Shader;
use super::created::{self, Recipe as Listed};
use super::host::HostPipeline;
use crate::shader_index::Index;

/// What [`run`] is asked to do.
pub struct Options {
    /// At most this many pipelines are made (the rest are left for later).
    pub limit: Option<usize>,
    /// Every pipeline is made anew, its entry replaced, whether it has one or not.
    pub again: bool,
    /// Threads that make pipelines ([`default_threads`]); with `adaptive`
    /// the most of them.
    pub threads: usize,
    /// As many of `threads` take pipelines as the PC's free memory lets
    /// (`super::memory_gate`), from a safe count on; else all of them.
    pub adaptive: bool,
    /// So many of those to make are passed over first (for measuring a
    /// slice further on).
    pub skip: usize,
    /// Only every n-th of those to make (for measuring a sample of the
    /// whole); 0 or 1: all.
    pub every: usize,
}

/// What [`run`] says as it goes.
pub enum Said {
    /// The look-up begins: how many pipelines a start would make.
    LookingUp { known: usize },
    /// Before the pipelines are made: how many a start would make, those of
    /// them with an entry on disk, those without a translated shader, those
    /// left out by a switch (`PALMLINE_LEAVE_OUT`, `PALMLINE_SKIP_PIPELINES`
    /// or a driver's known crash), those the host cannot have, those whose
    /// blob is another's (made once, [`Found::Shared`]), and those to make
    /// now; the threads they are made on to begin with, and the most where
    /// the free memory decides (`up_to`).
    Known {
        known: usize,
        with_blob: usize,
        without_shader: usize,
        left_out: usize,
        cannot: usize,
        shared: usize,
        to_make: usize,
        threads: usize,
        up_to: Option<usize>,
    },
    /// `done` of `of` made (or found refused) after `secs` seconds.
    Progress { done: usize, of: usize, secs: f64 },
}

/// What [`run`] did: pipelines made, those the host refused, the seconds
/// it took, and blob entries the writer had still not written at the end;
/// where the making threads' time went (`super::spent::line`), and each
/// thread's busy seconds.
pub struct Summary {
    pub made: usize,
    pub refused: usize,
    pub secs: f64,
    pub not_written: u64,
    pub phases: String,
    pub busy: Vec<f64>,
    /// How the time is spread over the pipelines ([`slowest`]).
    pub slowest: String,
    /// The fewest and the most threads that were let take pipelines.
    pub threads: (usize, usize),
}

/// Every logical processor but one: the most threads a warm makes
/// pipelines on, as the free memory lets ([`Options::adaptive`]).
pub fn most_threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).saturating_sub(1).max(1)
}

/// Every logical processor but one, as many as the table of the PC's
/// memory in all lets compile at once (`super::make::memory_cap`): a warm's
/// count where the free memory cannot be read.
pub fn default_threads() -> usize {
    most_threads().min(super::make::memory_cap(super::make::total_ram_gib())).max(1)
}

/// The gate of a warm on at most `most` threads (`super::memory_gate`),
/// from a count within the table's (`super::make::memory_cap`) and the
/// free memory; `None` if the memory cannot be read. Intel's integrated
/// GPUs stay at 2 (their compiler crashed with more, `super::make`'s
/// `intel_workers_for`).
fn gate_for(most: usize, readings: &mut super::memory_gate::Readings) -> Option<super::memory_gate::Gate> {
    use super::memory_gate::{Gate, per_thread_for};
    let reading = readings.read()?;
    let vendor = crate::host::host_vendor();
    let most = if vendor == crate::host::INTEL && crate::host::is_uma_if_ready() { most.min(2) } else { most };
    let first = most.min(super::make::memory_cap(Some(reading.total >> 30)));
    let gate = Gate::new(most, first, per_thread_for(vendor), &reading);
    tracing::info!(
        threads = gate.allowed(),
        most,
        total_mib = reading.total >> 20,
        available_mib = reading.available >> 20,
        commit_free_mib = reading.commit_free >> 20,
        keep_free_mib = gate.keep_free() >> 20,
        keep_commit_mib = gate.keep_commit() >> 20,
        per_thread_mib = gate.per_thread() >> 20,
        "warm: {} threads to begin with, up to {most} while the free memory lets",
        gate.allowed()
    );
    Some(gate)
}

/// Looks at the memory every [`super::memory_gate::LOOK_EVERY`] until
/// `finished`, and keeps `allowed` to what `gate` says; a change is said
/// in the log. `making`: the threads making a pipeline now, for what a
/// thread takes (`Gate::learn`, from the process's private bytes since
/// the making began). The fewest and the most allowed.
fn watch(
    mut gate: super::memory_gate::Gate,
    mut readings: super::memory_gate::Readings,
    allowed: &AtomicUsize,
    making: &AtomicUsize,
    finished: &AtomicBool,
) -> (usize, usize) {
    use super::memory_gate::{Change, LOOK_EVERY};
    let base = crate::host::private_bytes();
    let mut range = (gate.allowed(), gate.allowed());
    let mut last = Instant::now();
    while !finished.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
        if last.elapsed() < LOOK_EVERY {
            continue;
        }
        last = Instant::now();
        let busy = making.load(Ordering::Relaxed);
        if busy > 0 && busy >= gate.allowed() {
            gate.learn(crate::host::private_bytes().saturating_sub(base), busy);
        }
        let Some(reading) = readings.read() else { continue };
        let was = gate.allowed();
        let Some(change) = gate.step(&reading) else { continue };
        let now = gate.allowed();
        allowed.store(now, Ordering::Relaxed);
        range = (range.0.min(now), range.1.max(now));
        let why = match change {
            Change::Added => "room in memory",
            Change::Shed => "memory short: the threads past the count finish their pipeline and take no other",
        };
        tracing::info!(
            threads = now,
            was,
            available_mib = reading.available >> 20,
            commit_free_mib = reading.commit_free >> 20,
            per_thread_mib = gate.per_thread() >> 20,
            "warm: {now} threads (was {was}): {why}"
        );
    }
    range
}

/// How long a thread past the allowed count waits before it looks again.
const WAIT_FOR_ROOM: Duration = Duration::from_millis(250);

/// The physical memory to be had now without paging, in bytes (as the
/// warm's gate reads it, `PALMLINE_WARM_MEMORY_AS` not taken); `None` if
/// the system does not say.
pub fn available_memory() -> Option<u64> {
    super::memory_gate::read_real().map(|(r, _)| r.available)
}

/// Threads that translate shaders (`palmline shaders`): every logical
/// processor but one, fewer only where the free memory is short, never
/// fewer than the table of the PC's memory gave ([`default_threads`]). A
/// translating thread takes little: 15 of them translated 19,064 kept
/// containers with 2.5 GB private at most, the file read included; the
/// memory is reckoned at 256 MiB a thread beside 6 GiB for two of the
/// game's files (up to 2 GiB each) read at once and the margin.
pub fn shader_threads() -> usize {
    let most = most_threads();
    match available_memory() {
        Some(free) => most.min((free.saturating_sub(6 << 30) / (256 << 20)) as usize).max(default_threads()),
        None => default_threads(),
    }
}

/// A pipeline a start makes: a creation of a list or of the map, or its
/// quad mask variant.
struct Job {
    listed: Arc<Listed>,
    quad: bool,
}

/// Every pipeline a start makes, each once by its key: the PC's lists
/// first, then the map's that the lists lack.
fn jobs() -> Vec<Job> {
    let own: Vec<Arc<Listed>> = created::list().into_iter().map(Arc::new).collect();
    let quads = created::quads();
    let mut keys = HashSet::new();
    let mut jobs = Vec::new();
    let mapped = created::map::built_in().into_iter().map(|m| (Arc::new(m.listed), m.quad));
    for (listed, quad) in own.into_iter().map(|l| (l, false)).chain(mapped) {
        let key = listed.key();
        if !keys.insert(key.clone()) {
            continue;
        }
        let variant = (quad || quads.contains(&key)) && listed.graphics().is_some();
        jobs.push(Job { listed: listed.clone(), quad: false });
        if variant {
            jobs.push(Job { listed, quad: true });
        }
    }
    jobs
}

/// The pixel shaders of the quad mask variants a start makes, by hash
/// (`crate::shader_index::short_hash`): `palmline shaders` puts their
/// variants' translations into the cache too.
pub fn quad_pixel_shaders() -> HashSet<u64> {
    jobs()
        .iter()
        .filter(|job| job.quad)
        .flat_map(|job| job.listed.shaders.iter())
        .filter(|(stage, _)| *stage == "pixel")
        .filter_map(|(_, hash)| u64::from_str_radix(hash, 16).ok())
        .collect()
}

/// The program's map of pipelines anew (`assets/pipeline-map.bin`,
/// `super::created::map`) from the lists of the runs in the pipelines
/// folder `dir`, with the pipelines of the map built in that they lack
/// unless `fresh`: its bytes, the pipelines it holds, and how many the
/// lists named.
pub fn pipeline_map(dir: &std::path::Path, fresh: bool) -> std::io::Result<(Vec<u8>, usize, usize)> {
    created::map::write(dir, fresh)
}

/// The pipelines of the map built into the program.
pub fn built_in_map_len() -> usize {
    created::map::built_in().len()
}

/// Where a job's shaders come from: the cache's entries by hash, else the
/// containers the PC's runs kept.
struct Sources<'a> {
    index: Index,
    containers: HashMap<String, &'a [u8]>,
    /// Each shader once, by hash and whether with its quad mask variant:
    /// shared by its pipelines, as a run's are (each read from the cache
    /// for each pipeline took a millisecond a pipeline).
    found: Mutex<HashMap<(String, bool), Option<Arc<Shader>>>>,
}

impl Sources<'_> {
    /// A job's shaders; `None` if one of them is in neither.
    fn shaders(&self, job: &Job) -> Option<Vec<Arc<Shader>>> {
        job.listed.shaders.iter().map(|(stage, hash)| self.shader(stage, hash, job.quad && *stage == "pixel")).collect()
    }

    /// The shader with `hash`, with `quad` its quad mask variant's
    /// translation too: from the index if it has what is asked, else from a
    /// kept container (translated through the cache, as a run does).
    fn shader(&self, stage: &'static str, hash: &str, quad: bool) -> Option<Arc<Shader>> {
        super::spent::timed(super::spent::Part::Finding, || {
            let key = (hash.to_owned(), quad);
            if let Some(found) = self.found.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
                return found.clone();
            }
            let found = self.shader_untimed(stage, hash, quad);
            self.found.lock().unwrap_or_else(|e| e.into_inner()).entry(key).or_insert(found).clone()
        })
    }

    fn shader_untimed(&self, stage: &'static str, hash: &str, quad: bool) -> Option<Arc<Shader>> {
        let short = u64::from_str_radix(hash, 16).ok()?;
        if !quad || self.index.has_quad(short) {
            if let Some(host) = self.index.translation(short, false) {
                let variant = quad.then(|| self.index.translation(short, true)).flatten();
                return Some(super::of_translation(stage, hash.to_owned(), host, variant));
            }
        }
        self.containers.get(hash).map(|bytes| super::standalone(stage, bytes))
    }
}

/// What a look-up found of a pipeline.
enum Found {
    WithoutShader,
    LeftOut,
    Cannot,
    WithBlob,
    /// Its name on disk is another's looked up before it: pipelines of
    /// different keys whose host descriptions are the same (a format or a
    /// state the host does not tell apart). Made once, for both.
    Shared,
    ToMake,
}

/// Looks `job` up: whether it can be made, and whether its entry is there
/// or another's of its name (`names`, those looked up so far) is.
fn look_up(sources: &Sources, job: &Job, names: &Mutex<HashSet<String>>) -> Found {
    let Some(shaders) = sources.shaders(job) else { return Found::WithoutShader };
    if super::make::left_out(&shaders).is_some() || super::skipped_shader(&shaders).is_some() {
        return Found::LeftOut;
    }
    let graphics = job.listed.graphics();
    let Some((name, on_disk)) = super::blobs::look_up(|| HostPipeline::new(&shaders, graphics.as_deref(), job.quad))
    else {
        return Found::Cannot;
    };
    if !names.lock().unwrap_or_else(|e| e.into_inner()).insert(name) {
        Found::Shared
    } else if on_disk {
        Found::WithBlob
    } else {
        Found::ToMake
    }
}

/// Runs `each` over `jobs` on `threads` threads, until `stop` is set; it
/// is given the thread's number and the job's.
fn spread(jobs: &[Job], threads: usize, stop: &AtomicBool, each: impl Fn(usize, usize, &Job) + Sync) {
    spread_within(jobs, threads, stop, None, each);
}

/// [`spread`], where only the threads numbered under `allowed` (if given)
/// take a job: one past it finishes the job it has and waits.
fn spread_within(
    jobs: &[Job],
    threads: usize,
    stop: &AtomicBool,
    allowed: Option<&AtomicUsize>,
    each: impl Fn(usize, usize, &Job) + Sync,
) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for i in 0..threads.min(jobs.len()).max(1) {
            let (next, each) = (&next, &each);
            let spawned = std::thread::Builder::new().name(format!("palmline-warm-{i}")).spawn_scoped(s, move || {
                while !stop.load(Ordering::Relaxed) {
                    if allowed.is_some_and(|a| i >= a.load(Ordering::Relaxed)) {
                        if next.load(Ordering::Relaxed) >= jobs.len() {
                            break;
                        }
                        std::thread::sleep(WAIT_FOR_ROOM);
                        continue;
                    }
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    let Some(job) = jobs.get(n) else { break };
                    each(i, n, job);
                }
            });
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "warm: a thread not started");
            }
        }
    });
}

/// Makes the host pipelines a start would make and lacks the entries of
/// ([`Options`]), saying how far it is with `say`. The cache folders are
/// the run's (`super::use_pipeline_cache`, `crate::shader_cache::use_shader_cache`),
/// and our replacements open (`crate::shader_replace::open`).
pub fn run(options: &Options, say: &(dyn Fn(Said) + Sync)) -> Result<Summary, String> {
    let began = Instant::now();
    crate::host::host().ok_or("no D3D12 device on this PC")?;
    super::blobs::entries_folder().ok_or("pipeline blobs are not kept on disk here (no cache folder, PALMLINE_PIPELINE_BLOBS=0, or the card's identity unknown)")?;
    let bytes = created::container_bytes();
    let sources = Sources { index: Index::load(), containers: created::containers(&bytes), found: Mutex::default() };
    tracing::info!(
        translations_by_hash = sources.index.len(),
        kept_containers = sources.containers.len(),
        "warm: shader sources"
    );
    let jobs = jobs();
    let threads = options.threads.max(1);
    let limit = options.limit.unwrap_or(usize::MAX).saturating_add(options.skip);
    // The look-up, in the jobs' order; with a limit, until it has found
    // that many to make (past those skipped).
    let counts: [AtomicUsize; 6] = Default::default();
    let found: Vec<AtomicBool> = jobs.iter().map(|_| AtomicBool::new(false)).collect();
    let names = Mutex::new(HashSet::new());
    let enough = AtomicBool::new(limit == 0);
    say(Said::LookingUp { known: jobs.len() });
    spread(&jobs, threads, &enough, |_, n, job| {
        let what = match look_up(&sources, job, &names) {
            Found::WithBlob if options.again => Found::ToMake,
            what => what,
        };
        if let Found::ToMake = what {
            found[n].store(true, Ordering::Relaxed);
            if counts[Found::ToMake as usize].fetch_add(1, Ordering::Relaxed) + 1 >= limit {
                enough.store(true, Ordering::Relaxed);
            }
        } else {
            counts[what as usize].fetch_add(1, Ordering::Relaxed);
        }
    });
    let mut make: Vec<&Job> = jobs.iter().zip(&found).filter(|(_, f)| f.load(Ordering::Relaxed)).map(|(j, _)| j).collect();
    make.truncate(limit);
    make.drain(..options.skip.min(make.len()));
    if options.every > 1 {
        // A sample of the whole, for measuring: every n-th.
        make = make.into_iter().step_by(options.every).collect();
    }
    let [without_shader, left_out, cannot, with_blob, shared, _] = counts.map(AtomicUsize::into_inner);
    // The threads by the free memory, where asked and where it can be read;
    // else as many as the table of the PC's memory lets.
    let mut readings = super::memory_gate::Readings::from_env();
    let gate = if options.adaptive && !make.is_empty() { gate_for(threads, &mut readings) } else { None };
    let first = match &gate {
        Some(gate) => gate.allowed(),
        None if options.adaptive => threads.min(default_threads()),
        None => threads,
    };
    say(Said::Known {
        known: jobs.len(),
        with_blob,
        without_shader,
        left_out,
        cannot,
        shared,
        to_make: make.len(),
        threads: first,
        up_to: gate.as_ref().map(super::memory_gate::Gate::most),
    });
    if options.again {
        super::blobs::remake_all();
    }
    let made = AtomicUsize::new(0);
    let refused = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let making = Instant::now();
    let phases_from = super::spent::totals();
    let busy: Vec<AtomicU64> = (0..threads).map(|_| AtomicU64::new(0)).collect();
    let make_jobs: Vec<Job> = make.iter().map(|j| Job { listed: j.listed.clone(), quad: j.quad }).collect();
    let took: Vec<AtomicU64> = make_jobs.iter().map(|_| AtomicU64::new(0)).collect();
    let allowed = AtomicUsize::new(first);
    let making_now = AtomicUsize::new(0);
    let finished = AtomicBool::new(false);
    let mut range = (first, first);
    std::thread::scope(|s| {
        let watcher = gate.map(|gate| {
            let (allowed, making_now, finished) = (&allowed, &making_now, &finished);
            s.spawn(move || watch(gate, readings, allowed, making_now, finished))
        });
        spread_within(&make_jobs, threads, &AtomicBool::new(false), Some(&allowed), |thread, n, job| {
            making_now.fetch_add(1, Ordering::Relaxed);
            let began = Instant::now();
            let host = sources.shaders(job).and_then(|shaders| {
                let graphics = job.listed.graphics();
                HostPipeline::new(&shaders, graphics.as_deref(), job.quad)
            });
            if host.is_some() { &made } else { &refused }.fetch_add(1, Ordering::Relaxed);
            drop(host);
            making_now.fetch_sub(1, Ordering::Relaxed);
            let us = u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX);
            busy[thread].fetch_add(us, Ordering::Relaxed);
            took[n].store(us, Ordering::Relaxed);
            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
            if n.is_multiple_of(PROGRESS_EVERY) || n == make_jobs.len() {
                say(Said::Progress { done: n, of: make_jobs.len(), secs: making.elapsed().as_secs_f64() });
            }
        });
        finished.store(true, Ordering::Relaxed);
        if let Some(seen) = watcher.and_then(|w| w.join().ok()) {
            range = seen;
        }
    });
    let busy: Vec<u64> = busy.into_iter().map(AtomicU64::into_inner).collect();
    let phases = super::spent::line(phases_from, busy.iter().sum());
    let took: Vec<u64> = took.into_iter().map(AtomicU64::into_inner).collect();
    let slowest = slowest(&make_jobs, &took);
    let not_written = super::blobs::wait_written(WRITER_LIMIT);
    Ok(Summary {
        made: made.into_inner(),
        refused: refused.into_inner(),
        secs: began.elapsed().as_secs_f64(),
        not_written,
        phases,
        busy: busy.iter().map(|&us| us as f64 / 1e6).collect(),
        slowest,
        threads: range,
    })
}

/// How the time of the pipelines made (`took`, microseconds by job) is
/// spread: the share of the slowest 1 % and 10 %, by kind, and the
/// slowest few (to the log).
fn slowest(jobs: &[Job], took: &[u64]) -> String {
    let total: u64 = took.iter().sum();
    if total == 0 {
        return String::new();
    }
    let mut order: Vec<usize> = (0..took.len()).collect();
    order.sort_by_key(|&n| std::cmp::Reverse(took[n]));
    let share = |part: usize| {
        let n = took.len().div_ceil(100) * part;
        order.iter().take(n).map(|&n| took[n]).sum::<u64>() as f64 * 100.0 / total as f64
    };
    let mut kinds: [(u64, usize); 3] = [(0, 0); 3];
    for (job, &us) in jobs.iter().zip(took) {
        let kind = if job.listed.graphics().is_none() {
            0
        } else if job.quad {
            2
        } else {
            1
        };
        kinds[kind].0 += us;
        kinds[kind].1 += 1;
    }
    for &n in order.iter().take(10) {
        tracing::info!(ms = took[n] / 1000, quad = jobs[n].quad, shaders = ?jobs[n].listed.shaders, "warm: one of the slowest");
    }
    let kinds: Vec<String> = ["compute", "graphics", "quad variants"]
        .iter()
        .zip(kinds)
        .filter(|(_, (_, n))| *n > 0)
        .map(|(name, (us, n))| format!("{name} {n} in {:.0} s", us as f64 / 1e6))
        .collect();
    format!(
        "the slowest 1% took {:.0}% of the time, the slowest 10% {:.0}%, the slowest one {:.1} s; {}",
        share(1),
        share(10),
        took[order[0]] as f64 / 1e6,
        kinds.join(", ")
    )
}

/// A progress line every this many pipelines made.
const PROGRESS_EVERY: usize = 250;

/// How long the end waits at most for the blobs' writer.
const WRITER_LIMIT: Duration = Duration::from_secs(600);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn found_counts_by_their_order() {
        // `run` counts by these numbers: the order of `Found` is that of the summary's counts.
        assert_eq!(Found::WithoutShader as usize, 0);
        assert_eq!(Found::LeftOut as usize, 1);
        assert_eq!(Found::Cannot as usize, 2);
        assert_eq!(Found::WithBlob as usize, 3);
        assert_eq!(Found::Shared as usize, 4);
        assert_eq!(Found::ToMake as usize, 5);
    }

    #[test]
    fn spread_visits_every_job_once_and_stops_when_asked() {
        let jobs: Vec<Job> = (0..100)
            .map(|_| Job { listed: Arc::new(Listed::compute_of("0000000000000001")), quad: false })
            .collect();
        let seen: Vec<AtomicUsize> = (0..100).map(|_| AtomicUsize::new(0)).collect();
        spread(&jobs, 4, &AtomicBool::new(false), |thread, n, _| {
            assert!(thread < 4);
            seen[n].fetch_add(1, Ordering::Relaxed);
        });
        assert!(seen.iter().all(|s| s.load(Ordering::Relaxed) == 1));
        let stop = AtomicBool::new(false);
        let visited = AtomicUsize::new(0);
        spread(&jobs, 1, &stop, |_, _, _| {
            if visited.fetch_add(1, Ordering::Relaxed) + 1 == 10 {
                stop.store(true, Ordering::Relaxed);
            }
        });
        assert_eq!(visited.load(Ordering::Relaxed), 10);
    }

    #[test]
    fn only_the_threads_allowed_take_jobs_and_every_job_is_still_done() {
        let jobs: Vec<Job> = (0..200)
            .map(|_| Job { listed: Arc::new(Listed::compute_of("0000000000000001")), quad: false })
            .collect();
        let seen: Vec<AtomicUsize> = (0..200).map(|_| AtomicUsize::new(0)).collect();
        let allowed = AtomicUsize::new(2);
        spread_within(&jobs, 8, &AtomicBool::new(false), Some(&allowed), |thread, n, _| {
            assert!(thread < 2, "thread {thread} past the 2 allowed");
            seen[n].fetch_add(1, Ordering::Relaxed);
        });
        assert!(seen.iter().all(|s| s.load(Ordering::Relaxed) == 1));
        // The count lowered while they run: the threads past it stop taking jobs, the rest go on.
        let allowed = AtomicUsize::new(6);
        let after: Vec<AtomicUsize> = (0..8).map(|_| AtomicUsize::new(0)).collect();
        let done = AtomicUsize::new(0);
        spread_within(&jobs, 8, &AtomicBool::new(false), Some(&allowed), |thread, _, _| {
            if done.fetch_add(1, Ordering::Relaxed) == 20 {
                allowed.store(1, Ordering::Relaxed);
            } else if done.load(Ordering::Relaxed) > 120 {
                after[thread].fetch_add(1, Ordering::Relaxed);
            }
            std::thread::sleep(Duration::from_millis(1));
        });
        assert_eq!(done.load(Ordering::Relaxed), 200);
        assert!(after.iter().skip(1).all(|n| n.load(Ordering::Relaxed) == 0), "only thread 0 after the shed");
        assert!(after[6].load(Ordering::Relaxed) == 0 && after[7].load(Ordering::Relaxed) == 0);
    }
}
