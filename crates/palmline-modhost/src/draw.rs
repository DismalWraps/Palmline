// SPDX-License-Identifier: GPL-3.0-or-later
//! A mod's draw list (ABI 1.2, `draw`) read and checked: the commands as
//! the mod passed them become [`Placed`] shapes, each at the anchor the last
//! `PLM_DRAW_ANCHOR` before it set (at first the safe area's top left), or
//! the whole list is refused.
//!
//! Mods are not trusted. Every number must be finite and within its range
//! ([`Placed::check`]), every kind known, every text inside the buffer,
//! UTF-8, without control characters and at most
//! [`abi::PLM_DRAW_MAX_TEXT_LEN`] bytes; a list has at most
//! [`abi::PLM_DRAW_MAX_CMDS`] shapes and [`abi::PLM_DRAW_MAX_TEXT`] bytes of
//! text. One bad command refuses the list, so that what a mod sees drawn is
//! always all it sent or nothing of it.

use palmline_core::moddraw::{Align, Placed, Shape, Valign};
use palmline_mod_abi as abi;
use palmline_mod_abi::PlmDrawCmd;

/// Why a list was refused, for the mod's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    TooMany(usize),
    TooMuchText(usize),
    /// The command at this place, and what is wrong with it.
    Command(usize, &'static str),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::TooMany(n) => write!(f, "{n} shapes, more than {}", abi::PLM_DRAW_MAX_CMDS),
            Refused::TooMuchText(n) => write!(f, "{n} bytes of text, more than {}", abi::PLM_DRAW_MAX_TEXT),
            Refused::Command(i, why) => write!(f, "shape {i}: {why}"),
        }
    }
}

/// The flags a command may carry.
const FLAGS: u32 = abi::PLM_DRAW_ALIGN_CENTER
    | abi::PLM_DRAW_ALIGN_RIGHT
    | abi::PLM_DRAW_BOLD
    | abi::PLM_DRAW_ROUND
    | abi::PLM_DRAW_TOP
    | abi::PLM_DRAW_BOTTOM;

fn rgba(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

/// The shapes of `cmds`, whose texts are in `text`; see the module.
pub fn read(cmds: &[PlmDrawCmd], text: &[u8]) -> Result<Vec<Placed>, Refused> {
    if cmds.len() > abi::PLM_DRAW_MAX_CMDS {
        return Err(Refused::TooMany(cmds.len()));
    }
    if text.len() > abi::PLM_DRAW_MAX_TEXT {
        return Err(Refused::TooMuchText(text.len()));
    }
    let mut anchor = (0.0, 0.0);
    let mut shapes = Vec::with_capacity(cmds.len());
    for (i, c) in cmds.iter().enumerate() {
        let refused = |why| Refused::Command(i, why);
        if c.kind == abi::PLM_DRAW_ANCHOR {
            let fraction = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
            if c.flags != 0 || !fraction(c.x) || !fraction(c.y) {
                return Err(refused("an anchor outside the safe area"));
            }
            anchor = (c.x, c.y);
            continue;
        }
        let placed = Placed { anchor, shape: one(c, text).map_err(refused)? };
        if !placed.check() {
            return Err(refused("a number out of its range"));
        }
        shapes.push(placed);
    }
    Ok(shapes)
}

fn one(c: &PlmDrawCmd, text: &[u8]) -> Result<Shape, &'static str> {
    if c.flags & !FLAGS != 0 {
        return Err("an unknown flag");
    }
    if c.flags & abi::PLM_DRAW_ALIGN_CENTER != 0 && c.flags & abi::PLM_DRAW_ALIGN_RIGHT != 0 {
        return Err("two alignments");
    }
    if c.flags & abi::PLM_DRAW_TOP != 0 && c.flags & abi::PLM_DRAW_BOTTOM != 0 {
        return Err("both top and bottom");
    }
    let round = c.flags & abi::PLM_DRAW_ROUND != 0;
    let rgba = rgba(c.rgba);
    let (x, y) = (c.x, c.y);
    let shape = match c.kind {
        abi::PLM_DRAW_RECT => Shape::Rect { x, y, w: c.w, h: c.h, radius: c.a, outline: c.b, rgba },
        abi::PLM_DRAW_ARC => Shape::Arc { x, y, radius: c.w, thick: c.h, start: c.a, sweep: c.b, round, rgba },
        abi::PLM_DRAW_LINE => Shape::Line { x, y, dx: c.w, dy: c.h, thick: c.a, round, rgba },
        abi::PLM_DRAW_TRIANGLE => Shape::Triangle { x, y, b: (c.w, c.h), c: (c.a, c.b), rgba },
        abi::PLM_DRAW_TEXT => {
            let (at, len) = (c.text as usize, c.text_len as usize);
            if len == 0 || len > abi::PLM_DRAW_MAX_TEXT_LEN {
                return Err("a text of no bytes or too many");
            }
            let bytes = at.checked_add(len).and_then(|end| text.get(at..end)).ok_or("a text outside the buffer")?;
            let s = std::str::from_utf8(bytes).map_err(|_| "a text that is not UTF-8")?;
            let align = if c.flags & abi::PLM_DRAW_ALIGN_CENTER != 0 {
                Align::Center
            } else if c.flags & abi::PLM_DRAW_ALIGN_RIGHT != 0 {
                Align::Right
            } else {
                Align::Left
            };
            let valign = if c.flags & abi::PLM_DRAW_TOP != 0 {
                Valign::Top
            } else if c.flags & abi::PLM_DRAW_BOTTOM != 0 {
                Valign::Bottom
            } else {
                Valign::Middle
            };
            let bold = c.flags & abi::PLM_DRAW_BOLD != 0;
            Shape::Text { x, y, size: c.w, text: s.to_owned(), align, valign, bold, rgba }
        }
        _ => return Err("an unknown kind"),
    };
    Ok(shape)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(kind: u32) -> PlmDrawCmd {
        PlmDrawCmd { kind, rgba: 0x11223344, x: 0.5, y: 0.5, w: 0.1, h: 0.05, ..Default::default() }
    }

    #[test]
    fn every_kind_reads() {
        let mut text = cmd(abi::PLM_DRAW_TEXT);
        text.text = 2;
        text.text_len = 3;
        text.flags = abi::PLM_DRAW_ALIGN_RIGHT | abi::PLM_DRAW_BOLD | abi::PLM_DRAW_BOTTOM;
        let mut arc = cmd(abi::PLM_DRAW_ARC);
        arc.a = -135.0;
        arc.b = 270.0;
        arc.flags = abi::PLM_DRAW_ROUND;
        let list = [cmd(abi::PLM_DRAW_RECT), arc, cmd(abi::PLM_DRAW_LINE), cmd(abi::PLM_DRAW_TRIANGLE), text];
        let shapes = read(&list, b"..120..").expect("a good list");
        assert_eq!(shapes.len(), 5);
        assert_eq!(shapes[0].shape.rgba(), [0x11, 0x22, 0x33, 0x44]);
        assert_eq!(shapes[0].anchor, (0.0, 0.0), "a list starts at the top left");
        assert!(matches!(&shapes[1].shape, Shape::Arc { start, sweep, round: true, .. } if *start == -135.0 && *sweep == 270.0));
        assert!(
            matches!(&shapes[4].shape, Shape::Text { text, align: Align::Right, valign: Valign::Bottom, bold: true, .. } if text == "120")
        );
        assert_eq!(read(&[], b""), Ok(Vec::new()), "an empty list takes the shapes away");
    }

    #[test]
    fn an_anchor_places_the_shapes_after_it() {
        let anchor = |x, y| PlmDrawCmd { kind: abi::PLM_DRAW_ANCHOR, x, y, ..Default::default() };
        let mut left = cmd(abi::PLM_DRAW_RECT);
        left.x = -0.4;
        let list = [cmd(abi::PLM_DRAW_RECT), anchor(1.0, 1.0), left, anchor(0.5, 0.0), cmd(abi::PLM_DRAW_LINE)];
        let shapes = read(&list, b"").expect("a good list");
        let anchors: Vec<_> = shapes.iter().map(|p| p.anchor).collect();
        assert_eq!(anchors, [(0.0, 0.0), (1.0, 1.0), (0.5, 0.0)], "anchors draw nothing");
        assert_eq!(read(&[anchor(1.2, 0.0)], b""), Err(Refused::Command(0, "an anchor outside the safe area")));
        assert!(read(&[anchor(f32::NAN, 0.0)], b"").is_err());
        let mut flagged = anchor(0.0, 0.0);
        flagged.flags = abi::PLM_DRAW_BOLD;
        assert!(read(&[flagged], b"").is_err());
    }

    #[test]
    fn one_bad_command_refuses_the_list() {
        let good = cmd(abi::PLM_DRAW_RECT);
        let mut nan = good;
        nan.w = f32::NAN;
        assert_eq!(read(&[good, nan], b""), Err(Refused::Command(1, "a number out of its range")));
        let mut far = good;
        far.x = 40.0;
        assert!(read(&[far], b"").is_err());
        assert_eq!(read(&[cmd(99)], b""), Err(Refused::Command(0, "an unknown kind")));
        let mut flag = good;
        flag.flags = 0x8000;
        assert_eq!(read(&[flag], b""), Err(Refused::Command(0, "an unknown flag")));
        let mut both = good;
        both.flags = abi::PLM_DRAW_ALIGN_CENTER | abi::PLM_DRAW_ALIGN_RIGHT;
        assert!(read(&[both], b"").is_err());
    }

    #[test]
    fn texts_must_lie_in_the_buffer_and_be_utf8() {
        let mut t = cmd(abi::PLM_DRAW_TEXT);
        t.text = 1;
        t.text_len = 4;
        assert_eq!(read(&[t], b"abc"), Err(Refused::Command(0, "a text outside the buffer")));
        t.text = u32::MAX;
        assert!(read(&[t], b"abc").is_err(), "an offset that wraps");
        t.text = 0;
        t.text_len = 2;
        assert_eq!(read(&[t], &[0xFF, 0xFE]), Err(Refused::Command(0, "a text that is not UTF-8")));
        t.text_len = 0;
        assert!(read(&[t], b"ab").is_err());
        t.text_len = 2;
        assert!(read(&[t], b"a\n").is_err(), "a control character");
    }

    #[test]
    fn the_caps_hold() {
        let many = vec![cmd(abi::PLM_DRAW_RECT); abi::PLM_DRAW_MAX_CMDS + 1];
        assert_eq!(read(&many, b""), Err(Refused::TooMany(abi::PLM_DRAW_MAX_CMDS + 1)));
        assert!(read(&many[..abi::PLM_DRAW_MAX_CMDS], b"").is_ok());
        let text = vec![b'a'; abi::PLM_DRAW_MAX_TEXT + 1];
        assert!(matches!(read(&[], &text), Err(Refused::TooMuchText(_))));
        let mut long = cmd(abi::PLM_DRAW_TEXT);
        long.text_len = (abi::PLM_DRAW_MAX_TEXT_LEN + 1) as u32;
        assert!(read(&[long], &text[..abi::PLM_DRAW_MAX_TEXT]).is_err());
    }
}
