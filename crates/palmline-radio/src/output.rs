//! Where the mixed frames go: a queue between the mixer and the output, and
//! the output behind a small trait ([`Sink`]), so that another system's
//! output can be added beside WASAPI. Under Wine or Proton WASAPI is what
//! the game's own sound uses too, and works as it is.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// The frames mixed and not yet played, 48 kHz stereo.
#[derive(Default)]
pub struct Ring {
    frames: Mutex<VecDeque<[f32; 2]>>,
    /// The mixer has something to play (or is fading it out): the output
    /// keeps its stream open while this is set.
    pub active: AtomicBool,
}

impl Ring {
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    pub fn push(&self, block: &[[f32; 2]]) {
        self.lock().extend(block.iter().copied());
    }

    pub fn clear(&self) {
        self.lock().clear();
    }

    /// Fills `out` with what is there, silence after it; the frames taken.
    pub fn pull(&self, out: &mut [[f32; 2]]) -> usize {
        let mut q = self.lock();
        let n = q.len().min(out.len());
        for (o, f) in out.iter_mut().zip(q.drain(..n)) {
            *o = f;
        }
        out[n..].fill([0.0; 2]);
        n
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<[f32; 2]>> {
        self.frames.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Where the mixer puts its frames: the [`Ring`] of Palmline's own output,
/// or the game's radio (`crate::feed::GameFeed`), which the game's mixer
/// drains.
pub(crate) trait Queue: Send + Sync {
    /// Frames queued and not yet taken.
    fn len(&self) -> usize;
    fn push(&self, block: &[[f32; 2]]);
    /// The mixer has something to play (or is fading it out).
    fn set_active(&self, on: bool);
    /// A station is tuned in: what was queued before it is not to be heard.
    fn tuned(&self) {}
}

impl Queue for Ring {
    fn len(&self) -> usize {
        Ring::len(self)
    }

    fn push(&self, block: &[[f32; 2]]) {
        Ring::push(self, block);
    }

    fn set_active(&self, on: bool) {
        self.active.store(on, Ordering::Release);
    }

    // The fade's last frames play out on Palmline's own output, as before.
}

/// An audio output for 48 kHz float stereo.
pub trait Sink: Send {
    /// Opens the system's default output and plays from `ring` until the
    /// ring has been inactive for a while, `stop` is set, or the device
    /// goes away or changes. An error says why it could not play.
    fn play(&mut self, ring: &Ring, stop: &AtomicBool) -> Result<(), String>;
}

/// The output of this system, if Palmline has one for it.
pub fn system_sink() -> Option<Box<dyn Sink>> {
    #[cfg(windows)]
    {
        Some(Box::new(crate::wasapi::Wasapi::default()))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// How long the stream stays open with nothing to play.
pub const LINGER: Duration = Duration::from_secs(2);

/// The output's thread: waits for something to play, plays it, and opens
/// the default device anew each time (so a new default device is taken).
pub fn run(mut sink: Box<dyn Sink>, ring: Arc<Ring>, stop: Arc<AtomicBool>) {
    let mut failures = 0u32;
    while !stop.load(Ordering::Acquire) {
        if !ring.active.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        match sink.play(&ring, &stop) {
            Ok(()) => failures = 0,
            Err(e) => {
                failures += 1;
                if failures == 1 || failures.is_power_of_two() {
                    tracing::warn!("radio: the sound output failed ({e}); trying again");
                }
                ring.clear();
                std::thread::sleep(Duration::from_millis(500.min(100 * failures as u64)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_hands_out_in_order_then_silence() {
        let r = Ring::default();
        r.push(&[[1.0, 1.0], [2.0, 2.0], [3.0, 3.0]]);
        let mut out = [[9.0; 2]; 2];
        assert_eq!(r.pull(&mut out), 2);
        assert_eq!(out, [[1.0, 1.0], [2.0, 2.0]]);
        let mut out = [[9.0; 2]; 3];
        assert_eq!(r.pull(&mut out), 1);
        assert_eq!(out, [[3.0, 3.0], [0.0, 0.0], [0.0, 0.0]]);
        assert!(r.is_empty());
    }
}
