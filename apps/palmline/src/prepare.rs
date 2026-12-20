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
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use palmline_hle::modules::d3d12x::{self, shader_index, shader_replace, warm};

use crate::shader::{MAX_FILE, sources};

/// A progress line every this many shaders.
const SHADERS_EVERY: usize = 2000;

/// What `shaders` ends with when the folders hold no shader of the game
/// that translates: the wrong folder, or another version's files
/// ([`no_game_shaders`]). A launcher can name it by this code.
pub const EXIT_NO_GAME_SHADERS: i32 = 80;

/// A file is read ahead of the one being translated only while the
/// physical memory free stays this far above its size.
const READ_AHEAD_KEEP_FREE: u64 = 4 << 30;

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
///
/// The next file is read while the shaders of the one before are
/// translated (where the memory lets two be held, [`READ_AHEAD_KEEP_FREE`]),
/// and Palmline's own folder is passed over where it lies inside one of
/// `paths`. Where none of the shaders found translates (or fewer than do
/// not), it says so and ends with [`EXIT_NO_GAME_SHADERS`].
pub fn shaders(paths: Vec<PathBuf>, jobs: Option<usize>) -> Result<()> {
    let paths = crate::default_paths(paths)?;
    open_caches(&paths[0])?;
    below_normal();
    shader_index::ready().map_err(anyhow::Error::msg)?;
    let began = Instant::now();
    let quads = warm::quad_pixel_shaders();
    let threads = jobs.unwrap_or_else(warm::shader_threads).max(1);
    let own = own_folder();
    let files = files_of(&paths, own.as_deref());
    let seen = Mutex::new(HashSet::new());
    let [done, failed_count, containers] = [AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0)];
    let failed = Mutex::new(BTreeMap::<String, (usize, String)>::new());
    // The bytes of the files read and not yet translated, for the reader's look at the memory.
    let held = AtomicU64::new(0);
    let (read, read_bytes) = (AtomicU64::new(0), AtomicU64::new(0));
    std::thread::scope(|s| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(0);
        let (held, read, read_bytes) = (&held, &read, &read_bytes);
        let files = &files;
        s.spawn(move || {
            for (path, size) in files {
                wait_for_room(*size, held);
                let at = Instant::now();
                let Ok(data) = std::fs::read(path) else { continue };
                read.fetch_add(u64::try_from(at.elapsed().as_micros()).unwrap_or(u64::MAX), Ordering::Relaxed);
                read_bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
                held.fetch_add(data.len() as u64, Ordering::Relaxed);
                if tx.send(data).is_err() {
                    break;
                }
            }
        });
        for data in rx {
            let size = data.len() as u64;
            let found = sources(&data);
            containers.fetch_add(found.len(), Ordering::Relaxed);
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
            drop(found);
            drop(data);
            held.fetch_sub(size, Ordering::Relaxed);
        }
    });
    let indexed = shader_index::save().context("writing the index of translations by hash")?;
    let failed = failed.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut failed: Vec<_> = failed.into_iter().collect();
    failed.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
    for (why, (n, hash)) in failed.iter().take(10) {
        println!("  {n:>6}  {why}  (e.g. {hash})");
    }
    println!("index        {indexed} containers by hash");
    println!(
        "read         {} files, {:.1} GB, {} shader containers, {:.0} s of reading beside the translating; {:.0} s in \
         all on {threads} threads",
        files.len(),
        read_bytes.load(Ordering::Relaxed) as f64 / 1e9,
        containers.load(Ordering::Relaxed),
        read.load(Ordering::Relaxed) as f64 / 1e6,
        began.elapsed().as_secs_f64()
    );
    let (done, failed_count) = (done.load(Ordering::Relaxed), failed_count.load(Ordering::Relaxed));
    println!("{done} shaders in the cache, {failed_count} do not translate");
    if let Some(why) = no_game_shaders(done, failed_count) {
        let folders: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
        println!("error: {why} in {}", folders.join(", "));
        // (Under 150 signs: the Windows launcher says a step's lines that far.)
        println!("error: choose the game folder with game_scarlett_master.exe and its .rpf files, of the supported version");
        println!("error: not Palmline's own folder, and not another version's files");
        palmline_core::logging::flush();
        use std::io::Write;
        let _ = std::io::stdout().flush();
        std::process::exit(EXIT_NO_GAME_SHADERS);
    }
    Ok(())
}

/// Why a translation of `done` shaders (in the cache, or put there now)
/// with `failed` that do not translate found nothing of the game: none at
/// all, or more refused than translated (the game's own files of the
/// supported version give some 25,700 and about 230 refused). `None`: the
/// game's shaders were there.
pub(crate) fn no_game_shaders(done: usize, failed: usize) -> Option<String> {
    if done == 0 && failed == 0 {
        Some("no shader of the game was found".to_owned())
    } else if done == 0 {
        Some(format!("no shader of the game translates: the {failed} found are not the game's"))
    } else if done < failed {
        Some(format!("most shaders found do not translate ({failed} against {done}): these are not the game's files"))
    } else {
        None
    }
}

/// The folder palmline.exe is in, as the walk names it, if known.
fn own_folder() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let folder = exe.parent()?;
    Some(std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf()))
}

/// The files under `paths` to look into, with their size, in the walk's
/// order: each a file of at most [`MAX_FILE`], none in `own` (Palmline's
/// folder) where it lies inside a path and is not the path itself (its
/// own libraries hold shaders of their own, none of the game's).
fn files_of(paths: &[PathBuf], own: Option<&Path>) -> Vec<(PathBuf, u64)> {
    let mut files = Vec::new();
    for root in paths {
        let root_real = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
        let skip = own.filter(|own| *own != root_real && own.starts_with(&root_real));
        if let Some(own) = skip {
            let shown = own.display().to_string();
            println!("passed over    {} (Palmline's own folder)", shown.trim_start_matches(r"\\?\"));
        }
        let walk = walkdir::WalkDir::new(root).into_iter().filter_entry(|e| {
            let Some(own) = skip else { return true };
            !e.file_type().is_dir() || std::fs::canonicalize(e.path()).map_or(true, |p| p != own)
        });
        for entry in walk.filter_map(Result::ok) {
            let size = entry.metadata().map_or(0, |m| m.len());
            if entry.file_type().is_file() && size <= MAX_FILE {
                files.push((entry.into_path(), size));
            }
        }
    }
    files
}

/// Waits before a file of `size` bytes is read ahead while one read before
/// is still held (`held` bytes in all) and the memory free would fall
/// under [`READ_AHEAD_KEEP_FREE`] with both: then the two are not held at
/// once, as before the read ahead.
fn wait_for_room(size: u64, held: &AtomicU64) {
    while held.load(Ordering::Relaxed) > 0 {
        match warm::available_memory() {
            Some(free) if free > size.saturating_add(READ_AHEAD_KEEP_FREE) => return,
            None => return,
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// `palmline warm`: the host pipelines a start makes, those without a blob
/// (all with `again`), at most `limit`. (`--used`, only those the lists
/// name, is what it does anyway: a start makes no others.)
pub fn warm(limit: Option<usize>, again: bool, threads: Option<usize>, skip: usize, every: usize) -> Result<()> {
    let cfg = palmline_core::Config::load()?;
    let title_dir = cfg.game_dir.clone().unwrap_or_else(|| PathBuf::from("."));
    open_caches(&title_dir)?;
    below_normal();
    // `--threads N` is a count of its own; else up to every logical
    // processor but one, as the free memory lets (`warm::Options::adaptive`).
    let adaptive = threads.is_none();
    let threads = threads.unwrap_or_else(warm::most_threads).max(1);
    let options = warm::Options { limit, again, threads, adaptive, skip, every };
    let say = |said: warm::Said| match said {
        warm::Said::LookingUp { known } => {
            println!("looking up the blobs of {known} pipelines a start makes (their translations and root signatures)")
        }
        // (The launcher reads "N pipelines known" and "; N to make" of this line.)
        // (No "; " after "to make": the Linux launcher reads the count behind the last one.)
        warm::Said::Known { known, with_blob, without_shader, left_out, cannot, shared, to_make, threads, up_to } => {
            let up_to = up_to.map(|n| format!(", up to {n} as the free memory lets")).unwrap_or_default();
            println!(
                "{known} pipelines known, {with_blob} with a blob already, {shared} share another's blob, \
                 {without_shader} without a translated shader, {left_out} left out, {cannot} the host cannot make; \
                 {to_make} to make, {threads} threads{up_to}"
            )
        }
        warm::Said::Progress { done, of, secs } => println!("{done} of {of}, {secs:.0} s"),
    };
    let summary = warm::run(&options, &say).map_err(anyhow::Error::msg)?;
    let busy = &summary.busy;
    let (least, most) = busy.iter().fold((f64::MAX, 0f64), |(l, m), &b| (l.min(b), m.max(b)));
    let (fewest, most_threads) = summary.threads;
    let threads = if fewest == most_threads {
        format!("{fewest} threads")
    } else {
        format!("{fewest} to {most_threads} threads, by the free memory")
    };
    println!(
        "phases: {}; per thread {:.0} to {:.0} s busy; {threads}",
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

#[cfg(test)]
mod tests {
    use super::no_game_shaders;

    #[test]
    fn a_translation_that_found_nothing_of_the_game_is_a_failure() {
        // The game's files: some 25,700 and about 230 refused; a run again finds them in the cache.
        assert_eq!(no_game_shaders(25_753, 232), None);
        assert_eq!(no_game_shaders(25_753, 0), None);
        // Nothing read at all: the wrong folder.
        assert!(no_game_shaders(0, 0).unwrap().contains("no shader"));
        // Only Palmline's own libraries' shaders, or another version's: none translates.
        assert!(no_game_shaders(0, 2_232).unwrap().contains("2232"));
        assert!(no_game_shaders(0, 2_556).is_some());
        // More refused than translated.
        assert!(no_game_shaders(300, 2_500).is_some());
        assert_eq!(no_game_shaders(2_500, 2_500), None);
    }
}
