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
                // A WAV file's INFO text ends in NULs.
                let t = t.trim_matches(|c: char| c == '\0' || c.is_whitespace());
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

/// Below this (-45 dBFS, as `ffmpeg silencedetect=n=-45dB` takes it) a
/// frame counts as silence at a song's start and end.
pub const SILENT: f32 = 0.005_623_4;
/// Silence at a song's start or end counts from this long (0.3 s): a
/// shorter one is part of the music and stays.
pub const SILENT_RUN: usize = RATE as usize * 3 / 10;
/// Kept of a silence taken off: before the first sound (50 ms, so its
/// attack is whole) and after the last (100 ms, its decay).
pub const HEAD_MARGIN: usize = RATE as usize / 20;
pub const TAIL_MARGIN: usize = RATE as usize / 10;
/// The most taken off a song's start, and off its end (silence or a quiet
/// outro), in frames.
pub const MOST_HEAD: usize = RATE as usize * 10;
pub const MOST_TAIL: usize = RATE as usize * 30;
/// A quiet outro: the song's end at least this far under its own level
/// (the median of its quarter seconds) for at least [`QUIET_RUN`] up to its
/// end. Of it the first [`QUIET_KEEP`] is kept, for the crossfade to run over.
pub const QUIET_DB: f32 = 12.0;
pub const QUIET_RUN: usize = RATE as usize * 4;
pub const QUIET_KEEP: usize = (crate::gain::CROSSFADE * RATE as f32) as usize;
/// The level windows: a quarter second; the song's own level is known
/// from this many windows of sound on (20 s).
const WINDOW: usize = RATE as usize / 4;
const BODY_WINDOWS: usize = 80;
/// Quieter than this (-60 dBFS RMS) a window is not counted for the song's own level.
const BODY_FLOOR: f32 = 1e-6;

fn audible(f: &[f32; 2]) -> bool {
    f[0].abs() >= SILENT || f[1].abs() >= SILENT
}

fn power(f: &[f32; 2]) -> f32 {
    0.5 * (f[0] * f[0] + f[1] * f[1])
}

/// What is taken off a song's end, in frames, and why.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tail {
    /// The silence after its last sound (under [`SILENT`]), its margin kept.
    pub silent: usize,
    /// A quiet outro (under the song's level by [`QUIET_DB`]) less [`QUIET_KEEP`].
    pub quiet: usize,
}

impl Tail {
    /// The frames at the end not counted as the song's audible part.
    pub fn frames(&self) -> usize {
        self.silent.max(self.quiet)
    }
}

/// The silence before the first sound of `frames` (at most `most` frames
/// looked at), less [`HEAD_MARGIN`]: the frames to take off. None when the
/// silence is shorter than [`SILENT_RUN`] or nothing in `frames` is
/// audible (a file of silence is left as it is).
pub fn silent_head<'a>(frames: impl IntoIterator<Item = &'a [f32; 2]>, most: usize) -> usize {
    let mut n = 0;
    for f in frames.into_iter().take(most) {
        if audible(f) {
            return if n >= SILENT_RUN { n - HEAD_MARGIN } else { 0 };
        }
        n += 1;
    }
    // Silence as far as it was looked: all of it when there is more after.
    if n == most && n >= SILENT_RUN { n } else { 0 }
}

/// The end of a song: `end` its last frames (the last [`MOST_TAIL`] are
/// looked at; one more before them says whether its silence goes on), `body` the mean power of the song's own level (none: not
/// known, no quiet outro is looked for).
pub fn tail_of(end: &[[f32; 2]], body: Option<f32>) -> Tail {
    let most = MOST_TAIL.min(end.len());
    let last = &end[end.len() - most..];
    let silent_run = last.iter().rev().position(audible);
    let silent = match silent_run {
        // Nothing audible at all: a file of silence is left as it is.
        None if most == end.len() => 0,
        None => most,
        Some(n) if n >= SILENT_RUN => n - TAIL_MARGIN,
        Some(_) => 0,
    };
    let quiet = body.map_or(0, |body| {
        let under = body * 10f32.powf(-QUIET_DB / 10.0);
        let quiet_run = last.rchunks(WINDOW).take_while(|w| w.iter().map(power).sum::<f32>() / (w.len() as f32) < under).map(<[_]>::len).sum::<usize>();
        if quiet_run >= QUIET_RUN && silent_run.is_some() { quiet_run - QUIET_KEEP } else { 0 }
    });
    Tail { silent, quiet }
}

/// The song's own level from the mean power of its quarter seconds: their
/// median, of those louder than [`BODY_FLOOR`]; none from fewer than
/// [`BODY_WINDOWS`].
pub fn body_level(windows: &[f32]) -> Option<f32> {
    let mut sound: Vec<f32> = windows.iter().copied().filter(|&p| p > BODY_FLOOR).collect();
    if sound.len() < BODY_WINDOWS {
        return None;
    }
    let mid = sound.len() / 2;
    let (_, m, _) = sound.select_nth_unstable_by(mid, f32::total_cmp);
    Some(*m)
}

/// A file played: its frames at 48 kHz, decoded ahead into a queue.
pub struct Source {
    reader: Reader,
    resampler: Resampler,
    queue: VecDeque<[f32; 2]>,
    scratch: Vec<[f32; 2]>,
    ended: bool,
    /// What is taken off its end, once the end is in the queue.
    tail: Tail,
    /// The frames taken off its start.
    head: usize,
    /// The mean power of each quarter second decoded, and of the one being decoded.
    windows: Vec<f32>,
    window: (f32, usize),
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
        Ok(Source {
            reader,
            resampler,
            queue: VecDeque::new(),
            scratch: Vec::new(),
            ended: false,
            tail: Tail::default(),
            head: 0,
            windows: Vec::new(),
            window: (0.0, 0),
        })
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
            let before = self.queue.len();
            let more = self.reader.next(&mut self.scratch);
            if more {
                self.resampler.push(&self.scratch, &mut self.queue);
            } else {
                self.resampler.finish(&mut self.queue);
            }
            // The song's level, a quarter second at a time, on what is decoded anyway.
            for f in self.queue.range(before..) {
                self.window.0 += power(f);
                self.window.1 += 1;
                if self.window.1 == WINDOW {
                    self.windows.push(self.window.0 / WINDOW as f32);
                    self.window = (0.0, 0);
                }
            }
            if !more {
                self.ended = true;
                // Its end, measured once: the silence after its last sound, or a quiet outro.
                let n = self.queue.len();
                let all = self.queue.make_contiguous();
                // One frame more than looked at: whether the silence goes on before it.
                self.tail = tail_of(&all[n - (MOST_TAIL + 1).min(n)..], body_level(&self.windows));
            }
        }
    }

    /// The frames decoded and not played yet.
    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    /// The frames left, once the file's end is in the queue.
    pub fn remaining(&self) -> Option<usize> {
        self.ended.then_some(self.queue.len())
    }

    /// The frames left before the silence at its end, once the end is in the queue.
    pub fn audible_left(&self) -> Option<usize> {
        self.remaining().map(|r| r.saturating_sub(self.tail.frames()))
    }

    /// What is taken off its end, once the end is in the queue.
    pub fn tail(&self) -> Option<Tail> {
        self.ended.then_some(self.tail)
    }

    /// The frames taken off its start.
    pub fn head(&self) -> usize {
        self.head
    }

    /// Takes the silence at its start off (up to `most` frames, [`silent_head`]):
    /// how many frames went.
    pub fn skip_head(&mut self, most: usize) -> usize {
        self.fill(most + 1);
        let silent = silent_head(&self.queue, most);
        // A file that is silence all through is left as it is.
        if silent >= self.queue.len() {
            return 0;
        }
        self.queue.drain(..silent);
        self.head += silent;
        silent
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

/// A file's tags, without decoding any of its sound.
pub fn tags(path: &Path) -> Result<Tags, String> {
    Reader::open(path).map(|r| r.tags)
}

/// The first `seconds` of `path` as one channel (the mean of the first two)
/// at the file's own rate, which is returned with it; `pause` as in [`measure`].
pub fn head_mono(path: &Path, seconds: f32, mut pause: impl FnMut() -> bool) -> Result<(u32, Vec<f32>), String> {
    let mut reader = Reader::open(path)?;
    let most = (reader.rate as f32 * seconds.max(0.0)) as usize;
    let mut out = Vec::with_capacity(most);
    let mut frames = Vec::new();
    let mut since = 0usize;
    while out.len() < most {
        frames.clear();
        if !reader.next(&mut frames) {
            break;
        }
        out.extend(frames.iter().map(|f| 0.5 * (f[0] + f[1])));
        since += frames.len();
        if since >= reader.rate as usize {
            since = 0;
            if !pause() {
                return Err("stopped".to_owned());
            }
        }
    }
    out.truncate(most);
    Ok((reader.rate, out))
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

    fn tone(n: usize, amp: f32) -> Vec<f32> {
        (0..n).map(|i| amp * (i as f32 * 0.05 + 0.2).sin()).collect()
    }

    /// Opens `samples` (48 kHz mono) as a song from its start, its head taken
    /// off and all of it decoded: the frames taken off its start, its audible
    /// frames after that and what was taken off its end.
    fn ends(tag: &str, samples: &[f32]) -> (usize, usize, Tail) {
        let s = crate::scratch::Scratch::new(tag);
        let path = s.0.join("song.wav");
        write_wav_mono(&path, 48_000, samples, None);
        let mut src = Source::open(&path, 0.0).unwrap();
        let head = src.skip_head(MOST_HEAD);
        src.fill(usize::MAX);
        (head, src.audible_left().unwrap(), src.tail().unwrap())
    }

    /// The silence before a song's first sound and after its last is found
    /// (what is under [`SILENT`], -45 dBFS, counts as silence), its margins
    /// kept; the hiss of a quiet tail under -45 dBFS is silence too.
    #[test]
    fn the_silence_at_a_songs_start_and_end_is_found() {
        let mut x = vec![0.0f32; 48_000];
        x.extend(tone(96_000, 0.3));
        x.extend(vec![0.004f32; 72_000]);
        let (head, audible, tail) = ends("trim", &x);
        assert_eq!(head, 48_000 - HEAD_MARGIN);
        assert!(tail.quiet == 0 && tail.silent.abs_diff(72_000 - TAIL_MARGIN) <= 10, "{tail:?}");
        assert!((HEAD_MARGIN + 95_990 + TAIL_MARGIN..=HEAD_MARGIN + 96_000 + TAIL_MARGIN).contains(&audible), "{audible}");
        // Longer silences than the most taken off: that much goes.
        let mut y = vec![0.0f32; MOST_HEAD + 48_000];
        y.extend(tone(48_000, 0.3));
        y.extend(vec![0.0f32; MOST_TAIL + 48_000]);
        let (head, audible, _) = ends("trim-long", &y);
        assert_eq!(head, MOST_HEAD);
        assert_eq!(audible, 48_000 + 48_000 + 48_000);
    }

    /// A fade-in out of silence is not silence: the head stops at the first
    /// frame over the threshold (less the margin), and a quiet intro over it
    /// stays whole.
    #[test]
    fn a_fade_in_is_not_cut() {
        let mut x = vec![0.0f32; 48_000];
        // Two seconds up from nothing, then a quiet intro (-30 dBFS), then the song.
        x.extend(tone(96_000, 0.3).iter().enumerate().map(|(i, v)| v * i as f32 / 96_000.0));
        x.extend(tone(5 * 48_000, 0.03));
        x.extend(tone(5 * 48_000, 0.3));
        // As the WAV file has it: 16 bits, read back over 32768.
        let first = x.iter().position(|v| ((v * 32767.0) as i16 as f32 / 32768.0).abs() >= SILENT).unwrap();
        let (head, audible, tail) = ends("fade-in", &x);
        assert!(first > 48_000 && first < 48_000 + 4_800, "the fade passes -45 dBFS early: {first}");
        assert!((first - HEAD_MARGIN).abs_diff(head) <= 1, "head {head}, first sound at {first}");
        assert_eq!(tail, Tail::default());
        assert_eq!(audible, x.len() - head);
    }

    /// A song ending in a silence longer than six seconds (as "Knossi -
    /// Alge" does: 6.7 s) has its audible end where the music stops.
    #[test]
    fn a_long_silent_tail_is_taken_off_whole() {
        let mut x = tone(5 * 48_000, 0.3);
        x.extend(vec![0.0f32; 48_000 * 67 / 10]);
        let (head, audible, tail) = ends("silent-tail", &x);
        assert_eq!((head, tail.quiet), (0, 0));
        assert_eq!(tail.silent, 48_000 * 67 / 10 - TAIL_MARGIN);
        assert!(audible.abs_diff(5 * 48_000 + TAIL_MARGIN) <= 2, "{audible}");
    }

    /// A file of silence only is left as it is; silences shorter than
    /// [`SILENT_RUN`] at a short file's ends are part of it.
    #[test]
    fn all_silent_and_very_short_files_stay_whole() {
        let still = vec![0.0f32; 24_000];
        assert_eq!(ends("still", &still), (0, 24_000, Tail::default()));
        let mut short = vec![0.0f32; 9_600];
        short.extend(tone(24_000, 0.3));
        short.extend(vec![0.0f32; 9_600]);
        assert_eq!(ends("short", &short), (0, short.len(), Tail::default()));
    }

    /// An outro far under the song's own level (20 dB here) up to its end is
    /// taken off but for the crossfade's length; one only 9 dB under, or
    /// shorter than [`QUIET_RUN`], stays.
    #[test]
    fn a_quiet_outro_is_left_to_the_crossfade() {
        let body = tone(30 * 48_000, 0.3);
        let with = |amp: f32, seconds: usize| {
            let mut x = body.clone();
            x.extend(tone(seconds * 48_000, amp));
            x
        };
        let (_, audible, tail) = ends("quiet-outro", &with(0.03, 10));
        assert_eq!(tail, Tail { silent: 0, quiet: 10 * 48_000 - QUIET_KEEP });
        assert_eq!(audible, 30 * 48_000 + QUIET_KEEP);
        assert_eq!(ends("quiet-short", &with(0.03, 3)).2, Tail::default());
        assert_eq!(ends("quiet-9db", &with(0.3 * 0.355, 10)).2, Tail::default());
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

    /// A 16-bit mono WAV file of `samples` at `rate`, with a title and an
    /// artist in its INFO list when given.
    pub(crate) fn write_wav_mono(path: &Path, rate: u32, samples: &[f32], tags: Option<(&str, &str)>) {
        let mut info = Vec::new();
        if let Some((title, artist)) = tags {
            info.extend_from_slice(b"INFO");
            for (id, text) in [(b"INAM", title), (b"IART", artist)] {
                let mut t = text.as_bytes().to_vec();
                t.push(0);
                if t.len() % 2 == 1 {
                    t.push(0);
                }
                info.extend_from_slice(id);
                info.extend_from_slice(&(t.len() as u32).to_le_bytes());
                info.extend_from_slice(&t);
            }
        }
        let data: Vec<u8> = samples.iter().flat_map(|x| ((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
        let list = if info.is_empty() { 0 } else { 8 + info.len() };
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&((4 + 24 + list + 8 + data.len()) as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        if !info.is_empty() {
            b.extend_from_slice(b"LIST");
            b.extend_from_slice(&(info.len() as u32).to_le_bytes());
            b.extend_from_slice(&info);
        }
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(path, b).unwrap();
    }

    /// The tags of a WAV file's INFO list are read, and its start as one channel.
    #[test]
    fn tags_and_the_start_of_a_file() {
        let s = crate::scratch::Scratch::new("wav-tags");
        let path = s.0.join("t.wav");
        let samples: Vec<f32> = (0..22_050 * 3).map(|i| if i < 22_050 { 0.0 } else { 0.5 }).collect();
        write_wav_mono(&path, 22_050, &samples, Some(("Night Drive (Remastered)", "The Testers")));
        let t = tags(&path).unwrap();
        assert_eq!((t.title.as_deref(), t.artist.as_deref()), (Some("Night Drive (Remastered)"), Some("The Testers")));
        let (rate, head) = head_mono(&path, 2.0, || true).unwrap();
        assert_eq!((rate, head.len()), (22_050, 44_100));
        assert!(head[..22_000].iter().all(|x| x.abs() < 1e-4) && (head[30_000] - 0.5).abs() < 1e-3);
        assert_eq!(head_mono(&path, 10.0, || true).unwrap().1.len(), samples.len(), "no more than there is");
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
