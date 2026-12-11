//! The title's achievements, kept locally.
//!
//! The title reports an achievement's progress through the Xbox services
//! library linked into it: an HTTP request to `achievements.xboxlive.com`
//! (`.../users/xuid(...)/achievements/<scid>/update`) whose token it first
//! asks of the user provider (`xuser`'s token and signature call). Palmline
//! is offline, so that call still fails and nothing is sent; but its URL and
//! body name the achievement and its percentage, and here they are kept: in
//! `achievements.txt` beside the saves (`runtime::Title::achievements_file`),
//! one line per achievement, its highest percentage and when it first reached
//! 100. Names and descriptions are not in the title's files (the service
//! serves them), so only ids are known.
//!
//! The body is read leniently (`{"userAchievements":[{"id":"1",
//! "percentComplete":100}, ...]}` as the services library writes it); what
//! does not look like that is logged and left alone. The library may retry a
//! failed update: keeping the highest percentage makes that harmless.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// The host of the achievements service.
const HOST: &str = "achievements.xboxlive.com";

/// An achievement's progress as the title reported it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    pub id: String,
    /// 0 to 100; 100 is unlocked.
    pub percent: u8,
}

/// What is kept of one achievement.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    /// The highest percentage reported.
    pub percent: u8,
    /// Seconds since 1970 when it first reached 100 (0: not yet).
    pub unlocked_at: u64,
}

/// One write at a time.
static FILE: Mutex<()> = Mutex::new(());

/// Whether `url` is an achievement update of the services library.
pub fn is_update(url: &str) -> bool {
    let rest = url.strip_prefix("https://").unwrap_or(url);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    host.eq_ignore_ascii_case(HOST) && path.contains("/achievements/") && path.trim_end_matches('/').ends_with("/update")
}

/// The progress named by an update's body: each object of
/// `userAchievements` with an `id` and a `percentComplete`.
pub fn parse(body: &str) -> Vec<Progress> {
    let Some(start) = body.find("\"userAchievements\"") else { return Vec::new() };
    let list = &body[start..];
    let mut out = Vec::new();
    let mut rest = list;
    while let Some(at) = rest.find("\"id\"") {
        let after = &rest[at + 4..];
        let next = after.find("\"id\"").unwrap_or(after.len());
        let object = &after[..next];
        if let (Some(id), Some(percent)) = (value_after_colon(object), field(object, "percentComplete"))
            && let Ok(p) = percent.parse::<u32>()
        {
            out.push(Progress { id, percent: p.min(100) as u8 });
        }
        rest = &after[next..];
    }
    out
}

/// `"name": <value>` in `text`: the value as text (quotes taken off).
fn field(text: &str, name: &str) -> Option<String> {
    let key = format!("\"{name}\"");
    let at = text.find(&key)?;
    value_after_colon(&text[at + key.len()..])
}

/// The value after the next `:`: a string's text or a number's digits.
fn value_after_colon(text: &str) -> Option<String> {
    let v = text.trim_start().strip_prefix(':')?.trim_start();
    if let Some(s) = v.strip_prefix('"') {
        let end = s.find('"')?;
        let id = &s[..end];
        (!id.is_empty() && id.len() <= 64).then(|| id.to_owned())
    } else {
        let digits: String = v.chars().take_while(char::is_ascii_digit).collect();
        (!digits.is_empty() && digits.len() <= 20).then_some(digits)
    }
}

/// Reads the kept achievements (a missing or unreadable file: none).
pub fn read(file: &Path) -> BTreeMap<String, Kept> {
    let Ok(text) = std::fs::read_to_string(file) else { return BTreeMap::new() };
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| {
            let mut parts = l.split('\t');
            let id = parts.next()?.trim();
            let percent = parts.next()?.trim().parse::<u8>().ok()?.min(100);
            let unlocked_at = parts.next().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
            (!id.is_empty()).then(|| (id.to_owned(), Kept { percent, unlocked_at }))
        })
        .collect()
}

/// `kept` with `progress` taken in at `now`: the higher percentage stays,
/// the first unlock time stays. Returns the ids newly unlocked.
pub fn merge(kept: &mut BTreeMap<String, Kept>, progress: &[Progress], now: u64) -> Vec<String> {
    let mut unlocked = Vec::new();
    for p in progress {
        let k = kept.entry(p.id.clone()).or_default();
        if p.percent > k.percent {
            k.percent = p.percent;
        }
        if k.percent >= 100 && k.unlocked_at == 0 {
            k.unlocked_at = now.max(1);
            unlocked.push(p.id.clone());
        }
    }
    unlocked
}

/// Writes `kept` to `file` whole (a temporary file renamed over it).
pub fn write(file: &Path, kept: &BTreeMap<String, Kept>) -> std::io::Result<()> {
    let mut text = String::from(
        "# The title's achievements, kept by Palmline: id, highest percent, first unlock (seconds since 1970, 0 = not yet)\n",
    );
    for (id, k) in kept {
        text.push_str(&format!("{id}\t{}\t{}\n", k.percent, k.unlocked_at));
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("txt.new");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, file)
}

/// From the user provider's token call: keeps an achievement update's
/// progress (anything else is left alone).
pub fn seen(url: &str, body: &[u8]) {
    if !is_update(url) {
        return;
    }
    let text = String::from_utf8_lossy(body);
    let progress = parse(&text);
    if progress.is_empty() {
        tracing::info!(bytes = body.len(), body = %text.chars().take(300).collect::<String>(), "achievements: an update without progress read");
        return;
    }
    let file = crate::runtime::title().achievements_file();
    if file.parent().is_none_or(|p| p.as_os_str().is_empty()) {
        tracing::info!(?progress, "achievements: no data folder, not kept");
        return;
    }
    let _one = FILE.lock().unwrap_or_else(|e| e.into_inner());
    let mut kept = read(&file);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let unlocked = merge(&mut kept, &progress, now);
    for p in &progress {
        tracing::info!(id = %p.id, percent = p.percent, "achievements: progress");
    }
    for id in &unlocked {
        tracing::info!(%id, "achievements: unlocked");
    }
    if let Err(e) = write(&file, &kept) {
        tracing::warn!(file = %file.display(), %e, "achievements: not written");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_services_update_url_is_an_update() {
        assert!(is_update("https://achievements.xboxlive.com/users/xuid(1234)/achievements/0000-aaaa/update"));
        assert!(!is_update("https://achievements.xboxlive.com/users/xuid(1234)/achievements"));
        assert!(!is_update("https://example.com/users/xuid(1)/achievements/x/update"));
        assert!(!is_update("https://xsts.auth.xboxlive.com/"));
    }

    #[test]
    fn the_body_names_each_achievement_and_its_percentage() {
        let body = r#"{"action":"progressUpdate","serviceConfigId":"0000-aaaa","titleId":12345,
            "userAchievements":[{"id":"7","percentComplete":100},{"id":"12","percentComplete":40}]}"#;
        assert_eq!(
            parse(body),
            vec![Progress { id: "7".into(), percent: 100 }, Progress { id: "12".into(), percent: 40 }]
        );
        assert!(parse(r#"{"something":"else"}"#).is_empty());
        assert_eq!(parse(r#"{"userAchievements":[{"id":3,"percentComplete":250}]}"#)[0].percent, 100);
    }

    #[test]
    fn the_highest_percentage_and_the_first_unlock_stay() {
        let mut kept = BTreeMap::new();
        let p = |id: &str, percent| Progress { id: id.into(), percent };
        assert!(merge(&mut kept, &[p("1", 40)], 10).is_empty());
        assert_eq!(merge(&mut kept, &[p("1", 100)], 20), vec!["1".to_owned()]);
        // A retry or a lower value changes nothing.
        assert!(merge(&mut kept, &[p("1", 100), p("1", 30)], 30).is_empty());
        assert_eq!(kept["1"], Kept { percent: 100, unlocked_at: 20 });
    }

    #[test]
    fn the_file_round_trips() {
        let dir = std::env::temp_dir().join(format!("palmline-ach-test-{}", std::process::id()));
        let file = dir.join("achievements.txt");
        let mut kept = BTreeMap::new();
        kept.insert("7".to_owned(), Kept { percent: 100, unlocked_at: 1_700_000_000 });
        kept.insert("12".to_owned(), Kept { percent: 40, unlocked_at: 0 });
        write(&file, &kept).unwrap();
        assert_eq!(read(&file), kept);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
