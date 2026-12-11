//! The gameplay camera read for the true swap's diagnostics (`super::body`,
//! the probe's p24 and p25): which ped the camera follows, the gameplay
//! director's state and the camera's place, the peds' places. Only reads
//! that cannot fault, each at a place the checked title code proves
//! (`palmline_game::title_code::CAMERA_READS`); a value whose code did not
//! pass, or that cannot be read, is `None` and logged as `-`.
//!
//! One line, its fields by name: `player` the player's ped global,
//! `follow` the ped the camera follows, `dir` the gameplay director,
//! `dir928` the ped the director follows now, `dir910` its camera,
//! `dirA68` its state (1: the camera to be made again), `dirC26` the reset
//! flag, `dir258` (1 after a full reset), `campos` the camera's place
//! (unpacked; `camraw` its 16 bytes), `dominant` the director that rules
//! the picture, `scriptfollow` a script's follow ped, `switch` the switch
//! camera with `sw48` its flags, `sw40` its count and `sw28` its ped,
//! `playerpos` the player's ped's place, `old` and `oldpos` another ped's
//! (the swap's own ped while another body is played), `cam_to_player` and
//! `cam_to_old` the distances from the camera, metres.

use palmline_game::title_code as tc;

/// One reading.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Reading {
    pub player: Option<usize>,
    pub follow: Option<usize>,
    pub director: Option<usize>,
    pub cached: Option<usize>,
    pub camera: Option<usize>,
    pub state: Option<u32>,
    pub reset_flag: Option<u8>,
    pub reset_done: Option<u32>,
    pub camera_raw: Option<[u8; 16]>,
    pub dominant: Option<usize>,
    pub script_follow: Option<usize>,
    pub switch: Option<usize>,
    pub switch_flags: Option<u8>,
    pub switch_count: Option<i32>,
    pub switch_ped: Option<usize>,
    pub player_raw: Option<[u8; 16]>,
    pub old: Option<usize>,
    pub old_raw: Option<[u8; 16]>,
}

/// The memory the reading reads, and which code passed.
pub(crate) trait Memory {
    /// Whether the title code `name` passed its check.
    fn checked(&mut self, name: &str) -> bool;
    /// `buf.len()` bytes at `address`, by reads that cannot fault; false
    /// where they cannot all be read.
    fn peek(&mut self, address: usize, buf: &mut [u8]) -> bool;
}

/// The live title: its checked code (name and address) and reads that cannot fault.
pub(crate) struct Live<'a>(pub &'a [(&'static str, usize)]);

impl Memory for Live<'_> {
    fn checked(&mut self, name: &str) -> bool {
        self.0.iter().any(|(n, _)| *n == name)
    }
    fn peek(&mut self, address: usize, buf: &mut [u8]) -> bool {
        super::live::peek_into(address, buf)
    }
}

fn bytes<const N: usize>(m: &mut dyn Memory, address: Option<usize>) -> Option<[u8; N]> {
    let mut b = [0u8; N];
    m.peek(address?, &mut b).then_some(b)
}

fn word(m: &mut dyn Memory, address: Option<usize>) -> Option<usize> {
    bytes::<8>(m, address).map(|b| u64::from_le_bytes(b) as usize)
}

fn dword(m: &mut dyn Memory, address: Option<usize>) -> Option<u32> {
    bytes::<4>(m, address).map(u32::from_le_bytes)
}

fn ok(m: &mut dyn Memory, names: &[&str]) -> bool {
    names.iter().all(|n| m.checked(n))
}

/// Reads the camera; `old`: a ped whose place is read too. `base`: the
/// title's image.
pub(crate) fn read(m: &mut dyn Memory, base: usize, old: Option<usize>) -> Reading {
    let at = |p: Option<usize>, off: usize| p.filter(|&p| p != 0).and_then(|p| p.checked_add(off));
    let global = |yes: bool, g: usize| yes.then_some(base + g);
    let yes = ok(m, &[tc::PLAYER_PED_GET]);
    let player = word(m, global(yes, tc::PLAYER_PED_GLOBAL));
    let yes = ok(m, &[tc::FOLLOW_PED]);
    let follow = word(m, global(yes, tc::FOLLOW_PED_GLOBAL));
    let yes = ok(m, &[tc::GAMEPLAY_DIRECTOR]);
    let director = word(m, global(yes, tc::GAMEPLAY_DIRECTOR_GLOBAL));
    let dir = |yes: bool, off: usize| if yes { at(director, off) } else { None };
    let check = ok(m, &[tc::GAMEPLAY_DIRECTOR, tc::DIRECTOR_RESET_CHECK]);
    let cached = word(m, dir(check, tc::DIRECTOR_CACHED_PED));
    let reset_flag = bytes::<1>(m, dir(check, tc::DIRECTOR_RESET_FLAG)).map(|b| b[0]);
    let yes = ok(m, &[tc::GAMEPLAY_DIRECTOR, tc::DIRECTOR_CAMERA]);
    let camera = word(m, dir(yes, tc::DIRECTOR_ACTIVE_CAMERA));
    let yes = ok(m, &[tc::GAMEPLAY_DIRECTOR, tc::DIRECTOR_CAMERA_STATE]);
    let state = dword(m, dir(yes, tc::DIRECTOR_STATE));
    let yes = ok(m, &[tc::GAMEPLAY_DIRECTOR, tc::DIRECTOR_FULL_RESET]);
    let reset_done = dword(m, dir(yes, tc::DIRECTOR_RESET_DONE));
    let yes = ok(m, &[tc::GAMEPLAY_DIRECTOR, tc::DIRECTOR_POSITION, tc::POSITION_SCALE]);
    let camera_raw = bytes::<16>(m, dir(yes, tc::DIRECTOR_FRAME_POSITION));
    let yes = ok(m, &[tc::DOMINANT_DIRECTOR]);
    let dominant = word(m, global(yes, tc::DOMINANT_DIRECTOR_GLOBAL));
    let update = ok(m, &[tc::FOLLOW_PED_UPDATE]);
    let script_follow = word(m, global(update, tc::SCRIPT_FOLLOW_PED_GLOBAL));
    let switch = word(m, global(update, tc::SWITCH_CAMERA_GLOBAL));
    let sw = |off: usize| if update { at(switch, off) } else { None };
    let switch_flags = bytes::<1>(m, sw(tc::SWITCH_CAMERA_FLAGS)).map(|b| b[0]);
    let switch_count = dword(m, sw(tc::SWITCH_CAMERA_COUNT)).map(|v| v as i32);
    let switch_ped = word(m, sw(tc::SWITCH_CAMERA_PED));
    let places = ok(m, &[tc::PLAYER_WORLD_POS, tc::POSITION_UNPACK, tc::POSITION_SCALE]);
    let place = |p: Option<usize>| if places { at(p, tc::ENTITY_POSITION) } else { None };
    let player_raw = bytes::<16>(m, place(player));
    let old_raw = bytes::<16>(m, place(old));
    Reading {
        player,
        follow,
        director,
        cached,
        camera,
        state,
        reset_flag,
        reset_done,
        camera_raw,
        dominant,
        script_follow,
        switch,
        switch_flags,
        switch_count,
        switch_ped,
        player_raw,
        old,
        old_raw,
    }
}

fn ptr(p: Option<usize>) -> String {
    p.map_or("-".to_owned(), |p| format!("{p:#x}"))
}

fn num<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or("-".to_owned(), |v| v.to_string())
}

fn place(raw: Option<[u8; 16]>) -> Option<[f32; 3]> {
    raw.map(|r| tc::unpack_position(&r))
}

fn place_text(p: Option<[f32; 3]>) -> String {
    p.map_or("-".to_owned(), |p| format!("({:.2}, {:.2}, {:.2})", p[0], p[1], p[2]))
}

fn distance(a: Option<[f32; 3]>, b: Option<[f32; 3]>) -> String {
    match (a, b) {
        (Some(a), Some(b)) => format!("{:.2}m", ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()),
        _ => "-".to_owned(),
    }
}

impl Reading {
    /// The camera's place.
    pub(crate) fn camera_place(&self) -> Option<[f32; 3]> {
        place(self.camera_raw)
    }

    /// The line the log shows (the fields named in the module's text).
    pub(crate) fn line(&self) -> String {
        let cam = self.camera_place();
        let player = place(self.player_raw);
        let old = place(self.old_raw);
        format!(
            "player={} follow={} dir={} dir928={} dir910={} dirA68={} dirC26={} dir258={} campos={} camraw={} dominant={} scriptfollow={} switch={} sw48={} sw40={} sw28={} playerpos={} old={} oldpos={} cam_to_player={} cam_to_old={}",
            ptr(self.player),
            ptr(self.follow),
            ptr(self.director),
            ptr(self.cached),
            ptr(self.camera),
            num(self.state),
            num(self.reset_flag),
            num(self.reset_done),
            place_text(cam),
            self.camera_raw.map_or("-".to_owned(), |r| r.iter().map(|b| format!("{b:02x}")).collect()),
            ptr(self.dominant),
            ptr(self.script_follow),
            ptr(self.switch),
            self.switch_flags.map_or("-".to_owned(), |f| format!("{f:#x}")),
            num(self.switch_count),
            ptr(self.switch_ped),
            place_text(player),
            ptr(self.old),
            place_text(old),
            distance(cam, player),
            distance(cam, old),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Memory by address, each piece read whole or not at all.
    #[derive(Default)]
    struct Fake {
        pieces: Vec<(usize, Vec<u8>)>,
        missing: Vec<&'static str>,
    }

    impl Fake {
        fn put(&mut self, at: usize, bytes: &[u8]) {
            self.pieces.push((at, bytes.to_vec()));
        }
    }

    impl Memory for Fake {
        fn checked(&mut self, name: &str) -> bool {
            !self.missing.contains(&name)
        }
        fn peek(&mut self, address: usize, buf: &mut [u8]) -> bool {
            for (start, b) in &self.pieces {
                if address >= *start && address + buf.len() <= start + b.len() {
                    buf.copy_from_slice(&b[address - start..address - start + buf.len()]);
                    return true;
                }
            }
            false
        }
    }

    fn packed(x: f32, y: f32, z: f32) -> Vec<u8> {
        [x.to_le_bytes(), y.to_le_bytes(), z.to_le_bytes(), [0; 4]].concat()
    }

    #[test]
    fn the_reading_reads_the_proven_places_and_names_its_fields() {
        let base = 0x1_0000_0000;
        let (ped, old, dir) = (0x5000, 0x6000, 0x8000);
        let mut m = Fake::default();
        m.put(base + tc::PLAYER_PED_GLOBAL, &(ped as u64).to_le_bytes());
        m.put(base + tc::FOLLOW_PED_GLOBAL, &(old as u64).to_le_bytes());
        m.put(base + tc::GAMEPLAY_DIRECTOR_GLOBAL, &(dir as u64).to_le_bytes());
        m.put(base + tc::SCRIPT_FOLLOW_PED_GLOBAL, &0u64.to_le_bytes());
        m.put(base + tc::SWITCH_CAMERA_GLOBAL, &0u64.to_le_bytes());
        let mut d = vec![0u8; 0xD00];
        d[tc::DIRECTOR_CACHED_PED..][..8].copy_from_slice(&(old as u64).to_le_bytes());
        d[tc::DIRECTOR_ACTIVE_CAMERA..][..8].copy_from_slice(&0x9000u64.to_le_bytes());
        d[tc::DIRECTOR_STATE..][..4].copy_from_slice(&1u32.to_le_bytes());
        d[tc::DIRECTOR_RESET_FLAG] = 1;
        d[tc::DIRECTOR_FRAME_POSITION..][..16].copy_from_slice(&packed(3.0, 4.0, 0.0));
        m.put(dir, &d);
        m.put(ped + tc::ENTITY_POSITION, &packed(0.0, 0.0, 0.0));
        m.put(old + tc::ENTITY_POSITION, &packed(3.0, 4.0, 2.0));
        let r = read(&mut m, base, Some(old));
        assert_eq!((r.player, r.follow, r.director, r.cached, r.camera), (Some(ped), Some(old), Some(dir), Some(old), Some(0x9000)));
        assert_eq!((r.state, r.reset_flag, r.reset_done), (Some(1), Some(1), Some(0)));
        assert_eq!(r.camera_place(), Some([3.0, 4.0, 0.0]));
        assert_eq!((r.switch, r.switch_flags), (Some(0), None), "a null switch camera is not read into");
        let line = r.line();
        for field in ["player=0x5000", "follow=0x6000", "dir928=0x6000", "dir910=0x9000", "dirA68=1", "dirC26=1", "dir258=0", "campos=(3.00, 4.00, 0.00)", "sw48=-", "oldpos=(3.00, 4.00, 2.00)", "cam_to_player=5.00m", "cam_to_old=2.00m", "dominant=-"] {
            assert!(line.contains(field), "{field}: {line}");
        }
        // Code that did not pass: its values are not read.
        m.missing = vec![tc::DIRECTOR_RESET_CHECK, tc::PLAYER_WORLD_POS];
        let r = read(&mut m, base, Some(old));
        assert_eq!((r.cached, r.reset_flag, r.player_raw, r.old_raw), (None, None, None, None));
        assert_eq!(r.camera, Some(0x9000));
    }
}
