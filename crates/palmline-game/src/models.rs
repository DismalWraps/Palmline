//! The title's model names and their 64-bit hashes, which its script
//! commands take (`crate::commands`: `REQUEST_MODEL`, `IS_MODEL_A_VEHICLE`,
//! the vehicle spawn).
//!
//! The title has no script command that hashes a name; a model's hash is the
//! low 64 bits of MurmurHash3 x64_128 of its lowercase name, seed 0
//! ([`model_hash`]). The formula is our reading of the executable, and
//! ProjectLeonida-mandy (`docs/world_names.md`, `tools/psin_names.py`,
//! GPL-3.0) documents the same; the vehicle cheats' hashes and the player
//! characters' hashes in the executable come out of it. The implementation
//! is our own, of the public-domain algorithm.

/// MurmurHash3 x64_128 of `data` with `seed`: both halves, `h1` first.
pub fn murmur3_x64_128(data: &[u8], seed: u64) -> (u64, u64) {
    const C1: u64 = 0x87C3_7B91_1142_53D5;
    const C2: u64 = 0x4CF5_AD43_2745_937F;
    fn fmix(mut k: u64) -> u64 {
        k ^= k >> 33;
        k = k.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
        k ^= k >> 33;
        k = k.wrapping_mul(0xC4CE_B9FE_1A85_EC53);
        k ^ (k >> 33)
    }
    let mix1 = |k: u64| k.wrapping_mul(C1).rotate_left(31).wrapping_mul(C2);
    let mix2 = |k: u64| k.wrapping_mul(C2).rotate_left(33).wrapping_mul(C1);
    let (mut h1, mut h2) = (seed, seed);
    let blocks = data.chunks_exact(16);
    let tail = blocks.remainder();
    for block in blocks {
        let k1 = u64::from_le_bytes(block[..8].try_into().unwrap_or_default());
        let k2 = u64::from_le_bytes(block[8..].try_into().unwrap_or_default());
        h1 ^= mix1(k1);
        h1 = h1.rotate_left(27).wrapping_add(h2).wrapping_mul(5).wrapping_add(0x52DC_E729);
        h2 ^= mix2(k2);
        h2 = h2.rotate_left(31).wrapping_add(h1).wrapping_mul(5).wrapping_add(0x3849_5AB5);
    }
    let le = |bytes: &[u8]| bytes.iter().rev().fold(0u64, |acc, &b| (acc << 8) | u64::from(b));
    if tail.len() > 8 {
        h2 ^= mix2(le(&tail[8..]));
    }
    if !tail.is_empty() {
        h1 ^= mix1(le(&tail[..tail.len().min(8)]));
    }
    h1 ^= data.len() as u64;
    h2 ^= data.len() as u64;
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    h1 = fmix(h1);
    h2 = fmix(h2);
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    (h1, h2)
}

/// A model's hash as the title's commands take it: the low 64 bits of
/// MurmurHash3 x64_128 of the lowercase name, seed 0.
pub fn model_hash(name: &str) -> u64 {
    murmur3_x64_128(name.to_lowercase().as_bytes(), 0).0
}

/// A vehicle the title's own cheats spawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheatVehicle {
    /// Its model's name, where known.
    pub name: Option<&'static str>,
    pub hash: u64,
}

impl CheatVehicle {
    /// The trainer's id of it: its name, or its hash in hex.
    pub fn id(&self) -> String {
        self.name.map_or_else(|| format!("{:016x}", self.hash), str::to_owned)
    }
}

/// The vehicles of the title's vehicle cheats (build 1.0.2.1, the cheat
/// table read by mandy and by us), each once, in the table's order. Three
/// have no known name; their hashes are valid models all the same.
pub const CHEAT_VEHICLES: &[CheatVehicle] = &[
    CheatVehicle { name: Some("annihilator"), hash: 0x1D27_91CE_E56C_976B },
    CheatVehicle { name: None, hash: 0x3B9B_283A_5603_D341 },
    CheatVehicle { name: Some("fbi"), hash: 0x4E86_41A5_68EE_2D15 },
    CheatVehicle { name: Some("jetmax"), hash: 0x71C4_65A1_4056_5342 },
    CheatVehicle { name: Some("comet"), hash: 0xC39F_87F8_ECBD_A3FB },
    CheatVehicle { name: None, hash: 0x76E8_A9BA_E0C0_7D92 },
    CheatVehicle { name: None, hash: 0x53B4_CEE6_BF57_A0AC },
    CheatVehicle { name: Some("sanchez"), hash: 0x10D3_23D5_55AC_74DB },
];

/// A story character and the model the title gives them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoryModel {
    /// The character's name, as the game says it.
    pub who: &'static str,
    /// The model's name.
    pub model: &'static str,
    /// Whether the player plays them.
    pub player: bool,
}

/// The story characters' models known so far: the two players' (many
/// immediates in the executable), Mandy's and Mona Lisa's (the game's data,
/// mandy `character_skeleton.md`; not in the executable), and Vicki's,
/// Stefanie's, Cal's, Brian's and Dre'Quan's: their hashes are the quick
/// picks of the built-in mod menu by Raxu (`third_party/raxu-menu`,
/// `QUICK_PICKS` in `core/src/menu.rs`), the names ours, each checked
/// against its hash (`tests`).
pub const STORY_MODELS: &[StoryModel] = &[
    StoryModel { who: "Lucia", model: "player_story000_00", player: true },
    StoryModel { who: "Jason", model: "player_story000_01", player: true },
    StoryModel { who: "Mandy", model: "cs_mandy", player: false },
    StoryModel { who: "Mona Lisa", model: "cs_monalisa", player: false },
    StoryModel { who: "Vicki", model: "cs_vicki", player: false },
    StoryModel { who: "Stefanie", model: "cs_stefanie", player: false },
    StoryModel { who: "Cal", model: "cs_cal", player: false },
    StoryModel { who: "Brian", model: "cs_brian_heder", player: false },
    StoryModel { who: "Dre'Quan", model: "cs_drequan", player: false },
];

/// Parts of a model's name that mark a child or a teenager, anywhere in it:
/// such a model is never offered as a character. The first six are the word
/// list of the mod menu by Raxu (`third_party/raxu-menu`, `people.rs`
/// `adult`); the rest are ours. A grown-up whose name holds one of them is
/// left out too: better one too few than one child offered.
pub const MINOR_PARTS: [&str; 12] =
    ["baby", "toddler", "kid", "child", "teen", "minor", "infant", "youth", "junior", "juvenile", "girl", "school"];
/// Whole words of a model's name (between its `_`) that mark one too.
pub const MINOR_WORDS: [&str; 8] = ["boy", "boys", "son", "daughter", "jr", "young", "pupil", "student"];
/// Whole words that mark no character: a placeholder, or a name the
/// generator matched by chance.
const JUNK_WORDS: [&str; 6] = ["null", "none", "dummy", "test", "placeholder", "default"];

/// Whether the model's name marks a child or a teenager ([`MINOR_PARTS`],
/// [`MINOR_WORDS`]); case is ignored.
pub fn is_minor(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    MINOR_PARTS.iter().any(|w| name.contains(w)) || name.split('_').any(|w| MINOR_WORDS.contains(&w))
}

/// Whether a ped model's name is a story character's the swap may offer:
/// `cs_` and a name of letters, digits and `_` with a letter in it (not only
/// digits as a chance match of the generator is), no word that marks no
/// character ("null") or only a long number, and nothing that marks a child
/// or a teenager ([`is_minor`]). Lowercase names only, as the game's are.
pub fn offered_story_model(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("cs_") else { return false };
    let words: Vec<&str> = rest.split('_').filter(|w| !w.is_empty()).collect();
    rest.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && words.first().is_some_and(|w| w.bytes().any(|b| b.is_ascii_lowercase()))
        && !words.iter().any(|w| JUNK_WORDS.contains(w) || (w.len() > 3 && w.bytes().all(|b| b.is_ascii_digit())))
        && !is_minor(name)
}

/// A character's name as the menus show it: the hand-written one of
/// [`STORY_MODELS`], else the model's name without `cs_`, each word with a
/// capital (`cs_brian_heder`: "Brian Heder").
pub fn character_name(model: &str) -> String {
    if let Some(s) = STORY_MODELS.iter().find(|s| s.model == model) {
        return s.who.to_owned();
    }
    let rest = model.strip_prefix("cs_").unwrap_or(model);
    rest.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A character the swap and the look offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Character {
    /// The model's name.
    pub model: String,
    /// The name shown ([`character_name`]; the model's name beside it where
    /// another character has that name already).
    pub who: String,
    /// One of [`STORY_MODELS`], not one found in the game's files.
    pub known: bool,
    /// Whether the player plays them.
    pub player: bool,
}

/// The characters to offer: [`STORY_MODELS`] first, in their order, then
/// every story character among `found` (the ped models' names the game's
/// files gave, `crate::raxu_data::ped_names`) that [`offered_story_model`]
/// lets through, each model once, sorted by the name shown.
pub fn characters<'a>(found: impl IntoIterator<Item = &'a str>) -> Vec<Character> {
    let mut out: Vec<Character> =
        STORY_MODELS.iter().map(|s| Character { model: s.model.to_owned(), who: s.who.to_owned(), known: true, player: s.player }).collect();
    let mut more: Vec<String> = found.into_iter().map(|n| n.trim().to_ascii_lowercase()).filter(|n| offered_story_model(n)).collect();
    more.sort();
    more.dedup();
    more.retain(|m| !STORY_MODELS.iter().any(|s| s.model == m));
    let mut more: Vec<Character> = more.into_iter().map(|m| Character { who: character_name(&m), model: m, known: false, player: false }).collect();
    more.sort_by(|a, b| (a.who.to_lowercase(), &a.model).cmp(&(b.who.to_lowercase(), &b.model)));
    for mut c in more {
        if out.iter().any(|o| o.who.eq_ignore_ascii_case(&c.who)) {
            c.who = format!("{} ({})", c.who, c.model);
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn murmur3_matches_its_published_value() {
        // MurmurHash3_x64_128("hello", seed 0), as the reference implementation gives it.
        assert_eq!(murmur3_x64_128(b"hello", 0), (0xCBD8_A7B3_41BD_9B02, 0x5B1E_906A_48AE_1D19));
        assert_eq!(murmur3_x64_128(b"", 0), (0, 0));
    }

    #[test]
    fn the_known_model_hashes_come_out() {
        let known = [
            ("player_story000_00", 0x6B13_B6B4_3F95_9856),
            ("player_story000_01", 0xFBF1_DAE4_1545_B75D),
            ("cs_mandy", 0x9546_0BFD_B390_7738),
            ("cs_monalisa", 0x79E5_A547_7516_F1E9),
            ("cs_lucia", 0x34DA_6EC9_7E11_C6EF),
            // The quick picks of the mod menu by Raxu.
            ("cs_vicki", 0x6307_3D1E_E4A0_783A),
            ("cs_stefanie", 0x8B25_FB11_BCA9_0835),
            ("cs_cal", 0x78B2_6FDE_4636_0CD8),
            ("cs_brian_heder", 0xB691_2A80_ED6C_91A8),
            ("cs_drequan", 0x7BEC_E054_2858_499B),
            ("comet", 0xC39F_87F8_ECBD_A3FB),
            ("annihilator", 0x1D27_91CE_E56C_976B),
            ("fbi", 0x4E86_41A5_68EE_2D15),
            ("jetmax", 0x71C4_65A1_4056_5342),
            ("sanchez", 0x10D3_23D5_55AC_74DB),
            // Over one 16-byte block and a tail in both halves.
            ("abcdefghijklmnopqrstuvwxyz0123456789", 0xF259_6F5E_B4FF_5E3A),
        ];
        for (name, hash) in known {
            assert_eq!(model_hash(name), hash, "{name}");
        }
    }

    #[test]
    fn names_are_hashed_lowercase() {
        assert_eq!(model_hash("Comet"), model_hash("comet"));
        assert_eq!(model_hash("PLAYER_STORY000_00"), 0x6B13_B6B4_3F95_9856);
    }

    #[test]
    fn the_cheat_vehicles_are_named_by_their_hashes_once_each() {
        for v in CHEAT_VEHICLES {
            if let Some(name) = v.name {
                assert_eq!(model_hash(name), v.hash, "{name}");
                assert_eq!(v.id(), name);
            } else {
                assert_eq!(v.id().len(), 16);
            }
        }
        let ids: std::collections::BTreeSet<String> = CHEAT_VEHICLES.iter().map(CheatVehicle::id).collect();
        assert_eq!(ids.len(), CHEAT_VEHICLES.len());
        assert_eq!(CHEAT_VEHICLES.iter().find(|v| v.name.is_none()).map(CheatVehicle::id).as_deref(), Some("3b9b283a5603d341"));
    }

    #[test]
    fn story_characters_get_readable_names_ours_kept() {
        assert_eq!(character_name("cs_vicki"), "Vicki");
        assert_eq!(character_name("cs_brian_heder"), "Brian", "the hand-written name");
        assert_eq!(character_name("cs_drequan"), "Dre'Quan");
        assert_eq!(character_name("cs_bert"), "Bert");
        assert_eq!(character_name("cs_rhonda_02"), "Rhonda 02");
        assert_eq!(character_name("cs_mister__wyman"), "Mister Wyman");
    }

    #[test]
    fn junk_and_minors_are_not_offered() {
        for ok in ["cs_bert", "cs_joey", "cs_rhonda", "cs_wyman", "cs_kat", "cs_nicole", "cs_shanese", "cs_brian_heder", "cs_bert_02", "cs_agent007"] {
            assert!(offered_story_model(ok), "{ok}");
        }
        for junk in [
            "cs_906493140157",
            "cs_null",
            "cs_null_01",
            "cs_",
            "cs__",
            "cs_123",
            "cs_bert_906493140157",
            "cs_Bert",
            "cs_bert-x",
            "cs_bert;x",
            "cs_bert=x",
            "player_story000_00",
            "a_m_y_beach_01",
            "cs_dummy",
        ] {
            assert!(!offered_story_model(junk), "{junk}");
        }
        for minor in [
            "cs_baby",
            "cs_toddler_01",
            "cs_kid",
            "cs_kids",
            "cs_child",
            "cs_children",
            "cs_teen",
            "cs_teenager",
            "cs_minor",
            "cs_infant",
            "cs_youth",
            "cs_junior",
            "cs_boy",
            "cs_schoolgirl",
            "cs_bert_son",
            "cs_bert_jr",
            "cs_young_bert",
            "cs_kat_daughter",
        ] {
            assert!(is_minor(minor), "{minor}");
            assert!(!offered_story_model(minor), "{minor}");
        }
        assert!(is_minor("CS_TEEN"), "case is ignored");
        assert!(!is_minor("cs_jason") && !is_minor("cs_wilson") && !is_minor("cs_monalisa"), "son only as a word");
    }

    #[test]
    fn the_fixed_characters_come_first_then_the_found_ones_by_name_once_each() {
        let found = ["cs_wyman", "cs_bert", "cs_vicki", " CS_Joey ", "cs_bert", "cs_null", "cs_906493140157", "cs_kid_01", "cs_lucia", "a_f_y_beach_01", "?"];
        let list = characters(found);
        let fixed = STORY_MODELS.len();
        for (c, s) in list.iter().zip(STORY_MODELS) {
            assert_eq!((c.model.as_str(), c.who.as_str(), c.known, c.player), (s.model, s.who, true, s.player));
        }
        let more: Vec<(&str, &str)> = list[fixed..].iter().map(|c| (c.model.as_str(), c.who.as_str())).collect();
        assert_eq!(more, [("cs_bert", "Bert"), ("cs_joey", "Joey"), ("cs_lucia", "Lucia (cs_lucia)"), ("cs_wyman", "Wyman")]);
        assert!(list[fixed..].iter().all(|c| !c.known && !c.player));
        assert_eq!(characters([]).len(), fixed);
    }
}
