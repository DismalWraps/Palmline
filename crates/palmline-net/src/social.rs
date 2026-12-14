// SPDX-License-Identifier: GPL-3.0-or-later
//! The game's end of Palmline Social's local control channel (design §8.5):
//! the in-game overlay talks to the **launcher**, never to the server, and
//! the game holds no account token. The launcher passes at each start, in
//! the environment only:
//!
//! - `PALMLINE_SOCIAL_PIPE` (the Windows launcher's named pipe,
//!   `\\.\pipe\palmline-social-<hex>`) or `PALMLINE_SOCIAL_ADDR` (the Linux
//!   launcher's: `127.0.0.1:<port>` for a game under Wine or Proton, or a
//!   unix socket's path for a native one);
//! - `PALMLINE_SOCIAL_KEY`, the key of this launcher start.
//!
//! Without them Social is off and nothing connects ([`Config::from_env`]).
//! Only the local machine is ever reached: a pipe of this machine
//! (`\\.\pipe\`), a loopback address, a socket file.
//!
//! The line codec: UTF-8 JSON ([`json`]), one object a line, at most
//! [`LINE_MAX`] bytes. The first line is `hello` with the key; then requests
//! (`{id, op, ...}`) answered as `{id, ok, data}` or `{id, ok: false,
//! error, message}`, and pushes from the launcher (`{push, n, at, text,
//! data}`).
//!
//! [`Social`] runs the channel on a thread of its own: it connects, says
//! hello, writes the requests queued ([`Social::request`]: never blocks, at
//! most [`QUEUE`] waiting, the launcher's rate limits kept here too:
//! [`limits`]) and hands what comes back to [`Social::next_event`] (at most
//! [`EVENTS`] kept, the oldest dropped). A connection that fails or ends is
//! tried again every 30 s ([`Options::retry`]), except after a wrong key,
//! which a launcher start never makes right. A session's ticket that comes
//! with a `join` is dropped at once: the launcher restarts the game into the
//! session (v1), the game neither keeps nor passes it on. Neither the key
//! nor the ticket is ever logged.

pub mod json;
pub mod limits;
mod link;

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use json::Json;
use limits::Limits;

/// The protocol's version.
pub const PROTO: u64 = 1;
/// The longest line, either way: 16 KiB.
pub const LINE_MAX: usize = 16 * 1024;
/// The longest crew message, in characters.
pub const BODY_MAX: usize = 500;
/// Requests waiting to be written, at most.
pub const QUEUE: usize = 20;
/// Events waiting for the overlay, at most (the oldest go first).
pub const EVENTS: usize = 256;
/// Requests written and not answered yet, at most; more wait in the queue.
const IN_FLIGHT: usize = 32;

pub const PIPE_VAR: &str = "PALMLINE_SOCIAL_PIPE";
pub const ADDR_VAR: &str = "PALMLINE_SOCIAL_ADDR";
pub const KEY_VAR: &str = "PALMLINE_SOCIAL_KEY";

/// Where the launcher listens.
#[derive(Clone, PartialEq, Eq)]
pub enum Target {
    /// A named pipe of this machine.
    #[cfg(windows)]
    Pipe(String),
    /// A port on the loopback address.
    Tcp(SocketAddr),
    /// A unix socket.
    #[cfg(unix)]
    Unix(std::path::PathBuf),
}

impl Target {
    /// What kind it is, for the log (never its name or port).
    pub fn kind(&self) -> &'static str {
        match self {
            #[cfg(windows)]
            Target::Pipe(_) => "named pipe",
            Target::Tcp(_) => "loopback port",
            #[cfg(unix)]
            Target::Unix(_) => "unix socket",
        }
    }
}

/// The channel's address and key, as the launcher passed them.
#[derive(Clone)]
pub struct Config {
    pub target: Target,
    key: String,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Neither the key nor the pipe's name or port: they are this launcher start's secret.
        write!(f, "Config {{ target: {}, key: <hidden> }}", self.target.kind())
    }
}

impl Config {
    pub fn new(target: Target, key: &str) -> Result<Config, String> {
        if key.is_empty() || key.len() > 256 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(format!("{KEY_VAR} is no key"));
        }
        Ok(Config { target, key: key.to_owned() })
    }

    /// From the variables `get` reads: none (Social off) unless the key and
    /// a pipe or an address are set; an error for a value that is not one.
    /// The pipe comes first where both are set.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Option<Config>, String> {
        let get = |name: &str| get(name).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        let (key, pipe, addr) = (get(KEY_VAR), get(PIPE_VAR), get(ADDR_VAR));
        let Some(key) = key else { return Ok(None) };
        let target = match (pipe, addr) {
            #[cfg(windows)]
            (Some(pipe), _) => Target::Pipe(pipe_name(&pipe)?),
            (_, Some(addr)) => address(&addr)?,
            #[cfg(not(windows))]
            (Some(_), None) => return Err(format!("{PIPE_VAR} is a Windows pipe; this build reads {ADDR_VAR}")),
            (None, None) => return Ok(None),
        };
        Config::new(target, &key).map(Some)
    }
}

/// A pipe's name as given, if it is one of this machine's (`\\.\pipe\` and
/// a plain name): never a pipe of another machine.
#[cfg(windows)]
fn pipe_name(name: &str) -> Result<String, String> {
    const LOCAL: &str = r"\\.\pipe\";
    let rest = name.get(..LOCAL.len()).filter(|p| p.eq_ignore_ascii_case(LOCAL)).map(|_| &name[LOCAL.len()..]);
    match rest {
        Some(rest) if !rest.is_empty() && rest.len() <= 200 && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) => {
            Ok(name.to_owned())
        }
        _ => Err(format!("{PIPE_VAR} is no pipe of this machine")),
    }
}

/// An address: a loopback IP and port, or (unix) a socket's path, written
/// as a path or as `unix:<path>`.
fn address(text: &str) -> Result<Target, String> {
    #[cfg(unix)]
    {
        if let Some(path) = text.strip_prefix("unix:").or_else(|| text.starts_with('/').then_some(text)) {
            return Ok(Target::Unix(path.into()));
        }
    }
    match text.parse::<SocketAddr>() {
        Ok(addr) if addr.ip().is_loopback() && addr.port() != 0 => Ok(Target::Tcp(addr)),
        Ok(_) => Err(format!("{ADDR_VAR} is not on the loopback address: Social only talks to this machine's launcher")),
        Err(_) => Err(format!("{ADDR_VAR} is no address")),
    }
}

/// How long to wait.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Before another try after a connection failed or ended: 30 s.
    pub retry: Duration,
    /// For the hello's answer: 5 s.
    pub hello_wait: Duration,
    /// Between looks at the connection while nothing happens: 20 ms.
    pub poll: Duration,
}

impl Default for Options {
    fn default() -> Options {
        Options { retry: Duration::from_secs(30), hello_wait: Duration::from_secs(5), poll: Duration::from_millis(20) }
    }
}

/// When the next try is due.
#[derive(Clone, Copy, Debug)]
pub struct Retry {
    every: Duration,
    next: Option<Instant>,
}

impl Retry {
    pub fn new(every: Duration) -> Retry {
        Retry { every, next: None }
    }

    /// A try is due now (the first one at once).
    pub fn due(&self, now: Instant) -> bool {
        self.next.is_none_or(|t| now >= t)
    }

    /// How long until the next try.
    pub fn wait(&self, now: Instant) -> Duration {
        self.next.map_or(Duration::ZERO, |t| t.saturating_duration_since(now))
    }

    /// A try was made at `now`: the next one is due a full interval later.
    pub fn tried(&mut self, now: Instant) {
        self.next = Some(now + self.every);
    }
}

/// The player's account as the launcher names it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub crew_tag: String,
}

/// Why the channel is not up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Down {
    /// Not tried yet, or trying.
    Connecting,
    /// No launcher answered (none runs, or it closed its channel).
    NoLauncher,
    /// The connection ended.
    Closed,
    /// The launcher's Social is signed out or switched off (`offline`, `social_offline`).
    SignedOut,
    /// The launcher refused our key: never tried again in this run.
    BadKey,
    /// The launcher refused the hello for another reason (its code).
    Refused(String),
    /// [`Social::stop`] was called.
    Stopped,
}

/// The channel's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Up(Account),
    Down(Down),
}

/// A request of the overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    Friends,
    Invites,
    InviteAccept(String),
    InviteDecline(String),
    /// The active crew's messages, the newest 50, or those before a message's id.
    CrewMessages { before: Option<String> },
    CrewSend(String),
    /// The pushes after number `n` the launcher kept.
    Notifications { after: u64 },
    /// Where the player is: in the story (false) or in multiplayer (true).
    SetState { mp: bool },
}

impl Op {
    pub fn name(&self) -> &'static str {
        match self {
            Op::Friends => "friends",
            Op::Invites => "invites",
            Op::InviteAccept(_) => "invite_accept",
            Op::InviteDecline(_) => "invite_decline",
            Op::CrewMessages { .. } => "crew_messages",
            Op::CrewSend(_) => "crew_send",
            Op::Notifications { .. } => "notifications",
            Op::SetState { .. } => "set_state",
        }
    }

    /// The request's line, without its line break.
    pub fn line(&self, id: u64) -> String {
        let mut fields = vec![("id".to_owned(), Json::from(id)), ("op".to_owned(), Json::from(self.name()))];
        let mut add = |k: &str, v: Json| fields.push((k.to_owned(), v));
        match self {
            Op::Friends | Op::Invites => {}
            Op::InviteAccept(invite) | Op::InviteDecline(invite) => add("invite", id_json(invite)),
            Op::CrewMessages { before } => {
                if let Some(b) = before {
                    add("before", id_json(b));
                }
            }
            Op::CrewSend(body) => add("body", Json::str(body.as_str())),
            Op::Notifications { after } => add("after", Json::from(*after)),
            Op::SetState { mp } => add("state", Json::from(if *mp { "mp" } else { "story" })),
        }
        Json::Obj(fields).write()
    }
}

/// An id of the launcher's (an invite's, a message's): as text, which both
/// launchers read whether the server's ids are numbers or not.
fn id_json(id: &str) -> Json {
    Json::str(id)
}

/// Why a request was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The channel is not up.
    Offline,
    /// Over one of the limits ([`limits`]).
    RateLimited,
    /// [`QUEUE`] requests wait already.
    QueueFull,
    /// A crew message over [`BODY_MAX`] characters, an empty one, or a line over [`LINE_MAX`].
    TooLong,
}

/// An error answer: its code and its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    pub code: String,
    pub message: String,
}

/// A push of the launcher.
#[derive(Clone, Debug, PartialEq)]
pub struct Push {
    pub kind: String,
    pub n: u64,
    pub at: String,
    /// A line in the launcher's language.
    pub text: String,
    pub data: Json,
}

/// What the channel brings.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The hello was answered: the channel is up.
    Up(Account),
    /// The channel went down.
    Down(Down),
    /// A request's answer. `join`'s ticket is taken out of an `invite_accept` answer.
    Answer { id: u64, op: &'static str, result: Result<Json, Fault> },
    /// A push. `join`'s ticket is taken out of it.
    Push(Push),
}

struct State {
    status: Status,
    /// Requests waiting: their id and the op.
    queue: VecDeque<(u64, Op)>,
    next_id: u64,
    limits: Limits,
    events: VecDeque<Event>,
    dropped: u64,
    stop: bool,
}

struct Inner {
    state: Mutex<State>,
    /// The channel's thread: a request was queued, or stop.
    wake: Condvar,
    /// The overlay: an event came.
    event: Condvar,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn emit(&self, e: Event) {
        let mut s = self.lock();
        match &e {
            Event::Up(a) => s.status = Status::Up(a.clone()),
            Event::Down(d) => s.status = Status::Down(d.clone()),
            _ => {}
        }
        if s.events.len() >= EVENTS {
            s.events.pop_front();
            s.dropped += 1;
        }
        s.events.push_back(e);
        drop(s);
        self.event.notify_all();
    }
}

/// The channel, run on a thread of its own.
#[derive(Clone)]
pub struct Social {
    inner: Arc<Inner>,
}

impl Social {
    /// Starts the channel's thread. `client` names this program for the
    /// launcher ("palmline 2026.12.13").
    pub fn start(config: Config, client: &str, options: Options) -> std::io::Result<Social> {
        let inner = Arc::new(Inner {
            state: Mutex::new(State {
                status: Status::Down(Down::Connecting),
                queue: VecDeque::new(),
                next_id: 1,
                limits: Limits::default(),
                events: VecDeque::new(),
                dropped: 0,
                stop: false,
            }),
            wake: Condvar::new(),
            event: Condvar::new(),
        });
        let thread = inner.clone();
        let client = client.to_owned();
        std::thread::Builder::new().name("social: channel".into()).spawn(move || run(&thread, &config, &client, options))?;
        Ok(Social { inner })
    }

    /// The channel's state now.
    pub fn status(&self) -> Status {
        self.inner.lock().status.clone()
    }

    /// Queues `op`; its id, which its answer carries. Never waits.
    pub fn request(&self, op: Op) -> Result<u64, Refusal> {
        self.request_at(op, Instant::now())
    }

    fn request_at(&self, op: Op, now: Instant) -> Result<u64, Refusal> {
        if let Op::CrewSend(body) = &op {
            let n = body.trim().chars().count();
            if n == 0 || n > BODY_MAX {
                return Err(Refusal::TooLong);
            }
        }
        let mut s = self.inner.lock();
        if !matches!(s.status, Status::Up(_)) || s.stop {
            return Err(Refusal::Offline);
        }
        if s.queue.len() >= QUEUE {
            return Err(Refusal::QueueFull);
        }
        let id = s.next_id;
        if op.line(id).len() + 1 > LINE_MAX {
            return Err(Refusal::TooLong);
        }
        if !s.limits.allow(op.name(), now) {
            return Err(Refusal::RateLimited);
        }
        s.next_id += 1;
        s.queue.push_back((id, op));
        drop(s);
        self.inner.wake.notify_all();
        Ok(id)
    }

    /// The next event, waiting at most `wait`.
    pub fn next_event(&self, wait: Duration) -> Option<Event> {
        let s = self.inner.lock();
        let (mut s, _) = self
            .inner
            .event
            .wait_timeout_while(s, wait, |s| s.events.is_empty() && !s.stop)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        s.events.pop_front()
    }

    /// How many events were dropped because nobody took them.
    pub fn dropped(&self) -> u64 {
        self.inner.lock().dropped
    }

    /// Whether [`Social::stop`] was called.
    pub fn is_stopped(&self) -> bool {
        self.inner.lock().stop
    }

    /// Ends the channel: `bye` if it is up, then the thread ends. Nothing is tried again.
    pub fn stop(&self) {
        self.inner.lock().stop = true;
        self.inner.wake.notify_all();
        self.inner.event.notify_all();
    }
}

/// The channel's thread: tries, and tries again, until stopped.
fn run(inner: &Inner, config: &Config, client: &str, options: Options) {
    let mut retry = Retry::new(options.retry);
    loop {
        {
            let s = inner.lock();
            let now = Instant::now();
            let wait = retry.wait(now);
            let (s, _) = inner.wake.wait_timeout_while(s, wait, |s| !s.stop).unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.stop {
                break;
            }
        }
        if !retry.due(Instant::now()) {
            continue;
        }
        retry.tried(Instant::now());
        let down = match link::connect(&config.target) {
            Ok(link) => {
                tracing::info!("social: connected to the launcher's channel ({})", config.target.kind());
                Session::new(inner, link, options).run(config, client)
            }
            Err(e) => {
                tracing::debug!("social: no launcher answers on its channel ({}: {e})", config.target.kind());
                Down::NoLauncher
            }
        };
        let quiet = matches!(inner.lock().status, Status::Down(Down::NoLauncher)) && down == Down::NoLauncher;
        if !quiet {
            tracing::info!("social: offline ({down:?}){}", if down == Down::BadKey { ", not tried again in this run" } else { "" });
        }
        inner.emit(Event::Down(down.clone()));
        if matches!(down, Down::BadKey | Down::Stopped) {
            break;
        }
    }
    let mut s = inner.lock();
    s.queue.clear();
    if s.status != Status::Down(Down::BadKey) {
        s.status = Status::Down(Down::Stopped);
    }
}

/// A line grew over [`LINE_MAX`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineTooLong;

/// Bytes read and not yet a whole line.
#[derive(Default, Debug)]
pub struct Lines {
    buf: Vec<u8>,
}

impl Lines {
    /// Takes `bytes`; the whole lines in them (without `\r\n` or `\n`, as
    /// text; a line that is not UTF-8 as an empty one). An error when a line
    /// grows over [`LINE_MAX`]: the connection is to close.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<String>, LineTooLong> {
        let mut out = Vec::new();
        let mut start = self.buf.len();
        self.buf.extend_from_slice(bytes);
        let mut from = 0;
        while let Some(at) = self.buf[start..].iter().position(|&b| b == b'\n') {
            let end = start + at;
            let mut line = &self.buf[from..end];
            if line.last() == Some(&b'\r') {
                line = &line[..line.len() - 1];
            }
            if end - from > LINE_MAX {
                return Err(LineTooLong);
            }
            out.push(String::from_utf8(line.to_vec()).unwrap_or_default());
            from = end + 1;
            start = from;
        }
        self.buf.drain(..from);
        if self.buf.len() > LINE_MAX {
            return Err(LineTooLong);
        }
        Ok(out)
    }
}

/// What a line from the launcher is.
#[derive(Debug, PartialEq)]
pub enum Line {
    /// An answer to request `id`; `None`: the launcher could not read our id.
    Answer { id: Option<u64>, result: Result<Json, Fault> },
    Push(Push),
    /// Not one of ours (not JSON, neither an answer nor a push).
    Other,
}

/// Reads a launcher's line. A `join`'s ticket (`bundle`) is taken out at
/// once, from a push and from an `invite_accept` answer alike.
pub fn read_line(text: &str) -> Line {
    let Some(mut v) = json::parse(text) else { return Line::Other };
    if !matches!(v, Json::Obj(_)) {
        return Line::Other;
    }
    forget_bundle(&mut v);
    if let Some(kind) = v.get("push").as_str() {
        return Line::Push(Push {
            kind: kind.to_owned(),
            n: v.get("n").as_u64().unwrap_or(0),
            at: v.get("at").text(),
            text: v.get("text").text(),
            data: v.get("data").clone(),
        });
    }
    let ok = v.get("ok").as_bool();
    let Some(ok) = ok else { return Line::Other };
    let id = v.get("id").as_u64();
    let result = if ok {
        Ok(v.get("data").clone())
    } else {
        Err(Fault { code: v.get("error").text(), message: v.get("message").text() })
    };
    Line::Answer { id, result }
}

/// Takes every `bundle` out of `data.join` and of a `join` push's data.
fn forget_bundle(v: &mut Json) {
    fn drop_in(v: &mut Json) {
        if let Json::Obj(fields) = v {
            fields.retain(|(k, _)| k != "bundle");
        }
    }
    let is_join = v.get("push").as_str() == Some("join");
    if let Json::Obj(fields) = v {
        for (k, val) in fields.iter_mut() {
            if k == "data" {
                if is_join {
                    drop_in(val);
                }
                if let Json::Obj(inner) = val {
                    for (k2, val2) in inner.iter_mut() {
                        if k2 == "join" {
                            drop_in(val2);
                        }
                    }
                }
            }
        }
    }
}

/// One connection.
struct Session<'a> {
    inner: &'a Inner,
    link: Box<dyn link::Link>,
    options: Options,
    lines: Lines,
    /// Requests written: their op, by id.
    asked: HashMap<u64, &'static str>,
}

impl<'a> Session<'a> {
    fn new(inner: &'a Inner, link: Box<dyn link::Link>, options: Options) -> Session<'a> {
        Session { inner, link, options, lines: Lines::default(), asked: HashMap::new() }
    }

    /// The lines that came now; an error when the connection ended or broke.
    fn read(&mut self) -> Result<Vec<String>, Down> {
        let mut buf = [0u8; 4096];
        let mut out = Vec::new();
        loop {
            match self.link.read_now(&mut buf) {
                Ok(0) => return Ok(out),
                Ok(n) => out.extend(self.lines.feed(&buf[..n]).map_err(|LineTooLong| {
                    tracing::warn!("social: the launcher sent a line over {LINE_MAX} bytes; the connection is closed");
                    Down::Closed
                })?),
                Err(_) => return if out.is_empty() { Err(Down::Closed) } else { Ok(out) },
            }
        }
    }

    fn write(&mut self, line: &str) -> Result<(), Down> {
        let mut bytes = Vec::with_capacity(line.len() + 1);
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
        self.link.send(&bytes).map_err(|_| Down::Closed)
    }

    /// The hello, then requests and what comes, until it ends; why it ended.
    fn run(mut self, config: &Config, client: &str) -> Down {
        let hello_id = {
            let mut s = self.inner.lock();
            let id = s.next_id;
            s.next_id += 1;
            id
        };
        let hello = Json::obj([
            ("id", Json::from(hello_id)),
            ("op", Json::from("hello")),
            ("key", Json::str(config.key.as_str())),
            ("client", Json::str(client)),
            ("proto", Json::from(PROTO)),
        ])
        .write();
        if let Err(d) = self.write(&hello) {
            return d;
        }
        drop(hello);
        let account = match self.hello_answer(hello_id) {
            Ok(a) => a,
            Err(d) => return d,
        };
        tracing::info!("social: online as {} ({})", account.name, account.id);
        self.inner.emit(Event::Up(account));
        let down = self.serve();
        // Whatever was asked and not answered: answered as offline.
        let mut asked: Vec<(u64, &'static str)> = self.asked.drain().collect();
        asked.sort_unstable();
        for (id, op) in asked {
            let fault = Fault { code: "offline".into(), message: "the connection to the launcher ended".into() };
            self.inner.emit(Event::Answer { id, op, result: Err(fault) });
        }
        // Requests queued while it ended go nowhere either.
        let queued: Vec<(u64, Op)> = self.inner.lock().queue.drain(..).collect();
        for (id, op) in queued {
            let fault = Fault { code: "offline".into(), message: "the connection to the launcher ended".into() };
            self.inner.emit(Event::Answer { id, op: op.name(), result: Err(fault) });
        }
        down
    }

    /// Waits for the hello's answer.
    fn hello_answer(&mut self, hello_id: u64) -> Result<Account, Down> {
        let until = Instant::now() + self.options.hello_wait;
        while Instant::now() < until {
            if self.inner.lock().stop {
                return Err(Down::Stopped);
            }
            for line in self.read()? {
                match read_line(&line) {
                    Line::Answer { id, result: Ok(data) } if id == Some(hello_id) || id.is_none() => {
                        if data.get("proto").as_u64().is_some_and(|p| p != PROTO) {
                            return Err(Down::Refused("proto".into()));
                        }
                        let a = data.get("account");
                        return Ok(Account { id: a.get("id").id_text(), name: a.get("name").text(), crew_tag: a.get("crew_tag").text() });
                    }
                    Line::Answer { id, result: Err(f) } if id == Some(hello_id) || id.is_none() => {
                        return Err(match f.code.as_str() {
                            "bad_key" => Down::BadKey,
                            "offline" => Down::SignedOut,
                            code => Down::Refused(code.to_owned()),
                        });
                    }
                    _ => {}
                }
            }
            std::thread::sleep(self.options.poll);
        }
        Err(Down::Closed)
    }

    /// Writes what is queued and hands on what comes, until it ends.
    fn serve(&mut self) -> Down {
        loop {
            let (stop, out) = {
                let mut s = self.inner.lock();
                let room = IN_FLIGHT.saturating_sub(self.asked.len());
                let n = s.queue.len().min(room);
                (s.stop, s.queue.drain(..n).collect::<Vec<_>>())
            };
            if stop {
                let _ = self.write(r#"{"id":0,"op":"bye"}"#);
                return Down::Stopped;
            }
            let busy = !out.is_empty();
            for (id, op) in out {
                if let Err(d) = self.write(&op.line(id)) {
                    self.asked.insert(id, op.name());
                    return d;
                }
                self.asked.insert(id, op.name());
            }
            let lines = match self.read() {
                Ok(lines) => lines,
                Err(d) => return d,
            };
            let got = !lines.is_empty();
            for line in lines {
                match read_line(&line) {
                    Line::Answer { id: Some(id), result } => match self.asked.remove(&id) {
                        Some(op) => self.inner.emit(Event::Answer { id, op, result }),
                        None => tracing::debug!("social: an answer to no request of ours ({id})"),
                    },
                    Line::Answer { id: None, result } => {
                        tracing::warn!("social: the launcher could not read a request ({:?})", result.err().map(|f| f.code))
                    }
                    Line::Push(p) if p.kind == "social_offline" => {
                        self.inner.emit(Event::Push(p));
                        return Down::SignedOut;
                    }
                    Line::Push(p) => self.inner.emit(Event::Push(p)),
                    Line::Other => tracing::debug!("social: a line that is neither an answer nor a push"),
                }
            }
            if !busy && !got {
                let s = self.inner.lock();
                let _ = self.inner.wake.wait_timeout_while(s, self.options.poll, |s| s.queue.is_empty() && !s.stop);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| vars.iter().find(|(n, _)| *n == name).map(|(_, v)| (*v).to_owned())
    }

    const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[test]
    fn social_is_off_without_the_variables() {
        assert!(Config::from_env(env(&[])).unwrap().is_none());
        assert!(Config::from_env(env(&[(ADDR_VAR, "127.0.0.1:4000")])).unwrap().is_none(), "no key");
        assert!(Config::from_env(env(&[(KEY_VAR, KEY)])).unwrap().is_none(), "no address");
        assert!(Config::from_env(env(&[(KEY_VAR, "  "), (ADDR_VAR, "127.0.0.1:4000")])).unwrap().is_none());
    }

    #[test]
    fn only_this_machine_is_reached() {
        let c = Config::from_env(env(&[(KEY_VAR, KEY), (ADDR_VAR, "127.0.0.1:4000")])).unwrap().unwrap();
        assert!(c.target == Target::Tcp("127.0.0.1:4000".parse().unwrap()));
        assert!(Config::from_env(env(&[(KEY_VAR, KEY), (ADDR_VAR, "[::1]:4000")])).unwrap().is_some());
        for far in ["192.168.1.5:4000", "0.0.0.0:4000", "example.com:4000", "127.0.0.1:0", "127.0.0.1"] {
            assert!(Config::from_env(env(&[(KEY_VAR, KEY), (ADDR_VAR, far)])).is_err(), "{far}");
        }
        assert!(Config::from_env(env(&[(KEY_VAR, "with space"), (ADDR_VAR, "127.0.0.1:4000")])).is_err());
        // The key is never shown.
        assert!(!format!("{c:?}").contains(KEY) && !format!("{c:?}").contains("4000"));
    }

    #[cfg(windows)]
    #[test]
    fn a_pipe_comes_first_and_must_be_local() {
        let pipe = r"\\.\pipe\palmline-social-0123456789abcdef0123456789abcdef";
        let c = Config::from_env(env(&[(KEY_VAR, KEY), (PIPE_VAR, pipe), (ADDR_VAR, "127.0.0.1:4000")])).unwrap().unwrap();
        assert!(c.target == Target::Pipe(pipe.into()));
        for far in [r"\\server\pipe\palmline-social-1", r"\\.\pipe\", r"\\.\pipe\a\b", r"C:\x", "palmline-social-1"] {
            assert!(Config::from_env(env(&[(KEY_VAR, KEY), (PIPE_VAR, far)])).is_err(), "{far}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_unix_socket_by_path() {
        let c = Config::from_env(env(&[(KEY_VAR, KEY), (ADDR_VAR, "/run/user/1000/palmline-social-1.sock")])).unwrap().unwrap();
        assert!(c.target == Target::Unix("/run/user/1000/palmline-social-1.sock".into()));
        let c = Config::from_env(env(&[(KEY_VAR, KEY), (ADDR_VAR, "unix:/tmp/s.sock")])).unwrap().unwrap();
        assert!(c.target == Target::Unix("/tmp/s.sock".into()));
        assert!(Config::from_env(env(&[(KEY_VAR, KEY), (PIPE_VAR, r"\\.\pipe\x")])).is_err());
    }

    #[test]
    fn lines_are_split_and_bounded() {
        let mut l = Lines::default();
        assert_eq!(l.feed(b"{\"a\":1}\r\n{\"b\"").unwrap(), ["{\"a\":1}"]);
        assert_eq!(l.feed(b":2}\n\n").unwrap(), ["{\"b\":2}", ""]);
        assert!(l.feed(b"").unwrap().is_empty());
        // Exactly the longest line, then one byte more.
        let mut l = Lines::default();
        let long = vec![b'x'; LINE_MAX];
        assert!(l.feed(&long).unwrap().is_empty());
        assert_eq!(l.feed(b"\n").unwrap()[0].len(), LINE_MAX);
        let mut l = Lines::default();
        assert!(l.feed(&vec![b'x'; LINE_MAX + 1]).is_err());
        let mut l = Lines::default();
        let mut over = vec![b'y'; LINE_MAX + 1];
        over.push(b'\n');
        assert!(l.feed(&over).is_err(), "over the limit within one read");
        // Not UTF-8: an empty line, which reads as nothing.
        let mut l = Lines::default();
        assert_eq!(l.feed(b"\xff\xfe\n").unwrap(), [""]);
        assert_eq!(read_line(""), Line::Other);
    }

    #[test]
    fn answers_and_pushes_are_read() {
        let a = read_line(r#"{"id":4,"ok":true,"data":{"friends":[{"id":"P-2","name":"Ana","state":"online"}]}}"#);
        let Line::Answer { id: Some(4), result: Ok(data) } = a else { panic!("{a:?}") };
        assert_eq!(data.get("friends").items()[0].get("name").as_str(), Some("Ana"));
        let e = read_line(r#"{"id":null,"ok":false,"error":"bad_request","message":"id is not a number"}"#);
        assert_eq!(e, Line::Answer { id: None, result: Err(Fault { code: "bad_request".into(), message: "id is not a number".into() }) });
        let p = read_line(r#"{"push":"crew_message","n":7,"at":"2026-12-13T11:00:00Z","text":"[PALM] Ana: hi","data":{"crew":{"id":"c7"},"message":{"id":"501","body":"hi"}}}"#);
        let Line::Push(p) = p else { panic!() };
        assert_eq!((p.kind.as_str(), p.n, p.text.as_str()), ("crew_message", 7, "[PALM] Ana: hi"));
        assert_eq!(p.data.get("crew").get("name"), &Json::Null, "a crew of an id alone");
        // A kind not known yet is still a push.
        assert!(matches!(read_line(r#"{"push":"something_new","n":8,"data":{}}"#), Line::Push(_)));
        for other in ["[1]", "\"x\"", "{\"id\":1}", "not json"] {
            assert_eq!(read_line(other), Line::Other, "{other}");
        }
    }

    #[test]
    fn a_join_ticket_is_never_kept() {
        let a = read_line(r#"{"id":6,"ok":true,"data":{"join":{"session_id":"s9","bundle":"pb1.secret","restart":true}}}"#);
        let Line::Answer { result: Ok(data), .. } = a else { panic!() };
        assert_eq!(data.get("join").get("session_id").as_str(), Some("s9"));
        assert!(data.get("join").get("bundle").is_null());
        assert!(!data.write().contains("pb1.secret"));
        let p = read_line(r#"{"push":"join","n":3,"data":{"session_id":"s9","bundle":"pb1.secret","restart":true}}"#);
        let Line::Push(p) = p else { panic!() };
        assert!(p.data.get("bundle").is_null() && p.data.get("restart").as_bool() == Some(true));
    }

    #[test]
    fn requests_are_written_as_the_launcher_reads_them() {
        assert_eq!(Op::Friends.line(2), r#"{"id":2,"op":"friends"}"#);
        assert_eq!(Op::InviteAccept("41".into()).line(3), r#"{"id":3,"op":"invite_accept","invite":"41"}"#);
        assert_eq!(Op::InviteDecline("a1b2".into()).line(4), r#"{"id":4,"op":"invite_decline","invite":"a1b2"}"#);
        assert_eq!(Op::CrewMessages { before: None }.line(5), r#"{"id":5,"op":"crew_messages"}"#);
        assert_eq!(Op::CrewMessages { before: Some("500".into()) }.line(5), r#"{"id":5,"op":"crew_messages","before":"500"}"#);
        assert_eq!(Op::CrewSend("hi \"all\"".into()).line(6), r#"{"id":6,"op":"crew_send","body":"hi \"all\""}"#);
        assert_eq!(Op::Notifications { after: 0 }.line(7), r#"{"id":7,"op":"notifications","after":0}"#);
        assert_eq!(Op::SetState { mp: false }.line(8), r#"{"id":8,"op":"set_state","state":"story"}"#);
    }

    #[test]
    fn retries_come_a_full_interval_apart() {
        let t0 = Instant::now();
        let mut r = Retry::new(Duration::from_secs(30));
        assert!(r.due(t0), "the first try at once");
        r.tried(t0);
        assert!(!r.due(t0 + Duration::from_secs(29)));
        assert_eq!(r.wait(t0 + Duration::from_secs(10)), Duration::from_secs(20));
        assert!(r.due(t0 + Duration::from_secs(30)));
        r.tried(t0 + Duration::from_secs(31));
        assert!(!r.due(t0 + Duration::from_secs(60)));
    }

    #[test]
    fn requests_wait_for_the_channel_and_keep_its_limits() {
        let inner = Arc::new(Inner {
            state: Mutex::new(State {
                status: Status::Down(Down::Connecting),
                queue: VecDeque::new(),
                next_id: 1,
                limits: Limits::default(),
                events: VecDeque::new(),
                dropped: 0,
                stop: false,
            }),
            wake: Condvar::new(),
            event: Condvar::new(),
        });
        let s = Social { inner: inner.clone() };
        assert_eq!(s.request(Op::Friends), Err(Refusal::Offline));
        inner.emit(Event::Up(Account::default()));
        assert_eq!(s.next_event(Duration::ZERO), Some(Event::Up(Account::default())));
        let t0 = Instant::now();
        assert_eq!(s.request_at(Op::CrewSend("".into()), t0), Err(Refusal::TooLong));
        assert_eq!(s.request_at(Op::CrewSend("x".repeat(BODY_MAX + 1)), t0), Err(Refusal::TooLong));
        assert_eq!(s.request_at(Op::CrewSend("é".repeat(BODY_MAX)), t0), Ok(1));
        assert_eq!(s.request_at(Op::CrewSend("again".into()), t0), Err(Refusal::RateLimited));
        assert_eq!(s.request_at(Op::InviteAccept("1".into()), t0), Ok(2));
        assert_eq!(s.request_at(Op::InviteAccept("1".into()), t0), Err(Refusal::RateLimited));
        // The queue holds 20 at most (two in it already; 8 more within this second).
        let t1 = t0 + Duration::from_secs(1);
        for _ in 0..10 {
            assert!(s.request_at(Op::Friends, t1).is_ok());
        }
        assert_eq!(s.request_at(Op::Friends, t1), Err(Refusal::RateLimited));
        let t2 = t0 + Duration::from_secs(2);
        for _ in 0..8 {
            assert!(s.request_at(Op::Friends, t2).is_ok());
        }
        assert_eq!(s.request_at(Op::Friends, t2), Err(Refusal::QueueFull));
        // Events beyond the most kept push the oldest out.
        for _ in 0..EVENTS + 3 {
            inner.emit(Event::Down(Down::Closed));
        }
        assert_eq!(s.dropped(), 3);
    }
}
