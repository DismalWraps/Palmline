//! `palmline-start.ini`: the start switches the launcher and the F1 menu share (the contract
//! "In-game menu (F1) and launcher settings").
//!
//! The launcher writes the whole file before every start, with the values it starts with
//! (`written_by = launcher`), and passes its path in `PALMLINE_START_SETTINGS`. Without the
//! variable (Start.cmd, no launcher) the file is `palmline-start.ini` beside `settings.ini`. The
//! runtime writes it only when the player changes a switch in the F1 menu: the value under
//! `[switches]`, the key under `[changed]` (`= 1`) and `written_by = palmline`, which the launcher
//! reads after the game has ended. Every write is atomic (a temporary file in the same folder,
//! renamed over the old one), and keys, sections and comments the runtime does not know are kept
//! as they were.
//!
//! ```text
//! [palmline-start]
//! format = palmline-start
//! version = 1
//! written_by = launcher        ; or: palmline
//! written_at = 2026-12-08T18:00:00Z
//!
//! [switches]
//! PALMLINE_FRAME_RATE = 30
//!
//! [changed]
//! PALMLINE_FRAME_RATE = 1
//!
//! [choices]
//! PALMLINE_D3D12_ADAPTER = NVIDIA GeForce RTX 5090 | Intel(R) Arc(TM) B580
//! ```
//!
//! At the start ([`apply`]) a switch of the file becomes the process's environment variable,
//! unless the variable is set already: a variable set by hand wins over the file, the file over
//! the runtime's own default.

use std::path::{Path, PathBuf};

/// The variable the launcher names the file by.
pub const VARIABLE: &str = "PALMLINE_START_SETTINGS";
/// The file's name.
pub const FILE_NAME: &str = "palmline-start.ini";

/// The file's sections.
pub const HEADER: &str = "palmline-start";
pub const SWITCHES: &str = "switches";
pub const CHANGED: &str = "changed";
pub const CHOICES: &str = "choices";

/// One line of the file, as read: a section's head, a key and its value, or anything else
/// (comments, blank lines, what is not understood), kept as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Line {
    Section(String),
    Entry { key: String, value: String, raw: String },
    Other(String),
}

/// The file in memory: its lines in order, so that a write keeps every one it does not change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartFile {
    lines: Vec<Line>,
    /// The file's own line ending, kept when it is written (LF for a new file).
    crlf: bool,
}

/// A value without its trailing comment (`; ...` after a space) and spaces.
fn value_of(text: &str) -> String {
    let cut = text.find(" ;").or_else(|| text.find("\t;")).unwrap_or(text.len());
    text[..cut].trim().to_owned()
}

impl StartFile {
    /// Reads a file's text: UTF-8, a byte order mark dropped, LF or CRLF.
    pub fn parse(text: &str) -> StartFile {
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
        let crlf = text.contains("\r\n");
        let lines = text
            .lines()
            .map(|raw| {
                let t = raw.trim();
                if let Some(name) = t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
                    return Line::Section(name.trim().to_owned());
                }
                if t.starts_with(';') || t.starts_with('#') {
                    return Line::Other(raw.to_owned());
                }
                match t.split_once('=') {
                    Some((k, v)) if !k.trim().is_empty() => {
                        Line::Entry { key: k.trim().to_owned(), value: value_of(v), raw: raw.to_owned() }
                    }
                    _ => Line::Other(raw.to_owned()),
                }
            })
            .collect();
        StartFile { lines, crlf }
    }

    /// Reads the file at `path`; an empty one when there is none or it cannot be read (said in
    /// the log).
    pub fn read(path: &Path) -> StartFile {
        match std::fs::read(path) {
            Ok(bytes) => StartFile::parse(&String::from_utf8_lossy(&bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => StartFile::default(),
            Err(e) => {
                tracing::warn!("start settings: {} not read ({e})", path.display());
                StartFile::default()
            }
        }
    }

    /// The index of section `name`'s head (any case), if it is there.
    fn section_at(&self, name: &str) -> Option<usize> {
        self.lines.iter().position(|l| matches!(l, Line::Section(s) if s.eq_ignore_ascii_case(name)))
    }

    /// The range of lines after section `name`'s head up to the next section.
    fn body(&self, name: &str) -> Option<std::ops::Range<usize>> {
        let head = self.section_at(name)?;
        let end = self.lines[head + 1..]
            .iter()
            .position(|l| matches!(l, Line::Section(_)))
            .map_or(self.lines.len(), |i| head + 1 + i);
        Some(head + 1..end)
    }

    /// Key `key`'s value in section `section` (the last line of it counts), if any.
    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        let body = self.body(section)?;
        self.lines[body].iter().rev().find_map(|l| match l {
            Line::Entry { key: k, value, .. } if k.eq_ignore_ascii_case(key) => Some(value.as_str()),
            _ => None,
        })
    }

    /// Every key and value of section `section`, in the file's order (a key written twice once,
    /// with its last value).
    pub fn entries(&self, section: &str) -> Vec<(String, String)> {
        let Some(body) = self.body(section) else { return Vec::new() };
        let mut out: Vec<(String, String)> = Vec::new();
        for l in &self.lines[body] {
            if let Line::Entry { key, value, .. } = l {
                match out.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
                    Some(e) => e.1.clone_from(value),
                    None => out.push((key.clone(), value.clone())),
                }
            }
        }
        out
    }

    /// `key = value` in section `section`: the key's lines there changed (the first one kept,
    /// any later one taken out), else a line added at the section's end; the section added at
    /// the file's end if it is not there.
    pub fn set(&mut self, section: &str, key: &str, value: &str) {
        let line = Line::Entry { key: key.to_owned(), value: value.to_owned(), raw: format!("{key} = {value}") };
        let body = match self.body(section) {
            Some(body) => body,
            None => {
                if self.lines.last().is_some_and(|l| !matches!(l, Line::Other(t) if t.trim().is_empty())) {
                    self.lines.push(Line::Other(String::new()));
                }
                self.lines.push(Line::Section(section.to_owned()));
                self.lines.push(line);
                return;
            }
        };
        let mut found = false;
        let mut i = body.start;
        let mut end = body.end;
        while i < end {
            let same = matches!(&self.lines[i], Line::Entry { key: k, .. } if k.eq_ignore_ascii_case(key));
            if same && !found {
                self.lines[i] = line.clone();
                found = true;
            } else if same {
                self.lines.remove(i);
                end -= 1;
                continue;
            }
            i += 1;
        }
        if !found {
            // After the section's last entry, before the blank lines that end it.
            let mut at = end;
            while at > body.start && matches!(&self.lines[at - 1], Line::Other(t) if t.trim().is_empty()) {
                at -= 1;
            }
            self.lines.insert(at, line);
        }
    }

    /// Key `key` taken out of section `section` (every line of it).
    pub fn remove(&mut self, section: &str, key: &str) {
        let Some(body) = self.body(section) else { return };
        let mut i = body.start;
        let mut end = body.end;
        while i < end {
            if matches!(&self.lines[i], Line::Entry { key: k, .. } if k.eq_ignore_ascii_case(key)) {
                self.lines.remove(i);
                end -= 1;
            } else {
                i += 1;
            }
        }
    }

    /// The choices the launcher offers for `key` (`[choices]`, ` | ` between them), if any.
    pub fn choices(&self, key: &str) -> Option<Vec<String>> {
        let list: Vec<String> =
            self.get(CHOICES, key)?.split('|').map(str::trim).filter(|c| !c.is_empty()).map(str::to_owned).collect();
        (!list.is_empty()).then_some(list)
    }

    /// Who wrote the file last (`launcher`, `palmline`, or none).
    pub fn written_by(&self) -> Option<&str> {
        self.get(HEADER, "written_by")
    }

    /// The player changed switch `key` in the F1 menu to `value` (`None`: taken out, the
    /// runtime's own default): the switch, its mark under `[changed]` and the header as the
    /// runtime writes them, at `now` (`written_at`, ISO 8601 in UTC).
    pub fn change(&mut self, key: &str, value: Option<&str>, now: &str) {
        match value {
            Some(v) => self.set(SWITCHES, key, v),
            None => self.remove(SWITCHES, key),
        }
        self.set(CHANGED, key, "1");
        self.stamp(now);
    }

    /// The header as the runtime writes it: the format, its version, by whom and when.
    fn stamp(&mut self, now: &str) {
        if self.section_at(HEADER).is_none() {
            // The header first, as the contract has it.
            let mut head = vec![Line::Section(HEADER.to_owned())];
            for (k, v) in [("format", HEADER), ("version", "1"), ("written_by", "palmline"), ("written_at", now)] {
                head.push(Line::Entry { key: k.to_owned(), value: v.to_owned(), raw: format!("{k} = {v}") });
            }
            if !self.lines.is_empty() {
                head.push(Line::Other(String::new()));
            }
            self.lines.splice(0..0, head);
            return;
        }
        self.set(HEADER, "format", HEADER);
        if self.get(HEADER, "version").is_none() {
            self.set(HEADER, "version", "1");
        }
        self.set(HEADER, "written_by", "palmline");
        self.set(HEADER, "written_at", now);
    }

    /// The file's text: every line as read, the changed ones as made.
    pub fn text(&self) -> String {
        let eol = if self.crlf { "\r\n" } else { "\n" };
        let mut out = String::new();
        for l in &self.lines {
            match l {
                Line::Section(name) => out.push_str(&format!("[{name}]")),
                Line::Entry { raw, .. } | Line::Other(raw) => out.push_str(raw),
            }
            out.push_str(eol);
        }
        out
    }

    /// Writes the file to `path` atomically: a temporary file in the same folder, renamed over
    /// the old one. UTF-8 without a byte order mark.
    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let name = path.file_name().map_or_else(|| FILE_NAME.into(), |n| n.to_string_lossy().into_owned());
        let temp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&temp, self.text())?;
        std::fs::rename(&temp, path).inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
    }
}

/// Where the start settings are: `PALMLINE_START_SETTINGS` when the launcher set it, else
/// `palmline-start.ini` in `settings_dir` (the folder of `settings.ini`).
pub fn path(settings_dir: &Path, variable: Option<&std::ffi::OsStr>) -> PathBuf {
    match variable.filter(|v| !v.to_string_lossy().trim().is_empty()) {
        Some(v) => PathBuf::from(v.to_string_lossy().trim()),
        None => settings_dir.join(FILE_NAME),
    }
}

/// What the start took from the file: each switch it set, and each the environment kept
/// against it (a variable set by hand with another value).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub path: PathBuf,
    pub from_file: Vec<(String, String)>,
    pub kept_from_environment: Vec<(String, String)>,
}

/// Keys of `[switches]` that are the launcher's alone: it acts on them itself (the console as
/// `--console`, the save after the prologue put in place), so the runtime never takes them as
/// variables. The F1 menu shows and changes them in the file, for the launcher's next start.
pub const LAUNCHER_ONLY: [&str; 2] = ["PALMLINE_CONSOLE", "PALMLINE_SKIP_PROLOGUE"];

/// The order of precedence at the start, for each switch of `file`: the environment's value
/// (`env`) when it is set, else the file's. Returns what is to be set, and what the
/// environment keeps against a different value in the file. The launcher's own keys
/// ([`LAUNCHER_ONLY`]) are left out.
pub fn precedence(
    file: &StartFile,
    env: impl Fn(&str) -> Option<String>,
) -> (Vec<(String, String)>, Vec<(String, String)>) {
    let mut set = Vec::new();
    let mut kept = Vec::new();
    for (key, value) in file.entries(SWITCHES) {
        if !key.starts_with("PALMLINE_")
            || key == VARIABLE
            || value.is_empty()
            || LAUNCHER_ONLY.iter().any(|k| k.eq_ignore_ascii_case(&key))
        {
            continue;
        }
        match env(&key).filter(|v| !v.trim().is_empty()) {
            Some(by_hand) if by_hand.trim() != value => kept.push((key, by_hand)),
            Some(_) => {}
            None => set.push((key, value)),
        }
    }
    (set, kept)
}

/// Applies the start settings: each switch of the file the environment does not set becomes a
/// variable of this process. One line in the log names the file and how many switches came
/// from it. Call at the start, before any thread reads the environment.
pub fn apply(settings_dir: &Path) -> Applied {
    let path = path(settings_dir, std::env::var_os(VARIABLE).as_deref());
    let file = StartFile::read(&path);
    let (set, kept) = precedence(&file, |k| std::env::var(k).ok());
    for (key, value) in &set {
        // SAFETY: at the start, before any thread of ours reads the environment (the caller).
        unsafe { std::env::set_var(key, value) };
    }
    let by = file.written_by().map_or_else(String::new, |w| format!(", written by {w}"));
    let kept_text = if kept.is_empty() {
        String::new()
    } else {
        let names: Vec<String> = kept.iter().map(|(k, v)| format!("{k}={v}")).collect();
        format!("; the environment wins for {}", names.join(", "))
    };
    println!(
        "start settings {}{}: {} switch{} from it{}{}",
        path.display(),
        if std::env::var_os(VARIABLE).is_some() { " (PALMLINE_START_SETTINGS)" } else { "" },
        set.len(),
        if set.len() == 1 { "" } else { "es" },
        by,
        kept_text
    );
    Applied { path, from_file: set, kept_from_environment: kept }
}

/// Now as ISO 8601 in UTC, to the second (`2026-12-08T18:00:00Z`).
pub fn now_utc() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    utc_text(secs)
}

/// Seconds since 1970 as ISO 8601 in UTC (the civil date from the days, Howard Hinnant's
/// algorithm).
fn utc_text(secs: u64) -> String {
    let (days, rest) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rest / 3600, rest / 60 % 60, rest % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAUNCHER: &str = "[palmline-start]\r\nformat = palmline-start\r\nversion = 1\r\nwritten_by = launcher        ; or: palmline\r\nwritten_at = 2026-12-08T18:00:00Z\r\n\r\n[switches]\r\n; key = the runtime's environment variable\r\nPALMLINE_FRAME_RATE = 30\r\nPALMLINE_RESOLUTION = 2560x1440\r\nPALMLINE_FUTURE_SWITCH = 7\r\n\r\n[choices]\r\nPALMLINE_D3D12_ADAPTER = NVIDIA GeForce RTX 5090 | Intel(R) Arc(TM) B580\r\n\r\n[launcher-only]\r\ntheme = dark\r\n";

    #[test]
    fn reads_the_launchers_file() {
        let f = StartFile::parse(LAUNCHER);
        assert_eq!(f.written_by(), Some("launcher"));
        assert_eq!(f.get(SWITCHES, "PALMLINE_FRAME_RATE"), Some("30"));
        assert_eq!(f.get(SWITCHES, "palmline_resolution"), Some("2560x1440"));
        assert_eq!(f.get(SWITCHES, "PALMLINE_UPSCALER"), None);
        assert_eq!(
            f.choices("PALMLINE_D3D12_ADAPTER"),
            Some(vec!["NVIDIA GeForce RTX 5090".to_owned(), "Intel(R) Arc(TM) B580".to_owned()])
        );
        // A byte order mark and LF alone are read too.
        let lf = StartFile::parse(&format!("\u{FEFF}{}", LAUNCHER.replace("\r\n", "\n")));
        assert_eq!(lf.get(SWITCHES, "PALMLINE_FRAME_RATE"), Some("30"));
        // Untouched, the file is written as it was read.
        assert_eq!(f.text(), LAUNCHER);
    }

    #[test]
    fn a_change_keeps_unknown_keys_and_marks_it_changed() {
        let mut f = StartFile::parse(LAUNCHER);
        f.change("PALMLINE_FRAME_RATE", Some("60"), "2026-12-08T19:00:00Z");
        f.change("PALMLINE_UPSCALER", Some("fsr"), "2026-12-08T19:00:01Z");
        let text = f.text();
        let again = StartFile::parse(&text);
        assert_eq!(again.get(SWITCHES, "PALMLINE_FRAME_RATE"), Some("60"));
        assert_eq!(again.get(SWITCHES, "PALMLINE_UPSCALER"), Some("fsr"));
        assert_eq!(again.get(SWITCHES, "PALMLINE_FUTURE_SWITCH"), Some("7"), "an unknown switch is kept");
        assert_eq!(again.get("launcher-only", "theme"), Some("dark"), "an unknown section is kept");
        assert_eq!(again.choices("PALMLINE_D3D12_ADAPTER").map(|c| c.len()), Some(2));
        assert_eq!(
            again.entries(CHANGED),
            vec![("PALMLINE_FRAME_RATE".to_owned(), "1".to_owned()), ("PALMLINE_UPSCALER".to_owned(), "1".to_owned())]
        );
        assert_eq!(again.written_by(), Some("palmline"));
        assert_eq!(again.get(HEADER, "written_at"), Some("2026-12-08T19:00:01Z"));
        assert!(text.contains("; key = the runtime's environment variable\r\n"), "comments kept");
        assert_eq!(text.matches('\n').count(), text.matches("\r\n").count(), "the file's own line ending kept");
        // Taken out: no line of it under [switches], still marked changed.
        f.change("PALMLINE_RESOLUTION", None, "2026-12-08T19:00:02Z");
        let out = StartFile::parse(&f.text());
        assert_eq!(out.get(SWITCHES, "PALMLINE_RESOLUTION"), None);
        assert_eq!(out.get(CHANGED, "PALMLINE_RESOLUTION"), Some("1"));
    }

    #[test]
    fn a_new_file_gets_the_header_first() {
        let mut f = StartFile::default();
        f.change("PALMLINE_FRAME_RATE", Some("60"), "2026-12-08T19:00:00Z");
        let text = f.text();
        assert!(text.starts_with("[palmline-start]\nformat = palmline-start\nversion = 1\nwritten_by = palmline\n"), "{text}");
        let back = StartFile::parse(&text);
        assert_eq!(back.get(SWITCHES, "PALMLINE_FRAME_RATE"), Some("60"));
        assert_eq!(back.get(CHANGED, "PALMLINE_FRAME_RATE"), Some("1"));
        assert!(!text.contains('\r'));
    }

    #[test]
    fn the_write_is_atomic_and_leaves_no_temporary_file() {
        let dir = std::env::temp_dir().join(format!("palmline-start-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("sub").join(FILE_NAME);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, LAUNCHER).unwrap();
        let mut f = StartFile::read(&path);
        f.change("PALMLINE_SAFE", Some("1"), "2026-12-08T19:00:00Z");
        f.write(&path).expect("written");
        let names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        let back = StartFile::read(&path);
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(names, [FILE_NAME], "only the file itself is left");
        assert_eq!(back.get(SWITCHES, "PALMLINE_SAFE"), Some("1"));
        assert_ne!(&bytes[..3], b"\xEF\xBB\xBF", "no byte order mark");
    }

    #[test]
    fn the_environment_wins_then_the_file_then_the_default() {
        let f = StartFile::parse(LAUNCHER);
        let env = |k: &str| match k {
            // Set by hand to another value: kept.
            "PALMLINE_FRAME_RATE" => Some("120".to_owned()),
            // Set by the launcher to the same value: nothing to do.
            "PALMLINE_RESOLUTION" => Some("2560x1440".to_owned()),
            _ => None,
        };
        let (set, kept) = precedence(&f, env);
        assert_eq!(set, [("PALMLINE_FUTURE_SWITCH".to_owned(), "7".to_owned())]);
        assert_eq!(kept, [("PALMLINE_FRAME_RATE".to_owned(), "120".to_owned())]);
        // Nothing set: every switch of the file.
        let (set, kept) = precedence(&f, |_| None);
        assert_eq!(set.len(), 3);
        assert!(kept.is_empty());
        // An empty variable is as unset; a key that is no switch of ours is not set.
        let other = StartFile::parse("[switches]\nPATH = C:\\\nPALMLINE_START_SETTINGS = x\nPALMLINE_SAFE = 1\n");
        let (set, _) = precedence(&other, |_| Some(" ".to_owned()));
        assert_eq!(set, [("PALMLINE_SAFE".to_owned(), "1".to_owned())]);
        // The launcher's own keys never become variables of the runtime.
        let launcher = StartFile::parse("[switches]\nPALMLINE_CONSOLE = series-s\nPALMLINE_SKIP_PROLOGUE = 1\n");
        assert_eq!(precedence(&launcher, |_| None), (Vec::new(), Vec::new()));
    }

    #[test]
    fn the_path_is_the_variables_or_beside_settings_ini() {
        let dir = Path::new("data").join("7952987A");
        assert_eq!(path(&dir, None), dir.join(FILE_NAME));
        assert_eq!(path(&dir, Some(std::ffi::OsStr::new("  "))), dir.join(FILE_NAME));
        assert_eq!(path(&dir, Some(std::ffi::OsStr::new("C:\\l\\palmline-start.ini"))), PathBuf::from("C:\\l\\palmline-start.ini"));
    }

    #[test]
    fn utc_text_is_iso_8601() {
        assert_eq!(utc_text(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_text(1_796_752_800), "2026-12-08T18:00:00Z");
        assert_eq!(utc_text(951_782_400), "2000-02-29T00:00:00Z");
    }
}
