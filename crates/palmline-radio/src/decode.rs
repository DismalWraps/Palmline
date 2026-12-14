//! Reading a file: symphonia's demuxers and decoders, then the frames as
//! 48 kHz stereo floats ([`Source`]), or measured at the file's own rate
//! ([`measure`]). A mono file plays on both sides; of more channels the
//! first two are taken.

use std::collections::VecDeque;
use std::fs::File;
use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, Decoder, DecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, MetadataRevision, StandardTagKey};
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

use crate::gain::RATE;
use crate::loudness::Meter;

/// What the tags say.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tags {
    pub title: Option<String>,
    pub artist: Option<String>,
    /// ReplayGain's track gain, in dB as written.
    pub replaygain: Option<f32>,
}

impl Tags {
    fn take(&mut self, rev: &MetadataRevision) {
        for tag in rev.tags() {
            let text = || {
                let t = tag.value.to_string();
                let t = t.trim();
                (!t.is_empty()).then(|| t.to_owned())
            };
            match tag.std_key {
                Some(StandardTagKey::TrackTitle) if self.title.is_none() => self.title = text(),
                Some(StandardTagKey::Artist) if self.artist.is_none() => self.artist = text(),
                Some(StandardTagKey::ReplayGainTrackGain) if self.replaygain.is_none() => {
                    self.replaygain = text().and_then(|t| crate::gain::parse_replaygain(&t));
                }
                _ => {}
            }
        }
    }

    /// The song's line for the screen: "artist - title", the title, or
    /// `fallback` (the file's name).
    pub fn line(&self, fallback: &str) -> String {
        match (&self.artist, &self.title) {
            (Some(a), Some(t)) => format!("{a} - {t}"),
            (None, Some(t)) => t.clone(),
            _ => fallback.to_owned(),
        }
    }
}

/// An open file, its decoder and its track.
struct Reader {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    rate: u32,
    /// Its length, when the container says.
    seconds: Option<f64>,
    tags: Tags,
    samples: Option<SampleBuffer<f32>>,
}

impl Reader {
    fn open(path: &Path) -> Result<Reader, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        Reader::from_source(Box::new(file), path.extension().and_then(|e| e.to_str()))
    }

    /// A reader of `source`, a file of the kind `ext` names when it is known.
    fn from_source(source: Box<dyn symphonia::core::io::MediaSource>, ext: Option<&str>) -> Result<Reader, String> {
        let stream = MediaSourceStream::new(source, Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = ext {
            hint.with_extension(ext);
        }
        let options = FormatOptions { enable_gapless: true, ..Default::default() };
        let mut probed = symphonia::default::get_probe()
            .format(&hint, stream, &options, &MetadataOptions::default())
            .map_err(|e| format!("not read as audio ({e})"))?;
        let mut tags = Tags::default();
        if let Some(meta) = probed.metadata.get()
            && let Some(rev) = meta.current()
        {
            tags.take(rev);
        }
        let mut format = probed.format;
        if let Some(rev) = format.metadata().current() {
            tags.take(rev);
        }
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| "no audio track".to_owned())?;
        let (track, params) = (track.id, track.codec_params.clone());
        let rate = params.sample_rate.filter(|&r| r > 0).ok_or_else(|| "no sample rate".to_owned())?;
        let seconds = params.n_frames.map(|n| n as f64 / rate as f64);
        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(|e| format!("no decoder ({e})"))?;
        Ok(Reader { format, decoder, track, rate, seconds, tags, samples: None })
    }

    /// Goes to `seconds` (to the packet before it).
    fn seek(&mut self, seconds: f64) -> Result<(), String> {
        let to = SeekTo::Time { time: Time::from(seconds.max(0.0)), track_id: Some(self.track) };
        self.format.seek(SeekMode::Coarse, to).map_err(|e| e.to_string())?;
        self.decoder.reset();
        Ok(())
    }

    /// The next packet's frames, interleaved stereo at the file's rate, to
    /// `out`; `false` at the end (or after too many broken packets).
    fn next(&mut self, out: &mut Vec<[f32; 2]>) -> bool {
        let mut broken = 0;
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(Error::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(_) => return false,
            };
            if packet.track_id() != self.track {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                Err(Error::DecodeError(_) | Error::IoError(_)) if broken < 50 => {
                    broken += 1;
                    continue;
                }
                Err(_) => return false,
            };
            let spec = *decoded.spec();
            let channels = spec.channels.count().max(1);
            let need = decoded.capacity() as u64;
            if self.samples.as_ref().is_none_or(|s| (s.capacity() as u64) < need * channels as u64) {
                self.samples = Some(SampleBuffer::new(need, spec));
            }
            let Some(buf) = self.samples.as_mut() else { return false };
            buf.copy_interleaved_ref(decoded);
            for f in buf.samples().chunks_exact(channels) {
                out.push(if channels == 1 { [f[0], f[0]] } else { [f[0], f[1]] });
            }
            return true;
        }
    }
}

/// Changes a stream's rate to 48 kHz (Catmull-Rom between the four frames
/// around each new one).
#[derive(Debug, Clone)]
pub struct Resampler {
    /// Input frames a 48 kHz frame moves on.
    step: f64,
    buf: Vec<[f32; 2]>,
    /// The next output's place in `buf` (at least 1: one frame before it is kept).
    pos: f64,
}

impl Resampler {
    pub fn new(from: u32) -> Resampler {
        Resampler { step: from as f64 / RATE as f64, buf: vec![[0.0; 2]], pos: 1.0 }
    }

    pub fn push(&mut self, input: &[[f32; 2]], out: &mut VecDeque<[f32; 2]>) {
        if self.step == 1.0 {
            out.extend(input.iter().copied());
            return;
        }
        self.buf.extend_from_slice(input);
        while self.pos + 2.0 < self.buf.len() as f64 {
            let i = self.pos as usize;
            let t = (self.pos - i as f64) as f32;
            let p = [self.buf[i - 1], self.buf[i], self.buf[i + 1], self.buf[i + 2]];
            let mut frame = [0.0; 2];
            for (ch, v) in frame.iter_mut().enumerate() {
                let (a, b, c, d) = (p[0][ch], p[1][ch], p[2][ch], p[3][ch]);
                *v = b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a)));
            }
            out.push_back(frame);
            self.pos += self.step;
        }
        let keep_from = (self.pos as usize).saturating_sub(1);
        if keep_from > 0 {
            self.buf.drain(..keep_from);
            self.pos -= keep_from as f64;
        }
    }

    /// The last frames, after the input ended.
    pub fn finish(&mut self, out: &mut VecDeque<[f32; 2]>) {
        if self.step != 1.0 {
            self.push(&[[0.0; 2]; 2], out);
        }
    }
}

/// A file played: its frames at 48 kHz, decoded ahead into a queue.
pub struct Source {
    reader: Reader,
    resampler: Resampler,
    queue: VecDeque<[f32; 2]>,
    scratch: Vec<[f32; 2]>,
    ended: bool,
}

impl Source {
    /// Opens `path` and goes to `start` seconds into it.
    pub fn open(path: &Path, start: f64) -> Result<Source, String> {
        let mut reader = Reader::open(path)?;
        if start > 0.5 && reader.seek(start).is_err() {
            // A file that cannot seek plays from its start.
            reader = Reader::open(path)?;
        }
        let resampler = Resampler::new(reader.rate);
        Ok(Source { reader, resampler, queue: VecDeque::new(), scratch: Vec::new(), ended: false })
    }

    pub fn tags(&self) -> &Tags {
        &self.reader.tags
    }

    /// Its length when the container says.
    pub fn seconds(&self) -> Option<f64> {
        self.reader.seconds
    }

    /// Decodes until `frames` wait in the queue, or the file ended.
    pub fn fill(&mut self, frames: usize) {
        while !self.ended && self.queue.len() < frames {
            self.scratch.clear();
            if self.reader.next(&mut self.scratch) {
                self.resampler.push(&self.scratch, &mut self.queue);
            } else {
                self.resampler.finish(&mut self.queue);
                self.ended = true;
            }
        }
    }

    /// The frames left, once the file's end is in the queue.
    pub fn remaining(&self) -> Option<usize> {
        self.ended.then_some(self.queue.len())
    }

    /// Whether nothing is left.
    pub fn done(&self) -> bool {
        self.ended && self.queue.is_empty()
    }

    pub fn pop(&mut self) -> Option<[f32; 2]> {
        self.queue.pop_front()
    }
}

/// The whole of a short sound in memory (`ext` its kind: `ogg`, `wav`, ...) as 48 kHz stereo
/// frames; at most `most` frames are kept.
pub fn decode_all(bytes: Vec<u8>, ext: &str, most: usize) -> Result<Vec<[f32; 2]>, String> {
    let mut reader = Reader::from_source(Box::new(std::io::Cursor::new(bytes)), Some(ext))?;
    let mut resampler = Resampler::new(reader.rate);
    let (mut queue, mut scratch) = (VecDeque::new(), Vec::new());
    while queue.len() < most {
        scratch.clear();
        if !reader.next(&mut scratch) {
            resampler.finish(&mut queue);
            break;
        }
        resampler.push(&scratch, &mut queue);
    }
    queue.truncate(most);
    if queue.is_empty() {
        return Err("no sound in it".to_owned());
    }
    Ok(queue.into())
}

/// A file's loudness and length.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measured {
    pub lufs: f32,
    pub seconds: f64,
    /// Its ReplayGain track gain, if tagged.
    pub replaygain: Option<f32>,
}

/// Decodes all of `path` and measures it; `pause` is called every second
/// of audio (to give the processor back) and stops it by answering `false`.
pub fn measure(path: &Path, mut pause: impl FnMut() -> bool) -> Result<Measured, String> {
    let mut reader = Reader::open(path)?;
    let mut meter = Meter::new(reader.rate);
    let mut frames = Vec::new();
    let mut since = 0u64;
    loop {
        frames.clear();
        if !reader.next(&mut frames) {
            break;
        }
        for f in &frames {
            meter.push(f[0], f[1]);
        }
        since += frames.len() as u64;
        if since >= reader.rate as u64 {
            since = 0;
            if !pause() {
                return Err("stopped".to_owned());
            }
        }
    }
    let seconds = meter.frames() as f64 / reader.rate as f64;
    Ok(Measured { lufs: meter.integrated(), seconds, replaygain: reader.tags.replaygain })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn the_same_rate_passes_unchanged() {
        let mut r = Resampler::new(48_000);
        let mut out = VecDeque::new();
        r.push(&[[0.1, 0.2], [0.3, 0.4]], &mut out);
        assert_eq!(out.into_iter().collect::<Vec<_>>(), [[0.1, 0.2], [0.3, 0.4]]);
    }

    /// 44.1 kHz in: as many frames out as the rates say, and a sine stays
    /// that sine.
    #[test]
    fn a_cd_rate_sine_comes_out_at_48_khz() {
        let mut r = Resampler::new(44_100);
        let mut out = VecDeque::new();
        let freq = 440.0f64;
        let input: Vec<[f32; 2]> = (0..44_100)
            .map(|i| {
                let x = (std::f64::consts::TAU * freq * i as f64 / 44_100.0).sin() as f32;
                [x, -x]
            })
            .collect();
        // In uneven pieces, as packets come.
        for piece in input.chunks(1152) {
            r.push(piece, &mut out);
        }
        r.finish(&mut out);
        assert!((out.len() as i64 - 48_000).abs() <= 3, "{}", out.len());
        // Frame k at 48 kHz is input time (k - 1) * step... the first output
        // is input frame 0; compare away from the ends.
        let mut worst = 0.0f32;
        for (k, f) in out.iter().enumerate().skip(100).take(47_000) {
            let want = (std::f64::consts::TAU * freq * k as f64 / 48_000.0).sin() as f32;
            worst = worst.max((f[0] - want).abs()).max((f[1] + want).abs());
        }
        assert!(worst < 2e-3, "worst error {worst}");
    }

    #[test]
    fn the_screen_line_prefers_artist_and_title() {
        let mut t = Tags::default();
        assert_eq!(t.line("file"), "file");
        t.title = Some("Song".into());
        assert_eq!(t.line("file"), "Song");
        t.artist = Some("Band".into());
        assert_eq!(t.line("file"), "Band - Song");
    }

    /// A WAV file written here plays back at 48 kHz from where it was asked
    /// to start, and measures as it was made.
    #[test]
    fn a_wav_file_plays_seeks_and_measures() {
        let s = crate::scratch::Scratch::new("wav");
        let path = s.0.join("tone.wav");
        write_wav(&path, 44_100, 3.0, 0.5);
        let mut src = Source::open(&path, 0.0).unwrap();
        src.fill(usize::MAX);
        let all = src.remaining().unwrap();
        assert!((all as i64 - 144_000).abs() < 10, "{all}");
        let mut later = Source::open(&path, 2.0).unwrap();
        later.fill(usize::MAX);
        let rest = later.remaining().unwrap();
        assert!((rest as i64 - 48_000).abs() < 2_000, "{rest}");
        let m = measure(&path, || true).unwrap();
        assert!((m.seconds - 3.0).abs() < 1e-3);
        // A 0.5 sine on both sides: 20*log10(0.5) = -6.02 LUFS.
        assert!((m.lufs + 6.02).abs() < 0.1, "{}", m.lufs);
        assert_eq!(m.replaygain, None);
    }

    pub(crate) fn write_wav(path: &Path, rate: u32, seconds: f32, amp: f32) {
        let n = (rate as f32 * seconds) as u32;
        let mut b = Vec::new();
        let data = n * 4;
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 4).to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data.to_le_bytes());
        for i in 0..n {
            let x = (amp * (std::f32::consts::TAU * 997.0 * i as f32 / rate as f32).sin() * 32767.0) as i16;
            b.extend_from_slice(&x.to_le_bytes());
            b.extend_from_slice(&x.to_le_bytes());
        }
        std::fs::write(path, b).unwrap();
    }
}
