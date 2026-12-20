//! What a station plays when: its shuffled order, its clock, and when a DJ
//! announcement or a jingle comes.
//!
//! - [`Deck`]: every song once in a shuffled order, then a new order; the
//!   first of a new order is never the last of the old one.
//! - [`Clock`]: where a station is (which song, how far into it) at a
//!   moment. A station runs on while nobody listens: tuned in later, it is
//!   moved on by the time that passed, song by song, by the songs' lengths
//!   ([`Clock::advance`]), so the player joins it in the middle of a song.
//!   Two songs overlap by the crossfade, so each takes its length less that.
//! - [`Turns`]: after every `every` songs, one DJ announcement over the next
//!   song's start, or a jingle between the two when the station has no
//!   announcements (both kinds: they take turns).

/// A small random generator (xorshift64*), enough for shuffling.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15 | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A number below `n` (0 for `n` 0).
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next_u64() % n as u64) as usize }
    }

    /// A number in `0..1`.
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Every song of a station once, shuffled, then again in a new order. The
/// songs coming next can be decided ahead ([`Deck::upcoming`]), so that the
/// DJ's lines for them are made first.
#[derive(Debug, Clone)]
pub struct Deck {
    len: usize,
    order: Vec<usize>,
    last: Option<usize>,
    /// The songs decided ahead, the next first.
    ahead: std::collections::VecDeque<usize>,
}

impl Deck {
    pub fn new(len: usize) -> Deck {
        Deck { len, order: Vec::new(), last: None, ahead: Default::default() }
    }

    /// The next song; `None` only for a station without songs.
    pub fn next(&mut self, rng: &mut Rng) -> Option<usize> {
        match self.ahead.pop_front() {
            Some(song) => Some(song),
            None => self.draw(rng),
        }
    }

    /// The next `n` songs, decided now: [`Deck::next`] gives them in this order.
    pub fn upcoming(&mut self, n: usize, rng: &mut Rng) -> Vec<usize> {
        while self.ahead.len() < n {
            match self.draw(rng) {
                Some(song) => self.ahead.push_back(song),
                None => break,
            }
        }
        self.ahead.iter().copied().take(n).collect()
    }

    fn draw(&mut self, rng: &mut Rng) -> Option<usize> {
        if self.len == 0 {
            return None;
        }
        if self.order.is_empty() {
            self.order = (0..self.len).collect();
            // Fisher-Yates; the order is taken from the end.
            for i in (1..self.len).rev() {
                let j = rng.below(i + 1);
                self.order.swap(i, j);
            }
            if self.len > 1 && self.order.last() == self.last.as_ref() {
                let n = self.order.len();
                self.order.swap(n - 1, 0);
            }
        }
        let song = self.order.pop()?;
        self.last = Some(song);
        Some(song)
    }

    /// The songs left before a new order (those decided ahead included).
    pub fn left(&self) -> usize {
        self.order.len() + self.ahead.len()
    }
}

/// What comes between two songs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Between {
    /// The next song right away (crossfaded).
    Nothing,
    /// The next song, with an announcement over its start.
    Dj,
    /// A jingle alone, then the next song.
    Jingle,
}

/// When the DJ speaks.
#[derive(Debug, Clone)]
pub struct Turns {
    /// After this many songs; 0 never.
    every: u32,
    since: u32,
    /// With both kinds, whether a jingle comes next.
    jingle_next: bool,
    /// A turn that came while nobody heard the station, or that could not
    /// be used: the next change has it (`Some(Nothing)`: of whichever kind
    /// is next).
    owed: Option<Between>,
}

impl Turns {
    pub fn new(every: u32) -> Turns {
        Turns { every, since: 0, jingle_next: false, owed: None }
    }

    /// After this many songs from now on (0 never); the songs since the last turn still count.
    pub fn set_every(&mut self, every: u32) {
        self.every = every;
    }

    /// A song ended: what comes before the next one, for a station with or
    /// without announcements and jingles. A turn owed comes now.
    pub fn after_song(&mut self, has_dj: bool, has_jingles: bool) -> Between {
        if self.every == 0 {
            self.owed = None;
            return Between::Nothing;
        }
        if let Some(owed) = self.owed.take() {
            self.since = 0;
            return match (owed, has_dj, has_jingles) {
                (Between::Dj, true, _) => Between::Dj,
                (Between::Jingle, _, true) => Between::Jingle,
                _ => self.kind(has_dj, has_jingles),
            };
        }
        self.since += 1;
        if self.since < self.every {
            return Between::Nothing;
        }
        self.since = 0;
        self.kind(has_dj, has_jingles)
    }

    /// A song ended while nobody heard the station: it counts, and a turn
    /// that comes now is owed to the next change that is heard.
    pub fn unheard_song(&mut self) {
        if self.every == 0 || self.owed.is_some() {
            return;
        }
        self.since += 1;
        if self.since >= self.every {
            self.since = 0;
            self.owed = Some(Between::Nothing);
        }
    }

    /// A turn of `kind` given that could not be used (nothing ready to say,
    /// nobody listening as it came): the next change has it.
    pub fn owe(&mut self, kind: Between) {
        if self.every != 0 {
            self.owed = Some(kind);
        }
    }

    /// Whether a turn is owed to the next change.
    pub fn owes(&self) -> bool {
        self.owed.is_some()
    }

    /// The kind of a turn that comes.
    fn kind(&mut self, has_dj: bool, has_jingles: bool) -> Between {
        match (has_dj, has_jingles) {
            (true, true) => {
                self.jingle_next = !self.jingle_next;
                if self.jingle_next { Between::Dj } else { Between::Jingle }
            }
            (true, false) => Between::Dj,
            (false, true) => Between::Jingle,
            (false, false) => Between::Nothing,
        }
    }
}

/// Picks one of `n` clips at random, not the one picked last time when
/// there are more.
pub fn pick_clip(rng: &mut Rng, n: usize, last: Option<usize>) -> Option<usize> {
    match n {
        0 => None,
        1 => Some(0),
        _ => {
            let mut i = rng.below(n - 1);
            if let Some(l) = last
                && i >= l
            {
                i += 1;
            }
            Some(i.min(n - 1))
        }
    }
}

/// The shortest a song counts for in the clock (a broken or tiny file).
const SHORTEST: f64 = 1.0;

/// Where a station is.
#[derive(Debug, Clone)]
pub struct Clock {
    pub deck: Deck,
    pub turns: Turns,
    /// The song playing.
    pub song: usize,
    /// Seconds into it.
    pub pos: f64,
    /// When that was, in seconds of the radio's own time.
    pub at: f64,
}

impl Clock {
    /// A station that has been playing for a while: a random song, somewhere
    /// in its first nine tenths, at `now`.
    pub fn start(songs: usize, dj_every: u32, rng: &mut Rng, now: f64, length: impl Fn(usize) -> f64) -> Clock {
        let mut deck = Deck::new(songs);
        let song = deck.next(rng).unwrap_or(0);
        let pos = rng.unit() * 0.9 * length(song).max(0.0);
        Clock { deck, turns: Turns::new(dj_every), song, pos, at: now }
    }

    /// Moves the station on to `now`, through the songs by their lengths
    /// (each less the overlap `crossfade`). Returns how many songs ended on
    /// the way. A clock already at or past `now` stays.
    pub fn advance(&mut self, now: f64, crossfade: f64, rng: &mut Rng, length: impl Fn(usize) -> f64) -> u32 {
        let mut left = now - self.at;
        self.at = self.at.max(now);
        if left <= 0.0 {
            return 0;
        }
        let mut ended = 0;
        // A day of songs at most: beyond that the place is as good as any.
        let mut guard = 100_000;
        loop {
            let span = (length(self.song) - crossfade).max(SHORTEST);
            if self.pos + left < span || guard == 0 {
                self.pos += left;
                return ended;
            }
            left -= (span - self.pos).max(0.0);
            self.pos = 0.0;
            self.song = self.deck.next(rng).unwrap_or(0);
            // The turns go on too, so the DJ's rhythm does not start over; a
            // turn that came meanwhile waits for the first change heard.
            self.turns.unheard_song();
            ended += 1;
            guard -= 1;
        }
    }

    /// Notes the place while the station is heard.
    pub fn note(&mut self, song: usize, pos: f64, now: f64) {
        self.song = song;
        self.pos = pos;
        self.at = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deck_plays_every_song_once_before_any_again() {
        let mut rng = Rng::new(7);
        let mut deck = Deck::new(12);
        for _round in 0..5 {
            let mut seen: Vec<usize> = (0..12).map(|_| deck.next(&mut rng).unwrap()).collect();
            seen.sort();
            assert_eq!(seen, (0..12).collect::<Vec<_>>());
        }
    }

    #[test]
    fn a_new_order_does_not_start_with_the_last_song() {
        for seed in 0..200 {
            let mut rng = Rng::new(seed);
            let mut deck = Deck::new(3);
            let mut last = None;
            for _ in 0..30 {
                let s = deck.next(&mut rng).unwrap();
                assert_ne!(Some(s), last, "seed {seed}: the same song twice in a row");
                last = Some(s);
            }
        }
    }

    #[test]
    fn the_songs_decided_ahead_come_in_that_order() {
        let mut rng = Rng::new(11);
        let mut deck = Deck::new(5);
        let first = deck.next(&mut rng).unwrap();
        // Across a new order too: 5 songs, 8 decided ahead.
        let ahead = deck.upcoming(8, &mut rng);
        assert_eq!(ahead.len(), 8);
        assert_ne!(ahead[0], first);
        // Asked again: the same ones, more only when asked for more.
        assert_eq!(deck.upcoming(3, &mut rng), ahead[..3]);
        let played: Vec<usize> = (0..8).map(|_| deck.next(&mut rng).unwrap()).collect();
        assert_eq!(played, ahead, "played as decided");
        // Each round still has every song once.
        let mut round: Vec<usize> = std::iter::once(first).chain(played[..4].iter().copied()).collect();
        round.sort();
        assert_eq!(round, (0..5).collect::<Vec<_>>());
        assert!(Deck::new(0).upcoming(3, &mut rng).is_empty());
        assert_eq!(Deck::new(1).upcoming(2, &mut rng), [0, 0]);
    }

    #[test]
    fn one_song_and_no_song() {
        let mut rng = Rng::new(1);
        let mut one = Deck::new(1);
        assert_eq!((one.next(&mut rng), one.next(&mut rng)), (Some(0), Some(0)));
        assert_eq!(Deck::new(0).next(&mut rng), None);
    }

    #[test]
    fn the_clock_moves_through_songs_by_their_lengths() {
        let mut rng = Rng::new(3);
        let lengths = [100.0, 200.0, 50.0];
        let len = |s: usize| lengths[s];
        let mut c = Clock { deck: Deck::new(3), turns: Turns::new(2), song: 0, pos: 10.0, at: 0.0 };
        // Within the song.
        assert_eq!(c.advance(30.0, 2.0, &mut rng, len), 0);
        assert_eq!((c.song, c.pos), (0, 40.0));
        // The song's span is 98 s (100 less the 2 s overlap): 58 s are left;
        // 60 s on is 2 s into the next song.
        let ended = c.advance(90.0, 2.0, &mut rng, len);
        assert_eq!(ended, 1);
        assert!((c.pos - 2.0).abs() < 1e-9, "{}", c.pos);
        assert_eq!(c.at, 90.0);
        // Back in time: nothing moves.
        assert_eq!(c.advance(80.0, 2.0, &mut rng, len), 0);
        assert!((c.pos - 2.0).abs() < 1e-9);
    }

    #[test]
    fn a_long_absence_passes_whole_rounds() {
        let mut rng = Rng::new(5);
        let len = |_s: usize| 182.0;
        let mut c = Clock { deck: Deck::new(4), turns: Turns::new(0), song: 0, pos: 0.0, at: 0.0 };
        // 180 s a song: an hour is 20 songs.
        let ended = c.advance(3600.0, 2.0, &mut rng, len);
        assert_eq!(ended, 20);
        assert!(c.pos.abs() < 1e-6);
    }

    #[test]
    fn a_started_clock_sits_inside_its_song() {
        for seed in 0..50 {
            let mut rng = Rng::new(seed);
            let c = Clock::start(5, 2, &mut rng, 0.0, |_| 200.0);
            assert!(c.song < 5 && (0.0..180.0).contains(&c.pos));
        }
    }

    #[test]
    fn the_dj_speaks_after_every_n_songs() {
        let mut t = Turns::new(2);
        let got: Vec<Between> = (0..6).map(|_| t.after_song(true, false)).collect();
        use Between::*;
        assert_eq!(got, [Nothing, Dj, Nothing, Dj, Nothing, Dj]);
        let mut j = Turns::new(1);
        assert_eq!((0..3).map(|_| j.after_song(false, true)).collect::<Vec<_>>(), [Jingle, Jingle, Jingle]);
        let mut both = Turns::new(1);
        assert_eq!((0..4).map(|_| both.after_song(true, true)).collect::<Vec<_>>(), [Dj, Jingle, Dj, Jingle]);
        let mut never = Turns::new(0);
        assert!((0..10).all(|_| never.after_song(true, true) == Nothing));
        let mut nothing_to_play = Turns::new(1);
        assert!((0..3).all(|_| nothing_to_play.after_song(false, false) == Nothing));
        // Changed while it plays: never, then every song.
        let mut changed = Turns::new(2);
        changed.set_every(0);
        assert!((0..4).all(|_| changed.after_song(true, false) == Nothing));
        changed.set_every(1);
        assert_eq!(changed.after_song(true, false), Dj);
    }

    /// A turn that comes while nobody hears the station is not used up: the
    /// first change heard has it, and the rhythm goes on from there. A turn
    /// given back (nothing ready) comes again at the next change.
    #[test]
    fn a_turn_unheard_waits_for_the_next_change_heard() {
        use Between::*;
        let mut t = Turns::new(2);
        t.unheard_song();
        assert!(!t.owes());
        t.unheard_song();
        assert!(t.owes(), "the second song's end was a turn");
        // More songs unheard: still one turn owed, no more.
        t.unheard_song();
        t.unheard_song();
        let got: Vec<Between> = (0..5).map(|_| t.after_song(true, false)).collect();
        assert_eq!(got, [Dj, Nothing, Dj, Nothing, Dj]);
        // Nothing ready at a turn: the next change has it, of the same kind.
        let mut both = Turns::new(1);
        assert_eq!(both.after_song(true, true), Dj);
        both.owe(Dj);
        assert_eq!(both.after_song(true, true), Dj, "the owed DJ, not the jingle");
        assert_eq!(both.after_song(true, true), Jingle);
        // A station whose DJ went quiet takes what it has.
        both.owe(Dj);
        assert_eq!(both.after_song(false, true), Jingle);
        // Never: nothing owed either.
        let mut never = Turns::new(0);
        never.unheard_song();
        never.owe(Dj);
        assert!(!never.owes());
        // The clock passing songs unheard owes the turn too.
        let mut rng = Rng::new(2);
        let mut c = Clock { deck: Deck::new(3), turns: Turns::new(1), song: 0, pos: 0.0, at: 0.0 };
        assert_eq!(c.advance(500.0, 2.0, &mut rng, |_| 100.0), 5);
        assert!(c.turns.owes());
    }

    #[test]
    fn a_clip_is_not_picked_twice_in_a_row() {
        let mut rng = Rng::new(9);
        assert_eq!(pick_clip(&mut rng, 0, None), None);
        assert_eq!(pick_clip(&mut rng, 1, Some(0)), Some(0));
        let mut last = None;
        let mut seen = [0; 3];
        for _ in 0..300 {
            let c = pick_clip(&mut rng, 3, last).unwrap();
            assert_ne!(Some(c), last);
            seen[c] += 1;
            last = Some(c);
        }
        assert!(seen.iter().all(|&n| n > 50), "{seen:?}");
    }
}
