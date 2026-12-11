// Palmline, based on worldsmith by worldsmithh (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md.

//! One-key sets of options. Each preset is a list of (index in `toggles::NAMES`, wanted state).

const NO_RELOAD: usize = 0;
const POLICE_IGNORE: usize = 9;
const EXPLOSIVE_AMMO: usize = 10;
const CAR_NO_DAMAGE: usize = 11;
const AUTO_REPAIR: usize = 12;
const RIOT: usize = 40;

pub const PRESETS: [(&str, &[(usize, bool)]); 3] = [
    ("Drive", &[(CAR_NO_DAMAGE, true), (AUTO_REPAIR, true), (POLICE_IGNORE, true)]),
    ("Chaos", &[(RIOT, true), (EXPLOSIVE_AMMO, true), (NO_RELOAD, true)]),
    ("Calm", &[(CAR_NO_DAMAGE, false), (AUTO_REPAIR, false), (POLICE_IGNORE, false), (RIOT, false), (EXPLOSIVE_AMMO, false), (NO_RELOAD, false)]),
];

/// The toggles preset `k` has to flip, given which are on now.
pub fn to_flip(k: usize, is_on: impl Fn(usize) -> bool) -> Vec<usize> {
    PRESETS.get(k).map_or(&[][..], |p| p.1).iter().filter(|&&(t, want)| is_on(t) != want).map(|&(t, _)| t).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn flips_only_what_differs() {
        assert_eq!(super::to_flip(0, |_| false), [11, 12, 9]);
        assert_eq!(super::to_flip(0, |t| t == 12), [11, 9]);
        assert_eq!(super::to_flip(2, |t| t == 40), [40]);
        assert!(super::to_flip(2, |_| false).is_empty() && super::to_flip(9, |_| true).is_empty());
    }
}
