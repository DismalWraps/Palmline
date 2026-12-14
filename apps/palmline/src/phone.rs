//! Messages in the game's own notice: a name, a text and a picture shown
//! the way the game shows a notice of a named player or of a character met
//! (its feed's toast, kind 0xC), for Palmline Social (friend and crew
//! messages, invites), achievements and mods (`palmline_sdk`
//! `Game::phone_message`).
//!
//! - **The game's way** (our reading of build 1.0.2.1,
//!   `palmline_game::title_code::TOAST`): a toast is made on our memory by
//!   the feed's own init, given its title and text with the game's string
//!   copy, its kind, style, seconds and picture set as the game sets them
//!   for a named player (its code at `+0x2957d10`), handed to the feed's
//!   post (which copies it into the UI's queue; the UI shows it when the
//!   conditions of its kind allow) and taken down by its own destructor.
//!   Nothing of the game is patched; no script command is called (the
//!   game's script posts take a typed script structure that only its
//!   scripts make).
//! - **When:** after the in-game tick, on the game's update thread, as the
//!   game's own code posts; one message a tick at most. Messages wait in a
//!   queue of [`QUEUE_MOST`] (more are refused) until the game ticks and the
//!   feed is up.
//! - **Only on the build read:** if one of the pieces of title code does
//!   not pass its check, nothing is called and one line says so.
//! - **Texts** are cut to [`NAME_MOST`] and [`TEXT_MOST`] characters, NULs
//!   removed. The log never carries them, only their lengths.
//! - **Pictures** are the game's 64-bit texture hashes: the named player's
//!   unless another is given ([`palmline_game::title_code`]
//!   `TOAST_CHARACTER_PICTURES` has the characters').
//!
//! A developer's test: a file `phone-test.txt` beside the achievements'
//! progress. Its lines `name | text` (a third field: a picture, hex) are
//! posted 6 s apart, the first one [`TEST_WAIT`] after the first in-game
//! tick unless a first line with a number of seconds says otherwise.
//! Nothing is written.

use std::collections::VecDeque;
use std::ffi::{CString, c_char};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use palmline_game::title_code as tc;

/// Messages waiting at most; more are refused.
pub(crate) const QUEUE_MOST: usize = 16;
/// The longest name, in characters.
pub(crate) const NAME_MOST: usize = 48;
/// The longest text, in characters.
pub(crate) const TEXT_MOST: usize = 240;
/// The developer's test file beside the achievements' progress.
const TEST_FILE: &str = "phone-test.txt";
/// How long after the first in-game tick the test's first message comes.
const TEST_WAIT: Duration = Duration::from_secs(20);
/// Between the test's messages.
const TEST_GAP: Duration = Duration::from_secs(6);

/// One message.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Message {
    /// Who it is from: the notice's title.
    pub from: String,
    pub text: String,
    /// The game's 64-bit texture hash; the named player's when `None`.
    pub picture: Option<u64>,
}

/// Why a message was not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    /// Both the name and the text are empty.
    Empty,
    /// [`QUEUE_MOST`] are waiting.
    Full,
    /// This build's title code did not pass its check.
    Unsupported,
}

static QUEUE: Mutex<VecDeque<Message>> = Mutex::new(VecDeque::new());
/// Set when a piece of the title code failed its check: messages are refused.
static UNSUPPORTED: AtomicBool = AtomicBool::new(false);

/// Queues a message for the game's notice; any thread.
pub(crate) fn phone_message(from: &str, text: &str, picture: Option<u64>) -> Result<(), Refused> {
    if UNSUPPORTED.load(Ordering::Relaxed) {
        return Err(Refused::Unsupported);
    }
    let from = cleaned(from, NAME_MOST);
    let text = cleaned(text, TEXT_MOST);
    if from.is_empty() && text.is_empty() {
        return Err(Refused::Empty);
    }
    let mut q = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
    if q.len() >= QUEUE_MOST {
        return Err(Refused::Full);
    }
    q.push_back(Message { from, text, picture });
    Ok(())
}

/// [`phone_message`] for the mod host (`palmline_modhost` `Config::phone_message`): an ABI result.
pub(crate) fn from_mod(from: &str, text: &str, picture: Option<u64>) -> palmline_modhost::abi::PlmResult {
    match phone_message(from, text, picture) {
        Ok(()) => palmline_modhost::abi::PLM_OK,
        Err(Refused::Empty) => palmline_modhost::abi::PLM_E_ARGS,
        Err(Refused::Full) => palmline_modhost::abi::PLM_E_BUSY,
        Err(Refused::Unsupported) => palmline_modhost::abi::PLM_E_UNSUPPORTED,
    }
}

/// At most `most` characters of `s`, without NULs and other control characters.
fn cleaned(s: &str, most: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(most).collect::<String>().trim().to_owned()
}

/// The checked title code: addresses.
#[derive(Debug, Clone, Copy)]
struct Places {
    feed: usize,
    init: usize,
    text_set: usize,
    post: usize,
    drop: usize,
}

static PLACES: OnceLock<Option<Places>> = OnceLock::new();

/// The checked places, from the trainer's check of the title code (which
/// runs before the title does).
fn places() -> Option<Places> {
    *PLACES.get_or_init(|| {
        let (base, code) = crate::trainer::armed_code()?;
        let at = |name: &str| code.iter().find(|(n, _)| *n == name).map(|&(_, a)| a);
        let missing: Vec<&str> = tc::TOAST.iter().copied().filter(|n| at(n).is_none()).collect();
        if !missing.is_empty() {
            UNSUPPORTED.store(true, Ordering::Relaxed);
            tracing::warn!("phone messages: off, title code not passed: {}", missing.join(", "));
            QUEUE.lock().unwrap_or_else(PoisonError::into_inner).clear();
            return None;
        }
        Some(Places {
            feed: base + tc::FEED_GLOBAL,
            init: at(tc::TOAST_INIT)?,
            text_set: at(tc::TOAST_TEXT_SET)?,
            post: at(tc::TOAST_POST)?,
            drop: at(tc::TOAST_DROP)?,
        })
    })
}

/// The start: says whether the game's notice can be used, and runs the test file.
pub(crate) fn start() {
    match crate::trainer::armed_code() {
        Some((_, code)) if tc::TOAST.iter().all(|n| code.iter().any(|(c, _)| c == n)) => {
            tracing::info!("phone messages: the game's notice is ready (its title code passed)")
        }
        Some(_) => {
            UNSUPPORTED.store(true, Ordering::Relaxed);
            tracing::warn!("phone messages: off: the game's notice did not pass its check in this build");
        }
        None => {
            UNSUPPORTED.store(true, Ordering::Relaxed);
            tracing::warn!("phone messages: off: no title code checked");
        }
    }
    if let Some(test) = palmline_hle::modules::achievements::folder().and_then(|d| std::fs::read_to_string(d.join(TEST_FILE)).ok()) {
        let _ = std::thread::Builder::new().name("phone: test".into()).spawn(move || test_run(&test));
    }
}

/// The test file: an optional first line of seconds, then `name | text | picture`.
fn test_lines(value: &str) -> (Duration, Vec<Message>) {
    let mut wait = TEST_WAIT;
    let mut out = Vec::new();
    for (i, line) in value.lines().map(str::trim).filter(|l| !l.is_empty()).enumerate() {
        if i == 0
            && let Ok(n) = line.parse::<u64>()
        {
            wait = Duration::from_secs(n.min(3600));
            continue;
        }
        let mut parts = line.splitn(3, '|').map(str::trim);
        let from = parts.next().unwrap_or_default().to_owned();
        let text = parts.next().unwrap_or_default().to_owned();
        let picture = parts.next().and_then(|p| u64::from_str_radix(p.trim_start_matches("0x"), 16).ok());
        out.push(Message { from, text, picture });
    }
    (wait, out)
}

fn test_run(value: &str) {
    let (wait, messages) = test_lines(value);
    tracing::info!("phone messages: the test posts {} message(s), the first {} s after the first in-game tick", messages.len(), wait.as_secs());
    while !crate::achievements::ticked() {
        std::thread::sleep(Duration::from_millis(500));
    }
    std::thread::sleep(wait);
    for (i, m) in messages.iter().enumerate() {
        if i > 0 {
            std::thread::sleep(TEST_GAP);
        }
        if let Err(e) = phone_message(&m.from, &m.text, m.picture) {
            tracing::warn!("phone messages: the test's message {} not taken: {e:?}", i + 1);
        }
    }
}

/// After each in-game tick, on the game's update thread: one waiting message shown.
pub(crate) fn tick() {
    let Some(m) = QUEUE.lock().unwrap_or_else(PoisonError::into_inner).front().cloned() else { return };
    let Some(p) = places() else { return };
    // SAFETY: the feed's global, proven by its getter's bytes; a pointer read.
    let feed = unsafe { (p.feed as *const usize).read_volatile() };
    if feed == 0 {
        // The UI is not up yet: the message waits.
        return;
    }
    QUEUE.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
    // SAFETY: the title code checked at the start, on the update thread after
    // its in-game tick, where the game's own code posts toasts too.
    let id = unsafe { post(&p, feed, &m) };
    tracing::info!(
        "phone messages: {} (name {} and text {} characters{})",
        if id != 0 { format!("shown, the feed's id {id}") } else { "refused by the feed's conditions now".to_owned() },
        m.from.chars().count(),
        m.text.chars().count(),
        m.picture.map(|p| format!(", picture {p:#x}")).unwrap_or_default(),
    );
}

/// A toast's memory: [`tc::TOAST_SIZE`] bytes and a little more, aligned as a stack frame is.
#[repr(C, align(16))]
struct Toast([u8; 0xD0]);

const _: () = assert!(std::mem::size_of::<Toast>() >= tc::TOAST_SIZE);

/// Makes, fills, posts and takes down one toast as the game does for a named player; the feed's id.
///
/// # Safety
///
/// `p` are the places checked against the running image; `feed` the feed
/// read from its global, not null; called on the update thread after the
/// in-game tick.
unsafe fn post(p: &Places, feed: usize, m: &Message) -> u32 {
    type Init = extern "system" fn(*mut u8) -> *mut u8;
    type TextSet = extern "system" fn(*mut *mut c_char, *const c_char);
    type Post = extern "system" fn(usize, *const u8) -> u32;
    type Destroy = extern "system" fn(*mut u8, u32) -> *mut u8;
    // SAFETY: the checked functions with the signatures their bytes show.
    let (init, text_set, post, destroy) = unsafe {
        (
            std::mem::transmute::<usize, Init>(p.init),
            std::mem::transmute::<usize, TextSet>(p.text_set),
            std::mem::transmute::<usize, Post>(p.post),
            std::mem::transmute::<usize, Destroy>(p.drop),
        )
    };
    let from = CString::new(m.from.as_str()).unwrap_or_default();
    let text = CString::new(m.text.as_str()).unwrap_or_default();
    let mut toast = Box::new(Toast([0; 0xD0]));
    let t = toast.0.as_mut_ptr();
    init(t);
    // SAFETY: inside the toast's memory; the fields as the game's own code writes them.
    unsafe {
        t.add(tc::TOAST_KIND).cast::<u32>().write_unaligned(tc::TOAST_PLAYER_KIND);
        t.add(tc::TOAST_STYLE).cast::<u32>().write_unaligned(tc::TOAST_PLAYER_STYLE);
        t.add(tc::TOAST_STYLE_2).cast::<u32>().write_unaligned(tc::TOAST_PLAYER_STYLE_2);
        t.add(tc::TOAST_SECONDS).cast::<f32>().write_unaligned(tc::TOAST_PLAYER_SECONDS);
        t.add(tc::TOAST_PICTURE).cast::<u64>().write_unaligned(m.picture.unwrap_or(tc::TOAST_PLAYER_PICTURE));
        if !m.from.is_empty() {
            text_set(t.add(tc::TOAST_TITLE).cast(), from.as_ptr());
        }
        if !m.text.is_empty() {
            text_set(t.add(tc::TOAST_TEXT).cast(), text.as_ptr());
        }
    }
    let id = post(feed, t);
    // The toast's own destructor frees the texts copied into it; our memory stays ours.
    destroy(t, 0);
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_cut_and_cleaned() {
        assert_eq!(cleaned("  Ana\0 \n", NAME_MOST), "Ana");
        assert_eq!(cleaned(&"x".repeat(500), TEXT_MOST).chars().count(), TEXT_MOST);
        assert_eq!(cleaned("Zoë", NAME_MOST), "Zoë");
    }

    #[test]
    fn the_test_file_reads_its_wait_and_its_lines() {
        let (wait, m) = test_lines("30\nAna | Hi there\n\nCrew | Ride? | 0xe03df9aa43e0b1ca\nOnly a name\n");
        assert_eq!(wait, Duration::from_secs(30));
        assert_eq!(m.len(), 3);
        assert_eq!(m[0], Message { from: "Ana".into(), text: "Hi there".into(), picture: None });
        assert_eq!(m[1].picture, Some(0xE03D_F9AA_43E0_B1CA));
        assert_eq!(m[2].text, "");
        let (wait, m) = test_lines("Ana | Hi");
        assert_eq!((wait, m.len()), (TEST_WAIT, 1));
    }

    #[test]
    fn the_queue_takes_at_most_its_number_and_no_empty_message() {
        QUEUE.lock().unwrap().clear();
        assert_eq!(phone_message(" ", "", None), Err(Refused::Empty));
        for i in 0..QUEUE_MOST {
            assert_eq!(phone_message(&format!("n{i}"), "t", None), Ok(()));
        }
        assert_eq!(phone_message("one more", "t", None), Err(Refused::Full));
        QUEUE.lock().unwrap().clear();
    }
}
