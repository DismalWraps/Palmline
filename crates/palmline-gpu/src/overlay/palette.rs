//! The Palmline Launcher's colours (launcher.ps1, `Window.Resources`), the one palette of every
//! panel Palmline draws over the game: the settings menu (classic panel and the F1 menu's
//! painted look in `palmline_hle::settings`), the corner panels, and the window frame
//! (`palmline_hle::modules::lifecycle`, which gives Windows the same caption, border and text).
//!
//! The launcher's cards are a deep purple with a violet border; what is selected glows pink;
//! text is a light lilac, values cyan, a value fixed elsewhere amber, what acts at once green
//! and what waits for the next start yellow.

/// An RGB colour.
pub type Rgb = [u8; 3];

/// The cards' ground.
pub const BACKGROUND: Rgb = [0x0c, 0x07, 0x19];
/// A card's raised part (its title band, the launcher's caption `#1a1030`).
pub const RAISED: Rgb = [0x1a, 0x10, 0x30];
/// The line around a card.
pub const BORDER: Rgb = [0x4a, 0x2f, 0x7a];
/// The band of what is selected.
pub const SELECTED: Rgb = [0x5a, 0x1d, 0x4e];
/// Thin lines between rows.
pub const RULE: Rgb = [0x2f, 0x1f, 0x52];
/// The pink of the launcher's buttons and border (`#ff3d9a`): marks, the selected edge.
pub const MARK: Rgb = [0xff, 0x3d, 0x9a];

/// Headings and what the cursor is on.
pub const HEADING: Rgb = [0xff, 0xff, 0xff];
/// Running text (`#f2eaff`).
pub const TEXT: Rgb = [0xf2, 0xea, 0xff];
/// Quieter text: hints, counts, a row that does nothing now.
pub const DIM: Rgb = [0xbf, 0xb0, 0xe6];
/// A value as it stands.
pub const VALUE: Rgb = [0x8a, 0xec, 0xff];
/// A value fixed elsewhere (by the environment), and warnings.
pub const FIXED: Rgb = [0xff, 0xb2, 0x7a];
/// "Takes effect at once".
pub const NOW: Rgb = [0x7d, 0xff, 0xb0];
/// "Takes effect at the next start".
pub const LATER: Rgb = [0xff, 0xd1, 0x66];
