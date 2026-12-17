//! Keep a sampled digital KB/M press for the title, however its reads
//! fall: the poll samples every 8 ms, the title reads a pad's current
//! reading once a frame, and a busy scene stalls it for hundreds of ms.
//! A press and release between two reads still reaches one read with the
//! button down. How many presses wait per button, and for how long, is
//! `PALMLINE_KEY_TAPS` ([`Mode`]): by default one, so a tap is never lost
//! but mashing (a phone's list, a menu) builds no backlog that plays on
//! after the keys are let go. The mouse wheel's notches always queue, as
//! many as [`MOST`]. Never replay taps on a later device, after a long
//! stall, or when another device's hold of the button ends; analog stick
//! motion follows its own rules.
use std::ffi::OsStr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use super::PadState;

/// How long an unread press waits for the title: longer than the hitches
/// of a busy scene (a frame of 150-800 ms), not a load's.
const KEEP: u64 = 1_000_000;
/// The most unread presses kept per button (a quick wheel spin, mashing).
const MOST: u8 = 8;
/// [`Mode::Short`]: how long an unread press waits once the title reads
/// again (it waits out a stall, up to [`KEEP`]).
const KEEP_SHORT: u64 = 100_000;

/// What `PALMLINE_KEY_TAPS` asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mode {
    /// Keys pass as polled: a tap between two reads can be lost.
    Off,
    /// One unread press per button, about [`KEEP_SHORT`] of the title's reads.
    #[default]
    Short,
    /// Up to [`MOST`] unread presses per button, each for [`KEEP`].
    On,
}

impl Mode {
    pub(super) fn word(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::Short => "short",
            Mode::On => "on",
        }
    }
}

/// The mode a value of `PALMLINE_KEY_TAPS` asks for; unset, empty or an
/// unknown word (with a warning): [`Mode::Short`].
pub(super) fn mode_in(value: Option<&OsStr>) -> Mode {
    let words = ["off", "0", "short", "on", "1"];
    match palmline_core::switch::word_in("PALMLINE_KEY_TAPS", value, &words) {
        Some("off" | "0") => Mode::Off,
        Some("on" | "1") => Mode::On,
        _ => Mode::Short,
    }
}

/// The mode for this run, read once.
pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = mode_in(std::env::var_os("PALMLINE_KEY_TAPS").as_deref());
        tracing::info!("input: key taps {} (PALMLINE_KEY_TAPS)", mode.word());
        mode
    })
}

/// Since the last stats line: the most unread presses a button had, per
/// button; presses merged into one already waiting; presses that went
/// stale unread.
static MOST_UNREAD: [AtomicU8; 16] = [const { AtomicU8::new(0) }; 16];
static MERGED: AtomicU64 = AtomicU64::new(0);
static EXPIRED: AtomicU64 = AtomicU64::new(0);

/// The buttons by tap bit, for the stats line.
const NAMES: [&str; 16] = [
    "Menu", "View", "A", "B", "X", "Y", "Up", "Down", "Left", "Right", "LB", "RB", "LS", "RS", "LT", "RT",
];

/// The tap backlog since the last call, for the input stats line: the
/// most unread presses per button that had any, merged and stale presses;
/// `None` without any press.
pub(super) fn backlog() -> Option<String> {
    let most: Vec<String> = MOST_UNREAD
        .iter()
        .zip(NAMES)
        .filter_map(|(n, name)| match n.swap(0, Ordering::Relaxed) {
            0 => None,
            n => Some(format!("{name} {n}")),
        })
        .collect();
    let merged = MERGED.swap(0, Ordering::Relaxed);
    let stale = EXPIRED.swap(0, Ordering::Relaxed);
    if most.is_empty() && merged == 0 && stale == 0 {
        return None;
    }
    let most = if most.is_empty() { "none".to_string() } else { most.join(", ") };
    Some(format!("most unread per button {most}, {merged} merged into a waiting one, {stale} stale"))
}

pub(super) struct Taps {
    mode: Mode,
    /// Held at the last poll.
    previous: u16,
    /// Down in the reading the title read last.
    shown: u16,
    /// Lifted at the last poll, for an unread press.
    lifted: u16,
    /// Presses per button the title has not read yet.
    unread: [u8; 16],
    /// When the newest of them came.
    pressed: [u64; 16],
    /// The title's reads of every pad at that time (`reads`).
    reads_then: [u64; 16],
    /// Buttons whose unread presses include a wheel notch's: the limits of
    /// [`Mode::On`] in every mode.
    wheel: u16,
    /// Reads of this pad by the title.
    reads: u64,
}

impl Default for Taps {
    fn default() -> Self {
        Taps::new(mode())
    }
}

fn bits(p: PadState) -> u16 {
    (p.buttons & 0x3fff) as u16
        | (u16::from(p.left_trigger > 0.5) << 14)
        | (u16::from(p.right_trigger > 0.5) << 15)
}

impl Taps {
    pub(super) fn new(mode: Mode) -> Self {
        Taps {
            mode,
            previous: 0,
            shown: 0,
            lifted: 0,
            unread: [0; 16],
            pressed: [0; 16],
            reads_then: [0; 16],
            wheel: 0,
            reads: 0,
        }
    }

    /// Reads of this pad by the title so far.
    pub(super) fn reads(&self) -> u64 {
        self.reads
    }

    /// The keys for the title from the polled `keys` at `now` (us): `wheel`
    /// is the buttons a wheel notch presses in them, `reads` the title's
    /// reads of every pad so far (a press of [`Mode::Short`] goes stale only
    /// while the title reads, never in a stall).
    pub(super) fn poll_keys(&mut self, mut keys: PadState, wheel: u32, active: bool, now: u64, reads: u64) -> PadState {
        if !active {
            *self = Taps {
                reads: self.reads,
                ..Taps::new(self.mode)
            };
            return keys;
        }
        let down = bits(keys);
        let rising = down & !std::mem::replace(&mut self.previous, down);
        let wheel = rising & (wheel & 0x3fff) as u16;
        let (mut press, mut lift) = (0u16, 0u16);
        for i in 0..16 {
            let bit = 1u16 << i;
            let kept = wheel & bit != 0 || self.mode != Mode::Off;
            if rising & bit != 0 && kept {
                if wheel & bit != 0 {
                    self.wheel |= bit;
                } else if self.unread[i] == 0 {
                    self.wheel &= !bit;
                }
                let most = if self.long(bit) { MOST } else { 1 };
                if self.unread[i] >= most {
                    MERGED.fetch_add(1, Ordering::Relaxed);
                } else {
                    self.unread[i] += 1;
                }
                self.pressed[i] = now;
                self.reads_then[i] = reads;
                MOST_UNREAD[i].fetch_max(self.unread[i], Ordering::Relaxed);
            } else if self.unread[i] != 0 && self.stale(i, now, reads) {
                self.unread[i] = 0;
                EXPIRED.fetch_add(1, Ordering::Relaxed);
            }
            if self.unread[i] != 0 {
                // The title last saw it down: the next press needs an up first.
                if self.shown & bit != 0 {
                    lift |= bit
                } else {
                    press |= bit
                }
            }
        }
        self.lifted = lift;
        keys.buttons = (keys.buttons | u32::from(press & 0x3fff)) & !u32::from(lift & 0x3fff);
        if press & (1 << 14) != 0 {
            keys.left_trigger = 1.0;
        }
        if press & (1 << 15) != 0 {
            keys.right_trigger = 1.0;
        }
        if lift & (1 << 14) != 0 {
            keys.left_trigger = 0.0;
        }
        if lift & (1 << 15) != 0 {
            keys.right_trigger = 0.0;
        }
        keys
    }

    /// The limits of [`Mode::On`] for `bit`'s presses.
    fn long(&self, bit: u16) -> bool {
        self.mode == Mode::On || self.wheel & bit != 0
    }

    /// Whether button `i`'s unread presses went stale: [`KEEP`] after the
    /// newest, or in [`Mode::Short`] [`KEEP_SHORT`] after it once the title
    /// read some pad since (a pad it does not read keeps no press around).
    fn stale(&self, i: usize, now: u64, reads: u64) -> bool {
        let age = now.saturating_sub(self.pressed[i]);
        age >= KEEP || (!self.long(1 << i) && age >= KEEP_SHORT && reads > self.reads_then[i])
    }

    /// The title read `pad`: a button it now sees down, and did not before,
    /// was a press read. One seen down while the keys lifted it for a press
    /// is held by another device (a physical pad): the press went into that
    /// hold, and kept it would come after the hold ends, as a press of its own.
    pub(super) fn read(&mut self, pad: PadState) {
        self.reads += 1;
        let seen = bits(pad);
        let mut held = seen & self.lifted;
        while held != 0 {
            self.unread[held.trailing_zeros() as usize] = 0;
            held &= held - 1;
        }
        let mut read = seen & !self.shown;
        while read != 0 {
            let i = read.trailing_zeros() as usize;
            read &= read - 1;
            self.unread[i] = self.unread[i].saturating_sub(1);
        }
        self.shown = seen;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::gameinput::{A, B, LEFT};

    impl Taps {
        /// A poll with no wheel, on a pad the title alone reads.
        fn poll(&mut self, keys: PadState, active: bool, now: u64) -> PadState {
            let reads = self.reads;
            self.poll_keys(keys, 0, active, now, reads)
        }
    }

    fn pad(buttons: u32) -> PadState {
        PadState {
            buttons,
            ..PadState::default()
        }
    }

    /// What the title sees reading `t` after a poll with `keys` at `now` ms.
    fn read(t: &mut Taps, keys: PadState, now: u64) -> PadState {
        let pad = t.poll(keys, true, now * 1000);
        t.read(pad);
        pad
    }

    #[test]
    fn a_16ms_press_reaches_a_30fps_reader_once_on_its_own_device() {
        let neutral = PadState::default();
        let held = PadState {
            buttons: A,
            right_trigger: 1.,
            ..neutral
        };
        let mut slots = [Taps::new(Mode::On), Taps::new(Mode::On)];
        for slot in &mut slots {
            slot.poll(held, true, 8_000);
            assert_eq!(slot.poll(neutral, true, 24_000), held);
        }
        slots[1].read(held);
        assert_eq!(slots[1].poll(neutral, true, 32_000), neutral);
        let read = slots[0].poll(neutral, true, 32_000);
        assert_eq!(read, held);
        slots[0].read(read);
        assert_eq!(slots[0].poll(neutral, true, 40_000), neutral);
    }

    #[test]
    fn a_tap_waits_out_a_hitch_and_a_long_stall_drops_it() {
        let rest = PadState::default();
        let jump = PadState { buttons: A, ..rest };
        for mode in [Mode::On, Mode::Short] {
            let mut t = Taps::new(mode);
            t.poll(jump, true, 8_000);
            // Released 8 ms later; the title's next read comes after an 800 ms frame.
            for now in (16..800).step_by(8) {
                t.poll(rest, true, now * 1000);
            }
            assert_eq!(read(&mut t, rest, 808), jump, "{mode:?}");
            assert_eq!(read(&mut t, rest, 841), rest, "{mode:?}");
            // One the title does not read for longer than KEEP is gone.
            t.poll(jump, true, 900_000);
            t.poll(rest, true, 960_000);
            assert_eq!(t.poll(rest, true, 1_890_000), jump, "{mode:?}");
            assert_eq!(read(&mut t, rest, 1_910), rest, "{mode:?}");
        }
    }

    #[test]
    fn presses_between_two_reads_reach_the_title_one_by_one() {
        let rest = PadState::default();
        let tap = PadState {
            buttons: LEFT,
            ..rest
        };
        let mut t = Taps::new(Mode::On);
        // Three wheel notches, a press each, before the title reads once.
        for now in [8, 24, 40] {
            t.poll(tap, true, now * 1000);
            t.poll(rest, true, (now + 8) * 1000);
        }
        let seen: Vec<bool> = (0..6)
            .map(|n| read(&mut t, rest, 60 + 33 * n).buttons & LEFT != 0)
            .collect();
        assert_eq!(seen, [true, false, true, false, true, false]);
    }

    #[test]
    fn a_press_after_a_read_hold_shows_a_release_first() {
        let rest = PadState::default();
        let crouch = PadState {
            buttons: B,
            left_trigger: 1.,
            ..rest
        };
        for mode in [Mode::On, Mode::Short] {
            let mut t = Taps::new(mode);
            assert_eq!(read(&mut t, crouch, 8), crouch);
            // Let go and pressed again, held, before the next read.
            t.poll(rest, true, 16_000);
            assert_eq!(read(&mut t, crouch, 41), rest, "{mode:?}");
            assert_eq!(read(&mut t, crouch, 74), crouch, "{mode:?}");
            assert_eq!(read(&mut t, crouch, 107), crouch, "{mode:?}");
            assert_eq!(read(&mut t, rest, 140), rest, "{mode:?}");
        }
    }

    #[test]
    fn unread_presses_are_capped_and_capture_changes_discard_them() {
        let rest = PadState::default();
        let tap = PadState { buttons: A, ..rest };
        let mut t = Taps::new(Mode::On);
        for n in 0..10 {
            t.poll(tap, true, (8 + 16 * n) * 1000);
            t.poll(rest, true, (16 + 16 * n) * 1000);
        }
        let presses = (0..30)
            .filter(|n| read(&mut t, rest, 200 + 33 * n).buttons & A != 0)
            .count();
        assert_eq!(presses, usize::from(MOST));
        t.poll(tap, true, 2_000_000);
        assert_eq!(t.poll(rest, false, 2_008_000), rest);
        assert_eq!(t.poll(rest, true, 2_016_000), rest);
    }

    // From larpcity/palmline#3596 (mihalij).
    #[test]
    fn a_physical_pad_does_not_hide_a_queued_keyboard_release() {
        let neutral = PadState::default();
        let held = pad(A);
        let mut taps = Taps::new(Mode::On);
        taps.poll(held, true, 8_000);
        let press = taps.poll(held, true, 16_000);
        taps.read(press);

        taps.poll(neutral, true, 24_000);
        let release = taps.poll(neutral, true, 32_000);
        assert_eq!(release.buttons & A, 0);
        taps.read(held); // The physical pad still holds A, so the release was not observed.
        let release = taps.poll(neutral, true, 40_000);
        assert_eq!(release.buttons & A, 0);
        taps.read(release);
    }

    // From the review of larpcity/palmline#3364 (byburak3525): a keyboard tap at
    // 200 ms while a pad holds the same button until `pad_release_ms`, the
    // title reading every 32 ms. No read may go up -> down once the pad let go.
    #[test]
    fn a_keyboard_tap_inside_a_pad_hold_does_not_press_after_it() {
        for mode in [Mode::On, Mode::Short] {
            for pad_release_ms in [400, 700, 1100] {
                let physical = |ms: u64| if ms < pad_release_ms { A } else { 0 };
                let mut taps = Taps::new(mode);
                let mut was = false;
                for ms in (8..=pad_release_ms + 400).step_by(8) {
                    let key = if (200..216).contains(&ms) { A } else { 0 };
                    let keys = taps.poll(pad(key), true, ms * 1000);
                    if ms % 32 == 0 {
                        let merged = pad(keys.buttons | physical(ms));
                        taps.read(merged);
                        let down = merged.buttons & A != 0;
                        assert!(
                            !(down && !was && ms >= pad_release_ms),
                            "a late press at {ms} ms (the pad let go at {pad_release_ms} ms, {mode:?})"
                        );
                        was = down;
                    }
                }
            }
        }
    }

    /// The presses of A the title sees reading every `every` ms from
    /// `from` ms for `reads` reads, after the polls so far.
    fn presses_read(t: &mut Taps, from: u64, every: u64, reads: u64) -> usize {
        (0..reads)
            .filter(|n| read(t, PadState::default(), from + every * n).buttons & A != 0)
            .count()
    }

    #[test]
    fn short_taps_between_two_reads_reach_the_title_once_each_time() {
        // A 16 ms tap at every phase between two reads of a 30 fps title.
        for at in (34..66).step_by(8) {
            let mut t = Taps::new(Mode::Short);
            read(&mut t, PadState::default(), 33);
            t.poll(pad(A), true, at * 1000);
            t.poll(pad(A), true, (at + 8) * 1000);
            t.poll(PadState::default(), true, (at + 16) * 1000);
            assert_eq!(presses_read(&mut t, 99, 33, 10), 1, "a tap at {at} ms");
        }
    }

    #[test]
    fn mashing_in_short_mode_leaves_no_backlog() {
        let mut t = Taps::new(Mode::Short);
        // Ten taps 16 ms apart, the title reading once in the middle.
        for n in 0..10 {
            t.poll(pad(A), true, (8 + 16 * n) * 1000);
            t.poll(PadState::default(), true, (16 + 16 * n) * 1000);
            if n == 4 {
                read(&mut t, PadState::default(), 82);
            }
        }
        // One press left to read, none after it.
        assert_eq!(presses_read(&mut t, 200, 33, 30), 1);
        let mut on = Taps::new(Mode::On);
        for n in 0..10 {
            on.poll(pad(A), true, (8 + 16 * n) * 1000);
            on.poll(PadState::default(), true, (16 + 16 * n) * 1000);
        }
        assert_eq!(presses_read(&mut on, 200, 33, 30), usize::from(MOST));
    }

    #[test]
    fn a_short_press_goes_stale_on_a_pad_the_title_does_not_read() {
        let mut t = Taps::new(Mode::Short);
        t.poll_keys(pad(A), 0, true, 8_000, 0);
        t.poll_keys(PadState::default(), 0, true, 16_000, 0);
        // The title reads another pad: 100 ms later the press is gone.
        assert_eq!(t.poll_keys(PadState::default(), 0, true, 100_000, 3).buttons & A, A);
        assert_eq!(t.poll_keys(PadState::default(), 0, true, 108_000, 3).buttons & A, 0);
        // Without any read (a stall) it waits.
        let mut t = Taps::new(Mode::Short);
        t.poll_keys(pad(A), 0, true, 8_000, 5);
        assert_eq!(t.poll_keys(PadState::default(), 0, true, 600_000, 5).buttons & A, A);
    }

    #[test]
    fn held_keys_stay_held_in_every_mode() {
        for mode in [Mode::Off, Mode::Short, Mode::On] {
            let mut t = Taps::new(mode);
            let held = PadState {
                buttons: A | LEFT,
                right_trigger: 1.,
                ..PadState::default()
            };
            for ms in (8..2000).step_by(8) {
                let keys = t.poll(held, true, ms * 1000);
                assert_eq!(keys, held, "{mode:?} at {ms} ms");
                if ms % 32 == 0 {
                    t.read(keys);
                }
            }
            assert_eq!(read(&mut t, PadState::default(), 2008), PadState::default(), "{mode:?}");
        }
    }

    #[test]
    fn off_passes_the_keys_as_polled() {
        let mut t = Taps::new(Mode::Off);
        t.poll(pad(A), true, 8_000);
        assert_eq!(t.poll(PadState::default(), true, 16_000), PadState::default());
        assert_eq!(presses_read(&mut t, 30, 33, 5), 0);
    }

    #[test]
    fn wheel_notches_keep_their_queue_in_every_mode() {
        for mode in [Mode::Off, Mode::Short, Mode::On] {
            let mut t = Taps::new(mode);
            // Three notches before the title reads once.
            for now in [8, 24, 40] {
                let reads = t.reads();
                t.poll_keys(pad(LEFT), LEFT, true, now * 1000, reads);
                t.poll_keys(PadState::default(), 0, true, (now + 8) * 1000, reads);
            }
            let seen: Vec<bool> = (0..6)
                .map(|n| read(&mut t, PadState::default(), 60 + 33 * n).buttons & LEFT != 0)
                .collect();
            assert_eq!(seen, [true, false, true, false, true, false], "{mode:?}");
        }
    }

    #[test]
    fn the_switch_reads_off_short_and_on() {
        let mode = |v: &str| mode_in(Some(OsStr::new(v)));
        assert_eq!(mode_in(None), Mode::Short);
        assert_eq!(mode(""), Mode::Short);
        assert_eq!(mode("off"), Mode::Off);
        assert_eq!(mode("0"), Mode::Off);
        assert_eq!(mode(" SHORT "), Mode::Short);
        assert_eq!(mode("on"), Mode::On);
        assert_eq!(mode("1"), Mode::On);
        assert_eq!(mode("lots"), Mode::Short);
    }

    #[test]
    fn the_backlog_names_buttons_with_presses_waiting() {
        // Other tests add to the same counters: only the names are checked.
        let mut t = Taps::new(Mode::On);
        for n in 0..3 {
            t.poll(pad(B), true, (8 + 16 * n) * 1000);
            t.poll(PadState::default(), true, (16 + 16 * n) * 1000);
        }
        let line = backlog().unwrap_or_default();
        assert!(line.contains("B "), "{line}");
    }
}
