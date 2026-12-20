//! Our station's own icon on the game's radio wheel: the project's icon
//! (`assets/radio/wheel-icon.png`) where the row showed an icon borrowed
//! from a game station. On with `PALMLINE_RADIO_IN_MENU=1`;
//! `PALMLINE_RADIO_WHEEL_ICON=0` leaves the borrowed icon. Facts and
//! method: `palmline_game::hooks::WheelIcon`.
//!
//! The pixels are built in as the game's wheel icons are (256 x 256
//! R8G8B8A8 in rows, one level, straight alpha): `wheel-icon.rgba`, made
//! once from the picture by `tools/icon/wheel_icon.py` and kept beside it,
//! so nothing is decoded at the start (and nothing needs a decoder of the
//! system's).
//!
//! - [`install`] (before the title runs): the functions' first bytes
//!   compared, the pixels copied into a buffer of ours that lives for the
//!   process.
//! - [`tick`] (the update thread, after the wheel's own tick): our row is
//!   given the donor row's own icon key (if the game's icon registry knows
//!   it and no other row shows it; else the key of the facts, if known),
//!   which makes the game stream that icon in when the wheel shows the row. Once the icon's slot holds
//!   a texture, a texture of ours is made over our pixels and put in the
//!   slot, in the game's place. When the game lets go of the slot (a save
//!   loaded releases it, or it puts a texture of its own there) ours is
//!   forgotten, and a new one goes up when the icon is loaded again.
//! - Anything that does not go as expected (a function not as the facts
//!   say, no usable icon key, no texture made, the game writing its
//!   own levels into ours, too many textures made) turns the icon off for
//!   the run with one log line: the row gets the borrowed icon back and the
//!   slot is left to the game.

use std::sync::Mutex;

use palmline_game::hooks::WheelIcon;

use super::{STATION_HASH, alloc_page};

/// The switch and its key in the menu's own file.
pub(crate) const SWITCH: (&str, &str) = ("PALMLINE_RADIO_WHEEL_ICON", "radio_wheel_icon");

/// Whether a value of the switch leaves the icon on: anything but `0`,
/// `off`, `false`, `no` (unset is on).
pub(crate) fn wanted(value: Option<&str>) -> bool {
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// The pixels (`tools/icon/wheel_icon.py`).
static PIXELS: &[u8] = include_bytes!("../../assets/radio/wheel-icon.rgba");

/// Every buffer handed to title code is this big and zero past what it is
/// known to use (the description converter writes 64 bytes).
const SPARE: usize = 256;

/// Textures made in a run at most: one each time the game loads the icon
/// again after letting go of ours.
const MOST_MADE: u32 = 16;

/// The facts made absolute, once installed.
struct Facts {
    base: usize,
    f: WheelIcon,
    /// Our pixels.
    pixels: usize,
}

/// Where the icon is.
struct State {
    /// Installed and not given up.
    on: bool,
    /// The icon key our row uses ([`pick_key`]), once picked.
    key: Option<u64>,
    /// Another row of the wheel has the donor row's own icon key too.
    shared: bool,
    /// The donor row's own icon key as row() found it, and the key row()
    /// left on our row (the borrowed icon).
    donor: Option<u64>,
    borrowed: Option<u64>,
    /// The layout word the description converter gave (asked once).
    layout: Option<u32>,
    /// Our texture now (0 none), its memory field right after it was made,
    /// the slot entry it is in (0 not put up) and the game's texture that
    /// was there.
    texture: usize,
    memory: usize,
    entry: usize,
    old: usize,
    /// Every texture we made: never taken for the game's own.
    ours: Vec<usize>,
    made: u32,
}

static FACTS: std::sync::OnceLock<Facts> = std::sync::OnceLock::new();
static STATE: Mutex<State> = Mutex::new(State {
    on: false,
    key: None,
    shared: false,
    donor: None,
    borrowed: None,
    layout: None,
    texture: 0,
    memory: 0,
    entry: 0,
    old: 0,
    ours: Vec::new(),
    made: 0,
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Gets the icon ready for the build at `base` (`size` bytes mapped).
/// Call before the title runs, after the wheel's hooks went in. `Err` says
/// why the row keeps the borrowed icon.
pub(super) fn install(f: Option<WheelIcon>, base: usize, size: usize) -> Result<(), String> {
    let f = f.ok_or("no icon facts for this game build")?;
    if PIXELS.len() != f.side * f.side * 4 {
        return Err(format!("the built-in icon has {} bytes, not {}", PIXELS.len(), f.side * f.side * 4));
    }
    let fits = |rva: usize, n: usize| rva.checked_add(n).is_some_and(|end| end <= size);
    let functions = [
        (&f.lookup, "the icon lookup"),
        (&f.create, "the texture creation"),
        (&f.d3d_desc, "the description converter"),
        (&f.tls_init, "the TLS set-up"),
    ];
    for (rva, n) in functions.iter().map(|(g, _)| (g.rva, g.entry.len())).chain([(f.slots, 8), (f.tls_index, 4)]) {
        if !fits(rva, n) {
            return Err(format!("title+{rva:#x} is outside the image"));
        }
    }
    for (g, what) in functions {
        // SAFETY: inside the mapped image (checked above); read only.
        let now = unsafe { std::slice::from_raw_parts((base + g.rva) as *const u8, g.entry.len()) };
        // A TLS-array load in an entry is in memory as the loader rewrote it (a call of its
        // thunk): compared with what the loader wrote there.
        if now != g.entry && now != palmline_loader::title_code_as_mapped(base + g.rva, g.entry).as_slice() {
            return Err(format!(
                "{what} at title+{:#x} begins with {now:02x?}, not {:02x?} (another build or another hook)",
                g.rva, g.entry
            ));
        }
    }
    let pixels = alloc_page(PIXELS.len()).ok_or("no memory for the icon's pixels")?;
    // SAFETY: our fresh allocation of at least that many bytes.
    unsafe { std::ptr::copy_nonoverlapping(PIXELS.as_ptr(), pixels as *mut u8, PIXELS.len()) };
    if FACTS.set(Facts { base, f, pixels }).is_err() {
        return Ok(());
    }
    state().on = true;
    tracing::info!(
        "radio: our own icon for our station's wheel row is ready ({side}x{side}, built in); it goes up once the wheel has shown the row \
         (PALMLINE_RADIO_WHEEL_ICON=0 leaves the borrowed icon)",
        side = f.side
    );
    Ok(())
}

/// row(): the donor row's own icon key it found and the key it left on
/// our row (the borrowed icon).
pub(super) fn row_given(donor: u64, left: u64, shared: bool) {
    let mut s = state();
    if s.donor.is_none() {
        s.donor = Some(donor);
        s.shared = shared;
    }
    s.borrowed = Some(left);
}

/// What the title is asked for (a trait for the tests).
trait Title {
    /// The slot index of an icon key's texture record (None: no record).
    fn slot_index(&self, key: u64) -> Option<u16>;
    /// A texture of ours over the pixels (0 failed).
    fn create(&self, key: u64) -> usize;
    /// The layout word the icon's description gives.
    fn layout(&self) -> u32;
}

/// The title itself, on its update thread.
struct Calls<'a>(&'a Facts);

impl Title for Calls<'_> {
    fn slot_index(&self, key: u64) -> Option<u16> {
        tls_ready(self.0);
        // SAFETY: the title's function (its entry compared at the install),
        // on a title thread with its TLS block made.
        let record = unsafe {
            let lookup: unsafe extern "system" fn(u64) -> usize = std::mem::transmute(self.0.base + self.0.f.lookup.rva);
            lookup(key)
        };
        if record == 0 { None } else { crate::radio::read::<u16>(record + self.0.f.slot_index) }
    }
    fn create(&self, key: u64) -> usize {
        tls_ready(self.0);
        let f = &self.0.f;
        let mut desc = [0u8; SPARE];
        desc[..16].copy_from_slice(&f.desc);
        let mut placement = [0u8; SPARE];
        placement[0x10..0x18].copy_from_slice(&(self.0.pixels as u64).to_le_bytes());
        placement[0x18..0x20].copy_from_slice(&(PIXELS.len() as u64).to_le_bytes());
        let mut clear = [0u8; SPARE];
        // SAFETY: the title's function of ten arguments (its entry compared
        // at the install), called as its mip sites call it; the blocks live
        // through the call and are bigger than it uses.
        unsafe {
            type Create = unsafe extern "system" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64;
            let create: Create = std::mem::transmute(self.0.base + f.create.rva);
            create(key, desc.as_mut_ptr() as u64, 1, 2, placement.as_mut_ptr() as u64, f.bind, 0, clear.as_mut_ptr() as u64, 0, 0)
                as usize
        }
    }
    fn layout(&self) -> u32 {
        tls_ready(self.0);
        let f = &self.0.f;
        let mut out = [0u32; SPARE / 4];
        let mut desc = [0u8; SPARE];
        desc[..16].copy_from_slice(&f.desc);
        // SAFETY: the title's function (its entry compared at the install);
        // both blocks bigger than it uses.
        unsafe {
            let convert: unsafe extern "system" fn(u64, u64, u64, u64) -> u64 = std::mem::transmute(self.0.base + f.d3d_desc.rva);
            convert(out.as_mut_ptr() as u64, desc.as_mut_ptr() as u64, f.bind, 1);
        }
        out.get(f.layout_word).copied().unwrap_or(0)
    }
}

/// The calling thread's static TLS block made, as the title tests it
/// before its own code uses it (once per thread).
#[cfg(all(windows, target_arch = "x86_64"))]
fn tls_ready(facts: &Facts) {
    thread_local! { static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let array: usize;
    // SAFETY: reads the TEB's pointer to the calling thread's TLS array.
    unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly, preserves_flags)) };
    // The index the OS gave the title: the loader sets the image's own index to 0 once it
    // redirected the title's loads (`palmline_loader` `tls.rs`), so it is asked first.
    let index = palmline_loader::title_tls_index()
        .or_else(|| crate::radio::read::<u32>(facts.base + facts.f.tls_index))
        .unwrap_or(0) as usize;
    let block = crate::radio::read::<usize>(array + 8 * index).unwrap_or(0);
    if block == 0 || crate::radio::read::<u8>(block + 8) == Some(0) {
        // SAFETY: the title's function (its entry compared at the install).
        unsafe {
            let init: unsafe extern "system" fn() -> usize = std::mem::transmute(facts.base + facts.f.tls_init.rva);
            init();
        }
    }
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn tls_ready(_facts: &Facts) {}

/// Installed and not given up.
pub(super) fn active() -> bool {
    FACTS.get().is_some() && state().on
}

/// On the update thread, with the radio object `object` checked by its
/// vtable and our row at `row` (None: not there now).
pub(super) fn tick(object: usize, changed: usize, row: Option<usize>) {
    let Some(facts) = FACTS.get() else { return };
    let mut s = state();
    if s.on {
        step(&mut s, &facts.f, facts.base + facts.f.slots, &Calls(facts), object + changed, row);
    }
}

/// The icon's slot entry and the texture in it, once the game has given
/// the icon a slot holding one (`slots_at`: the global pointing at the
/// slots).
fn slot_entry(key: u64, slots_at: usize, t: &impl Title) -> Option<(usize, usize)> {
    let index = usize::from(t.slot_index(key)?);
    let slots = crate::radio::read::<usize>(slots_at)?;
    if index == 0 || slots == 0 {
        return None;
    }
    let entry = slots + 16 * index;
    let texture = crate::radio::read::<usize>(entry)?;
    (texture != 0).then_some((entry, texture))
}

/// How the game let go of the texture we put up, if it did: `published`
/// the slot entry it is in (0 none), `now` the icon's slot entry and its
/// texture now.
fn let_go(published: usize, now: Option<(usize, usize)>, ours: usize) -> Option<String> {
    if published == 0 {
        return None;
    }
    match now {
        None => Some("the game released the icon's slot".to_owned()),
        Some((entry, _)) if entry != published => Some(format!("the icon moved to slot entry {entry:#x}")),
        Some((entry, texture)) if texture != ours => Some(format!("the game put texture {texture:#x} in slot entry {entry:#x}")),
        Some(_) => None,
    }
}

fn write_q(at: usize, value: usize) {
    // SAFETY: by the callers, a qword of the game's row or slot table read
    // just now on the update thread.
    unsafe { (at as *mut usize).write_unaligned(value) }
}

/// The icon key our row uses: the donor row's own, if the game's icon registry knows it (its
/// lookup gives a texture record) and no other row of the wheel shows it (our texture goes into
/// that icon's slot, so a key shared with a row on the wheel would change that row's icon too);
/// else the key of the build's facts (the donor station's icon as it was read when the method
/// was proven), if the registry knows it. `Err` says why neither can be used. The donor row's
/// key differs between games (seen 2026-12-20: 0x4565e7460cd71e92 where the facts have
/// 0x718dc4e912037335), so it is not required to be the facts' key.
fn pick_key(donor: u64, shared: bool, facts_key: u64, t: &impl Title) -> Result<(u64, &'static str), String> {
    let known = |key: u64| key != 0 && t.slot_index(key).is_some();
    if !shared && known(donor) {
        return Ok((donor, "the donor row's own icon key"));
    }
    if known(facts_key) {
        return Ok((facts_key, "the donor station's icon key of this build's facts"));
    }
    let row = if shared {
        "another row of the wheel shows it too"
    } else if donor == 0 {
        "it has none"
    } else {
        "the game's icon registry does not know it"
    };
    Err(format!(
        "the donor row's own icon {donor:#x} cannot be used ({row}), and the game's icon registry does not know {facts_key:#x}"
    ))
}

/// One look: the row's key, the slot, our texture (`slots_at` the global
/// pointing at the slots, `changed` the radio object's change flag).
fn step(s: &mut State, f: &WheelIcon, slots_at: usize, t: &impl Title, changed: usize, row: Option<usize>) {
    let Some(donor) = s.donor else { return };
    let key = match s.key {
        Some(key) => key,
        None => match pick_key(donor, s.shared, f.key, t) {
            Ok((key, how)) => {
                tracing::info!("radio: our wheel icon takes {how}, {key:#x}");
                s.key = Some(key);
                key
            }
            Err(why) => {
                give_up(s, f, changed, row, &why);
                return;
            }
        },
    };
    // Our row with the icon's key: shown, it makes the game stream the icon in.
    if let Some(at) = row
        && crate::radio::read::<u32>(at) == Some(STATION_HASH)
        && crate::radio::read::<u64>(at + 8).is_some_and(|k| k != key)
    {
        write_q(at + 8, key as usize);
        write_q_u32(changed, 0x0001_0001);
    }
    let now = slot_entry(key, slots_at, t);
    if let Some(why) = let_go(s.entry, now, s.texture) {
        tracing::info!("radio: {why}; our wheel icon goes up again once the game loads the icon");
        s.texture = 0;
        s.memory = 0;
        s.entry = 0;
        return;
    }
    // The game's levels written into our texture: it is the game's now.
    if s.entry != 0 && crate::radio::read::<usize>(s.texture + f.memory) != Some(s.memory) {
        let why = "the game wrote its own levels into our texture";
        s.entry = 0;
        give_up(s, f, changed, row, why);
        return;
    }
    let Some((entry, current)) = now else { return };
    if s.texture == 0 {
        if s.made >= MOST_MADE {
            give_up(s, f, changed, row, &format!("{MOST_MADE} textures made in this run"));
            return;
        }
        let layout = *s.layout.get_or_insert_with(|| t.layout());
        if layout != f.linear {
            give_up(s, f, changed, row, &format!("its description gives layout {layout:#x}, not the linear {:#x}", f.linear));
            return;
        }
        s.made += 1;
        let texture = t.create(key);
        if texture == 0 {
            give_up(s, f, changed, row, "the game made no texture of it");
            return;
        }
        s.ours.push(texture);
        let view = crate::radio::read::<usize>(texture + f.view).unwrap_or(0);
        if view == 0 || crate::radio::read::<usize>(view + f.view_record).unwrap_or(0) == 0 {
            give_up(s, f, changed, row, &format!("texture {texture:#x} has no view to draw"));
            return;
        }
        s.texture = texture;
        s.memory = crate::radio::read::<usize>(texture + f.memory).unwrap_or(0);
    }
    if s.entry == 0 {
        if !s.ours.contains(&current) {
            s.old = current;
        }
        write_q(entry, s.texture);
        s.entry = entry;
        tracing::info!(
            "radio: our own icon is on the wheel (slot entry {entry:#x}: texture {current:#x} -> ours {:#x}, memory {:#x})",
            s.texture,
            s.memory
        );
    }
}

fn write_q_u32(at: usize, value: u32) {
    // SAFETY: by the callers, the radio object's change flag (checked by
    // its vtable this tick).
    unsafe { (at as *mut u32).write_unaligned(value) }
}

/// The icon off for the run: the borrowed icon back on our row, the slot
/// left to the game (ours stays in it only where the game already took it
/// over).
fn give_up(s: &mut State, f: &WheelIcon, changed: usize, row: Option<usize>, why: &str) {
    s.on = false;
    if s.entry != 0 && slot_holds(s.entry, s.texture) && s.old != 0 {
        write_q(s.entry, s.old);
    }
    s.entry = 0;
    let key = s.key.unwrap_or(f.key);
    let borrowed = s.borrowed.unwrap_or(key);
    if let Some(at) = row
        && crate::radio::read::<u32>(at) == Some(STATION_HASH)
        && crate::radio::read::<u64>(at + 8) == Some(key)
        && borrowed != key
    {
        write_q(at + 8, borrowed as usize);
        write_q_u32(changed, 0x0001_0001);
    }
    tracing::warn!("radio: our own wheel icon is off for this run ({why}); the row shows the borrowed icon");
}

fn slot_holds(entry: usize, texture: usize) -> bool {
    crate::radio::read::<usize>(entry) == Some(texture)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn facts() -> WheelIcon {
        palmline_game::hooks::hooks(crate::hooks::RETAIL_BUILD)
            .and_then(|h| h.radio_menu)
            .and_then(|m| m.icon)
            .expect("the build's icon facts")
    }

    #[test]
    fn the_switch_is_on_unless_turned_off() {
        for v in [None, Some("1"), Some("on"), Some(""), Some("yes")] {
            assert!(wanted(v), "{v:?}");
        }
        for v in ["0", "off", " FALSE ", "no"] {
            assert!(!wanted(Some(v)), "{v}");
        }
    }

    /// The built-in pixels are the game's icon size, rounded square: the
    /// corners see-through, the middle solid.
    #[test]
    fn the_pixels_are_a_wheel_icon() {
        let f = facts();
        assert_eq!(PIXELS.len(), f.side * f.side * 4);
        let alpha = |x: usize, y: usize| PIXELS[4 * (y * f.side + x) + 3];
        for (x, y) in [(0, 0), (f.side - 1, 0), (0, f.side - 1), (f.side - 1, f.side - 1)] {
            assert_eq!(alpha(x, y), 0, "corner {x},{y}");
        }
        assert_eq!(alpha(f.side / 2, f.side / 2), 255);
        assert_eq!(alpha(f.side / 2, 8), 255, "the frame at the top edge");
        assert!(PIXELS.chunks(4).filter(|p| p[3] == 255).count() > f.side * f.side * 9 / 10);
    }

    /// The description as the facts give it: R8G8B8A8, the icon's side,
    /// one level, swizzle 0.
    #[test]
    fn the_description() {
        let f = facts();
        assert_eq!(u16::from_le_bytes([f.desc[0], f.desc[1]]) as usize, f.side);
        assert_eq!(u16::from_le_bytes([f.desc[2], f.desc[3]]) as usize, f.side);
        assert_eq!((f.desc[6], f.desc[7], f.desc[8]), (1, 0x1C, 0));
        assert!(f.layout_word * 4 + 4 <= 64, "inside what the converter writes");
    }

    #[test]
    fn letting_go() {
        assert_eq!(let_go(0, None, 7), None, "nothing put up");
        assert_eq!(let_go(0x100, Some((0x100, 7)), 7), None);
        assert!(let_go(0x100, None, 7).unwrap().contains("released"));
        assert!(let_go(0x100, Some((0x200, 7)), 7).unwrap().contains("moved"));
        assert!(let_go(0x100, Some((0x100, 8)), 7).unwrap().contains("texture 0x8"));
    }

    /// The title as memory of our own: a slot table, a texture record, a
    /// texture with a view.
    struct Fake {
        index: Cell<Option<u16>>,
        /// The keys the registry knows (empty: every key).
        known: Vec<u64>,
        /// The keys asked to be made.
        made_for: std::cell::RefCell<Vec<u64>>,
        texture: Cell<usize>,
        layout: u32,
        created: Cell<u32>,
    }

    impl Title for Fake {
        fn slot_index(&self, key: u64) -> Option<u16> {
            if self.known.is_empty() || self.known.contains(&key) { self.index.get() } else { None }
        }
        fn create(&self, key: u64) -> usize {
            self.made_for.borrow_mut().push(key);
            self.created.set(self.created.get() + 1);
            self.texture.get()
        }
        fn layout(&self) -> u32 {
            self.layout
        }
    }

    fn leak(n: usize) -> usize {
        Box::leak(vec![0u64; n.div_ceil(8)].into_boxed_slice()).as_mut_ptr() as usize
    }
    fn get_q(at: usize) -> usize {
        unsafe { (at as *const usize).read_unaligned() }
    }
    fn put_q(at: usize, v: usize) {
        unsafe { (at as *mut usize).write_unaligned(v) }
    }

    fn fresh(donor: u64, borrowed: u64) -> State {
        State {
            on: true,
            key: None,
            shared: false,
            donor: Some(donor),
            borrowed: Some(borrowed),
            layout: None,
            texture: 0,
            memory: 0,
            entry: 0,
            old: 0,
            ours: Vec::new(),
            made: 0,
        }
    }

    /// A texture of ours with a view and a descriptor record.
    fn texture(f: &WheelIcon) -> usize {
        let (t, view) = (leak(0x80), leak(0x40));
        put_q(t + f.view, view);
        put_q(view + f.view_record, 0xD00D);
        put_q(t + f.memory, 0x5000_0000);
        t
    }

    /// Our row gets the icon's key; the texture goes up only once the
    /// game's slot holds the icon; the game letting go of it is followed by
    /// a new one; the game's levels in ours turn it off and bring back the
    /// borrowed icon.
    #[cfg(windows)]
    #[test]
    fn the_icon_goes_up_once_the_slot_is_loaded() {
        let f = facts();
        // The image's global pointing at the slots.
        let image = leak(8);
        let slots = leak(16 * 40);
        let object = leak(0x1000);
        let changed = object + 0x978;
        let row = leak(0x18);
        unsafe { (row as *mut u32).write_unaligned(STATION_HASH) };
        put_q(row + 8, 0xB0B);
        let ours = texture(&f);
        let t = Fake { index: Cell::new(Some(0)), texture: Cell::new(ours), layout: 0x100, created: Cell::new(0), known: Vec::new(), made_for: Default::default() };
        let mut s = fresh(f.key, 0xB0B);

        step(&mut s, &f, image, &t, changed, Some(row));
        assert_eq!(get_q(row + 8), f.key as usize, "the row asks for the icon");
        assert_eq!(unsafe { (changed as *const u32).read_unaligned() }, 0x0001_0001);
        assert_eq!(t.created.get(), 0, "nothing made before the icon is loaded");

        // The game loads the icon into slot 5.
        put_q(image, slots);
        t.index.set(Some(5));
        put_q(slots + 16 * 5, 0x6A3E);
        step(&mut s, &f, image, &t, changed, Some(row));
        assert_eq!(get_q(slots + 16 * 5), ours, "ours in the game's place");
        assert_eq!((s.old, s.entry, t.created.get()), (0x6A3E, slots + 16 * 5, 1));
        step(&mut s, &f, image, &t, changed, Some(row));
        assert_eq!(t.created.get(), 1, "made once");

        // The game releases the slot (a save loaded), then loads the icon again.
        put_q(slots + 16 * 5, 0);
        step(&mut s, &f, image, &t, changed, Some(row));
        assert_eq!((s.texture, s.entry), (0, 0), "ours forgotten");
        let second = texture(&f);
        t.texture.set(second);
        put_q(slots + 16 * 9, 0x7B4F);
        t.index.set(Some(9));
        step(&mut s, &f, image, &t, changed, Some(row));
        assert_eq!(get_q(slots + 16 * 9), second);
        assert_eq!(t.created.get(), 2);

        // The game writes its own levels into ours: off, the borrowed icon back.
        put_q(second + f.memory, 0x7000_0000);
        step(&mut s, &f, image, &t, changed, Some(row));
        assert!(!s.on);
        assert_eq!(get_q(row + 8), 0xB0B, "the borrowed icon");
        assert_eq!(get_q(slots + 16 * 9), second, "the slot left to the game");
    }

    /// A failure before anything went up: the borrowed icon back.
    #[cfg(windows)]
    #[test]
    fn no_texture_means_the_borrowed_icon() {
        let f = facts();
        let image = leak(8);
        let slots = leak(16 * 8);
        put_q(image, slots);
        put_q(slots + 16 * 3, 0x6A3E);
        let object = leak(0x1000);
        let row = leak(0x18);
        unsafe { (row as *mut u32).write_unaligned(STATION_HASH) };
        put_q(row + 8, 0xB0B);
        let t = Fake { index: Cell::new(Some(3)), texture: Cell::new(0), layout: 0x100, created: Cell::new(0), known: Vec::new(), made_for: Default::default() };
        let mut s = fresh(f.key, 0xB0B);
        step(&mut s, &f, image, &t, object + 0x978, Some(row));
        assert!(!s.on);
        assert_eq!(get_q(row + 8), 0xB0B);
        assert_eq!(get_q(slots + 16 * 3), 0x6A3E, "the game's texture stays");

        // Not linear: nothing made at all.
        let t = Fake { index: Cell::new(Some(3)), texture: Cell::new(texture(&f)), layout: 0x103, created: Cell::new(0), known: Vec::new(), made_for: Default::default() };
        let mut s = fresh(f.key, 0xB0B);
        step(&mut s, &f, image, &t, object + 0x978, Some(row));
        assert!(!s.on);
        assert_eq!(t.created.get(), 0);

        // Neither the donor row's icon nor the facts' known to the registry: off before the
        // row is touched.
        put_q(row + 8, 0xB0B);
        let t = Fake { known: vec![0x9999], ..fake(Some(3), texture(&f)) };
        let mut s = fresh(0x1234, 0xB0B);
        step(&mut s, &f, image, &t, object + 0x978, Some(row));
        assert!(!s.on);
        assert_eq!(get_q(row + 8), 0xB0B);
        assert_eq!(t.created.get(), 0);
    }

    fn fake(index: Option<u16>, texture: usize) -> Fake {
        Fake {
            index: Cell::new(index),
            known: Vec::new(),
            made_for: Default::default(),
            texture: Cell::new(texture),
            layout: 0x100,
            created: Cell::new(0),
        }
    }

    /// The icon goes up under `donor`'s key (the row's own) with the registry knowing `known`.
    #[cfg(windows)]
    fn up_with(f: &WheelIcon, donor: u64, shared: bool, known: Vec<u64>) -> (State, Fake, usize) {
        let image = leak(8);
        let slots = leak(16 * 8);
        put_q(image, slots);
        put_q(slots + 16 * 4, 0x6A3E);
        let object = leak(0x1000);
        let row = leak(0x18);
        unsafe { (row as *mut u32).write_unaligned(STATION_HASH) };
        put_q(row + 8, 0xB0B);
        let t = Fake { known, ..fake(Some(4), texture(f)) };
        let mut s = fresh(donor, 0xB0B);
        s.shared = shared;
        step(&mut s, f, image, &t, object + 0x978, Some(row));
        (s, t, get_q(row + 8))
    }

    /// The donor row's own icon key is taken when the registry knows it, whether it is the
    /// facts' key or another (seen: 0x4565e7460cd71e92 where the facts have
    /// 0x718dc4e912037335); the facts' key when the row's is unknown or shown by another row
    /// too; neither usable: off, the row left alone.
    #[cfg(windows)]
    #[test]
    fn the_icon_takes_the_donor_rows_own_key() {
        let f = facts();
        const SEEN: u64 = 0x4565_E746_0CD7_1E92;
        assert_ne!(SEEN, f.key);

        // The facts' key on the donor row.
        let (s, t, row_key) = up_with(&f, f.key, false, vec![f.key, SEEN]);
        assert!(s.on);
        assert_eq!((s.key, row_key as u64), (Some(f.key), f.key));
        assert_eq!(*t.made_for.borrow(), vec![f.key], "made for the row's key");

        // Another key on the donor row, known to the registry: that one, not the facts'.
        let (s, t, row_key) = up_with(&f, SEEN, false, vec![f.key, SEEN]);
        assert!(s.on);
        assert_eq!((s.key, row_key as u64), (Some(SEEN), SEEN));
        assert_eq!(*t.made_for.borrow(), vec![SEEN]);
        assert!(s.texture != 0, "our texture in the slot");

        // The row's key unknown to the registry: the facts' key.
        let (s, _, row_key) = up_with(&f, SEEN, false, vec![f.key]);
        assert_eq!((s.on, s.key, row_key as u64), (true, Some(f.key), f.key));

        // The row's key shown by another row too: the facts' key.
        let (s, _, row_key) = up_with(&f, SEEN, true, vec![f.key, SEEN]);
        assert_eq!((s.on, s.key, row_key as u64), (true, Some(f.key), f.key));

        // The row's key shared and the facts' unknown: off, the borrowed icon stays.
        let (s, t, row_key) = up_with(&f, SEEN, true, vec![SEEN]);
        assert_eq!((s.on, s.key, row_key), (false, None, 0xB0B));
        assert_eq!(t.created.get(), 0);

        // A row without an icon (0) and the facts' unknown: off.
        let (s, _, row_key) = up_with(&f, 0, false, vec![SEEN]);
        assert_eq!((s.on, row_key), (false, 0xB0B));
    }

    #[test]
    fn why_a_key_cannot_be_used_is_said() {
        let t = Fake { known: vec![7], ..fake(Some(1), 0) };
        assert_eq!(pick_key(7, false, 9, &t).unwrap().0, 7);
        assert_eq!(pick_key(8, false, 7, &t).unwrap().0, 7);
        assert!(pick_key(8, false, 9, &t).unwrap_err().contains("registry does not know it"));
        assert!(pick_key(7, true, 9, &t).unwrap_err().contains("another row"));
        assert!(pick_key(0, false, 9, &t).unwrap_err().contains("has none"));
    }
}
