//! A short sound played once, apart from the radio and whether it runs or
//! not: the achievements' chime (`apps/palmline` `achievements`). It is
//! decoded whole ([`decode`]), then played on a thread of its own through
//! the system's output (`crate::output`, WASAPI on Windows), which opens a
//! stream of its own for it and closes it a moment after the sound ended.
//! Two at once are mixed by the system.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::gain::{RATE, volume_gain};
use crate::output::{Ring, system_sink};

/// The longest sound kept: 10 seconds.
const LONGEST: usize = RATE as usize * 10;

/// A short sound in memory (`ext` its kind: `ogg`, `wav`, `flac`, `mp3`) as
/// 48 kHz stereo frames, at most 10 seconds of it.
pub fn decode(bytes: Vec<u8>, ext: &str) -> Result<Arc<[[f32; 2]]>, String> {
    crate::decode::decode_all(bytes, ext, LONGEST).map(Into::into)
}

/// Plays `frames` once at `volume` percent (as the radio's volume: 70 is
/// about -6 dB), on a thread of its own; returns at once. Nothing on a system
/// without an output of Palmline's, at volume 0, or for no frames.
pub fn play(frames: Arc<[[f32; 2]]>, volume: u32) {
    let gain = volume_gain(volume);
    if frames.is_empty() || gain <= 0.0 {
        return;
    }
    let Some(mut sink) = system_sink() else { return };
    let spawned = std::thread::Builder::new().name("sound: chime".into()).spawn(move || {
        let ring = Ring::default();
        let scaled: Vec<[f32; 2]> = frames.iter().map(|&[l, r]| [l * gain, r * gain]).collect();
        ring.push(&scaled);
        // Not active: the output plays what is in the ring, then stops a moment after it ran out.
        if let Err(e) = sink.play(&ring, &AtomicBool::new(false)) {
            tracing::info!("sound: the chime did not play ({e})");
        }
    });
    if let Err(e) = spawned {
        tracing::info!("sound: no thread for the chime ({e})");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A WAV file of `frames` frames of a 44.1 kHz mono tone, 16 bits.
    fn wav(frames: usize) -> Vec<u8> {
        let data: Vec<u8> = (0..frames)
            .flat_map(|i| (((i as f32 * 0.05).sin() * 12_000.0) as i16).to_le_bytes())
            .collect();
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&44_100u32.to_le_bytes());
        out.extend_from_slice(&88_200u32.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
        out
    }

    #[test]
    fn a_sound_in_memory_is_decoded_at_48_khz_on_both_sides() {
        let frames = decode(wav(44_100), "wav").unwrap();
        // One second at 48 kHz, give or take the resampler's edges.
        assert!((47_900..=48_100).contains(&frames.len()), "{}", frames.len());
        assert!(frames.iter().all(|f| f[0] == f[1]), "mono on both sides");
        assert!(frames.iter().any(|f| f[0].abs() > 0.2));
        assert!(decode(b"not a sound".to_vec(), "wav").is_err());
    }
}
