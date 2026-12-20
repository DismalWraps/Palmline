//! The loudness of every song and clip, measured once in the background
//! and kept in `.gains.tsv` (`crate::files`): a file with a ReplayGain
//! track gain takes that, any other is decoded whole and measured
//! (`crate::loudness`). The thread runs at the lowest priority and rests a
//! little after each second of audio, so the game keeps the processor; the
//! picked station's files come first.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::decode::measure;
use crate::files::{Gain, Gains, Source, key, stamp};
use crate::gain::{loudness_gain_db, replaygain_db};

/// Written to disk after this many new entries (and at the end).
const SAVE_EVERY: usize = 10;

pub fn run(root: PathBuf, files: Vec<PathBuf>, gains: Arc<Mutex<Gains>>, stop: Arc<AtomicBool>) {
    lowest_priority();
    let started = Instant::now();
    let todo: Vec<PathBuf> = {
        let g = lock(&gains);
        files.into_iter().filter(|f| g.get(&root, f).is_none()).collect()
    };
    if todo.is_empty() {
        return;
    }
    tracing::info!("radio: measuring the loudness of {} files in the background", todo.len());
    let (mut done, mut tagged, mut failed, mut unsaved) = (0usize, 0usize, 0usize, 0usize);
    for path in &todo {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let pause = || {
            std::thread::sleep(Duration::from_millis(2));
            !stop.load(Ordering::Acquire)
        };
        match (measure(path, pause), stamp(path)) {
            (Ok(m), Some((size, modified))) => {
                let (db, source) = match m.replaygain {
                    Some(rg) => {
                        tagged += 1;
                        (replaygain_db(rg), Source::Tag)
                    }
                    None => (loudness_gain_db(m.lufs), Source::Measured),
                };
                lock(&gains).by_key.insert(key(&root, path), Gain { size, modified, db, seconds: m.seconds, source });
                done += 1;
                unsaved += 1;
            }
            (Err(e), _) if e == "stopped" => break,
            (Err(e), _) => {
                failed += 1;
                tracing::debug!("radio: {} not measured: {e}", key(&root, path));
            }
            (Ok(_), None) => failed += 1,
        }
        if unsaved >= SAVE_EVERY {
            save(&root, &gains);
            unsaved = 0;
        }
    }
    if unsaved > 0 {
        save(&root, &gains);
    }
    tracing::info!(
        "radio: loudness of {done} files kept in .gains.tsv ({tagged} from ReplayGain tags){} in {:.0} s",
        if failed > 0 { format!(", {failed} not readable") } else { String::new() },
        started.elapsed().as_secs_f32()
    );
}

fn save(root: &Path, gains: &Mutex<Gains>) {
    let snapshot = lock(gains).clone();
    if let Err(e) = snapshot.write(root) {
        tracing::warn!("radio: .gains.tsv not written: {e}");
    }
}

fn lock(gains: &Mutex<Gains>) -> std::sync::MutexGuard<'_, Gains> {
    gains.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(windows)]
pub(crate) fn lowest_priority() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST};
    // SAFETY: the calling thread's own priority.
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST);
    }
}

#[cfg(not(windows))]
pub(crate) fn lowest_priority() {}
