//! The title's achievements, kept locally.
//!
//! The title reports an achievement's progress through the Xbox services
//! library linked into it: a `POST` to `achievements.xboxlive.com`
//! (`/users/<user>/achievements/<scid>/update`) whose token it first asks of
//! the user provider (`xuser`'s token and signature call). Palmline is
//! offline, so that call still fails and nothing is sent; but its URL and
//! body name each achievement and its percentage, and here they are kept:
//! in `achievements.txt` beside the saves (`runtime::Title::achievements_file`),
//! one line per achievement, `<id>\t<highest percent>\t<first unlock>` (Unix
//! seconds, 0 not yet), after a `#` comment. The title's saves are never
//! opened: a save loaded with achievements already earned is credited when
//! the title reports them again.
//!
//! - The body is read as strict JSON, `{"action":"progressUpdate", ...,
//!   "achievements":[{"id":"3","percentComplete":100}]}`; a top-level
//!   `userAchievements` array is read the same way. An item without a
//!   numeric id and a percentage is skipped; what does not read at all is
//!   logged with its size and left alone. Retries are harmless: the highest
//!   percentage and the first unlock time stay.
//! - The file is read once, kept in memory, and written whole (beside, then
//!   renamed over) only when a percentage goes up. A file that has lines and
//!   none of them reads is never written over in that run.
//! - Each change also leaves a copy, `achievements.backup-<UTC time>.txt`
//!   beside it; the newest [`BACKUPS_KEPT`] are kept.
//! - What went up is handed to the listener the app sets ([`set_listener`]):
//!   the built-in Achievements mod (`apps/palmline` `achievements`) shows it.
//! - Names and descriptions are not in the title's files (the service serves
//!   them): only numbers are known, unless the player puts a names file
//!   beside the progress ([`names`], `achievements-names.txt`).
//! - [`snapshot`] gives all progress with unlock times, for a later account
//!   sync; nothing here opens a connection.
//!
//! Reading the update body (strict JSON, numeric ids, the highest value per
//! id, the file that is never written over when unreadable, the copies)
//! follows Local Achievements by Kindeeer (github.com/Kindeeer,
//! GPL-3.0-or-later), which reads it as larpcity/larp #3313 (zorde23) found.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// The progress file's name; the names file and the copies are beside it.
pub const FILE: &str = "achievements.txt";
/// The player's own names: `<id>=<name> | <description>` lines.
pub const NAMES_FILE: &str = "achievements-names.txt";
/// The copies of the progress: `achievements.backup-<yyyymmdd-hhmmss>.txt`.
const BACKUP_PREFIX: &str = "achievements.backup-";
/// How many copies are kept (the oldest go).
pub const BACKUPS_KEPT: usize = 5;
/// The largest body read; the title's updates are under 200 bytes.
pub const MAX_BODY: usize = 64 << 10;
/// The most achievements kept; a title has tens of them.
const MAX_IDS: usize = 1024;
/// The deepest JSON nesting read; the update body has three levels.
const MAX_DEPTH: usize = 16;

const HEADER: &str = "# The title's achievements, kept by Palmline on this PC only: id, highest percent, first unlock (seconds since 1970, 0 = not yet)\n";

/// The title the default count is known for, and its count.
const KNOWN_TOTALS: &[(u32, u32)] = &[(0x7952_987A, 55)];

// ------------------------------------------------------------ the request

/// Whether `url` is the achievements progress update,
/// `https://achievements.xboxlive.com/users/<user>/achievements/<scid>/update`:
/// the scheme and host in any case, an optional `:443`, the path exactly,
/// no query or fragment.
pub fn is_update(url: &str) -> bool {
    let Some(rest) = url.get(..8).filter(|s| s.eq_ignore_ascii_case("https://")).and_then(|_| url.get(8..)) else {
        return false;
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = authority.strip_suffix(":443").unwrap_or(authority);
    if !host.eq_ignore_ascii_case("achievements.xboxlive.com") || path.contains(['?', '#']) {
        return false;
    }
    let parts: Vec<&str> = path.split('/').collect();
    matches!(parts.as_slice(), ["", "users", user, "achievements", scid, "update"] if !user.is_empty() && !scid.is_empty())
}

/// A JSON value, as much of it as the update body needs.
#[derive(Debug)]
enum Json {
    Null,
    Bool,
    /// The value, and whether it was written as a whole number.
    Num(f64, bool),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    /// An object's first value for `key`.
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

/// Strict JSON (RFC 8259) of a whole text; none for anything malformed,
/// trailing, or nested deeper than [`MAX_DEPTH`].
fn parse_json(text: &str) -> Option<Json> {
    let mut p = Parser { b: text.as_bytes(), i: 0 };
    let value = p.value(0)?;
    p.space();
    (p.i == p.b.len()).then_some(value)
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn eat(&mut self, word: &[u8]) -> Option<()> {
        let end = self.i.checked_add(word.len())?;
        (self.b.get(self.i..end)? == word).then(|| self.i = end)
    }

    fn value(&mut self, depth: usize) -> Option<Json> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.space();
        match self.peek()? {
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'"' => self.string().map(Json::Str),
            b't' => self.eat(b"true").map(|()| Json::Bool),
            b'f' => self.eat(b"false").map(|()| Json::Bool),
            b'n' => self.eat(b"null").map(|()| Json::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn object(&mut self, depth: usize) -> Option<Json> {
        self.i += 1;
        let mut fields = Vec::new();
        self.space();
        if self.peek()? == b'}' {
            self.i += 1;
            return Some(Json::Obj(fields));
        }
        loop {
            self.space();
            let key = self.string()?;
            self.space();
            self.eat(b":")?;
            fields.push((key, self.value(depth + 1)?));
            self.space();
            match self.peek()? {
                b',' => self.i += 1,
                b'}' => {
                    self.i += 1;
                    return Some(Json::Obj(fields));
                }
                _ => return None,
            }
        }
    }

    fn array(&mut self, depth: usize) -> Option<Json> {
        self.i += 1;
        let mut items = Vec::new();
        self.space();
        if self.peek()? == b']' {
            self.i += 1;
            return Some(Json::Arr(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.space();
            match self.peek()? {
                b',' => self.i += 1,
                b']' => {
                    self.i += 1;
                    return Some(Json::Arr(items));
                }
                _ => return None,
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        if self.peek()? != b'"' {
            return None;
        }
        self.i += 1;
        let mut out = String::new();
        loop {
            let start = self.i;
            while !matches!(self.peek()?, b'"' | b'\\' | 0..0x20) {
                self.i += 1;
            }
            // The input is a `str` and the stop bytes are ASCII.
            out.push_str(std::str::from_utf8(&self.b[start..self.i]).ok()?);
            match self.peek()? {
                b'"' => {
                    self.i += 1;
                    return Some(out);
                }
                b'\\' => {
                    self.i += 1;
                    let c = match self.peek()? {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            self.i += 1;
                            let unit = self.hex4()?;
                            self.i -= 1;
                            char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}')
                        }
                        _ => return None,
                    };
                    self.i += 1;
                    out.push(c);
                }
                _ => return None,
            }
        }
    }

    /// Four hex digits; a lone surrogate half becomes U+FFFD.
    fn hex4(&mut self) -> Option<u16> {
        let digits = std::str::from_utf8(self.b.get(self.i..self.i.checked_add(4)?)?).ok()?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.i += 4;
        u16::from_str_radix(digits, 16).ok()
    }

    fn number(&mut self) -> Option<Json> {
        let start = self.i;
        let digits = |p: &mut Self| {
            let from = p.i;
            while matches!(p.peek(), Some(b'0'..=b'9')) {
                p.i += 1;
            }
            p.i > from
        };
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        if self.peek() == Some(b'0') {
            self.i += 1;
        } else if !digits(self) {
            return None;
        }
        let mut whole = true;
        if self.peek() == Some(b'.') {
            self.i += 1;
            whole = false;
            if !digits(self) {
                return None;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            whole = false;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !digits(self) {
                return None;
            }
        }
        let text = std::str::from_utf8(&self.b[start..self.i]).ok()?;
        Some(Json::Num(text.parse().ok()?, whole))
    }
}

/// An achievement id: a whole number from 0 to `u32::MAX`, or a string of
/// only its digits (`"12"`).
fn id_of(value: &Json) -> Option<u32> {
    match value {
        Json::Str(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok(),
        Json::Num(n, true) if *n >= 0.0 && *n <= f64::from(u32::MAX) => Some(*n as u32),
        _ => None,
    }
}

/// A percentage, 0 to 100 (more is 100, a fraction is dropped): a number
/// that is not negative, or a string of only digits.
fn percent_of(value: &Json) -> Option<u8> {
    let n = match value {
        Json::Num(n, _) => *n,
        Json::Str(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok()?,
        _ => return None,
    };
    (n.is_finite() && n >= 0.0).then(|| n.min(100.0) as u8)
}

/// What one update reports: the percentage by id.
pub type Update = BTreeMap<u32, u8>;

/// The progress in an update body: its top-level `achievements` (or
/// `userAchievements`) array. None for a body that is too large, not UTF-8,
/// not strict JSON, or has no such array. An item without a valid id and
/// percentage is skipped; the same id twice keeps the higher percentage.
pub fn parse_update(body: &[u8]) -> Option<Update> {
    if body.len() > MAX_BODY {
        return None;
    }
    // A C string's terminator, when the size counts it.
    let body = body.strip_suffix(b"\0").unwrap_or(body);
    let json = parse_json(std::str::from_utf8(body).ok()?)?;
    let Json::Arr(items) = json.get("achievements").or_else(|| json.get("userAchievements"))? else {
        return None;
    };
    let mut out = Update::new();
    for item in items {
        let (Some(id), Some(percent)) =
            (item.get("id").and_then(id_of), item.get("percentComplete").and_then(percent_of))
        else {
            continue;
        };
        if out.len() >= MAX_IDS && !out.contains_key(&id) {
            continue;
        }
        let at = out.entry(id).or_insert(percent);
        *at = (*at).max(percent);
    }
    Some(out)
}

// ------------------------------------------------------------ the progress

/// One achievement's progress.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Got {
    /// 0 to 100; 100 is unlocked.
    pub percent: u8,
    /// When it was unlocked here (Unix seconds); 0 when not unlocked or not
    /// known.
    pub when: u64,
}

impl Got {
    pub fn unlocked(self) -> bool {
        self.percent >= 100
    }
}

/// Progress by id.
pub type Progress = BTreeMap<u32, Got>;

/// What a report changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Raised {
    /// It went up, below 100.
    Progress(u32, u8),
    /// It reached 100.
    Unlocked(u32),
}

/// Keeps the higher percentage for `id`, its unlock time `now` when it
/// reaches 100; what changed. A new id past [`MAX_IDS`] is not kept.
fn raise(kept: &mut Progress, id: u32, percent: u8, now: u64) -> Option<Raised> {
    let percent = percent.min(100);
    if percent <= kept.get(&id).map_or(0, |g| g.percent) {
        return None;
    }
    if !kept.contains_key(&id) && kept.len() >= MAX_IDS {
        return None;
    }
    let at = kept.entry(id).or_default();
    at.percent = percent;
    if percent >= 100 {
        at.when = now.max(1);
        Some(Raised::Unlocked(id))
    } else {
        Some(Raised::Progress(id, percent))
    }
}

/// Merges `update` into `kept`; what went up, in id order.
pub fn merge(kept: &mut Progress, update: &Update, now: u64) -> Vec<Raised> {
    update.iter().filter_map(|(&id, &percent)| raise(kept, id, percent, now)).collect()
}

/// A progress file's text and how many lines were not understood: lines of
/// `<id> <percent> [<unlocked at>]` (tabs or spaces), `#` comments and blank
/// lines skipped. None when it has lines and none of them is valid, so that
/// such a file is never written over.
pub fn parse_file(text: &str) -> Option<(Progress, usize)> {
    let mut out = Progress::new();
    let (mut lines, mut skipped) = (0, 0);
    for line in text.trim_start_matches('\u{FEFF}').lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        lines += 1;
        let mut f = line.split_whitespace();
        let (Some(id), Some(percent)) =
            (f.next().and_then(|t| t.parse::<u32>().ok()), f.next().and_then(|t| t.parse::<u32>().ok()))
        else {
            skipped += 1;
            continue;
        };
        let when = match f.next() {
            None => Some(0),
            Some(t) => t.parse::<u64>().ok(),
        };
        let (Some(when), None) = (when, f.next()) else {
            skipped += 1;
            continue;
        };
        if out.len() >= MAX_IDS && !out.contains_key(&id) {
            continue;
        }
        let percent = percent.min(100) as u8;
        let at = out.entry(id).or_default();
        if percent >= at.percent {
            *at = Got { percent, when: if percent >= 100 { when } else { 0 } };
        }
    }
    (lines == 0 || !out.is_empty()).then_some((out, skipped))
}

/// The file's text for `progress`.
pub fn format_file(progress: &Progress) -> String {
    let mut out = String::from(HEADER);
    for (id, got) in progress {
        out.push_str(&format!("{id}\t{}\t{}\n", got.percent, got.when));
    }
    out
}

/// A text file's text: UTF-16 by its byte order mark, else UTF-8 (a byte
/// order mark dropped, anything not UTF-8 replaced).
fn decode(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], le: bool| {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|p| if le { u16::from_le_bytes([p[0], p[1]]) } else { u16::from_be_bytes([p[0], p[1]]) })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, true),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, false),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Reads a progress file: missing is empty. An error for a file that
/// cannot be read or has no valid line.
pub fn read_file(path: &Path) -> std::io::Result<Progress> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Progress::new()),
        Err(e) => return Err(e),
    };
    let (progress, skipped) = parse_file(&decode(&bytes))
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "no valid line"))?;
    if skipped > 0 {
        tracing::warn!(path = %path.display(), skipped, "achievements: lines not understood, dropped at the next write");
    }
    Ok(progress)
}

/// Writes `text` to `path` whole: to a file beside it, then renamed over
/// it, so that a crash while writing leaves the old file.
fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)?;
    }
    let mut new = path.as_os_str().to_owned();
    new.push(".new");
    let written = std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    written
}

/// Writes `progress` to `path` whole.
pub fn write_file(path: &Path, progress: &Progress) -> std::io::Result<()> {
    write_whole(path, &format_file(progress))
}

// ------------------------------------------------------------ the copies

/// The days since 1970-01-01 of a date (proleptic Gregorian).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a day since 1970-01-01: year, month, day.
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// A copy's name for the UTC time `secs`: `achievements.backup-20261213-153000.txt`.
fn backup_name(secs: u64) -> String {
    let secs = secs as i64;
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let t = secs.rem_euclid(86_400);
    format!("{BACKUP_PREFIX}{y:04}{m:02}{d:02}-{:02}{:02}{:02}.txt", t / 3600, t / 60 % 60, t % 60)
}

/// Whether a file name is one of the copies.
fn is_backup(name: &str) -> bool {
    name.strip_prefix(BACKUP_PREFIX)
        .and_then(|s| s.strip_suffix(".txt"))
        .is_some_and(|s| s.len() == 15 && s.as_bytes()[8] == b'-' && s.bytes().filter(u8::is_ascii_digit).count() == 14)
}

/// The copies in `dir`, oldest first (their names sort by time).
pub fn backups(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(is_backup))
        .collect();
    found.sort();
    found
}

/// A copy of `progress` in `dir` named by `now` (a second on while that name
/// is taken); the oldest beyond [`BACKUPS_KEPT`] are removed. Its path.
pub fn back_up(dir: &Path, progress: &Progress, now: u64) -> std::io::Result<PathBuf> {
    let mut at = now;
    let mut path = dir.join(backup_name(at));
    while path.exists() && at < now + 60 {
        at += 1;
        path = dir.join(backup_name(at));
    }
    write_file(&path, progress)?;
    let all = backups(dir);
    for old in all.iter().take(all.len().saturating_sub(BACKUPS_KEPT)) {
        let _ = std::fs::remove_file(old);
    }
    Ok(path)
}

// ------------------------------------------------------------ the names

/// A name the player gave an achievement, and what it asks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    pub detail: String,
}

/// The player's names: `<id>=<name> | <description>` lines (`#` and `;`
/// comments; more fields after a second `|` are left alone, so a file
/// written for Local Achievements reads too).
pub fn parse_names(text: &str) -> BTreeMap<u32, Named> {
    text.trim_start_matches('\u{FEFF}')
        .lines()
        .filter_map(|line| {
            let t = line.trim();
            if t.starts_with(['#', ';']) {
                return None;
            }
            let (id, rest) = t.split_once('=')?;
            let id = id.trim().parse().ok()?;
            let mut fields = rest.split('|').map(str::trim);
            let named = Named { name: fields.next().unwrap_or("").to_owned(), detail: fields.next().unwrap_or("").to_owned() };
            (!named.name.is_empty() || !named.detail.is_empty()).then_some((id, named))
        })
        .collect()
}

/// The names beside the progress: `achievements-names-<language>.txt` for
/// the player's language (`de`, `pt-BR`, ...; then its first part, `pt`)
/// first, then `achievements-names.txt`. None found: none.
pub fn names(language: &str) -> BTreeMap<u32, Named> {
    let Some(dir) = folder() else { return BTreeMap::new() };
    let mut tried = Vec::new();
    if !language.is_empty() {
        tried.push(format!("achievements-names-{language}.txt"));
        if let Some((first, _)) = language.split_once('-') {
            tried.push(format!("achievements-names-{first}.txt"));
        }
    }
    tried.push(NAMES_FILE.to_owned());
    for name in tried {
        if let Ok(bytes) = std::fs::read(dir.join(&name)) {
            let names = parse_names(&decode(&bytes));
            if !names.is_empty() {
                return names;
            }
        }
    }
    BTreeMap::new()
}

// ------------------------------------------------------------ this run

/// What this run knows.
struct State {
    /// The file's progress and what the title reported since; none until the
    /// file is read.
    kept: Option<Progress>,
    /// The file could not be read: it is never written this run.
    frozen: bool,
    /// A raise is not on disk yet (the last write failed).
    unsaved: bool,
}

static STATE: Mutex<State> = Mutex::new(State { kept: None, frozen: false, unsaved: false });

/// Who is told what went up (the built-in Achievements mod).
static LISTENER: OnceLock<fn(&[Raised])> = OnceLock::new();

/// Names the function told what each report raised, on the thread that
/// reported it. Once; the first stays.
pub fn set_listener(f: fn(&[Raised])) {
    let _ = LISTENER.set(f);
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The progress file; none while the title's data folder is not known (an
/// empty path would put the file in the current folder).
fn file() -> Option<PathBuf> {
    let file = crate::runtime::title().achievements_file();
    file.parent().is_some_and(|p| !p.as_os_str().is_empty()).then_some(file)
}

/// The folder the progress, the names and the copies are in.
pub fn folder() -> Option<PathBuf> {
    file().and_then(|f| f.parent().map(Path::to_path_buf))
}

/// How many achievements the running title has, when it is known (the title
/// this runtime is made for: 55); else 0.
pub fn default_total() -> u32 {
    let id = crate::runtime::title().id;
    KNOWN_TOTALS.iter().find(|(t, _)| *t == id).map_or(0, |(_, n)| *n)
}

/// Reads the file into `state` the first time.
fn loaded(state: &mut State) -> &mut Progress {
    if state.kept.is_none() {
        let read = match file() {
            Some(path) => read_file(&path).unwrap_or_else(|e| {
                state.frozen = true;
                tracing::warn!(path = %path.display(), "achievements: could not read, progress kept for this run only: {e}");
                Progress::new()
            }),
            None => Progress::new(),
        };
        state.kept = Some(read);
    }
    state.kept.get_or_insert_with(Progress::new)
}

/// A copy of what is known now.
pub fn progress() -> Progress {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    loaded(&mut state).clone()
}

/// One achievement's progress as [`snapshot`] gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub id: u32,
    /// 0 to 100; 100 is unlocked.
    pub percent: u8,
    /// When it was unlocked on this PC (Unix seconds); 0 not yet or not known.
    pub unlocked_at: u64,
}

/// All progress with unlock times, in id order: what an account sync would
/// send later. Nothing here sends it anywhere.
pub fn snapshot() -> Vec<Entry> {
    progress().into_iter().map(|(id, g)| Entry { id, percent: g.percent, unlocked_at: g.when }).collect()
}

/// From the user provider's token call: keeps an achievement update's
/// progress (anything else is left alone), writes it when something went
/// up, leaves a copy, and tells the listener.
pub fn seen(url: &str, body: &[u8]) {
    if !is_update(url) {
        return;
    }
    let Some(update) = parse_update(body) else {
        tracing::info!(bytes = body.len(), "achievements: an update body not read as progress");
        return;
    };
    if update.is_empty() {
        return;
    }
    tracing::info!(?update, "achievements: the title reported progress");
    report(&update, now());
}

/// [`seen`]'s part after the reading, at the time `now`.
fn report(update: &Update, now: u64) {
    let path = file();
    let raised = {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *state;
        let raised = merge(loaded(state), update, now);
        if let Some(path) = &path
            && !state.frozen
            && (state.unsaved || !raised.is_empty())
        {
            state.unsaved = false;
            let kept = state.kept.clone().unwrap_or_default();
            match write_file(path, &kept) {
                Ok(()) => {
                    if let Some(dir) = path.parent()
                        && let Err(e) = back_up(dir, &kept, now)
                    {
                        tracing::warn!(dir = %dir.display(), "achievements: no copy made: {e}");
                    }
                }
                Err(e) => {
                    state.unsaved = true;
                    tracing::warn!(path = %path.display(), "achievements: could not write, will try again: {e}");
                }
            }
        }
        raised
    };
    for r in &raised {
        match r {
            Raised::Unlocked(id) => tracing::info!(id, "achievements: unlocked"),
            Raised::Progress(id, percent) => tracing::info!(id, percent, "achievements: progress"),
        }
    }
    if !raised.is_empty()
        && let Some(listener) = LISTENER.get()
    {
        listener(&raised);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_services_update_url_is_an_update() {
        assert!(is_update("https://achievements.xboxlive.com/users/xuid(1234)/achievements/0000-aaaa/update"));
        assert!(is_update("HTTPS://Achievements.XboxLive.com:443/users/xuid(1)/achievements/s/update"));
        assert!(!is_update("https://achievements.xboxlive.com/users/xuid(1234)/achievements"));
        assert!(!is_update("https://achievements.xboxlive.com/users/xuid(1)/achievements/s/update?x=1"));
        assert!(!is_update("https://example.com/users/xuid(1)/achievements/x/update"));
        assert!(!is_update("https://xsts.auth.xboxlive.com/"));
    }

    #[test]
    fn the_body_names_each_achievement_and_its_percentage() {
        let body = br#"{"action":"progressUpdate","serviceConfigId":"0000-aaaa","titleId":12345,"userId":"1",
            "achievements":[{"id":"7","percentComplete":100},{"id":"12","percentComplete":40}]}"#;
        assert_eq!(parse_update(body), Some(Update::from([(7, 100), (12, 40)])));
        // The other array name, a number id, more than 100, a C string's end.
        assert_eq!(parse_update(b"{\"userAchievements\":[{\"id\":3,\"percentComplete\":250}]}\0"), Some(Update::from([(3, 100)])));
        assert_eq!(parse_update(br#"{"something":"else"}"#), None);
        assert_eq!(parse_update(br#"{"achievements":[{"id":"x","percentComplete":5}]}"#), Some(Update::new()));
        assert_eq!(parse_update(br#"{"achievements":[{"id":"1","percentComplete":100}"#), None, "cut short");
        // The same id twice: the higher.
        assert_eq!(
            parse_update(br#"{"achievements":[{"id":"8","percentComplete":100},{"id":"8","percentComplete":30}]}"#),
            Some(Update::from([(8, 100)]))
        );
    }

    #[test]
    fn the_highest_percentage_and_the_first_unlock_stay() {
        let mut kept = Progress::new();
        assert_eq!(merge(&mut kept, &Update::from([(1, 40)]), 10), vec![Raised::Progress(1, 40)]);
        assert_eq!(merge(&mut kept, &Update::from([(1, 100)]), 20), vec![Raised::Unlocked(1)]);
        // A retry or a lower value changes nothing.
        assert!(merge(&mut kept, &Update::from([(1, 100)]), 30).is_empty());
        assert!(merge(&mut kept, &Update::from([(1, 30)]), 30).is_empty());
        assert_eq!(kept[&1], Got { percent: 100, when: 20 });
    }

    #[test]
    fn the_file_reads_its_own_and_older_lines_and_is_not_written_over_when_unreadable() {
        let text = "# x\n7\t100\t1700000000\n12 40\n12\t30\t0\nbad line\n";
        let (p, skipped) = parse_file(text).unwrap();
        assert_eq!(skipped, 1);
        assert_eq!(p[&7], Got { percent: 100, when: 1_700_000_000 });
        assert_eq!(p[&12], Got { percent: 40, when: 0 });
        assert_eq!(parse_file(&format_file(&p)).unwrap().0, p);
        assert!(parse_file("only\nnonsense\n").is_none(), "never written over");
        assert_eq!(parse_file("# nothing yet\n").unwrap().0, Progress::new());
        assert_eq!(decode(b"\xEF\xBB\xBF1\t5\t0"), "1\t5\t0");
    }

    #[test]
    fn the_file_and_its_copies() {
        let dir = std::env::temp_dir().join(format!("palmline-ach-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join(FILE);
        let mut kept = Progress::new();
        kept.insert(7, Got { percent: 100, when: 1_700_000_000 });
        kept.insert(12, Got { percent: 40, when: 0 });
        write_file(&file, &kept).unwrap();
        assert_eq!(read_file(&file).unwrap(), kept);
        for i in 0..8 {
            back_up(&dir, &kept, 1_765_000_000 + i).unwrap();
        }
        // Two in one second: the second a second on.
        back_up(&dir, &kept, 1_765_000_007).unwrap();
        let copies = backups(&dir);
        assert_eq!(copies.len(), BACKUPS_KEPT);
        assert!(copies.last().unwrap().ends_with(backup_name(1_765_000_008)));
        assert_eq!(read_file(copies.last().unwrap()).unwrap(), kept);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_names_are_utc_times() {
        assert_eq!(backup_name(0), "achievements.backup-19700101-000000.txt");
        assert_eq!(backup_name(1_765_640_000), "achievements.backup-20251213-153320.txt");
        assert!(is_backup(&backup_name(1_765_640_000)));
        assert!(!is_backup("achievements.backup-2025.txt"));
        assert_eq!(days_from_civil(2025, 12, 13), 20_435);
        assert_eq!(civil_from_days(20_800), (2026, 12, 13));
    }

    #[test]
    fn names_read_as_local_achievements_writes_them() {
        let names = parse_names("\u{FEFF}# mine\n1=First | Do it | 10\n2 = Second\n; x\n3=\nbad\n");
        assert_eq!(names[&1], Named { name: "First".into(), detail: "Do it".into() });
        assert_eq!(names[&2].name, "Second");
        assert_eq!(names.len(), 2);
    }
}
