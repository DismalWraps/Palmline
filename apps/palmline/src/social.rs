//! The built-in Palmline Social mod: the launcher's Social (friends, invites,
//! crew chat, notices) in the game, through the launcher's local channel
//! (`palmline_net::social`; design §8.5). The game holds no account token:
//! it asks the launcher, which asks the server with its own.
//!
//! - **Off without the launcher.** The launcher passes the channel
//!   (`PALMLINE_SOCIAL_PIPE` or `PALMLINE_SOCIAL_ADDR`, and
//!   `PALMLINE_SOCIAL_KEY`) only with Social on and a player signed in.
//!   Without them nothing connects and the overlay shows "Social offline"
//!   alone; so it does while the launcher is gone (tried again every 30 s).
//! - **The overlay** on its key (F11 unless the player picked another) or
//!   the pad's buttons (RB + D-pad Down unless picked otherwise): the whole
//!   picture in the F1 menu's look (`palmline_hle::settings::Sheet`), with
//!   the pages Friends (who is online and what they play), Invites (Enter
//!   twice joins, Space declines), Crew chat (Enter on *Write* types with the
//!   keyboard; quick messages for a pad) and Notices (what the launcher
//!   pushed). While it is open the game gets no input
//!   (`modkeys::set_menu_open`) and stands still as for F1
//!   (`palmline_hle::settings::set_page_open`). Its input comes through the
//!   mod menu's handler (`crate::modmenu::on_hit`), after the achievements
//!   list's.
//! - **Joining.** An invite accepted here is sent to the launcher
//!   (`invite_accept`); it answers with the session and restarts the game
//!   into it (v1). The overlay and a notice say "joining" meanwhile. The
//!   session's ticket never reaches this file (`palmline_net::social` drops
//!   it).
//! - **Notices** at the top right in the achievements' card look (a friend
//!   online, an invite, a crew message), one at a time and never over an
//!   achievement's (`crate::achievements::NOTICE_TURN`); switchable.
//! - **F1 › Mods** lists it with its switch (off: nothing connects, no
//!   notices, its key back to the game); Mod settings has its state, the
//!   notices, the key and the pad buttons, kept in the menu's own file.
//!
//! Only names and account IDs are shown: no address of anyone ever reaches
//! the game. Nothing of the channel (key, pipe, port) is logged.
//!
//! A developer's test: a file `social-test.txt` beside the achievements'
//! progress (a number of seconds, 30 unless given) opens the overlay that
//! long after the first in-game tick, turns its pages every 4 seconds and
//! closes it. Nothing is written.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use palmline_gpu::overlay::{self, ToastAt};
use palmline_hle::modules::gameinput::{self, modkeys::{self, Hit, SOCIAL_PADS}};
use palmline_hle::settings::{self as look, MenuMouse, SheetHit, SheetSize, Toast};
use palmline_modhost::menu::{Builtin, SettingItem};
use palmline_net::social::json::Json;
use palmline_net::social::{self as channel, Config, Down, Event, Op, Options, Push, Refusal, Social, Status};

/// What F1 › Mods and Mod settings name it by.
pub(crate) const ID: &str = "social";

/// The switch's and the settings' keys in the menu's own file.
const ON: &str = "social";
const TOASTS: &str = "social_toasts";
const KEY: &str = "social_key";
const PAD: &str = "social_pad";

/// The overlay's key unless the player picked another: F11, which nothing of Palmline's and none
/// of the game's keyboard controls take.
pub(crate) const DEFAULT_KEY: u8 = 0x7A;
/// How long a notice stays.
const SHOWN_FOR: Duration = Duration::from_secs(4);
/// Notices waiting at most; more are dropped.
const TOAST_QUEUE: usize = 8;
/// Notices kept for the Notices page.
const NOTICES_KEPT: usize = 100;
/// Crew messages kept.
const MESSAGES_KEPT: usize = 100;
/// Friends and invites are asked again on opening at most this often.
const REFRESH_EVERY: Duration = Duration::from_secs(10);
/// How many quick messages there are (`social.quick.1` ...).
const QUICK: usize = 6;
/// The longest row value before it is cut.
const ROW_TEXT: usize = 70;

/// How a notice shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notices {
    Off,
    /// Our card at the top right.
    Card,
    /// In a multiplayer session the game's own notice, as a message on the phone (`crate::phone`);
    /// in the story, and when the game's notice cannot take it, the card: Social belongs to
    /// multiplayer, the story's phone stays the story's.
    Phone,
}

/// [`Notices`] in the menu's order, with what the menu's file keeps for each.
const NOTICES: [(Notices, &str); 3] = [(Notices::Off, "0"), (Notices::Card, "1"), (Notices::Phone, "phone")];

/// What it runs with now (the menu changes it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Wanted {
    on: bool,
    notices: Notices,
    key: u8,
    /// Its index in [`SOCIAL_PADS`]; their count: none.
    pad: usize,
}

/// A friend as the Friends page shows them.
#[derive(Clone, Debug, Default, PartialEq)]
struct Friend {
    id: String,
    name: String,
    state: String,
    /// A session's name, players and most players, when in one.
    session: Option<(String, String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Invite {
    id: String,
    from: String,
    session: String,
    lobby: String,
    players: String,
    max: String,
    expires_at: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Message {
    id: String,
    author: String,
    body: String,
    at: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Notice {
    n: u64,
    kind: String,
    text: String,
    at: String,
}

/// What the launcher told, as the overlay shows it.
#[derive(Debug)]
struct Model {
    status: Status,
    friends: Option<Vec<Friend>>,
    invites: Option<Vec<Invite>>,
    /// The active crew: its tag and name; `Some(None)`: the player is in none.
    crew: Option<Option<(String, String)>>,
    /// Newest first.
    messages: Vec<Message>,
    /// Newest first.
    notices: VecDeque<Notice>,
    /// The last push's number.
    last_n: u64,
    /// The session being joined (the launcher restarts the game into it).
    joining: Option<String>,
    /// The session of the invite accepted here, until the launcher answers.
    accepting: Option<String>,
    /// A line under the list: what the last action did.
    note: Option<String>,
    /// When friends and invites were last asked for.
    asked_at: Option<Instant>,
}

impl Default for Model {
    fn default() -> Model {
        Model {
            status: Status::Down(Down::Connecting),
            friends: None,
            invites: None,
            crew: None,
            messages: Vec::new(),
            notices: VecDeque::new(),
            last_n: 0,
            joining: None,
            accepting: None,
            note: None,
            asked_at: None,
        }
    }
}

static WANTED: Mutex<Option<Wanted>> = Mutex::new(None);
/// The channel as the launcher passed it (none: Social is off), read once.
static CONFIG: OnceLock<Option<Config>> = OnceLock::new();
static CLIENT: Mutex<Option<Social>> = Mutex::new(None);
static MODEL: Mutex<Option<Model>> = Mutex::new(None);
static VIEW: Mutex<Option<View>> = Mutex::new(None);
static OPEN: AtomicBool = AtomicBool::new(false);
/// A notice: the card, and the phone's sender and text when they differ from its lines.
type Shown = (Toast, Option<(String, String)>);

static TOAST_TX: OnceLock<SyncSender<Shown>> = OnceLock::new();

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn t(key: &str) -> String {
    palmline_core::i18n::text(key).to_owned()
}

fn tf(key: &str, args: &[&dyn std::fmt::Display]) -> String {
    palmline_core::i18n::format(key, args)
}

fn wanted() -> Option<Wanted> {
    *lock(&WANTED)
}

fn change(f: impl FnOnce(&mut Wanted)) -> Option<Wanted> {
    let mut w = lock(&WANTED);
    let w = w.as_mut()?;
    f(w);
    Some(*w)
}

fn kept(key: &str) -> Option<String> {
    palmline_hle::settings::kept(key)
}

fn model<R>(f: impl FnOnce(&mut Model) -> R) -> R {
    let mut m = lock(&MODEL);
    f(m.get_or_insert_with(Model::default))
}

/// The settings as the menu's file has them.
fn read_wanted() -> Wanted {
    let key = kept(KEY).and_then(|n| gameinput::key_by_name(&n)).filter(|&vk| vk != modkeys::MENU_KEY).unwrap_or(DEFAULT_KEY);
    let pad = kept(PAD).map_or(0, |n| SOCIAL_PADS.iter().position(|(name, _)| *name == n).unwrap_or(SOCIAL_PADS.len()));
    let notices = kept(TOASTS).and_then(|v| NOTICES.iter().find(|(_, k)| *k == v).map(|(n, _)| *n)).unwrap_or(Notices::Phone);
    Wanted { on: kept(ON).as_deref() != Some("0"), notices, key, pad }
}

/// The overlay's key and pad buttons to the input, or none while it is off.
fn apply_keys(w: &Wanted) {
    if w.on {
        modkeys::set_social_keys(w.key, SOCIAL_PADS.get(w.pad).map_or(0, |p| p.1));
    } else {
        modkeys::set_social_keys(0, 0);
    }
}

fn pad_name(pad: usize) -> String {
    SOCIAL_PADS.get(pad).map_or_else(|| t("modmenu.social.pad.none"), |p| p.0.to_owned())
}

/// The overlay's key now, for others' lists of keys taken; none while it is off.
pub(crate) fn key() -> Option<u8> {
    wanted().filter(|w| w.on).map(|w| w.key)
}

/// Where the player is, for the launcher's presence: in multiplayer when `PALMLINE_MP` asks for
/// a session.
fn in_mp() -> bool {
    crate::mp::sandbox::asked(std::env::var("PALMLINE_MP").ok().as_deref())
}

/// Reads the settings and the launcher's channel, takes the overlay's keys and starts the
/// channel (with the mod on and the channel passed) and the notices' thread. Call once before
/// the title runs, after the achievements (`crate::achievements::start`).
///
/// Without a channel from the launcher (Social switched off or hidden there, or the game started
/// without the launcher) Social stays hidden: no overlay key, no notices and no row in F1 > Mods,
/// so a release without a social server shows nothing of it.
pub fn start() {
    modkeys::set_handler(crate::modmenu::on_hit);
    let config = match Config::from_env(|name| std::env::var(name).ok()) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("social: {e}; Social stays offline");
            None
        }
    };
    if config.is_none() {
        modkeys::set_social_keys(0, 0);
        let _ = CONFIG.set(None);
        tracing::info!("social: hidden: the launcher passed no channel, so no overlay key, no notices and no row in F1 > Mods");
        return;
    }
    let w = read_wanted();
    *lock(&WANTED) = Some(w);
    apply_keys(&w);
    let passed = config.as_ref().map(|c| c.target.kind());
    let _ = CONFIG.set(config);
    let (tx, rx) = sync_channel(TOAST_QUEUE);
    let _ = TOAST_TX.set(tx);
    if let Err(e) = std::thread::Builder::new().name("social: notices".into()).spawn(move || notices(rx)) {
        tracing::warn!("social: no thread for the notices ({e})");
    }
    tracing::info!(
        "social: {}; the overlay on {} and {}, notices {}",
        match (w.on, passed) {
            (false, _) => "off (F1 > Mods): nothing connects".to_owned(),
            (true, None) => "offline: the launcher passed no channel (Social off there, or not signed in)".to_owned(),
            (true, Some(kind)) => format!("on, the launcher's channel is a {kind}"),
        },
        gameinput::key_name(w.key),
        pad_name(w.pad),
        match w.notices {
            Notices::Off => "off",
            Notices::Card => "as cards",
            Notices::Phone => "on the phone",
        },
    );
    if w.on {
        connect();
    }
    if let Some(test) = palmline_hle::modules::achievements::folder().and_then(|d| std::fs::read_to_string(d.join(TEST_FILE)).ok()) {
        let _ = std::thread::Builder::new().name("social: test".into()).spawn(move || test_run(&test));
    }
}

/// Starts the channel and its events' thread, if the launcher passed one and none runs.
fn connect() {
    let Some(Some(config)) = CONFIG.get() else { return };
    let mut client = lock(&CLIENT);
    if client.is_some() {
        return;
    }
    let name = format!("palmline {}", crate::header::build_name());
    match Social::start(config.clone(), &name, Options::default()) {
        Ok(s) => {
            let events = s.clone();
            *client = Some(s);
            if let Err(e) = std::thread::Builder::new().name("social: events".into()).spawn(move || events_loop(&events)) {
                tracing::warn!("social: no thread for the channel's events ({e})");
            }
        }
        Err(e) => tracing::warn!("social: the channel's thread did not start ({e})"),
    }
}

/// Ends the channel (the mod was switched off).
fn disconnect() {
    if let Some(s) = lock(&CLIENT).take() {
        s.stop();
    }
    model(|m| *m = Model::default());
}

/// Sends `op` to the launcher; why not, in the player's language.
fn ask(op: Op) -> Result<u64, String> {
    let client = lock(&CLIENT).clone();
    let Some(client) = client else { return Err(t("social.note.offline")) };
    client.request(op).map_err(|r| match r {
        Refusal::Offline => t("social.note.offline"),
        Refusal::RateLimited | Refusal::QueueFull => t("social.note.rate_limited"),
        Refusal::TooLong => t("social.crew.too_long"),
    })
}

/// Asks for friends, invites, the crew's messages and the notices missed, and says where the
/// player is.
fn ask_all(first: bool) {
    let after = model(|m| {
        m.asked_at = Some(Instant::now());
        m.last_n
    });
    for op in [Op::Friends, Op::Invites, Op::CrewMessages { before: None }] {
        let _ = ask(op);
    }
    if first {
        let _ = ask(Op::Notifications { after });
        let _ = ask(Op::SetState { mp: in_mp() });
    }
}

/// The developer's test file beside the achievements' progress.
const TEST_FILE: &str = "social-test.txt";

/// The test file's run: the overlay opened some seconds after the first in-game tick, each page
/// for 4 seconds, then closed.
fn test_run(value: &str) {
    let secs = value.split_whitespace().find_map(|w| w.parse::<u64>().ok()).filter(|n| (1..3600).contains(n)).unwrap_or(30);
    tracing::info!("social: the test opens the overlay {secs} s after the first in-game tick");
    while !crate::achievements::ticked() {
        std::thread::sleep(Duration::from_millis(500));
    }
    std::thread::sleep(Duration::from_secs(secs));
    on_hit(Hit::Social, false);
    for _ in 1..PAGES {
        std::thread::sleep(Duration::from_secs(4));
        if !is_open() {
            return;
        }
        on_hit(Hit::Actions(look::NEXT_PAGE), false);
    }
    std::thread::sleep(Duration::from_secs(4));
    if is_open() {
        on_hit(Hit::Social, false);
    }
}

/// The channel's events, on a thread of their own, until it is stopped.
fn events_loop(s: &Social) {
    loop {
        match s.next_event(Duration::from_millis(500)) {
            Some(e) => {
                let first = matches!(e, Event::Up(_));
                let Taken { toast, always, then, phone } = model(|m| take(m, e));
                if first {
                    ask_all(true);
                }
                for op in then {
                    let _ = ask(op);
                }
                if let Some(toast) = toast {
                    show(toast, always, phone);
                }
                redraw();
            }
            None if s.is_stopped() => return,
            None => {}
        }
    }
}

/// What an event brought besides the model's change.
#[derive(Debug, Default)]
struct Taken {
    /// A notice to show,
    toast: Option<Toast>,
    /// shown even with the notices off (joining).
    always: bool,
    /// Requests to make (a list to ask for again).
    then: Vec<Op>,
    /// The phone's sender and text, when they differ from the card's lines (a crew message).
    phone: Option<(String, String)>,
}

/// An event into the model.
fn take(m: &mut Model, e: Event) -> Taken {
    match e {
        Event::Up(a) => {
            m.status = Status::Up(a);
            m.note = None;
            Taken::default()
        }
        Event::Down(d) => {
            m.status = Status::Down(d);
            Taken::default()
        }
        Event::Answer { op, result, .. } => {
            answered(m, op, result);
            Taken::default()
        }
        Event::Push(p) => pushed(m, p),
    }
}

fn answered(m: &mut Model, op: &str, result: Result<Json, channel::Fault>) {
    let data = match result {
        Ok(data) => data,
        Err(f) => {
            match (op, f.code.as_str()) {
                ("crew_messages" | "crew_send", "no_crew" | "not_found") => m.crew = Some(None),
                // The launcher could not ask the server: the lists stay as they were.
                ("friends" | "invites" | "crew_messages" | "notifications" | "set_state", _) => {}
                (_, "rate_limited") => m.note = Some(t("social.note.rate_limited")),
                (_, "not_ready") => m.note = Some(t("social.note.not_ready")),
                (_, "offline") => m.note = Some(t("social.note.offline")),
                (_, code) => m.note = Some(tf("social.note.failed", &[&if f.message.is_empty() { code.to_owned() } else { f.message.clone() }])),
            }
            if op == "invite_accept" {
                m.accepting = None;
            }
            tracing::info!("social: {op} not answered ({})", f.code);
            return;
        }
    };
    match op {
        "friends" => m.friends = Some(data.get("friends").items().iter().map(friend_of).collect()),
        "invites" => m.invites = Some(data.get("invites").items().iter().map(invite_of).collect()),
        "crew_messages" => {
            let crew = data.get("crew");
            m.crew = Some(Some((crew.get("tag").text(), crew.get("name").text())));
            let mut list: Vec<Message> = data.get("messages").items().iter().map(message_of).collect();
            // Newest first, whichever order the launcher gave them in.
            list.sort_by(|a, b| b.at.cmp(&a.at));
            list.truncate(MESSAGES_KEPT);
            m.messages = list;
        }
        "crew_send" => {
            let msg = message_of(data.get("message"));
            if !m.messages.iter().any(|x| !x.id.is_empty() && x.id == msg.id) {
                m.messages.insert(0, msg);
                m.messages.truncate(MESSAGES_KEPT);
            }
            m.note = None;
        }
        "notifications" => {
            for item in data.get("notifications").items() {
                let n = item.get("n").as_u64().unwrap_or(0);
                if let Some(notice) = notice_of(item, n) {
                    keep_notice(m, notice);
                }
            }
        }
        "invite_accept" => {
            let session = data.get("join").get("session_id").text();
            m.joining = Some(m.accepting.take().unwrap_or(session));
            m.note = None;
            tracing::info!("social: an invite accepted; the launcher restarts the game into the session");
        }
        "invite_decline" => m.note = Some(t("social.invite.declined")),
        _ => {}
    }
}

/// A push's notice for the Notices page, if it is one to keep.
fn notice_of(p: &Json, n: u64) -> Option<Notice> {
    let kind = p.get("push").text();
    let text = p.get("text").text();
    let shown = matches!(kind.as_str(), "friend_online" | "friend_request" | "invite" | "invite_gone" | "crew_message" | "achievement" | "notice");
    (shown && !text.trim().is_empty()).then(|| Notice { n, kind, text, at: p.get("at").text() })
}

fn keep_notice(m: &mut Model, notice: Notice) {
    if notice.n != 0 && m.notices.iter().any(|x| x.n == notice.n) {
        return;
    }
    m.last_n = m.last_n.max(notice.n);
    // Newest first by number.
    let at = m.notices.iter().position(|x| x.n < notice.n).unwrap_or(m.notices.len());
    m.notices.insert(at, notice);
    m.notices.truncate(NOTICES_KEPT);
}

fn pushed(m: &mut Model, p: Push) -> Taken {
    m.last_n = m.last_n.max(p.n);
    let as_json = Json::obj([("push", Json::str(p.kind.as_str())), ("text", Json::str(p.text.as_str())), ("at", Json::str(p.at.as_str()))]);
    if let Some(notice) = notice_of(&as_json, p.n) {
        keep_notice(m, notice);
    }
    let d = &p.data;
    let card = |kicker: String, name: String| Some(Toast { kicker, name, minimal: true, ..Toast::default() });
    match p.kind.as_str() {
        "friend_online" => {
            let name = d.get("name").text();
            if let Some(f) = m.friends.as_mut().and_then(|l| l.iter_mut().find(|f| f.id == d.get("id").id_text())) {
                f.state = d.get("state").text();
            }
            Taken { toast: card(t("social.toast.friend_online"), name), always: false, then: vec![Op::Friends], phone: None }
        }
        "invite" => {
            let line = tf("social.invite.row", &[&d.get("from").get("name").text(), &d.get("session").get("name").text()]);
            Taken { toast: card(t("social.toast.invite"), line), always: false, then: vec![Op::Invites], phone: None }
        }
        "invite_gone" => {
            let id = d.get("id").id_text();
            if let Some(l) = m.invites.as_mut() {
                l.retain(|i| i.id != id);
            }
            Taken::default()
        }
        "crew_message" => {
            let msg = message_of(d.get("message"));
            if !msg.id.is_empty() && m.messages.iter().any(|x| x.id == msg.id) {
                return Taken::default();
            }
            let tag = d.get("crew").get("tag").text();
            let line = format!("{}: {}", msg.author, cut(&msg.body, 60));
            let phone = (if tag.is_empty() { msg.author.clone() } else { format!("[{tag}] {}", msg.author) }, msg.body.clone());
            m.messages.insert(0, msg);
            m.messages.truncate(MESSAGES_KEPT);
            let kicker = if tag.is_empty() { t("social.toast.crew") } else { format!("[{tag}] {}", t("social.toast.crew")) };
            Taken { toast: card(kicker, line), phone: Some(phone), ..Taken::default() }
        }
        "join" => {
            let session = d.get("session_id").text();
            let name = m.accepting.take().unwrap_or(session);
            m.joining.get_or_insert(name);
            Taken { toast: card(t("social.toast.joining"), t("social.joining.short")), always: true, ..Taken::default() }
        }
        // `social_offline` comes with the channel's going down; `friend_request`, `achievement`,
        // `notice` and kinds not known yet are kept as notices only.
        _ => Taken::default(),
    }
}

fn friend_of(f: &Json) -> Friend {
    let s = f.get("session");
    let session = (!s.is_null() && !s.get("name").text().is_empty()).then(|| (s.get("name").text(), s.get("players").text(), s.get("max").text()));
    Friend { id: f.get("id").id_text(), name: f.get("name").text(), state: f.get("state").text(), session }
}

fn invite_of(i: &Json) -> Invite {
    let s = i.get("session");
    Invite {
        id: i.get("id").id_text(),
        from: i.get("from").get("name").text(),
        session: s.get("name").text(),
        lobby: s.get("lobby").text(),
        players: s.get("players").text(),
        max: s.get("max").text(),
        expires_at: i.get("expires_at").text(),
    }
}

fn message_of(x: &Json) -> Message {
    Message { id: x.get("id").id_text(), author: x.get("author").get("name").text(), body: x.get("body").text(), at: x.get("created_at").text() }
}

/// `s` cut to `most` characters, with "…" where it was cut.
fn cut(s: &str, most: usize) -> String {
    let s = s.replace(['\n', '\r', '\t'], " ");
    if s.chars().count() <= most { s } else { s.chars().take(most.saturating_sub(1)).collect::<String>() + "…" }
}

/// An RFC 3339 time (`2026-12-13T21:00:00Z`, `...+01:00`) as the player's clock shows it.
fn time_text(at: &str) -> String {
    rfc3339_secs(at).map_or_else(|| at.to_owned(), crate::achievements::when_text)
}

/// Seconds since 1970 of an RFC 3339 time.
fn rfc3339_secs(at: &str) -> Option<u64> {
    let b = at.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> { std::str::from_utf8(b.get(from..from + len)?).ok()?.parse().ok() };
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (y, mo, d, h, mi, s) = (num(0, 4)?, num(5, 2)?, num(8, 2)?, num(11, 2)?, num(14, 2)?, num(17, 2)?);
    let mut rest = &at[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        rest = frac.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let offset = match rest {
        "Z" | "z" => 0,
        r if r.len() == 6 && matches!(&r[..1], "+" | "-") && &r[3..4] == ":" => {
            let v = r[1..3].parse::<i64>().ok()? * 3600 + r[4..6].parse::<i64>().ok()? * 60;
            if r.starts_with('-') { -v } else { v }
        }
        _ => return None,
    };
    let days = palmline_hle::modules::achievements::days_from_civil(y, mo, d);
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + s - offset).ok()
}

// ------------------------------------------------------------------ notices

/// Hands a notice to the notices' thread: dropped when it is full, or when the notices are off
/// or the overlay is open, unless it is to show `always` (joining). `phone`: the phone's sender
/// and text when they differ from the card's kicker and name.
fn show(toast: Toast, always: bool, phone: Option<(String, String)>) {
    if !always && (!wanted().is_some_and(|w| w.on && w.notices != Notices::Off) || is_open()) {
        return;
    }
    if let Some(tx) = TOAST_TX.get() {
        let _ = tx.try_send((toast, phone));
    }
}

/// The notices' thread: on the phone as the game's own notice when so chosen and in a
/// multiplayer session (the game's feed queues them itself), else as our card, one at a time,
/// never while an achievement's shows.
fn notices(rx: Receiver<Shown>) {
    while let Ok((toast, phone)) = rx.recv() {
        if in_mp() && wanted().is_some_and(|w| w.notices == Notices::Phone) {
            let (from, text) = phone.unwrap_or_else(|| (toast.kicker.clone(), toast.name.clone()));
            if crate::phone::phone_message(&from, &text, None).is_ok() {
                tracing::info!("social: notice \"{}\" on the phone", toast.kicker);
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
        }
        let _turn = crate::achievements::NOTICE_TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        tracing::info!("social: notice \"{}\"", toast.kicker);
        overlay::toast(Some(look::toast_painter(toast)), ToastAt::TopRight);
        std::thread::sleep(SHOWN_FOR);
        overlay::toast(None, ToastAt::TopRight);
        std::thread::sleep(Duration::from_millis(300));
    }
}

// ------------------------------------------------------------------ the overlay

/// The pages: Friends, Invites, Crew chat, Notices (the last).
const PAGES: usize = 4;
const FRIENDS: usize = 0;
const INVITES: usize = 1;
const CREW: usize = 2;

/// What a row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Nothing,
    Friend(usize),
    Invite(usize),
    Write,
    Quick(usize),
    Message(usize),
    Notice(usize),
}

/// The overlay while it is open.
#[derive(Debug, Default)]
struct View {
    page: usize,
    picked: usize,
    /// Characters go to the message.
    typing: bool,
    draft: String,
    /// The invite Enter was pressed on once: a second Enter joins.
    confirm: Option<String>,
    /// What each row shown does.
    rows: Vec<Row>,
    shown: Option<look::Sheet>,
}

/// Whether the overlay is open.
pub(crate) fn is_open() -> bool {
    OPEN.load(Ordering::Acquire)
}

fn state_text(f: &Friend) -> String {
    match (f.state.as_str(), &f.session) {
        ("session", Some((name, players, max))) => tf("social.state.in_session", &[name, players, max]),
        ("session", None) => t("social.state.session"),
        ("online" | "story" | "away" | "offline", _) => t(&format!("social.state.{}", f.state)),
        (other, _) => other.to_owned(),
    }
}

/// A friend's place in the list: in a session, playing, online, away, offline.
fn rank(state: &str) -> u8 {
    match state {
        "session" => 0,
        "story" => 1,
        "online" => 2,
        "away" => 3,
        _ => 4,
    }
}

fn row(label: String, value: String, dim: bool) -> look::SheetRow {
    look::SheetRow { label, value, dim, ..look::SheetRow::default() }
}

impl View {
    /// The page as the look draws it, and what each row does. Offline: "Social offline" alone.
    fn sheet(&self, m: &Model, key: u8) -> (look::Sheet, Vec<Row>) {
        let closes = tf("social.closes", &[&gameinput::key_name(key)]);
        let Status::Up(account) = &m.status else {
            let sheet = look::Sheet {
                title: t("social.title"),
                closes,
                pages: vec![t("social.title")],
                rows: vec![row(t("social.offline"), String::new(), false)],
                detail_title: t("social.offline"),
                hints: t("social.hints.offline"),
                ..look::Sheet::default()
            };
            return (sheet, vec![Row::Nothing]);
        };
        let mut rows = Vec::new();
        let mut acts = Vec::new();
        let mut headings = Vec::new();
        let mut detail_title = String::new();
        let mut detail = Vec::new();
        let mut hints = t("social.hints");
        let mut push = |rows: &mut Vec<look::SheetRow>, r: look::SheetRow, act: Row| {
            rows.push(r);
            acts.push(act);
        };
        match self.page {
            FRIENDS => match &m.friends {
                None => push(&mut rows, row(t("social.loading"), String::new(), true), Row::Nothing),
                Some(list) if list.is_empty() => push(&mut rows, row(t("social.friends.none"), String::new(), true), Row::Nothing),
                Some(list) => {
                    let mut order: Vec<usize> = (0..list.len()).collect();
                    order.sort_by(|&a, &b| rank(&list[a].state).cmp(&rank(&list[b].state)).then_with(|| list[a].name.to_lowercase().cmp(&list[b].name.to_lowercase())));
                    let online = order.iter().filter(|&&i| list[i].state != "offline").count();
                    for (k, &i) in order.iter().enumerate() {
                        if k == 0 && online > 0 {
                            headings.push((rows.len(), tf("social.heading.online", &[&online])));
                        }
                        if k == online {
                            headings.push((rows.len(), tf("social.heading.offline", &[&(list.len() - online)])));
                        }
                        let f = &list[i];
                        push(&mut rows, row(f.name.clone(), state_text(f), f.state == "offline"), Row::Friend(i));
                    }
                }
            },
            INVITES => {
                hints = t("social.hints.invites");
                match &m.invites {
                    None => push(&mut rows, row(t("social.loading"), String::new(), true), Row::Nothing),
                    Some(list) if list.is_empty() => push(&mut rows, row(t("social.invites.none"), String::new(), true), Row::Nothing),
                    Some(list) => {
                        for (i, inv) in list.iter().enumerate() {
                            let value = if self.confirm.as_deref() == Some(inv.id.as_str()) {
                                t("social.invite.again")
                            } else {
                                format!("{}/{}", inv.players, inv.max)
                            };
                            push(&mut rows, row(tf("social.invite.row", &[&inv.from, &inv.session]), value, false), Row::Invite(i));
                        }
                    }
                }
            }
            CREW => match &m.crew {
                None => push(&mut rows, row(t("social.loading"), String::new(), true), Row::Nothing),
                Some(None) => push(&mut rows, row(t("social.crew.none"), String::new(), true), Row::Nothing),
                Some(Some(_)) => {
                    if self.typing {
                        hints = t("social.hints.typing");
                    }
                    let draft = if self.typing {
                        format!("{}_", cut_tail(&self.draft, ROW_TEXT))
                    } else if self.draft.is_empty() {
                        t("social.crew.write.hint")
                    } else {
                        cut_tail(&self.draft, ROW_TEXT)
                    };
                    push(&mut rows, row(t("social.crew.write"), draft, !self.typing && self.draft.is_empty()), Row::Write);
                    headings.push((rows.len(), t("social.crew.heading.quick")));
                    for q in 0..QUICK {
                        push(&mut rows, row(t(&format!("social.quick.{}", q + 1)), String::new(), false), Row::Quick(q));
                    }
                    headings.push((rows.len(), tf("social.crew.heading.messages", &[&m.messages.len()])));
                    if m.messages.is_empty() {
                        push(&mut rows, row(t("social.crew.empty"), String::new(), true), Row::Nothing);
                    }
                    for (i, msg) in m.messages.iter().enumerate() {
                        push(&mut rows, row(msg.author.clone(), cut(&msg.body, ROW_TEXT), false), Row::Message(i));
                    }
                }
            },
            // The notices.
            _ => {
                if m.notices.is_empty() {
                    push(&mut rows, row(t("social.notices.none"), String::new(), true), Row::Nothing);
                }
                for (i, n) in m.notices.iter().enumerate() {
                    push(&mut rows, row(cut(&n.text, ROW_TEXT), time_text(&n.at), false), Row::Notice(i));
                }
            }
        }
        let picked = self.picked.min(rows.len().saturating_sub(1));
        match acts.get(picked).copied().unwrap_or(Row::Nothing) {
            Row::Friend(i) => {
                if let Some(f) = m.friends.as_ref().and_then(|l| l.get(i)) {
                    detail_title = f.name.clone();
                    detail = vec![state_text(f), tf("social.detail.id", &[&f.id])];
                }
            }
            Row::Invite(i) => {
                if let Some(inv) = m.invites.as_ref().and_then(|l| l.get(i)) {
                    detail_title = inv.session.clone();
                    detail = vec![
                        tf("social.invite.detail", &[&inv.from, &inv.session, &inv.lobby, &inv.players, &inv.max]),
                        t(match (self.confirm.as_deref() == Some(inv.id.as_str()), look::pad_used_last()) {
                            (true, false) => "social.invite.confirm",
                            (true, true) => "social.invite.confirm.pad",
                            (false, false) => "social.invite.about",
                            (false, true) => "social.invite.about.pad",
                        }),
                    ];
                    if !inv.expires_at.is_empty() {
                        detail.push(tf("social.invite.expires", &[&time_text(&inv.expires_at)]));
                    }
                }
            }
            Row::Write => {
                detail_title = t("social.crew.write");
                detail = vec![t(if self.typing { "social.crew.detail.typing" } else { "social.crew.detail.write" })];
                if !self.draft.is_empty() {
                    detail.push(self.draft.clone());
                }
            }
            Row::Quick(q) => {
                detail_title = t("social.crew.heading.quick");
                let how = if look::pad_used_last() { "social.crew.detail.quick.pad" } else { "social.crew.detail.quick" };
                detail = vec![t(how), t(&format!("social.quick.{}", q + 1))];
            }
            Row::Message(i) => {
                if let Some(msg) = m.messages.get(i) {
                    detail_title = msg.author.clone();
                    detail = vec![msg.body.clone(), time_text(&msg.at)];
                }
            }
            Row::Notice(i) => {
                if let Some(n) = m.notices.get(i) {
                    detail_title = t("social.tab.notices");
                    detail = vec![n.text.clone(), time_text(&n.at)];
                }
            }
            Row::Nothing => {
                detail_title = t("social.title");
                detail = vec![t("social.about")];
            }
        }
        let note = match &m.joining {
            Some(session) => Some(tf("social.joining", &[session])),
            None => m.note.clone(),
        };
        let crew = match &m.crew {
            Some(Some((tag, name))) if !tag.is_empty() || !name.is_empty() => format!(" · [{tag}] {name}"),
            _ => String::new(),
        };
        let sheet = look::Sheet {
            title: t("social.title"),
            closes,
            pages: vec![t("social.tab.friends"), t("social.tab.invites"), t("social.tab.crew"), t("social.tab.notices")],
            page: self.page,
            headings,
            rows,
            picked,
            detail_title,
            detail,
            hints,
            note,
            legend: format!("{}{crew}", tf("social.legend", &[&account.name, &account.id])),
        };
        (sheet, acts)
    }

    fn turn(&mut self, forward: bool) {
        self.page = (self.page + if forward { 1 } else { PAGES - 1 }) % PAGES;
        self.picked = 0;
        self.confirm = None;
        self.set_typing(false);
    }

    fn set_typing(&mut self, on: bool) {
        if self.typing != on {
            self.typing = on;
            modkeys::set_typing(on);
        }
    }

    /// The menu's actions (bits of `look::UP`, ...); false: it is to close.
    fn act(&mut self, bits: u32, m: &mut Model) -> bool {
        let row = self.rows.get(self.picked).copied().unwrap_or(Row::Nothing);
        if self.typing {
            // Q, E, Space and the like are characters now; only Enter and Esc act.
            if bits & look::CONFIRM != 0 {
                let body = self.draft.trim().to_owned();
                if !body.is_empty() && send(&body, m) {
                    self.draft.clear();
                }
                self.set_typing(false);
            } else if bits & look::BACK != 0 {
                self.set_typing(false);
            }
            return true;
        }
        if bits & look::BACK != 0 {
            if self.confirm.take().is_some() {
                return true;
            }
            return false;
        }
        let count = self.rows.len().max(1);
        if bits & look::UP != 0 {
            self.picked = self.picked.saturating_sub(1);
            self.confirm = None;
        }
        if bits & look::DOWN != 0 {
            self.picked = (self.picked + 1).min(count - 1);
            self.confirm = None;
        }
        if bits & (look::LEFT | look::PREV_PAGE) != 0 && matches!(m.status, Status::Up(_)) {
            self.turn(false);
        }
        if bits & (look::RIGHT | look::NEXT_PAGE) != 0 && matches!(m.status, Status::Up(_)) {
            self.turn(true);
        }
        if bits & look::CONFIRM != 0 {
            match row {
                Row::Invite(i) => {
                    if let Some(inv) = m.invites.as_ref().and_then(|l| l.get(i)).cloned() {
                        if self.confirm.as_deref() == Some(inv.id.as_str()) {
                            self.confirm = None;
                            m.note = Some(match ask(Op::InviteAccept(inv.id.clone())) {
                                Ok(_) => {
                                    m.accepting = Some(inv.session.clone());
                                    tf("social.joining", &[&inv.session])
                                }
                                Err(why) => why,
                            });
                        } else {
                            self.confirm = Some(inv.id);
                        }
                    }
                }
                Row::Write => self.set_typing(true),
                Row::Quick(q) => {
                    send(&t(&format!("social.quick.{}", q + 1)), m);
                }
                _ => {}
            }
        }
        if bits & look::RESET != 0
            && let Row::Invite(i) = row
            && let Some(inv) = m.invites.as_ref().and_then(|l| l.get(i)).cloned()
        {
            self.confirm = None;
            match ask(Op::InviteDecline(inv.id.clone())) {
                Ok(_) => {
                    if let Some(l) = m.invites.as_mut() {
                        l.retain(|x| x.id != inv.id);
                    }
                }
                Err(why) => m.note = Some(why),
            }
        }
        true
    }

    /// A character typed into the message.
    fn typed(&mut self, c: char) {
        if !self.typing {
            return;
        }
        if c == '\u{8}' {
            self.draft.pop();
        } else if !c.is_control() && self.draft.chars().count() < channel::BODY_MAX {
            self.draft.push(c);
        }
    }

    /// The mouse: a click picks a row (a second click acts as Enter), a tab turns to it, the
    /// wheel moves the pick, the right button goes back. False: it is to close.
    fn mouse(&mut self, hit: SheetHit, what: MenuMouse, m: &mut Model) -> bool {
        match what {
            MenuMouse::RightDown => return self.act(look::BACK, m),
            MenuMouse::Wheel(d) if d > 0 => return self.act(look::UP, m),
            MenuMouse::Wheel(d) if d < 0 => return self.act(look::DOWN, m),
            MenuMouse::LeftDown => match hit {
                SheetHit::Row(i) if i == self.picked => return self.act(look::CONFIRM, m),
                SheetHit::Row(i) => {
                    self.set_typing(false);
                    self.confirm = None;
                    self.picked = i.min(self.rows.len().saturating_sub(1));
                }
                SheetHit::Page(p) if p < PAGES && matches!(m.status, Status::Up(_)) => {
                    self.page = p;
                    self.picked = 0;
                    self.confirm = None;
                    self.set_typing(false);
                }
                _ => {}
            },
            _ => {}
        }
        true
    }

    /// Shows it as it is now.
    fn draw(&mut self, key: u8) {
        let (sheet, rows) = model(|m| self.sheet(m, key));
        self.rows = rows;
        self.picked = sheet.picked;
        if !look::show_sheet_sized(&sheet, SheetSize::Full) {
            tracing::warn!("social: the overlay cannot be painted");
        }
        self.shown = Some(sheet);
    }
}

/// The end of `s` that fits `most` characters, with "…" before it where it was cut.
fn cut_tail(s: &str, most: usize) -> String {
    let n = s.chars().count();
    if n <= most { s.to_owned() } else { "…".to_owned() + &s.chars().skip(n - most + 1).collect::<String>() }
}

/// Sends a crew message; whether it went.
fn send(body: &str, m: &mut Model) -> bool {
    match ask(Op::CrewSend(body.to_owned())) {
        Ok(_) => {
            m.note = Some(t("social.crew.sending"));
            true
        }
        Err(why) => {
            m.note = Some(if why == t("social.note.rate_limited") { t("social.crew.wait") } else { why });
            false
        }
    }
}

fn close(view: &mut Option<View>) {
    if let Some(mut v) = view.take() {
        v.set_typing(false);
        look::hide_sheet();
        OPEN.store(false, Ordering::Release);
        modkeys::set_menu_open(false);
        palmline_hle::settings::set_page_open(false);
        model(|m| m.note = None);
    }
}

/// Draws the overlay again if it is open (the channel brought something).
fn redraw() {
    let key = wanted().map_or(DEFAULT_KEY, |w| w.key);
    if let Some(v) = lock(&VIEW).as_mut() {
        v.draw(key);
    }
}

/// The input, from the mod menu's handler (`crate::modmenu::on_hit`) after the achievements
/// list's: true when it was the overlay's. Its key and buttons open it (not over the F1 or F2
/// menu or the achievements list, nor while the mod is off); while it is open everything but a
/// key being bound is its, and its key, F2's or Esc close it.
pub(crate) fn on_hit(hit: Hit, f2_open: bool) -> bool {
    if !is_open() {
        if hit != Hit::Social {
            return false;
        }
        let Some(w) = wanted().filter(|w| w.on) else { return true };
        if f2_open || look::is_open() || crate::achievements::is_open() {
            return true;
        }
        let mut view = lock(&VIEW);
        let mut v = View::default();
        v.draw(w.key);
        *view = Some(v);
        OPEN.store(true, Ordering::Release);
        modkeys::set_menu_open(true);
        palmline_hle::settings::set_page_open(true);
        drop(view);
        tracing::info!("social: the overlay opened");
        // Fresh lists, unless asked for a moment ago.
        let stale = model(|m| matches!(m.status, Status::Up(_)) && m.asked_at.is_none_or(|t| t.elapsed() >= REFRESH_EVERY));
        if stale {
            ask_all(false);
        }
        return true;
    }
    let key = wanted().map_or(DEFAULT_KEY, |w| w.key);
    let mut view = lock(&VIEW);
    let Some(v) = view.as_mut() else { return false };
    let keep = match hit {
        Hit::Captured(_) => return false,
        Hit::Social | Hit::Menu => false,
        Hit::List | Hit::Slot(_) => true,
        Hit::Actions(bits) => model(|m| v.act(bits, m)),
        Hit::Char(c) => {
            v.typed(c);
            true
        }
        Hit::Mouse { at, client, what } => {
            let Some(sheet) = v.shown.as_ref() else { return true };
            let Some((point, output)) = overlay::painted_point((at.0 as f32, at.1 as f32), client) else { return true };
            if what == MenuMouse::Move {
                return true;
            }
            let found = look::sheet_hit(sheet, SheetSize::Full, point, output);
            model(|m| v.mouse(found, what, m))
        }
    };
    if keep {
        v.draw(key);
    } else {
        close(&mut view);
        tracing::info!("social: the overlay closed");
    }
    true
}

// ------------------------------------------------------------------ F1 › Mods

/// Its row on the Mods page; none before [`start`].
pub(crate) fn builtin() -> Option<Builtin> {
    let w = wanted()?;
    Some(Builtin {
        id: ID.into(),
        name: t("modmenu.builtin.social"),
        on: w.on,
        live: true,
        fixed: None,
        about: vec![tf("modmenu.builtin.social.about", &[&gameinput::key_name(w.key), &pad_name(w.pad)])],
    })
}

/// The switch from the Mods page: at once, kept for the next start.
pub(crate) fn set_on(on: bool) -> Option<String> {
    let w = change(|w| w.on = on)?;
    palmline_hle::settings::ask_kept(ON, (!on).then_some("0"));
    apply_keys(&w);
    if on {
        connect();
    } else {
        close(&mut lock(&VIEW));
        disconnect();
    }
    tracing::info!("social: {} (F1 > Mods)", if on { "on" } else { "off: nothing connects, no notices, its key is the game's again" });
    None
}

/// Keys offered for the overlay: ones the game's keyboard controls, the car radio and the
/// achievements list leave free (and the one in use).
fn overlay_keys(now: u8) -> Vec<u8> {
    const OFFERED: [u8; 12] = [0x7A, 0x7B, 0x73, 0x2D, 0x24, 0x23, b'J', b'K', b'L', b'U', b'I', b'O'];
    let mut taken: Vec<u8> = gameinput::mouse::bound_keys().into_iter().flat_map(|(_, vks)| vks).collect();
    if let Some(r) = crate::radio::status() {
        taken.push(r.wanted.key);
    }
    taken.extend(crate::achievements::key());
    let mut keys: Vec<u8> = OFFERED.into_iter().filter(|vk| *vk == now || !taken.contains(vk)).collect();
    if !keys.contains(&now) {
        keys.insert(0, now);
    }
    keys
}

/// The choices of each setting in the player's language, the one chosen and the default.
fn choices(key: &str, w: &Wanted) -> (Vec<String>, usize, usize) {
    match key {
        TOASTS => (
            vec![t("modmenu.word.off"), t("modmenu.social.toasts.card"), t("modmenu.social.toasts.phone")],
            NOTICES.iter().position(|(n, _)| *n == w.notices).unwrap_or(0),
            NOTICES.iter().position(|(n, _)| *n == Notices::Phone).unwrap_or(0),
        ),
        KEY => {
            let keys = overlay_keys(w.key);
            let names = keys.iter().map(|&k| gameinput::key_name(k)).collect();
            (names, keys.iter().position(|&k| k == w.key).unwrap_or(0), keys.iter().position(|&k| k == DEFAULT_KEY).unwrap_or(0))
        }
        PAD => {
            let mut names: Vec<String> = SOCIAL_PADS.iter().map(|p| p.0.to_owned()).collect();
            names.push(t("modmenu.social.pad.none"));
            (names, w.pad.min(SOCIAL_PADS.len()), 0)
        }
        _ => (Vec::new(), 0, 0),
    }
}

/// Its settings on the Mod settings page, under its own heading: its state, then each setting.
pub(crate) fn settings_items() -> Vec<SettingItem> {
    use palmline_modhost::menu::{own_choice, own_info};
    let Some(w) = wanted() else { return Vec::new() };
    let heading = t("modmenu.builtin.social");
    let state = match (CONFIG.get().is_some_and(Option::is_some), model(|m| m.status.clone())) {
        (false, _) => t("modmenu.social.status.none"),
        (true, Status::Up(a)) => tf("modmenu.social.status.online", &[&a.name]),
        (true, Status::Down(_)) => t("modmenu.social.status.offline"),
    };
    let mut out =
        vec![own_info(ID, &heading, "social_status", t("modmenu.social.status"), t("modmenu.social.status.about"), state)];
    for key in [TOASTS, KEY, PAD] {
        let (list, chosen, default) = choices(key, &w);
        let name = key.trim_start_matches("social_");
        let (label, about) = (t(&format!("modmenu.social.{name}")), t(&format!("modmenu.social.{name}.about")));
        out.push(own_choice(ID, &heading, key, label, about, list, chosen, default));
    }
    out
}

/// A setting changed on the Mod settings page to the choice `text`: at once, kept in the menu's
/// file when the page's call returns.
pub(crate) fn set_setting(key: &str, text: &str) {
    let Some(w) = wanted() else { return };
    let (list, _, _) = choices(key, &w);
    let Some(at) = list.iter().position(|c| c == text) else { return };
    let kept_as = match key {
        TOASTS => {
            let (notices, kept) = NOTICES[at.min(NOTICES.len() - 1)];
            change(|w| w.notices = notices);
            kept.to_owned()
        }
        KEY => {
            let vk = overlay_keys(w.key)[at];
            if let Some(w) = change(|w| w.key = vk) {
                apply_keys(&w);
            }
            gameinput::key_name(vk)
        }
        PAD => {
            if let Some(w) = change(|w| w.pad = at) {
                apply_keys(&w);
            }
            SOCIAL_PADS.get(at).map_or("none", |p| p.0).to_owned()
        }
        _ => return,
    };
    tracing::info!("social: {key} = {kept_as} (F1 > Mod settings)");
    palmline_hle::settings::ask_kept(key, Some(&kept_as));
}

#[cfg(test)]
mod tests {
    use super::*;
    use palmline_net::social::Account;

    fn up() -> Model {
        Model { status: Status::Up(Account { id: "P-1".into(), name: "Sunrunner".into(), crew_tag: "PALM".into() }), ..Model::default() }
    }

    fn json(text: &str) -> Json {
        palmline_net::social::json::parse(text).unwrap()
    }

    #[test]
    fn offline_shows_social_offline_alone() {
        for status in [Status::Down(Down::Connecting), Status::Down(Down::NoLauncher), Status::Down(Down::SignedOut)] {
            let m = Model { status, friends: Some(vec![Friend { name: "Ana".into(), ..Friend::default() }]), ..Model::default() };
            let (sheet, rows) = View::default().sheet(&m, DEFAULT_KEY);
            assert_eq!(sheet.rows.len(), 1);
            assert_eq!(sheet.rows[0].label, t("social.offline"));
            assert_eq!(sheet.pages.len(), 1, "the look needs a page");
            assert!(sheet.detail.is_empty());
            assert_eq!(rows, [Row::Nothing]);
        }
    }

    #[test]
    fn friends_are_listed_online_first_with_what_they_play() {
        let mut m = up();
        answered(
            &mut m,
            "friends",
            Ok(json(
                r#"{"friends":[{"id":"P3","name":"Bo","state":"offline"},{"id":"P2","name":"Ana","state":"session","session":{"name":"Night run","players":2,"max":8,"joinable":true}},{"id":"P4","name":"Cy","state":"story"}]}"#,
            )),
        );
        let (sheet, rows) = View::default().sheet(&m, DEFAULT_KEY);
        let labels: Vec<&str> = sheet.rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["Ana", "Cy", "Bo"]);
        assert!(sheet.rows[0].value.contains("Night run") && sheet.rows[0].value.contains("2/8"), "{:?}", sheet.rows[0].value);
        assert!(sheet.rows[2].dim, "offline is greyed");
        assert_eq!(sheet.headings.iter().map(|h| h.0).collect::<Vec<_>>(), [0, 2]);
        assert_eq!(rows[0], Row::Friend(1));
        assert!(sheet.detail.iter().any(|l| l.contains("P2")), "the account ID, never an address");
    }

    #[test]
    fn an_invite_joins_on_the_second_enter_and_space_declines() {
        let mut m = up();
        answered(
            &mut m,
            "invites",
            Ok(json(r#"{"invites":[{"id":"41","from":{"id":"P2","name":"Ana"},"session":{"name":"Night run","lobby":"friends","players":2,"max":8},"expires_at":"2026-12-13T21:30:00Z"}]}"#)),
        );
        let mut v = View { page: INVITES, ..View::default() };
        let (sheet, rows) = v.sheet(&m, DEFAULT_KEY);
        v.rows = rows;
        assert_eq!(sheet.rows[0].label, tf("social.invite.row", &[&"Ana", &"Night run"]));
        assert!(v.act(look::CONFIRM, &mut m));
        assert_eq!(v.confirm.as_deref(), Some("41"), "the first Enter only asks");
        let (sheet, _) = v.sheet(&m, DEFAULT_KEY);
        assert_eq!(sheet.rows[0].value, t("social.invite.again"));
        // Esc takes the question back first.
        assert!(v.act(look::BACK, &mut m));
        assert!(v.confirm.is_none());
        // With no channel the second Enter says why (offline) rather than doing nothing.
        v.act(look::CONFIRM, &mut m);
        v.act(look::CONFIRM, &mut m);
        assert_eq!(m.note.as_deref(), Some(t("social.note.offline").as_str()));
        // The launcher's answer: joining.
        m.accepting = Some("Night run".into());
        answered(&mut m, "invite_accept", Ok(json(r#"{"join":{"session_id":"s9","restart":true}}"#)));
        assert_eq!(m.joining.as_deref(), Some("Night run"));
        let (sheet, _) = v.sheet(&m, DEFAULT_KEY);
        assert_eq!(sheet.note, Some(tf("social.joining", &[&"Night run"])));
        // The launcher does not know the game's build yet.
        let mut m2 = up();
        answered(&mut m2, "invite_accept", Err(channel::Fault { code: "not_ready".into(), message: String::new() }));
        assert_eq!(m2.note.as_deref(), Some(t("social.note.not_ready").as_str()));
    }

    #[test]
    fn the_crew_chat_types_with_the_keyboard_and_keeps_q_and_space_as_characters() {
        let mut m = up();
        answered(
            &mut m,
            "crew_messages",
            Ok(json(
                r#"{"crew":{"id":"c7","tag":"PALM","name":"Palm Crew"},"messages":[{"id":"500","author":{"id":"P2","name":"Ana"},"body":"old","created_at":"2026-12-13T20:00:00Z"},{"id":"501","author":{"id":"P2","name":"Ana"},"body":"new","created_at":"2026-12-13T21:00:00Z"}]}"#,
            )),
        );
        assert_eq!(m.messages[0].body, "new", "newest first");
        let mut v = View { page: CREW, ..View::default() };
        let (sheet, rows) = v.sheet(&m, DEFAULT_KEY);
        v.rows = rows;
        assert_eq!(v.rows[0], Row::Write);
        assert_eq!(v.rows[1], Row::Quick(0));
        assert_eq!(v.rows[QUICK + 1], Row::Message(0));
        assert!(sheet.legend.contains("[PALM] Palm Crew"));
        assert!(v.act(look::CONFIRM, &mut m));
        assert!(v.typing);
        for c in "Qe x".chars() {
            v.typed(c);
        }
        // Q and Space are pressed as page and reset keys too: ignored while typing.
        assert!(v.act(look::PREV_PAGE | look::RESET, &mut m));
        assert_eq!((v.page, v.draft.as_str()), (CREW, "Qe x"));
        v.typed('\u{8}');
        assert_eq!(v.draft, "Qe ");
        assert!(v.act(look::BACK, &mut m), "Esc stops typing, the overlay stays");
        assert!(!v.typing && v.draft == "Qe ", "the draft is kept");
        for _ in 0..600 {
            v.typing = true;
            v.typed('x');
        }
        assert_eq!(v.draft.chars().count(), channel::BODY_MAX);
        // A crew message pushed comes first; a second time it is not doubled.
        let p = Push {
            kind: "crew_message".into(),
            n: 5,
            at: "2026-12-13T21:05:00Z".into(),
            text: "[PALM] Bo: hi".into(),
            data: json(r#"{"crew":{"id":"c7"},"message":{"id":"502","author":{"id":"P3","name":"Bo"},"body":"hi","created_at":"2026-12-13T21:05:00Z"}}"#),
        };
        let toast = pushed(&mut m, p.clone()).toast.expect("a notice");
        assert_eq!(toast.kicker, t("social.toast.crew"), "a crew of an id alone: no tag");
        assert_eq!(m.messages[0].body, "hi");
        assert!(pushed(&mut m, p).toast.is_none());
        assert_eq!(m.messages.len(), 3);
        assert_eq!(m.notices.len(), 1);
    }

    #[test]
    fn no_crew_says_so_and_pushes_fill_the_notices() {
        let mut m = up();
        answered(&mut m, "crew_messages", Err(channel::Fault { code: "no_crew".into(), message: String::new() }));
        assert_eq!(m.crew, Some(None));
        let v = View { page: CREW, ..View::default() };
        let (sheet, _) = v.sheet(&m, DEFAULT_KEY);
        assert_eq!(sheet.rows[0].label, t("social.crew.none"));
        answered(
            &mut m,
            "notifications",
            Ok(json(r#"{"notifications":[{"push":"friend_request","n":1,"at":"2026-12-13T20:00:00Z","text":"Leo wants to be friends","data":{}},{"push":"join","n":2,"text":"x","data":{}}],"next":2}"#)),
        );
        assert_eq!(m.notices.len(), 1, "a join is no notice");
        let taken = pushed(
            &mut m,
            Push { kind: "friend_online".into(), n: 3, at: String::new(), text: "Ana is online".into(), data: json(r#"{"id":"P2","name":"Ana","state":"story"}"#) },
        );
        assert_eq!(taken.toast.map(|t| t.name), Some("Ana".to_owned()));
        assert_eq!(taken.then, [Op::Friends], "the list asked for again");
        assert_eq!(m.notices[0].text, "Ana is online", "newest first");
        assert_eq!(m.last_n, 3);
        assert!(pushed(&mut m, Push { kind: "mp_season".into(), n: 4, at: String::new(), text: "new".into(), data: Json::Null }).toast.is_none());
        assert_eq!(m.notices.len(), 2, "a kind not known is left alone");
        let v = View { page: PAGES - 1, ..View::default() };
        let (sheet, _) = v.sheet(&m, DEFAULT_KEY);
        assert_eq!(sheet.rows.len(), 2);
    }

    #[test]
    fn times_read_as_rfc_3339() {
        assert_eq!(rfc3339_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(rfc3339_secs("2026-12-13T21:00:00Z"), Some(1_797_195_600));
        assert_eq!(rfc3339_secs("2026-12-13T22:00:00.123+01:00"), Some(1_797_195_600));
        assert_eq!(rfc3339_secs("2026-12-13T20:30:00-00:30"), Some(1_797_195_600));
        assert_eq!(rfc3339_secs("yesterday"), None);
        assert_eq!(time_text("soon"), "soon");
    }

    #[test]
    fn the_keys_offered_are_free_and_named_both_ways() {
        for vk in overlay_keys(DEFAULT_KEY) {
            let name = gameinput::key_name(vk);
            assert_eq!(gameinput::key_by_name(&name), Some(vk), "{name}");
            assert_ne!(vk, modkeys::MENU_KEY);
        }
        assert!(overlay_keys(b'W').contains(&b'W'), "the key in use");
        assert_eq!(cut("abcdef", 4), "abc…");
        assert_eq!(cut_tail("abcdef", 4), "…def");
    }
}
