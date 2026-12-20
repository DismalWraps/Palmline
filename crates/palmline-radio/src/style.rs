//! How the spoken DJ says a line: a speaking style for each kind of line and
//! time of day, given to Piper when the line is made (`crate::speech`).
//!
//! - **Mood** ([`Mood`]): what time of day a line is made for. A song's
//!   lines are made in several moods (its intros bright, plain and calm, its
//!   back-announces plain and calm), the plain idents mostly plain with some
//!   bright and some calm ones, the idents of a time of day in that time's
//!   mood. The mixer then takes the lines whose mood suits the hour
//!   ([`Mood::fits`]): bright in the morning, calm late at night.
//! - **Preset** ([`Preset`]): Piper's speaking settings (`--length_scale`,
//!   `--noise_scale`, `--noise_w`, `--sentence_silence`), which Piper
//!   2023.11.14-2 takes on its command line only, not per line: one Piper
//!   a preset (a few at most). Idents fast and lively, intros upbeat,
//!   back-announces relaxed, calm lines slower and softer.
//! - **Spread**: a small change of pace and pitch of each line's own (up to
//!   3 % either way, from its text), so that no two lines sound alike: the
//!   line's file is written with its rate that much off, and the mixer's
//!   resampler plays it that much faster or slower.
//!
//! - **Emotions** ([`Emotions`]): a voice of several speakers that are
//!   emotions (Piper's `de_DE-thorsten_emotional-medium`: amused, neutral,
//!   sleepy, surprised, whisper, ...) gets a speaker per line, which Piper
//!   takes per line: bright lines amused or surprised, some plain intros and
//!   idents amused, calm lines now and then sleepy or whispered (in a preset
//!   of their own, [`Preset::Hushed`], as those speakers are slow by
//!   themselves), the rest neutral.
//!
//! A line's [`Style`] is part of its key in the cache: a changed style makes
//! a new line.

use crate::lines::{Daypart, Kind};

/// What time of day a line is made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mood {
    Bright,
    Plain,
    Calm,
}

impl Mood {
    /// The mood of a time of day's own lines.
    pub fn of_daypart(d: Daypart) -> Mood {
        match d {
            Daypart::Morning => Mood::Bright,
            Daypart::Afternoon | Daypart::Evening => Mood::Plain,
            Daypart::Night => Mood::Calm,
        }
    }

    /// Whether a line of this mood suits `d`: bright or plain by day, plain
    /// or calm in the evening, calm at night.
    pub fn fits(self, d: Daypart) -> bool {
        match d {
            Daypart::Morning | Daypart::Afternoon => self != Mood::Calm,
            Daypart::Evening => self != Mood::Bright,
            Daypart::Night => self == Mood::Calm,
        }
    }

    /// The mood of a song's `k`-th line of `kind` (0 first): intros bright,
    /// plain, calm; back-announces plain, calm; then round again.
    pub fn of_song_line(kind: Kind, k: usize) -> Mood {
        match kind {
            Kind::Intro => [Mood::Bright, Mood::Plain, Mood::Calm][k % 3],
            _ => [Mood::Plain, Mood::Calm][k % 2],
        }
    }

    /// The mood of the `k`-th plain ident: plain, bright, plain, calm, ...
    pub fn of_ident(k: usize) -> Mood {
        [Mood::Plain, Mood::Bright, Mood::Plain, Mood::Calm][k % 4]
    }
}

/// Piper's speaking settings, one Piper each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Preset {
    /// Fast and lively: idents, bright intros.
    Lively,
    /// Energetic: intros.
    Upbeat,
    /// Easy: back-announces.
    Relaxed,
    /// Slower and softer: late at night.
    Calm,
    /// A sleepy or whispering speaker of an emotional voice: those are slow
    /// by themselves, so faster settings.
    Hushed,
}

/// What Piper is given on its command line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prosody {
    /// `--length_scale`: above 1 slower.
    pub length: f32,
    /// `--noise_scale`: how much the voice varies.
    pub noise: f32,
    /// `--noise_w`: how much the sounds' lengths vary.
    pub noise_w: f32,
    /// `--sentence_silence`: seconds of pause after each sentence.
    pub silence: f32,
}

impl Preset {
    pub const ALL: [Preset; 5] = [Preset::Lively, Preset::Upbeat, Preset::Relaxed, Preset::Calm, Preset::Hushed];

    /// The preset of a line of `kind` in `mood`.
    pub fn for_line(kind: Kind, mood: Mood) -> Preset {
        match (kind, mood) {
            (_, Mood::Calm) => Preset::Calm,
            (Kind::Ident, _) | (Kind::Intro, Mood::Bright) => Preset::Lively,
            (Kind::Intro, _) | (Kind::Back, Mood::Bright) => Preset::Upbeat,
            (Kind::Back, Mood::Plain) => Preset::Relaxed,
        }
    }

    pub fn prosody(self) -> Prosody {
        let p = |length, noise, noise_w, silence| Prosody { length, noise, noise_w, silence };
        match self {
            Preset::Lively => p(0.84, 0.78, 1.0, 0.08),
            Preset::Upbeat => p(0.90, 0.72, 0.9, 0.12),
            Preset::Relaxed => p(0.98, 0.667, 0.8, 0.2),
            Preset::Calm => p(1.10, 0.55, 0.65, 0.32),
            Preset::Hushed => p(0.80, 0.6, 0.7, 0.25),
        }
    }

    /// Piper's command line arguments for this preset.
    pub fn args(self) -> Vec<String> {
        let p = self.prosody();
        [("--length_scale", p.length), ("--noise_scale", p.noise), ("--noise_w", p.noise_w), ("--sentence_silence", p.silence)]
            .into_iter()
            .flat_map(|(name, v)| [name.to_owned(), format!("{v:.3}")])
            .collect()
    }

    pub fn name(self) -> &'static str {
        match self {
            Preset::Lively => "lively",
            Preset::Upbeat => "upbeat",
            Preset::Relaxed => "relaxed",
            Preset::Calm => "calm",
            Preset::Hushed => "hushed",
        }
    }
}

/// The most a line's pace and pitch are changed, in thousandths.
pub const SPREAD_MOST: i32 = 30;

/// How one line is spoken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Style {
    pub preset: Preset,
    /// The voice's speaker for a voice of several; none: its default.
    pub speaker: Option<u32>,
    /// Its own change of pace and pitch, in thousandths (`-SPREAD_MOST..=SPREAD_MOST`).
    pub spread: i32,
}

impl Style {
    /// The style of a line of `kind` in `mood`, its spread from `seed` (a
    /// number of the line's own).
    pub fn of(kind: Kind, mood: Mood, seed: u64) -> Style {
        Style { preset: Preset::for_line(kind, mood), speaker: None, spread: spread_of(seed) }
    }

    /// What tells it apart in a line's key: the preset's settings
    /// themselves, so that changed settings make new lines.
    pub fn tag(&self) -> String {
        let p = self.preset.prosody();
        let speaker = self.speaker.map_or("-".to_owned(), |s| s.to_string());
        format!("{}:{:.3}:{:.3}:{:.3}:{:.3}/{speaker}/{}", self.preset.name(), p.length, p.noise, p.noise_w, p.silence, self.spread)
    }

    /// This style with a speaker of an emotional voice (`seed`: the line's
    /// own number, as for [`Style::of`]).
    pub fn with_emotions(self, e: &Emotions, kind: Kind, mood: Mood, seed: u64) -> Style {
        let (speaker, hushed) = e.speaker(kind, mood, seed);
        Style { speaker: Some(speaker), preset: if hushed { Preset::Hushed } else { self.preset }, ..self }
    }

    /// The rate the line's file is written with, for Piper's `rate`.
    pub fn rate(&self, rate: u32) -> u32 {
        let factor = 1.0 + self.spread.clamp(-SPREAD_MOST, SPREAD_MOST) as f64 / 1000.0;
        ((rate as f64 * factor).round() as u32).max(1)
    }
}

/// The speakers of a voice whose speakers are emotions, by their ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Emotions {
    pub neutral: u32,
    pub amused: Option<u32>,
    pub surprised: Option<u32>,
    pub sleepy: Option<u32>,
    pub whisper: Option<u32>,
}

impl Emotions {
    /// From a voice's speakers (name and id, its `speaker_id_map`): one
    /// named `neutral` and at least one of the others; else none.
    pub fn from_speakers(speakers: &[(String, u32)]) -> Option<Emotions> {
        let id = |name: &str| speakers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, i)| *i);
        let e = Emotions { neutral: id("neutral")?, amused: id("amused"), surprised: id("surprised"), sleepy: id("sleepy"), whisper: id("whisper") };
        [e.amused, e.surprised, e.sleepy, e.whisper].iter().any(Option::is_some).then_some(e)
    }

    /// The speaker of a line of `kind` in `mood`, and whether it is a
    /// hushed one (sleepy, whisper). Bright lines amused or surprised; plain
    /// intros and idents one in three amused, back-announces neutral; calm
    /// lines one in four whispered, one in four sleepy, the rest neutral.
    pub fn speaker(&self, kind: Kind, mood: Mood, seed: u64) -> (u32, bool) {
        let pick = mix(seed, 2) % 12;
        let or_neutral = |s: Option<u32>| (s.unwrap_or(self.neutral), false);
        match mood {
            Mood::Bright if pick.is_multiple_of(2) => or_neutral(self.amused.or(self.surprised)),
            Mood::Bright => or_neutral(self.surprised.or(self.amused)),
            Mood::Plain if kind != Kind::Back && pick.is_multiple_of(3) => or_neutral(self.amused),
            Mood::Calm if pick.is_multiple_of(4) && self.whisper.is_some() => (self.whisper.unwrap_or(self.neutral), true),
            Mood::Calm if pick % 4 == 1 && self.sleepy.is_some() => (self.sleepy.unwrap_or(self.neutral), true),
            _ => (self.neutral, false),
        }
    }
}

/// A line's spread from a number of its own: -30 to 30 thousandths in steps of 5.
pub fn spread_of(seed: u64) -> i32 {
    ((mix(seed, 1) % 13) as i32 - 6) * 5
}

/// A line's number stirred (SplitMix64's finish) with `salt`, so that the
/// spread and the speaker do not follow each other, nor the last letters of
/// the text.
fn mix(seed: u64, salt: u64) -> u64 {
    let mut z = seed ^ salt.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Idents faster and livelier than intros, intros than back-announces,
    /// calm lines the slowest and the least varied; each preset's settings
    /// within what Piper's voices are made for.
    #[test]
    fn the_presets_go_from_lively_to_calm() {
        let p = |k, m| Preset::for_line(k, m).prosody();
        assert!(p(Kind::Ident, Mood::Plain).length < p(Kind::Intro, Mood::Plain).length);
        assert!(p(Kind::Intro, Mood::Plain).length < p(Kind::Back, Mood::Plain).length);
        assert!(p(Kind::Back, Mood::Plain).length < p(Kind::Back, Mood::Calm).length);
        assert!(p(Kind::Ident, Mood::Plain).noise > p(Kind::Back, Mood::Calm).noise);
        assert!(p(Kind::Intro, Mood::Bright).length <= p(Kind::Intro, Mood::Plain).length, "bright is no slower");
        for preset in Preset::ALL {
            let s = preset.prosody();
            assert!((0.7..=1.3).contains(&s.length) && (0.4..=1.0).contains(&s.noise), "{preset:?}");
            assert!((0.5..=1.1).contains(&s.noise_w) && (0.0..=0.5).contains(&s.silence), "{preset:?}");
            let args = preset.args();
            assert_eq!(args.len(), 8);
            assert_eq!(args[0], "--length_scale");
            assert!(args[1].parse::<f32>().is_ok() && !args[1].contains(','), "{}", args[1]);
        }
    }

    /// Bright by day, calm at night; each time of day has lines of a song that suit it.
    #[test]
    fn the_moods_suit_the_times_of_day() {
        for d in Daypart::ALL {
            assert!(Mood::of_daypart(d).fits(d), "{d:?}");
            let intros = (0..3).map(|k| Mood::of_song_line(Kind::Intro, k));
            assert!(intros.clone().any(|m| m.fits(d)), "{d:?}: an intro");
            assert!((0..2).map(|k| Mood::of_song_line(Kind::Back, k)).any(|m| m.fits(d)), "{d:?}: a back-announce");
            assert!((0..4).map(Mood::of_ident).any(|m| m.fits(d)), "{d:?}: an ident");
        }
        assert!(!Mood::Bright.fits(Daypart::Night) && !Mood::Plain.fits(Daypart::Night));
        assert!(!Mood::Calm.fits(Daypart::Morning));
        assert_eq!(Mood::of_song_line(Kind::Intro, 3), Mood::Bright, "round again");
    }

    /// The spread stays within 3 % and is spread over its range; the rate
    /// follows it; the tag changes with every part of the style.
    #[test]
    fn each_line_has_its_own_spread_and_tag() {
        let spreads: Vec<i32> = (0..200u64).map(|i| spread_of(crate::speech::seed_of(&format!("line {i}")))).collect();
        assert!(spreads.iter().all(|s| s.abs() <= SPREAD_MOST && s % 5 == 0));
        let mut kinds = spreads.clone();
        kinds.sort();
        kinds.dedup();
        assert!(kinds.len() >= 10, "{kinds:?}");
        let s = Style { preset: Preset::Upbeat, speaker: None, spread: 30 };
        assert_eq!(s.rate(22_050), 22_712);
        assert_eq!(Style { spread: -30, ..s }.rate(22_050), 21_389);
        assert_eq!(Style { spread: 0, ..s }.rate(22_050), 22_050);
        let tags = [s, Style { spread: 25, ..s }, Style { preset: Preset::Calm, ..s }, Style { speaker: Some(4), ..s }].map(|x| x.tag());
        for (i, a) in tags.iter().enumerate() {
            assert!(tags.iter().skip(i + 1).all(|b| b != a), "{tags:?}");
        }
        assert_eq!(Style::of(Kind::Ident, Mood::Plain, 0).preset, Preset::Lively);
        assert_eq!(Style::of(Kind::Back, Mood::Plain, 0).preset, Preset::Relaxed);
    }

    fn thorsten_emotional() -> Vec<(String, u32)> {
        ["amused", "angry", "disgusted", "drunk", "neutral", "sleepy", "surprised", "whisper"].iter().enumerate().map(|(i, n)| (n.to_string(), i as u32)).collect()
    }

    /// An emotional voice is known by its speakers' names; others are not.
    #[test]
    fn emotional_voices_are_known_by_their_speakers() {
        let e = Emotions::from_speakers(&thorsten_emotional()).unwrap();
        assert_eq!(e, Emotions { neutral: 4, amused: Some(0), surprised: Some(6), sleepy: Some(5), whisper: Some(7) });
        assert_eq!(Emotions::from_speakers(&[]), None, "one speaker");
        let many: Vec<(String, u32)> = (0..20).map(|i| (format!("p{i}"), i)).collect();
        assert_eq!(Emotions::from_speakers(&many), None, "many people, no emotions");
        assert_eq!(Emotions::from_speakers(&[("neutral".into(), 0)]), None, "neutral alone");
    }

    /// Hype lines amused or surprised, late-night ones now and then sleepy or
    /// whispered (in the hushed preset), back-announces by day neutral; each
    /// kind of speaker is used.
    #[test]
    fn the_emotions_follow_the_line() {
        let e = Emotions::from_speakers(&thorsten_emotional()).unwrap();
        let seeds: Vec<u64> = (0..300u64).map(|i| crate::speech::seed_of(&format!("line {i}"))).collect();
        let speakers = |kind, mood| seeds.iter().map(|&s| e.speaker(kind, mood, s)).collect::<Vec<_>>();
        let bright = speakers(Kind::Intro, Mood::Bright);
        assert!(bright.iter().all(|&(s, h)| (s == 0 || s == 6) && !h));
        assert!(bright.iter().any(|&(s, _)| s == 0) && bright.iter().any(|&(s, _)| s == 6));
        assert!(speakers(Kind::Back, Mood::Plain).iter().all(|&(s, h)| s == 4 && !h));
        let plain = speakers(Kind::Intro, Mood::Plain);
        let amused = plain.iter().filter(|&&(s, _)| s == 0).count();
        assert!(amused > 60 && amused < 140, "{amused} of 300 amused");
        let calm = speakers(Kind::Back, Mood::Calm);
        for (id, what) in [(7, "whispered"), (5, "sleepy"), (4, "neutral")] {
            let n = calm.iter().filter(|&&(s, _)| s == id).count();
            assert!(n > 40, "{n} of 300 {what}");
        }
        assert!(calm.iter().all(|&(s, h)| h == (s == 5 || s == 7)));
        let st = Style::of(Kind::Back, Mood::Calm, seeds[0]).with_emotions(&e, Kind::Back, Mood::Calm, seeds[0]);
        assert_eq!(st.preset == Preset::Hushed, st.speaker == Some(5) || st.speaker == Some(7));
        // A voice without sleepy or whisper keeps its calm lines neutral.
        let few = Emotions { sleepy: None, whisper: None, ..e };
        assert!(seeds.iter().all(|&s| few.speaker(Kind::Back, Mood::Calm, s) == (4, false)));
    }
}
