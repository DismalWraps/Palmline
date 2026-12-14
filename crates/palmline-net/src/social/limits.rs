// SPDX-License-Identifier: GPL-3.0-or-later
//! The Social channel's rate limits on the game's side, the same as the
//! launcher keeps (design §8.5): at most 10 requests a second and 300 a
//! minute; a crew message at most every 2 seconds and 20 a minute; an invite
//! accepted at most every 5 seconds. A request over a limit is not sent.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// At most `most` events within any `span`.
#[derive(Debug)]
struct Window {
    span: Duration,
    most: usize,
    at: VecDeque<Instant>,
}

impl Window {
    fn new(span: Duration, most: usize) -> Window {
        Window { span, most, at: VecDeque::with_capacity(most) }
    }

    /// Forgets what is older than the span before `now`; whether one more fits.
    fn room(&mut self, now: Instant) -> bool {
        while self.at.front().is_some_and(|&t| now.saturating_duration_since(t) >= self.span) {
            self.at.pop_front();
        }
        self.at.len() < self.most
    }

    fn take(&mut self, now: Instant) {
        self.at.push_back(now);
    }
}

/// The limits of one client.
#[derive(Debug)]
pub struct Limits {
    second: Window,
    minute: Window,
    crew_each: Window,
    crew_minute: Window,
    accept: Window,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            second: Window::new(Duration::from_secs(1), 10),
            minute: Window::new(Duration::from_secs(60), 300),
            crew_each: Window::new(Duration::from_secs(2), 1),
            crew_minute: Window::new(Duration::from_secs(60), 20),
            accept: Window::new(Duration::from_secs(5), 1),
        }
    }
}

impl Limits {
    /// Whether a request `op` may go now; if so it is counted. A request over
    /// any of its limits counts against none.
    pub fn allow(&mut self, op: &str, now: Instant) -> bool {
        let mut own: Vec<&mut Window> = match op {
            "crew_send" => vec![&mut self.crew_each, &mut self.crew_minute],
            "invite_accept" => vec![&mut self.accept],
            _ => Vec::new(),
        };
        let fits = self.second.room(now) && self.minute.room(now) && own.iter_mut().all(|w| w.room(now));
        if fits {
            self.second.take(now);
            self.minute.take(now);
            for w in own {
                w.take(now);
            }
        }
        fits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_a_second_and_three_hundred_a_minute() {
        let mut l = Limits::default();
        let t0 = Instant::now();
        for _ in 0..10 {
            assert!(l.allow("friends", t0));
        }
        assert!(!l.allow("friends", t0), "the eleventh in a second");
        assert!(!l.allow("friends", t0 + Duration::from_millis(999)));
        let mut t = t0;
        let mut sent = 10;
        // 10 a second for the rest of the minute: 300 in all, then none until it passed.
        while t < t0 + Duration::from_secs(59) {
            t += Duration::from_secs(1);
            for _ in 0..10 {
                if l.allow("invites", t) {
                    sent += 1;
                }
            }
        }
        assert_eq!(sent, 300);
        assert!(!l.allow("invites", t0 + Duration::from_millis(59_999)));
        assert!(l.allow("invites", t0 + Duration::from_secs(60)), "the first second's are a minute old");
    }

    #[test]
    fn crew_messages_and_accepts_have_their_own() {
        let mut l = Limits::default();
        let t0 = Instant::now();
        assert!(l.allow("crew_send", t0));
        assert!(!l.allow("crew_send", t0 + Duration::from_millis(1999)));
        assert!(l.allow("crew_send", t0 + Duration::from_secs(2)));
        assert!(l.allow("friends", t0 + Duration::from_secs(2)), "others go on");
        let mut sent = 2;
        for i in 2..40u64 {
            if l.allow("crew_send", t0 + Duration::from_secs(2 * i)) {
                sent += 1;
            }
        }
        // 20 from 0 s to 38 s, none from 40 s to 58 s, then one each 2 s again.
        assert_eq!(sent, 30, "a minute later the first ones count no more");
        let mut l = Limits::default();
        let t1 = t0 + Duration::from_secs(1000);
        assert!(l.allow("invite_accept", t1));
        assert!(!l.allow("invite_accept", t1 + Duration::from_millis(4999)));
        assert!(l.allow("invite_decline", t1 + Duration::from_secs(1)), "a decline is not an accept");
        assert!(l.allow("invite_accept", t1 + Duration::from_secs(5)));
    }

    #[test]
    fn a_refused_request_counts_for_nothing() {
        let mut l = Limits::default();
        let t0 = Instant::now();
        assert!(l.allow("crew_send", t0));
        for _ in 0..20 {
            assert!(!l.allow("crew_send", t0));
        }
        // The 20 refused ones took no room of the ten a second.
        for _ in 0..9 {
            assert!(l.allow("friends", t0));
        }
        assert!(!l.allow("friends", t0));
    }
}
