//! The preparation before a title's first start, for a launcher to run:
//! `shaders` translates every shader of the game's files into the cache a
//! run reads, `warm` makes on this PC's card every host pipeline a start
//! makes while it holds the title at its menu, and keeps their blobs
//! (`palmline_gpu::pipeline::warm`). A launcher reads their lines (stdout):
//!
//! - `N shaders in the cache` as it goes, then once `N shaders in the cache,
//!   K do not translate`;
//! - `N pipelines known, ...; M to make`, then `i of n, ...`, then
//!   `N made in X s`.
//!
//! Both run below normal priority, on every logical processor but one.
//! `pipeline-map` writes the program's own map of pipelines anew
//! (`assets/pipeline-map.bin`) from the lists of a PC's runs.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result};
use palmline_hle::modules::d3d12x::{self, shader_index, shader_replace, warm};

use crate::shader::{MAX_FILE, sources};

/// A progress line every this many shaders.
const SHADERS_EVERY: usize = 2000;

/// The caches as a run of the title in `title_dir` has them, and our
/// replacement shaders, which the translations' keys take in.
fn open_caches(title_dir: &Path) -> Result<()> {
    let cfg = palmline_core::Config::load()?;
    d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?, crate::run::pipelines_dir(&cfg, title_dir)?);
    shader_replace::open().map_err(anyhow::Error::msg)
}

/// This process and the threads it starts (the driver's too) below normal
/// priority: the PC stays usable meanwhile.
fn below_normal() {
    #[cfg(windows)]
    // SAFETY: a plain call on our own process.
    unsafe {
        use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, SetPriorityClass};
        SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
    }
}

/// `palmline shaders`: every shader container `translate` finds in `paths`
/// (the game's folder) into the cache, keyed as a run keys it, each noted
/// by its hash (`shader_index`); with its quad mask variant if a pipeline a
/// start makes has one (`warm::quad_pixel_shaders`). Those translated
/// before are counted, not translated again.
pub fn shaders(paths: Vec<PathBuf>, jobs: Option<usize>) -> Result<()> {
    let paths = crate::default_paths(paths)?;
    open_caches(&paths[0])?;
    below_normal();
    shader_index::ready().map_err(anyhow::Error::msg)?;
    let quads = warm::quad_pixel_shaders();
    let threads = jobs.unwrap_or_else(warm::default_threads).max(1);
    let seen = Mutex::new(HashSet::new());
    let [done, failed_count] = [AtomicUsize::new(0), AtomicUsize::new(0)];
    let failed = Mutex::new(BTreeMap::<String, (usize, String)>::new());
    for root in &paths {
        for entry in walkdir::WalkDir::new(root).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() || entry.metadata().map_or(0, |m| m.len()) > MAX_FILE {
                continue;
            }
            let Ok(data) = std::fs::read(entry.path()) else { continue };
            let found = sources(&data);
            let next = AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..threads.min(found.len()) {
                    s.spawn(|| {
                        while let Some(source) = found.get(next.fetch_add(1, Ordering::Relaxed)) {
                            let Some(bytes) = source.bytes() else { continue };
                            if !lock(&seen).insert(blake3::hash(&bytes)) {
                                continue;
                            }
                            let short = shader_index::short_hash(&bytes);
                            match shader_index::precompile(&bytes, quads.contains(&short)) {
                                Ok(_) => {
                                    let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                                    if n.is_multiple_of(SHADERS_EVERY) {
                                        println!("{n} shaders in the cache");
                                    }
                                }
                                Err(why) => {
                                    failed_count.fetch_add(1, Ordering::Relaxed);
                                    lock(&failed).entry(why).or_insert((0, format!("{short:016x}"))).0 += 1;
                                }
                            }
                        }
                    });
                }
            });
        }
    }
    let indexed = shader_index::save().context("writing the index of translations by hash")?;
    let failed = failed.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut failed: Vec<_> = failed.into_iter().collect();
    failed.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
    for (why, (n, hash)) in failed.iter().take(10) {
        println!("  {n:>6}  {why}  (e.g. {hash})");
    }
    println!("index        {indexed} containers by hash");
    println!(
        "{} shaders in the cache, {} do not translate",
        done.load(Ordering::Relaxed),
        failed_count.load(Ordering::Relaxed)
    );
    Ok(())
}

/// `palmline warm`: the host pipelines a start makes, those without a blob
/// (all with `again`), at most `limit`. (`--used`, only those the lists
/// name, is what it does anyway: a start makes no others.)
pub fn warm(limit: Option<usize>, again: bool, threads: Option<usize>, skip: usize, every: usize) -> Result<()> {
    let cfg = palmline_core::Config::load()?;
    let title_dir = cfg.game_dir.clone().unwrap_or_else(|| PathBuf::from("."));
    open_caches(&title_dir)?;
    below_normal();
    let threads = threads.unwrap_or_else(warm::default_threads).max(1);
    let options = warm::Options { limit, again, threads, skip, every };
    let say = |said: warm::Said| match said {
        warm::Said::LookingUp { known } => {
            println!("looking up the blobs of {known} pipelines a start makes (their translations and root signatures)")
        }
        // (The launcher reads "N pipelines known" and "; N to make" of this line.)
        warm::Said::Known { known, with_blob, without_shader, left_out, cannot, shared, to_make } => println!(
            "{known} pipelines known, {with_blob} with a blob already, {shared} share another's blob, \
             {without_shader} without a translated shader, {left_out} left out, {cannot} the host cannot make; \
             {to_make} to make, {threads} threads"
        ),
        warm::Said::Progress { done, of, secs } => println!("{done} of {of}, {secs:.0} s"),
    };
    let summary = warm::run(&options, &say).map_err(anyhow::Error::msg)?;
    let busy = &summary.busy;
    let (least, most) = busy.iter().fold((f64::MAX, 0f64), |(l, m), &b| (l.min(b), m.max(b)));
    println!(
        "phases: {}; per thread {:.0} to {:.0} s busy",
        summary.phases,
        if busy.is_empty() { 0.0 } else { least },
        most
    );
    if !summary.slowest.is_empty() {
        println!("spread: {}", summary.slowest);
    }
    println!(
        "{} made in {:.0} s ({} have no host pipeline, {} blobs not written)",
        summary.made, summary.secs, summary.refused, summary.not_written
    );
    Ok(())
}

/// `palmline pipeline-map`: the program's map of pipelines anew from the
/// lists in the pipelines folder `from` (with the pipelines of the map
/// built in that they lack, unless `fresh`), written to `out`.
pub fn pipeline_map(from: &Path, out: &Path, fresh: bool) -> Result<()> {
    let (bytes, count, listed) =
        warm::pipeline_map(from, fresh).with_context(|| format!("reading the lists in {}", from.display()))?;
    std::fs::write(out, &bytes).with_context(|| format!("writing {}", out.display()))?;
    println!(
        "{count} pipelines in {} ({} KB; {listed} listed in {}, {} in the map built in)",
        out.display(),
        bytes.len() / 1024,
        from.display(),
        warm::built_in_map_len()
    );
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
