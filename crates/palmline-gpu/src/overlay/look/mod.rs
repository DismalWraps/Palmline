//! The game's menu look, shared by everything Palmline paints over the game in it: the settings
//! menu and the mod menu (`palmline_hle`'s settings look, which paints whole pages on the
//! [`canvas`]), the short notices (an achievement, `palmline_hle`'s toast) and the small cards of
//! this crate and the app ([`card`]: the benchmark, the pipelines' progress, the car radio).
//!
//! Its colours are the game's own menus': a plum ground, lighter to the top right, white text,
//! a pink mark, a dim lilac for what is quieter, dark ink on what is white. Its faces are
//! Windows' own Bahnschrift ([`canvas::GAME_HEAD_FACE`] in capitals for titles and headings,
//! [`canvas::GAME_BODY_FACE`] for the rest); no picture or font of the game's is read.

pub mod canvas;
pub mod card;

pub use canvas::Rgb;

/// The ground's corners, as the game's menu has them.
pub const PLUM_TL: Rgb = [0x61, 0x3D, 0x68];
pub const PLUM_TR: Rgb = [0x92, 0x52, 0x88];
pub const PLUM_BL: Rgb = [0x42, 0x2A, 0x4E];
pub const PLUM_BR: Rgb = [0x63, 0x3E, 0x69];
pub const WHITE: Rgb = [0xFF, 0xFF, 0xFF];
/// Text on what is white: the tab shown, the row picked, a key.
pub const INK: Rgb = [0x22, 0x1C, 0x26];
/// The mark: the line under a heading, the value chosen, a card's edge.
pub const PINK: Rgb = [0xFD, 0x8A, 0xB4];
/// What is quieter: a row greyed, a label, a note.
pub const DIM: Rgb = [0xB4, 0xA0, 0xBC];
/// What this run has ("now: ...").
pub const LILAC: Rgb = [0xE2, 0xCC, 0xE8];

/// The look's text: capitals, but in Chinese, which has none.
pub fn upper(text: &str, chinese: bool) -> String {
    if chinese { text.to_owned() } else { text.to_uppercase() }
}

/// Whether the player's language is written in Chinese (its own face, no capitals).
pub fn chinese() -> bool {
    palmline_core::i18n::language().starts_with("zh")
}
