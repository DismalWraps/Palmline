// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md. Changed for palmline integration (the palmline runtime's built-in menu): see UPSTREAM.md.

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct Lang {
    pub code: &'static str,
    pub name: &'static str,
    pub font: &'static str,
    pub strings: &'static [(&'static str, &'static str)],
}

include!(concat!(env!("OUT_DIR"), "/lang_data.rs"));

static CUR: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static ENGLISH: Cell<bool> = const { Cell::new(false) };
}

fn cur() -> Option<&'static Lang> {
    if ENGLISH.with(Cell::get) { None } else { CUR.load(Ordering::Relaxed).checked_sub(1).and_then(|k| LANGS.get(k)) }
}

pub fn tr(s: &'static str) -> &'static str {
    cur().and_then(|l| l.strings.binary_search_by_key(&s, |e| e.0).ok().map(|i| l.strings[i].1)).unwrap_or(s)
}

pub fn english<R>(f: impl FnOnce() -> R) -> R {
    ENGLISH.with(|e| {
        let was = e.replace(true);
        let r = f();
        e.set(was);
        r
    })
}

pub fn active() -> bool {
    cur().is_some()
}

pub fn font(default: &'static str) -> &'static str {
    cur().map(|l| l.font).filter(|f| !f.is_empty()).unwrap_or(default)
}

pub fn name() -> &'static str {
    cur().map_or("English", |l| l.name)
}

pub fn code() -> &'static str {
    cur().map_or("en", |l| l.code)
}

pub fn set_code(code: &str) {
    CUR.store(LANGS.iter().position(|l| l.code.eq_ignore_ascii_case(code)).map_or(0, |k| k + 1), Ordering::Relaxed);
}

pub fn detect() -> &'static str {
    let mut prefs = preferred_ui_languages();
    // The palmline runtime passes its own language (F1 > Display > Language) before Windows' ones.
    if let Some(ours) = std::env::var("RAXU_MENU_LANG").ok().filter(|l| !l.trim().is_empty()) {
        prefs.insert(0, ours.trim().to_string());
    }
    let code = pick(&prefs, &LANGS.iter().map(|l| l.code).collect::<Vec<_>>());
    crate::log!("language: {code} from the Windows display languages {prefs:?} (change it in Settings > Menu > Language)");
    code
}

fn preferred_ui_languages() -> Vec<String> {
    use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
    let (mut n, mut len) = (0u32, 0u32);
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut n, std::ptr::null_mut(), &mut len) } == 0 || len == 0 || len > 4096 {
        return Vec::new();
    }
    let mut buf = vec![0u16; len as usize];
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut n, buf.as_mut_ptr(), &mut len) } == 0 {
        return Vec::new();
    }
    String::from_utf16_lossy(&buf).split('\0').filter(|s| !s.is_empty()).map(str::to_string).collect()
}

fn zh_simplified(tag: &str) -> Option<bool> {
    let parts: Vec<&str> = tag.split('-').collect();
    if parts[0] != "zh" {
        return None;
    }
    let has = |s: &[&str]| parts.iter().any(|p| s.contains(p));
    Some(has(&["hans"]) || !has(&["hant", "tw", "hk", "mo"]))
}

fn pick(prefs: &[String], codes: &[&'static str]) -> &'static str {
    for p in prefs {
        let p = p.trim().to_ascii_lowercase().replace('_', "-");
        let base = p.split('-').next().unwrap_or("");
        if base.is_empty() {
            continue;
        }
        if let Some(c) = codes.iter().find(|c| c.eq_ignore_ascii_case(&p)) {
            return c;
        }
        if base == "en" {
            return "en";
        }
        let same = |c: &&&str| {
            let c = c.to_ascii_lowercase();
            match zh_simplified(&p) {
                Some(s) => zh_simplified(&c) == Some(s),
                None => c.split('-').next() == Some(base),
            }
        };
        if let Some(c) = codes.iter().find(same) {
            return c;
        }
    }
    "en"
}

pub fn slider() -> (usize, usize) {
    (CUR.load(Ordering::Relaxed), LANGS.len() + 1)
}

pub fn step(fwd: bool) -> String {
    let n = LANGS.len() + 1;
    let k = CUR.load(Ordering::Relaxed);
    CUR.store(if fwd { (k + 1) % n } else { (k + n - 1) % n }, Ordering::Relaxed);
    format!("{}: {}", tr("Language"), name())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baked_languages_are_searchable() {
        for l in LANGS {
            assert!(!l.name.is_empty() && !l.code.is_empty());
            assert!(l.strings.windows(2).all(|w| w[0].0 < w[1].0), "{}: keys not sorted", l.code);
        }
        assert_eq!(tr("Language"), "Language");
        if !LANGS.is_empty() {
            set_code(LANGS[0].code);
            let (k, v) = LANGS[0].strings.first().copied().unwrap_or(("Language", "Language"));
            assert_eq!(tr(k), v);
            assert_eq!(english(|| tr(k)), k);
            set_code("en");
        }
    }

    #[test]
    fn polish_windows_gets_polish() {
        let codes: Vec<&'static str> = LANGS.iter().map(|l| l.code).collect();
        assert!(codes.contains(&"pl"), "translations/pl.toml is baked in");
        assert_eq!(pick(&["pl-PL".to_string(), "en-US".to_string()], &codes), "pl");
        set_code("pl");
        assert_eq!((name(), tr("Vehicles")), ("Polski", "Pojazdy"));
        set_code("en");
    }

    #[test]
    fn picks_from_windows_languages() {
        let codes = ["de", "pt-BR", "zh-CN"];
        let p = |prefs: &[&str]| pick(&prefs.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &codes);
        assert_eq!(p(&["zh-CN", "en-US"]), "zh-CN");
        assert_eq!(p(&["zh-Hans-CN"]), "zh-CN");
        assert_eq!(p(&["zh-SG"]), "zh-CN");
        assert_eq!(p(&["zh"]), "zh-CN");
        assert_eq!(p(&["ZH_cn"]), "zh-CN");
        assert_eq!(p(&["en-US", "zh-CN"]), "en");
        assert_eq!(p(&["en-GB", "de-DE"]), "en");
        assert_eq!(p(&["zh-TW"]), "en");
        assert_eq!(p(&["zh-Hant-HK", "de-AT"]), "de");
        assert_eq!(p(&["zh-MO"]), "en");
        assert_eq!(p(&["zh-Hans-TW"]), "zh-CN");
        assert_eq!(p(&["de-CH"]), "de");
        assert_eq!(p(&["pt-PT"]), "pt-BR");
        assert_eq!(p(&["fr-FR", "ja-JP"]), "en");
        assert_eq!(p(&[]), "en");
        assert_eq!(p(&["", " ", "-"]), "en");
    }
}
