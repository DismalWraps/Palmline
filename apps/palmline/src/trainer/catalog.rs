//! The vehicle page's list: the game's own list of the vehicles it has
//! registered now, each with the name and class the game gives it
//! (`super::live` reads it on the game's task queue, the job
//! `super::jobs::Job::Vehicles`), or, where that list cannot be read, the
//! cheat vehicles the game knows as vehicles now (`IS_MODEL_A_VEHICLE`,
//! after the tick: `super::known_cheat_vehicles`).
//!
//! The reading is ported from ReVictory-RDNA3 (GPL-3),
//! VGLALALA/ReVictory-RDNA3 at 17a95ed, `crates/victory-hle/src/title_cheats.rs`:
//! `refresh_vehicle_catalog` (the store walked, each model looked up, its
//! name from the model info's text hash with the metadata's as
//! fallbacks), `vehicle_class_by_id` (the class's `VEH_CLASS_<n>` text,
//! an English table after it: here the locale catalogs' `trainer.class.*`),
//! `localized_string` and its `clean_gxt_text`; in our own shape.

use palmline_core::i18n::{format as fmt, text as t};
use palmline_game::models::CheatVehicle;

/// The classes the game names (`VEH_CLASS_0` .. `VEH_CLASS_22`), whose words
/// the locale catalogs have as `trainer.class.<n>`.
pub(crate) const CLASSES: u8 = 23;

/// A class that could not be read.
pub(crate) const NO_CLASS: u8 = 0xFF;

/// One vehicle of the game's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VehicleEntry {
    /// Its model's hash.
    pub hash: u64,
    /// Its name in the game's language; `None` where the game has none.
    pub name: Option<String>,
    /// Its make in the game's language, where the game has one.
    pub make: Option<String>,
    /// Its class (`0..32`), [`NO_CLASS`] where it could not be read.
    pub class: u8,
    /// The game's own word for its class, where it has one.
    pub class_text: Option<String>,
}

impl VehicleEntry {
    /// As a row shows it: the make before the name unless the name starts
    /// with it ("Vapid Dominator"); a vehicle without a name by its hash.
    pub(crate) fn label(&self) -> String {
        let name = self.name.clone().unwrap_or_else(|| fmt("trainer.row.unnamed_vehicle", &[&format!("{:08x}", self.hash >> 32)]));
        match self.make.as_deref() {
            Some(make) if !self.name.as_deref().unwrap_or_default().to_lowercase().starts_with(&make.to_lowercase()) => format!("{make} {name}"),
            _ => name,
        }
    }

    /// Its class as a heading says it: the game's word, else the locale
    /// catalogs' (`trainer.class.<n>`, English where the player's language
    /// has none), else "Class <n>".
    pub(crate) fn class_label(&self) -> String {
        if let Some(text) = &self.class_text {
            return text.clone();
        }
        if self.class < CLASSES {
            return t(&format!("trainer.class.{}", self.class)).to_owned();
        }
        fmt("trainer.class.other", &[&if self.class == NO_CLASS { "?".to_owned() } else { self.class.to_string() }])
    }

    /// The spawn this row asks for: the cheat vehicle of that model (named,
    /// for its hotkey id), else the model by its hash.
    pub(crate) fn spawn(&self) -> CheatVehicle {
        let known = palmline_game::models::CHEAT_VEHICLES.iter().find(|v| v.hash == self.hash);
        known.copied().unwrap_or(CheatVehicle { name: None, hash: self.hash })
    }
}

/// What the vehicle page lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum List {
    /// The game's own list, sorted by class, then name ([`sorted`]).
    Game(Vec<VehicleEntry>),
    /// The game's list could not be read: the cheat vehicles the game knows
    /// as vehicles now.
    Known(Vec<CheatVehicle>),
}

/// A reading of the game's store, before it is sorted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Scan {
    /// The vehicles registered now, each model once.
    pub entries: Vec<VehicleEntry>,
    /// The store's entries.
    pub store: usize,
    /// Those the game takes (valid byte 1).
    pub valid: usize,
    /// Valid ones whose model is not registered now.
    pub not_registered: usize,
    /// Registered ones whose model info is not a vehicle's.
    pub not_vehicle: usize,
}

/// `entries` each model once (the first kept), by class (unknown last),
/// then by label without case, then hash.
pub(crate) fn sorted(mut entries: Vec<VehicleEntry>) -> Vec<VehicleEntry> {
    let mut seen = std::collections::HashSet::new();
    entries.retain(|e| e.hash != 0 && seen.insert(e.hash));
    let mut keyed: Vec<(u8, String, VehicleEntry)> = entries.into_iter().map(|e| (e.class, e.label().to_lowercase(), e)).collect();
    keyed.sort_by(|a, b| (a.0, &a.1, a.2.hash).cmp(&(b.0, &b.1, b.2.hash)));
    keyed.into_iter().map(|(_, _, e)| e).collect()
}

/// RAGE's text-key hash (Jenkins one-at-a-time over the lowercase bytes),
/// as the game's `VEH_CLASS_<n>` keys are looked up (ReVictory's `joaat`).
pub(crate) fn joaat(s: &str) -> u32 {
    let mut h = 0u32;
    for b in s.bytes() {
        h = h.wrapping_add(u32::from(b.to_ascii_lowercase()));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// The key of a class's text in the game.
pub(crate) fn class_key(class: u8) -> u32 {
    joaat(&format!("VEH_CLASS_{class}"))
}

/// A text of the game as a row shows it: its inline tags (`~s~`, `~h~`;
/// `~n~` a space) left out, whitespace collapsed; `None` when nothing is
/// left or it says `NULL`.
pub(crate) fn clean_text(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '~' {
            // A tag runs to the next `~` within 16 characters; a lone `~` stays.
            let tag: Vec<char> = chars.clone().take(17).take_while(|&x| x != '~').collect();
            let closed = tag.len() <= 16 && chars.clone().nth(tag.len()) == Some('~');
            if closed && !tag.is_empty() {
                let newline = tag.len() == 1 && matches!(tag[0], 'n' | 'N');
                for _ in 0..=tag.len() {
                    chars.next();
                }
                if newline {
                    out.push(' ');
                }
                continue;
            }
        }
        out.push(if c.is_whitespace() { ' ' } else { c });
    }
    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    (!collapsed.is_empty() && !collapsed.eq_ignore_ascii_case("NULL")).then_some(collapsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(hash: u64, name: Option<&str>, class: u8) -> VehicleEntry {
        VehicleEntry { hash, name: name.map(str::to_owned), make: None, class, class_text: None }
    }

    #[test]
    fn joaat_is_rages_text_hash() {
        // The published one-at-a-time vectors and RAGE's case blindness.
        assert_eq!(joaat("CLEAR"), 0x36A8_3D84);
        assert_eq!(joaat("rain"), 0x54A6_9840);
        assert_eq!(joaat("VEH_CLASS_0"), joaat("veh_class_0"));
        assert_ne!(class_key(0), class_key(1));
    }

    #[test]
    fn the_games_text_loses_its_tags() {
        assert_eq!(clean_text("~w~Vice ~h~Shirt~s~").as_deref(), Some("Vice Shirt"));
        assert_eq!(clean_text("Line1~n~Line2").as_deref(), Some("Line1 Line2"));
        assert_eq!(clean_text("  a\tb\r\nc ").as_deref(), Some("a b c"));
        assert_eq!(clean_text("50~ off").as_deref(), Some("50~ off"), "a lone tilde stays");
        assert_eq!(clean_text("~s~"), None);
        assert_eq!(clean_text("NULL"), None);
        assert_eq!(clean_text(""), None);
        assert_eq!(clean_text("Café Ü").as_deref(), Some("Café Ü"));
    }

    #[test]
    fn the_list_is_by_class_then_name_each_model_once() {
        let list = sorted(vec![
            entry(5, Some("zebra"), 2),
            entry(1, Some("Banshee"), 6),
            entry(2, Some("adder"), 6),
            entry(3, None, NO_CLASS),
            entry(4, Some("Blista"), 0),
            entry(2, Some("adder again"), 1),
            entry(0, Some("none"), 0),
        ]);
        let hashes: Vec<u64> = list.iter().map(|e| e.hash).collect();
        assert_eq!(hashes, [4, 5, 2, 1, 3]);
        assert_eq!(list[2].name.as_deref(), Some("adder"), "the first of a model is kept");
    }

    #[test]
    fn a_row_says_the_make_once_and_a_class_in_words() {
        let mut e = VehicleEntry { make: Some("Vapid".to_owned()), ..entry(0x1234_5678_0000_0001, Some("Dominator"), 4) };
        assert_eq!(e.label(), "Vapid Dominator");
        e.name = Some("Vapid Dominator GT".to_owned());
        assert_eq!(e.label(), "Vapid Dominator GT");
        let unnamed = entry(0x1234_5678_0000_0001, None, 4);
        assert!(unnamed.label().contains("12345678"), "{}", unnamed.label());
        assert_eq!(unnamed.class_label(), t("trainer.class.4"));
        assert!(!unnamed.class_label().starts_with("trainer."));
        let game = VehicleEntry { class_text: Some("Muskel".to_owned()), ..unnamed.clone() };
        assert_eq!(game.class_label(), "Muskel", "the game's own word first");
        for class in 0..CLASSES {
            assert!(!entry(1, None, class).class_label().starts_with("trainer."), "{class}");
        }
        assert!(entry(1, None, 30).class_label().contains("30"));
        assert!(entry(1, None, NO_CLASS).class_label().contains('?'));
    }

    #[test]
    fn a_row_of_a_cheat_vehicle_spawns_it_by_name() {
        let comet = palmline_game::models::model_hash("comet");
        assert_eq!(entry(comet, Some("Comet"), 6).spawn().name, Some("comet"));
        assert_eq!(entry(0xABCD, Some("X"), 6).spawn(), CheatVehicle { name: None, hash: 0xABCD });
    }
}
