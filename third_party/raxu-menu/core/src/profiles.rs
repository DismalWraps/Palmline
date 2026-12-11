// Palmline, based on worldsmith by worldsmithh (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md.

//! Profiles: three saved sets of switches (toggles, people and traffic, weather, vignette, fly speed,
//! god mode, infinite ammo and stamina, never wanted, ESP). Saved positions, people and cars are not in them.

use crate::lang::tr;
use crate::locate::Game;
use std::sync::Mutex;
use std::sync::atomic::Ordering;

pub const COUNT: usize = 3;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Profile {
    pub bits: u64,
    pub levels: [u32; 2],
    pub weather: u32,
    pub vignette: u32,
    pub fly: u32,
    /// God mode, infinite ammo, infinite stamina, never wanted.
    pub flags: [bool; 4],
    pub esp: [usize; 2],
}

static SLOTS: Mutex<[Option<Profile>; COUNT]> = Mutex::new([None; COUNT]);

impl Profile {
    fn text(&self) -> String {
        let b = |v: bool| u8::from(v).to_string();
        [format!("{:x}", self.bits), self.levels[0].to_string(), self.levels[1].to_string(), self.weather.to_string(), self.vignette.to_string(), self.fly.to_string()]
            .into_iter()
            .chain(self.flags.map(b))
            .chain(self.esp.map(|v| v.to_string()))
            .collect::<Vec<_>>()
            .join(",")
    }

    fn parse(v: &str) -> Option<Profile> {
        let p: Vec<&str> = v.split(',').map(str::trim).collect();
        if p.len() != 12 {
            return None;
        }
        let n = |k: usize| p[k].parse::<u32>().ok();
        let flag = |k: usize| match p[k] {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        };
        Some(Profile {
            bits: u64::from_str_radix(p[0], 16).ok()?,
            levels: [n(1)?, n(2)?],
            weather: n(3)?,
            vignette: n(4)?,
            fly: n(5)?,
            flags: [flag(6)?, flag(7)?, flag(8)?, flag(9)?],
            esp: [n(10)? as usize, n(11)? as usize],
        })
    }

    /// How many switches it turns on.
    pub fn count(&self) -> u32 {
        self.bits.count_ones() + self.flags.iter().filter(|&&f| f).count() as u32
    }
}

/// What is switched on right now.
pub fn current() -> Profile {
    use crate::{esp, player, toggles, wanted};
    Profile {
        bits: toggles::bits(),
        levels: [toggles::LEVEL[0].load(Ordering::Relaxed), toggles::LEVEL[1].load(Ordering::Relaxed)],
        weather: toggles::WEATHER.load(Ordering::Relaxed),
        vignette: toggles::VIGNETTE.load(Ordering::Relaxed),
        fly: toggles::FLY_SPEED.load(Ordering::Relaxed),
        flags: [&player::GOD, &player::AMMO, &player::STAMINA, &wanted::NEVER].map(|f| f.load(Ordering::Relaxed)),
        esp: [esp::MODE.load(Ordering::Relaxed), esp::RANGE.load(Ordering::Relaxed)],
    }
}

/// Switches everything to `p`: what it has off goes off, what it has on comes on.
fn apply(g: &Game, p: &Profile) {
    use crate::{esp, player, toggles, wanted};
    toggles::set_bits(p.bits);
    for k in 0..2 {
        toggles::set_level(k, p.levels[k]);
    }
    let w = p.weather as usize % toggles::WEATHERS.len();
    if toggles::WEATHER.swap(w as u32, Ordering::Relaxed) != w as u32 {
        toggles::set_weather(w);
    }
    toggles::set_vignette(p.vignette as usize);
    toggles::FLY_SPEED.store(p.fly % toggles::FLY.len() as u32, Ordering::Relaxed);
    esp::MODE.store(p.esp[0] % esp::MODES.len(), Ordering::Relaxed);
    esp::RANGE.store(p.esp[1] % 4, Ordering::Relaxed);
    if let Ok(ped) = crate::game::player_ped(g) {
        for (k, (f, set)) in [(&player::GOD, player::set_god as fn(&Game, u64, bool)), (&player::AMMO, player::set_ammo), (&player::STAMINA, player::set_stamina)].into_iter().enumerate() {
            if f.swap(p.flags[k], Ordering::Relaxed) != p.flags[k] {
                set(g, ped, p.flags[k]);
            }
        }
        if wanted::NEVER.load(Ordering::Relaxed) != p.flags[3] {
            wanted::set_never(g, ped, p.flags[3]);
        }
    }
}

pub fn label(k: usize) -> String {
    match SLOTS.lock().unwrap().get(k).copied().flatten() {
        Some(p) => format!("{} {}: {} {}", tr("Profile"), k + 1, p.count(), tr("on")),
        None => format!("{} {}: {}", tr("Profile"), k + 1, tr("empty")),
    }
}

/// Enter: load slot `k` (empty: save into it). Right (`over`): save over it.
pub fn activate(g: &Game, k: usize, over: bool) -> String {
    let saved = SLOTS.lock().unwrap()[k];
    match saved {
        Some(p) if !over => {
            apply(g, &p);
            format!("{} {}: {} {}", tr("Profile"), k + 1, tr("loaded"), p.count())
        }
        _ => {
            let p = current();
            SLOTS.lock().unwrap()[k] = Some(p);
            format!("{} {}: {} ({} {})", tr("Profile"), k + 1, tr("saved"), p.count(), tr("on"))
        }
    }
}

pub fn to_settings() -> String {
    SLOTS.lock().unwrap().iter().enumerate().filter_map(|(k, p)| p.map(|p| format!("profile{}={}\n", k + 1, p.text()))).collect()
}

pub fn from_settings(get: &dyn Fn(&str) -> Option<String>) {
    let mut s = SLOTS.lock().unwrap();
    for (k, p) in s.iter_mut().enumerate() {
        *p = get(&format!("profile{}", k + 1)).and_then(|v| Profile::parse(&v));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_text_round_trips_and_rejects_junk() {
        let p = Profile { bits: 0x1_0000_0203, levels: [2, 3], weather: 5, vignette: 1, fly: 2, flags: [true, false, true, false], esp: [3, 1] };
        assert_eq!(p.text(), "100000203,2,3,5,1,2,1,0,1,0,3,1");
        assert_eq!(Profile::parse(&p.text()), Some(p));
        assert_eq!(p.count(), 6);
        assert_eq!(Profile::parse("1,2,3"), None);
        assert_eq!(Profile::parse("zz,2,3,5,1,2,1,0,1,0,3,1"), None);
        assert_eq!(Profile::parse("1,2,3,5,1,2,2,0,1,0,3,1"), None, "a flag is 0 or 1");
    }

    #[test]
    fn slots_save_in_settings() {
        let p = Profile { bits: 3, levels: [0, 0], weather: 0, vignette: 0, fly: 1, flags: [false; 4], esp: [0, 1] };
        *SLOTS.lock().unwrap() = [None, Some(p), None];
        let text = to_settings();
        assert_eq!(text, "profile2=3,0,0,0,0,1,0,0,0,0,0,1\n");
        *SLOTS.lock().unwrap() = [None; COUNT];
        from_settings(&|k| text.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(str::to_string));
        assert_eq!(*SLOTS.lock().unwrap(), [None, Some(p), None]);
        assert_eq!(label(0), "Profile 1: empty");
        assert_eq!(label(1), "Profile 2: 2 on");
        *SLOTS.lock().unwrap() = [None; COUNT];
    }
}
