// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md. Changed for palmline integration (the palmline runtime's built-in menu): see UPSTREAM.md.

use crate::locate::Game;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static LOADED: AtomicBool = AtomicBool::new(false);
static LAST: Mutex<String> = Mutex::new(String::new());

fn current() -> String {
    let b = |f: &AtomicBool| u8::from(f.load(Ordering::Relaxed));
    format!(
        "toggles={:x}\npeople={}\ntraffic={}\ngod={}\nammo={}\nstamina={}\nnever_wanted={}\nmenu_corner={}\nfly_speed={}\nguards={}\nkey_open={:x}\nkey_act={:x}\nvignette={}\nlang={}\nlang_chosen=1\nkey_fp={:x}\npad_first_person={:x}\npad_open={:x}\nmenu_colour={}\nmenu_size={}\nslowmo={}\n",
        crate::toggles::bits(),
        crate::toggles::LEVEL[0].load(Ordering::Relaxed),
        crate::toggles::LEVEL[1].load(Ordering::Relaxed),
        b(&crate::player::GOD),
        b(&crate::player::AMMO),
        b(&crate::player::STAMINA),
        b(&crate::wanted::NEVER),
        crate::menu::CORNER.load(Ordering::Relaxed),
        crate::toggles::FLY_SPEED.load(Ordering::Relaxed),
        crate::people::GUARD_COUNT.load(Ordering::Relaxed),
        crate::menu::KEY_OPEN.load(Ordering::Relaxed),
        crate::menu::KEY_ACT.load(Ordering::Relaxed),
        crate::toggles::VIGNETTE.load(Ordering::Relaxed),
        crate::lang::code(),
        crate::hotkey::KEY_FP.load(Ordering::Relaxed),
        crate::hotkey::PAD_FP.load(Ordering::Relaxed),
        crate::hotkey::PAD_OPEN.load(Ordering::Relaxed),
        crate::menu::THEME.load(Ordering::Relaxed),
        crate::menu::SIZE.load(Ordering::Relaxed),
        crate::toggles::SLOW_SPEED.load(Ordering::Relaxed),
    ) + &reputation()
        + &crate::positions::to_settings()
        + &crate::people::saved_to_settings()
        + &crate::favs::to_settings()
        + &crate::profiles::to_settings()
}

fn reputation() -> String {
    use crate::character::{BOND, ORIG, TEMPER};
    let orig = ORIG.lock().unwrap().map(|o| o.map_or("-".to_string(), |(v, c)| format!("{v},{c}")));
    format!(
        "bond={}
bond_orig={}
temper={},{}
temper_orig={};{}
",
        BOND.load(Ordering::Relaxed),
        crate::character::BOND_ORIG.lock().unwrap().map_or("-".to_string(), |v| v.to_string()),
        TEMPER[0].load(Ordering::Relaxed),
        TEMPER[1].load(Ordering::Relaxed),
        orig[0],
        orig[1]
    )
}

pub fn save() {
    if !LOADED.load(Ordering::Relaxed) {
        return;
    }
    let now = current();
    let mut last = LAST.lock().unwrap();
    if *last != now && let Some(p) = crate::log::beside("settings.txt") {
        if std::fs::write(&p, &now).is_err() {
            crate::log!("settings: could not write {}", p.display());
        }
        *last = now;
    }
}

pub fn load(g: &Game) {
    let text = crate::log::beside("settings.txt").and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(str::trim);
    let on = |k: &str| get(k) == Some("1");
    let bits = get("toggles").and_then(|v| u64::from_str_radix(v, 16).ok()).unwrap_or(0);
    let old_bond = bits >> crate::toggles::BOND & 1 == 1;
    crate::toggles::set_bits(bits & !(1 << crate::toggles::BOND));
    crate::toggles::set_vignette(get("vignette").and_then(|v| v.parse().ok()).unwrap_or(usize::from(bits >> crate::toggles::VIGNETTE_BIT & 1 == 1)));
    if let Some(k) = get("guards").and_then(|v| v.parse::<usize>().ok()) {
        crate::people::GUARD_COUNT.store(k % crate::people::GUARD_SIZES.len(), Ordering::Relaxed);
    }
    {
        use crate::character::{BOND, ORIG, TEMPER};
        let n = |v: &str| v.parse::<usize>().ok().filter(|&k| k <= 4).unwrap_or(0);
        BOND.store(if old_bond { 4 } else { get("bond").map_or(0, n) }, Ordering::Relaxed);
        *crate::character::BOND_ORIG.lock().unwrap() = get("bond_orig").and_then(|v| v.parse().ok());
        for (c, v) in get("temper").unwrap_or("").split(',').take(2).enumerate() {
            TEMPER[c].store(n(v), Ordering::Relaxed);
        }
        for (c, v) in get("temper_orig").unwrap_or("").split(';').take(2).enumerate() {
            ORIG.lock().unwrap()[c] = v.split_once(',').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
        }
    }
    for (k, key) in ["people", "traffic"].iter().enumerate() {
        crate::toggles::set_level(k, get(key).and_then(|v| v.parse().ok()).unwrap_or(0));
    }
    crate::toggles::FLY_SPEED.store(get("fly_speed").and_then(|v| v.parse::<u32>().ok()).unwrap_or(1) % crate::toggles::FLY.len() as u32, Ordering::Relaxed);
    crate::positions::from_settings(&|k| get(k).map(str::to_string));
    crate::people::saved_from_settings(&|k| get(k).map(str::to_string));
    crate::profiles::from_settings(&|k| get(k).map(str::to_string));
    crate::favs::from_settings(&|k| get(k).map(str::to_string), &crate::menu::current_item);
    let fkey = |k: &str| get(k).and_then(|v| u16::from_str_radix(v, 16).ok()).filter(|v| (0x70..=0x7b).contains(v));
    if let (Some(o), Some(a)) = (fkey("key_open"), fkey("key_act"))
        && o != a
    {
        crate::menu::KEY_OPEN.store(o, Ordering::Relaxed);
        crate::menu::KEY_ACT.store(a, Ordering::Relaxed);
    }
    let saved = get("lang").filter(|c| get("lang_chosen") == Some("1") || !c.eq_ignore_ascii_case("en"));
    let detected = saved.is_none();
    crate::lang::set_code(saved.unwrap_or_else(|| crate::lang::detect()));
    if let Some(k) = get("key_fp").and_then(|v| u16::from_str_radix(v, 16).ok()).filter(|&v| v < 0xff) {
        crate::hotkey::KEY_FP.store(k, Ordering::Relaxed);
    }
    if let Some(p) = get("pad_first_person").and_then(|v| u32::from_str_radix(v, 16).ok()).filter(|p| crate::hotkey::PAD_CHOICES.iter().any(|c| c.0 == *p)) {
        crate::hotkey::PAD_FP.store(p, Ordering::Relaxed);
    }
    if let Some(p) = get("pad_open").and_then(|v| u32::from_str_radix(v, 16).ok()).filter(|p| crate::hotkey::PAD_OPEN_CHOICES.iter().any(|c| c.0 == *p)) {
        crate::hotkey::PAD_OPEN.store(p, Ordering::Relaxed);
    }
    // menu_theme counted from Pink; the game look came first in front of it, and the old
    // default (Pink, 0) becomes the new default.
    let colour = get("menu_colour").and_then(|v| v.parse::<usize>().ok()).or_else(|| get("menu_theme").and_then(|v| v.parse::<usize>().ok()).map(|i| if i == 0 { 0 } else { i + 1 }));
    crate::menu::THEME.store(colour.unwrap_or(0) % crate::menu::THEMES.len(), Ordering::Relaxed);
    crate::menu::SIZE.store(get("menu_size").and_then(|v| v.parse::<usize>().ok()).unwrap_or(1) % crate::menu::SIZES.len(), Ordering::Relaxed);
    crate::toggles::SLOW_SPEED.store(get("slowmo").and_then(|v| v.parse::<u32>().ok()).unwrap_or(2) % crate::toggles::SLOW_SPEEDS.len() as u32, Ordering::Relaxed);
    crate::menu::CORNER.store(get("menu_corner").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0) % 4, Ordering::Relaxed);
    if let Ok(ped) = crate::game::player_ped(g) {
        for (k, f, set) in [("god", &crate::player::GOD, crate::player::set_god as fn(&Game, u64, bool)), ("ammo", &crate::player::AMMO, crate::player::set_ammo), ("stamina", &crate::player::STAMINA, crate::player::set_stamina)] {
            if on(k) {
                f.store(true, Ordering::Relaxed);
                set(g, ped, true);
            }
        }
        if on("never_wanted") {
            crate::wanted::set_never(g, ped, true);
        }
    }
    *LAST.lock().unwrap() = if detected { String::new() } else { current() };
    LOADED.store(true, Ordering::Relaxed);
    crate::log!("settings: restored ({} toggles on)", crate::toggles::bits().count_ones());
}

pub fn reset_all(g: &Game) -> String {
    use crate::{car, character, esp, outfit, people, player, toggles, wanted};
    toggles::set_bits(0);
    for k in 0..2 {
        toggles::set_level(k, 0);
    }
    toggles::set_vignette(0);
    toggles::FLY_SPEED.store(1, Ordering::Relaxed);
    if toggles::WEATHER.swap(0, Ordering::Relaxed) != 0 {
        toggles::set_weather(0);
    }
    if let Ok(ped) = crate::game::player_ped(g) {
        for (f, set) in [(&player::GOD, player::set_god as fn(&Game, u64, bool)), (&player::AMMO, player::set_ammo), (&player::STAMINA, player::set_stamina)] {
            if f.swap(false, Ordering::Relaxed) {
                set(g, ped, false);
            }
        }
        if wanted::NEVER.load(Ordering::Relaxed) {
            wanted::set_never(g, ped, false);
        }
    }
    character::pick_bond(0);
    character::pick_temper_for(0, 0);
    character::pick_temper_for(1, 0);
    if people::has_guards() {
        people::dismiss(g);
    }
    if outfit::guards_bare() {
        outfit::toggle_guards(g);
    }
    if outfit::active() {
        outfit::dress_me(g);
    }
    if car::AUTOPILOT.load(Ordering::Relaxed) {
        car::autopilot(g);
    }
    if car::HAZARDS.load(Ordering::Relaxed) {
        car::hazards();
    }
    people::reset_picks();
    esp::MODE.store(0, Ordering::Relaxed);
    esp::RANGE.store(1, Ordering::Relaxed);
    save();
    crate::log!("settings: everything reset");
    "Everything reset to the game's defaults".into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn saved_settings_have_no_body_keys() {
        let s = super::current();
        assert!(s.contains("menu_corner=") && s.contains("menu_colour=0\nmenu_size=1\n") && !s.contains("body_physics"), "{s}");
    }
}
