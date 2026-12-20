//! A vehicle's wheels and gear for SDK mods (mod ABI 1.3 `vehicle_wheels`,
//! 1.4 `vehicle_gears`): whether each wheel is on the vehicle and its tyre's
//! health, read the way the title's own `_IS_VEHICLE_TYRE_BURST` reads them
//! (`palmline_game::hooks::VehicleWheels`), each wheel's own damage (1.4) as
//! the title measures it, and the gear as the vehicle's gearbox holds it
//! (`palmline_game::hooks::VehicleGears`).
//!
//! - [`install`] and [`install_gears`] (before the title runs): the title
//!   functions' first bytes compared with the facts; any other build or bytes
//!   leave the reads off (the mods get `PLM_E_UNSUPPORTED`).
//! - [`read`] (the mod host, on the title's update thread inside a mod's
//!   callback): the handle resolved by the title's own lookup, which answers
//!   0 for a handle that names no vehicle now (gone, another kind of entity),
//!   so a stale handle is `PLM_E_GONE` and nothing of it is touched; then the
//!   entity's kind as the command asks it; then each wheel through the
//!   title's container and wheel lookups. Every byte of the title's objects is
//!   read with a checked read, never through a pointer.
//!
//! Nothing is written. The clutch has no read here: no field of it was
//! proven.

use std::sync::OnceLock;

use palmline_game::hooks::{Function, VehicleGears, VehicleWheels};
use palmline_modhost::abi;

/// The facts with the image's base, once installed.
static FACTS: OnceLock<(usize, VehicleWheels)> = OnceLock::new();
/// The gear facts, once installed (after [`FACTS`]).
static GEARS: OnceLock<VehicleGears> = OnceLock::new();

/// The most gears, reverse included, a gearbox is taken to have.
const MOST_GEARS: i32 = 16;

/// Whether the title's function `g` begins as the facts say in the mapped
/// image (`base`, `size` bytes).
fn begins_as(g: &Function, what: &str, base: usize, size: usize) -> Result<(), String> {
    if g.rva.checked_add(g.entry.len()).is_none_or(|end| end > size) {
        return Err(format!("{what} at title+{:#x} is outside the image", g.rva));
    }
    // SAFETY: inside the mapped image (checked above); read only.
    let now = unsafe { std::slice::from_raw_parts((base + g.rva) as *const u8, g.entry.len()) };
    if now != g.entry {
        return Err(format!("{what} at title+{:#x} begins with {now:02x?}, not {:02x?} (another build or another hook)", g.rva, g.entry));
    }
    Ok(())
}

/// Checks the facts against the mapped image (`base`, `size` bytes).
pub fn install(blake3_hex: &str, base: usize, size: usize) -> Result<(), String> {
    let f = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.vehicle_wheels).ok_or("no wheel facts for this game build")?;
    for (g, what) in [(&f.resolve, "the entity lookup"), (&f.wheels, "the wheel container lookup"), (&f.wheel, "the wheel lookup")] {
        begins_as(g, what, base, size)?;
    }
    let _ = FACTS.set((base, f));
    Ok(())
}

/// Checks the gear facts against the mapped image, after [`install`] (the
/// vehicle is found as for its wheels).
pub fn install_gears(blake3_hex: &str, base: usize, size: usize) -> Result<(), String> {
    if FACTS.get().is_none() {
        return Err("the vehicle lookup is not installed".into());
    }
    let g = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.vehicle_gears).ok_or("no gear facts for this game build")?;
    begins_as(&g.gearbox, "the gearbox lookup", base, size)?;
    let _ = GEARS.set(g);
    Ok(())
}

/// The mod host's reader (`palmline_modhost::runtime::Config::vehicle_wheels`).
pub fn read(handle: [u64; 2]) -> Result<[abi::PlmWheel; abi::PLM_WHEELS_MAX], abi::PlmResult> {
    let (base, f) = FACTS.get().ok_or(abi::PLM_E_UNSUPPORTED)?;
    wheels_of(f, &Calls(*base, *f, GEARS.get().copied()), &Checked, handle)
}

/// The mod host's reader (`palmline_modhost::runtime::Config::vehicle_gears`).
pub fn read_gears(handle: [u64; 2]) -> Result<abi::PlmGears, abi::PlmResult> {
    let (base, f) = FACTS.get().ok_or(abi::PLM_E_UNSUPPORTED)?;
    let g = GEARS.get().ok_or(abi::PLM_E_UNSUPPORTED)?;
    gears_of(f, g, &Calls(*base, *f, Some(*g)), &Checked, handle)
}

/// What the title is asked (a trait for the tests).
trait Title {
    /// The entity the handle names, 0 for none.
    fn resolve(&self, handle: [u64; 2]) -> usize;
    /// The wheel container of an entity's part number, 0 for none.
    fn wheels(&self, part: u32) -> usize;
    /// A wheel of the container by its id, 0 for none.
    fn wheel(&self, container: usize, id: u32) -> usize;
    /// The gearbox of an entity's part number, 0 for none.
    fn gearbox(&self, part: u32) -> usize;
}

/// The title's memory, read checked (a trait for the tests).
trait Memory {
    fn u8(&self, at: usize) -> Option<u8>;
    fn u32(&self, at: usize) -> Option<u32>;
    fn u64(&self, at: usize) -> Option<u64>;
    fn f32(&self, at: usize) -> Option<f32>;
}

struct Checked;

impl Memory for Checked {
    fn u8(&self, at: usize) -> Option<u8> {
        crate::radio::read(at)
    }
    fn u32(&self, at: usize) -> Option<u32> {
        crate::radio::read(at)
    }
    fn u64(&self, at: usize) -> Option<u64> {
        crate::radio::read(at)
    }
    fn f32(&self, at: usize) -> Option<f32> {
        crate::radio::read(at)
    }
}

/// The title's functions, at the image's base.
struct Calls(usize, VehicleWheels, Option<VehicleGears>);

impl Title for Calls {
    fn resolve(&self, handle: [u64; 2]) -> usize {
        // SAFETY: the title's function (its entry compared at the install), on
        // the title's update thread inside a mod's callback; it reads the
        // handle's 16 bytes and answers 0 for one that names no vehicle.
        unsafe {
            let f: unsafe extern "system" fn(*const [u64; 2]) -> usize = std::mem::transmute(self.0 + self.1.resolve.rva);
            f(&raw const handle)
        }
    }
    fn wheels(&self, part: u32) -> usize {
        // SAFETY: as above; a lookup of a number in the title's tables, 0 for none.
        unsafe {
            let f: unsafe extern "system" fn(u32) -> usize = std::mem::transmute(self.0 + self.1.wheels.rva);
            f(part)
        }
    }
    fn wheel(&self, container: usize, id: u32) -> usize {
        // SAFETY: as above, with the container the title's lookup gave and an
        // id of the command's table.
        unsafe {
            let f: unsafe extern "system" fn(usize, u32) -> usize = std::mem::transmute(self.0 + self.1.wheel.rva);
            f(container, id)
        }
    }
    fn gearbox(&self, part: u32) -> usize {
        let Some(g) = self.2 else { return 0 };
        // SAFETY: as for `wheels`: a lookup of a number in the title's tables,
        // 0 for none (its entry compared at the install).
        unsafe {
            let f: unsafe extern "system" fn(u32) -> usize = std::mem::transmute(self.0 + g.gearbox.rva);
            f(part)
        }
    }
}

/// The entity `handle` names, as the title's commands find a vehicle; gone
/// for none.
fn vehicle(f: &VehicleWheels, t: &impl Title, m: &impl Memory, handle: [u64; 2]) -> Result<usize, abi::PlmResult> {
    if handle == [0, 0] {
        return Err(abi::PLM_E_GONE);
    }
    let entity = t.resolve(handle);
    if entity == 0 {
        return Err(abi::PLM_E_GONE);
    }
    let kind = m.u8(entity + f.kind).ok_or(abi::PLM_E_GONE)?;
    if kind > f.kind_most {
        return Err(abi::PLM_E_GONE);
    }
    Ok(entity)
}

/// The gear of `handle` (see `VehicleGears`): gone for no vehicle,
/// unsupported for one without a gearbox or with numbers not a gearbox's.
fn gears_of(f: &VehicleWheels, g: &VehicleGears, t: &impl Title, m: &impl Memory, handle: [u64; 2]) -> Result<abi::PlmGears, abi::PlmResult> {
    let entity = vehicle(f, t, m, handle)?;
    let part = m.u32(entity + f.part).ok_or(abi::PLM_E_GONE)?;
    let gearbox = t.gearbox(part);
    if gearbox == 0 {
        return Err(abi::PLM_E_UNSUPPORTED);
    }
    let int = |at: usize| m.u32(gearbox + at).map(|v| v as i32).ok_or(abi::PLM_E_UNSUPPORTED);
    let (gear, next, count, reverse, first) = (int(g.gear)?, int(g.next)?, int(g.count)?, int(g.reverse)?, int(g.first)?);
    as_driver(gear, next, count, reverse, first).ok_or(abi::PLM_E_UNSUPPORTED)
}

/// The gearbox's indices as a driver counts the gears (-1 reverse, 0
/// neither, 1 on forward from the lowest forward gear); `None` unless every
/// number is in the range the title's code keeps it in: 1 to
/// [`MOST_GEARS`] gears, the gear and the next one among them, the lowest
/// forward gear among them and reverse (if any) below it.
fn as_driver(gear: i32, next: i32, count: i32, reverse: i32, first: i32) -> Option<abi::PlmGears> {
    let among = |i: i32| (0..count).contains(&i);
    if !(1..=MOST_GEARS).contains(&count) || !among(first) || !among(gear) || !among(next) {
        return None;
    }
    if reverse != -1 && !(0..first).contains(&reverse) {
        return None;
    }
    let shown = |i: i32| {
        if i == reverse {
            -1
        } else if i >= first {
            i - first + 1
        } else {
            0
        }
    };
    Some(abi::PlmGears { size: 0, gear: shown(gear), next: shown(next), gears: (count - first) as u32 })
}

/// The wheels of `handle`: see the module.
fn wheels_of(f: &VehicleWheels, t: &impl Title, m: &impl Memory, handle: [u64; 2]) -> Result<[abi::PlmWheel; abi::PLM_WHEELS_MAX], abi::PlmResult> {
    let entity = vehicle(f, t, m, handle)?;
    let mut out = [abi::PlmWheel::default(); abi::PLM_WHEELS_MAX];
    let part = m.u32(entity + f.part).ok_or(abi::PLM_E_GONE)?;
    let container = t.wheels(part);
    if container == 0 {
        // A vehicle without wheels (a boat): none on it.
        return Ok(out);
    }
    for (w, &id) in out.iter_mut().zip(&f.ids) {
        let wheel = t.wheel(container, id);
        if wheel == 0 {
            continue;
        }
        w.flags = abi::PLM_WHEEL_PRESENT;
        if let Some((health, max)) = m.u64(wheel + f.tyre).and_then(|record| tyre(m, record as usize)) {
            w.flags |= abi::PLM_WHEEL_TYRE;
            w.tyre_health = health;
            w.tyre_max = max;
        }
        if let Some(damage) = wheel_damage(f, m, wheel) {
            w.flags |= abi::PLM_WHEEL_DAMAGE;
            w.damage = damage;
        }
    }
    Ok(out)
}

/// The wheel's own damage, 0..1, as the title measures it (see
/// `VehicleWheels`): the larger of its bend and 1 less its health counted
/// against the full health. `None` when either read fails or a number is not
/// the title's (a bend outside the 0..1 its setter keeps).
fn wheel_damage(f: &VehicleWheels, m: &impl Memory, wheel: usize) -> Option<f32> {
    let (health, _) = tyre(m, m.u64(wheel + f.wheel_health)? as usize)?;
    let bend = m.f32(wheel + f.bend)?;
    if !(0.0..=1.0).contains(&bend) {
        return None;
    }
    let lost = (1.0 - health.min(f.wheel_full) / f.wheel_full).clamp(0.0, 1.0);
    Some(bend.max(lost))
}

/// A tyre's health now and when sound from its health record (see
/// `VehicleWheels`); `None` when a read fails or the numbers are not a
/// health's.
fn tyre(m: &impl Memory, record: usize) -> Option<(f32, f32)> {
    if record == 0 {
        return None;
    }
    let own = m.u64(record + 8)?;
    let max_at = if own != 0 { own as usize } else { (m.u64(m.u64(record)? as usize + 0x10)? as usize).checked_add(8)? };
    let max = m.f32(max_at)?;
    let damage = m.f32(record + 0x10)?;
    if !(max.is_finite() && damage.is_finite() && max > 0.0 && max <= 1.0e6) {
        return None;
    }
    Some(((max - damage).clamp(0.0, max), max))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn facts() -> VehicleWheels {
        palmline_game::hooks::hooks(crate::hooks::RETAIL_BUILD).and_then(|h| h.vehicle_wheels).expect("the retail build's wheel facts")
    }

    fn gear_facts() -> VehicleGears {
        palmline_game::hooks::hooks(crate::hooks::RETAIL_BUILD).and_then(|h| h.vehicle_gears).expect("the retail build's gear facts")
    }

    /// Bytes at addresses, as recorded.
    #[derive(Default)]
    struct Fake(HashMap<usize, u8>);

    impl Fake {
        fn put(&mut self, at: usize, bytes: &[u8]) {
            for (i, b) in bytes.iter().enumerate() {
                self.0.insert(at + i, *b);
            }
        }
        fn get<const N: usize>(&self, at: usize) -> Option<[u8; N]> {
            let mut out = [0u8; N];
            for (i, b) in out.iter_mut().enumerate() {
                *b = *self.0.get(&(at + i))?;
            }
            Some(out)
        }
    }

    impl Memory for Fake {
        fn u8(&self, at: usize) -> Option<u8> {
            self.get::<1>(at).map(|b| b[0])
        }
        fn u32(&self, at: usize) -> Option<u32> {
            self.get(at).map(u32::from_le_bytes)
        }
        fn u64(&self, at: usize) -> Option<u64> {
            self.get(at).map(u64::from_le_bytes)
        }
        fn f32(&self, at: usize) -> Option<f32> {
            self.get(at).map(f32::from_le_bytes)
        }
    }

    /// The title as lookups over tables of ours: one vehicle (handle [5, 6])
    /// at 0x1000 with part 0x4_0007, its container 0x2000, wheels by id, its
    /// gearbox at 0x3000.
    struct Lookups {
        wheels: HashMap<u32, usize>,
    }

    impl Title for Lookups {
        fn resolve(&self, handle: [u64; 2]) -> usize {
            if handle == [5, 6] { 0x1000 } else { 0 }
        }
        fn wheels(&self, part: u32) -> usize {
            if part == 0x4_0007 { 0x2000 } else { 0 }
        }
        fn wheel(&self, container: usize, id: u32) -> usize {
            if container == 0x2000 { self.wheels.get(&id).copied().unwrap_or(0) } else { 0 }
        }
        fn gearbox(&self, part: u32) -> usize {
            if part == 0x4_0007 { 0x3000 } else { 0 }
        }
    }

    /// A gearbox part at 0x3000 as the title lays it out: the gear now and
    /// the next one, how many gears, reverse and the lowest forward gear.
    fn gearbox(mem: &mut Fake, gear: i32, next: i32, count: i32, reverse: i32, first: i32) {
        let g = gear_facts();
        for (at, v) in [(g.gear, gear), (g.next, next), (g.count, count), (g.reverse, reverse), (g.first, first)] {
            mem.put(0x3000 + at, &v.to_le_bytes());
        }
    }

    /// A health record at `at` as the title lays it out: the definition
    /// pointer, the own-maximum pointer (0: the definition's), the damage.
    fn record(mem: &mut Fake, at: usize, own_max: Option<f32>, def_max: f32, damage: f32) {
        let def = at + 0x100;
        mem.put(at, &(def as u64).to_le_bytes());
        match own_max {
            Some(max) => {
                mem.put(at + 8, &((at + 0x80) as u64).to_le_bytes());
                mem.put(at + 0x80, &max.to_le_bytes());
            }
            None => mem.put(at + 8, &0u64.to_le_bytes()),
        }
        mem.put(at + 0x10, &damage.to_le_bytes());
        mem.put(def + 0x10, &((def + 0x40) as u64).to_le_bytes());
        mem.put(def + 0x48, &def_max.to_le_bytes());
    }

    fn car() -> (Fake, Lookups) {
        let f = facts();
        let mut mem = Fake::default();
        mem.put(0x1000 + f.kind, &[0]);
        mem.put(0x1000 + f.part, &0x4_0007u32.to_le_bytes());
        let mut wheels = HashMap::new();
        // Four wheels: front left sound, front right hit and bent, rear left flat and
        // its wheel hit, rear right with its own maxima; no middle wheels.
        let four = [
            (0x1E, None, 0.0, 0.0, 0.0),
            (0x1F, None, 120.0, 0.0, 0.25),
            (0x20, None, 1000.0, 600.0, 0.1),
            (0x21, Some(1500.0), 30.0, 100.0, 0.0),
        ];
        for (i, (id, own, damage, wheel_damage, bend)) in four.into_iter().enumerate() {
            let wheel = 0x10_0000 + i * 0x1_0000;
            wheels.insert(id, wheel);
            let rec = 0x80_0000 + i * 0x1000;
            mem.put(wheel + f.tyre, &(rec as u64).to_le_bytes());
            record(&mut mem, rec, own, 1000.0, damage);
            let own_rec = 0x90_0000 + i * 0x1000;
            mem.put(wheel + f.wheel_health, &(own_rec as u64).to_le_bytes());
            record(&mut mem, own_rec, own, 1000.0, wheel_damage);
            mem.put(wheel + f.bend, &f32::to_le_bytes(bend));
        }
        (mem, Lookups { wheels })
    }

    #[test]
    fn each_wheel_and_its_tyre_are_read_as_the_title_keeps_them() {
        let f = facts();
        let (mem, title) = car();
        let w = wheels_of(&f, &title, &mem, [5, 6]).unwrap();
        let both = abi::PLM_WHEEL_PRESENT | abi::PLM_WHEEL_TYRE | abi::PLM_WHEEL_DAMAGE;
        assert_eq!((w[0].flags, w[0].tyre_health, w[0].tyre_max), (both, 1000.0, 1000.0), "front left sound");
        assert_eq!((w[1].flags, w[1].tyre_health), (both, 880.0), "front right hit");
        assert_eq!(w[2].flags, 0, "no middle left");
        assert_eq!(w[3].flags, 0, "no middle right");
        assert_eq!((w[4].flags, w[4].tyre_health), (both, 0.0), "rear left flat");
        assert_eq!((w[5].tyre_health, w[5].tyre_max), (1470.0, 1500.0), "its own maximum");
        // The wheels' own damage: bend or lost health, the larger; health above the
        // title's full 1000 counts as full.
        assert_eq!(w[0].damage, 0.0, "front left sound");
        assert_eq!(w[1].damage, 0.25, "front right bent, its health whole");
        assert!((w[4].damage - 0.6).abs() < 1e-6, "rear left: 1 less 400 of 1000 outweighs its bend: {}", w[4].damage);
        assert_eq!(w[5].damage, 0.0, "rear right: 1400 of its own 1500 is the title's full");
    }

    #[test]
    fn a_wheel_whose_own_damage_is_not_the_titles_has_none() {
        let f = facts();
        let (mut mem, title) = car();
        // Front left's bend not a number, front right's past the setter's 1, rear left's
        // health record to nowhere; rear right's untouched.
        mem.put(0x10_0000 + f.bend, &f32::NAN.to_le_bytes());
        mem.put(0x11_0000 + f.bend, &1.5f32.to_le_bytes());
        mem.put(0x12_0000 + f.wheel_health, &0xDEAD_0000u64.to_le_bytes());
        let w = wheels_of(&f, &title, &mem, [5, 6]).unwrap();
        let tyre_only = abi::PLM_WHEEL_PRESENT | abi::PLM_WHEEL_TYRE;
        for i in [0, 1, 4] {
            assert_eq!((w[i].flags, w[i].damage), (tyre_only, 0.0), "wheel {i}");
        }
        assert_eq!(w[5].flags, tyre_only | abi::PLM_WHEEL_DAMAGE);
        // A full bend is the setter's most and reads as such.
        mem.put(0x13_0000 + f.bend, &1.0f32.to_le_bytes());
        assert_eq!(wheels_of(&f, &title, &mem, [5, 6]).unwrap()[5].damage, 1.0);
    }

    #[test]
    fn a_handle_that_names_no_vehicle_is_gone_and_nothing_of_it_is_read() {
        let f = facts();
        let (mut mem, title) = car();
        assert_eq!(wheels_of(&f, &title, &mem, [5, 7]), Err(abi::PLM_E_GONE), "a stale handle");
        assert_eq!(wheels_of(&f, &title, &mem, [0, 0]), Err(abi::PLM_E_GONE));
        mem.put(0x1000 + f.kind, &[f.kind_most + 1]);
        assert_eq!(wheels_of(&f, &title, &mem, [5, 6]), Err(abi::PLM_E_GONE), "a kind the command refuses");
        let empty = Fake::default();
        assert_eq!(wheels_of(&f, &title, &empty, [5, 6]), Err(abi::PLM_E_GONE), "an entity whose bytes cannot be read");
    }

    #[test]
    fn a_wheel_whose_record_is_not_readable_is_there_without_a_tyre() {
        let f = facts();
        let (mut mem, title) = car();
        // Front right's record pointer to nowhere; rear left's maximum not a health.
        mem.put(0x11_0000 + f.tyre, &0xDEAD_0000u64.to_le_bytes());
        mem.put(0x80_2000 + 0x148, &f32::NAN.to_le_bytes());
        let w = wheels_of(&f, &title, &mem, [5, 6]).unwrap();
        assert_eq!(w[1].flags, abi::PLM_WHEEL_PRESENT | abi::PLM_WHEEL_DAMAGE, "its wheel still read");
        assert_eq!(w[4].flags, abi::PLM_WHEEL_PRESENT | abi::PLM_WHEEL_DAMAGE);
        assert_eq!(w[0].flags, abi::PLM_WHEEL_PRESENT | abi::PLM_WHEEL_TYRE | abi::PLM_WHEEL_DAMAGE);
        // A vehicle without a wheel container: no wheels, not gone.
        mem.put(0x1000 + f.part, &9u32.to_le_bytes());
        assert_eq!(wheels_of(&f, &title, &mem, [5, 6]), Ok([abi::PlmWheel::default(); abi::PLM_WHEELS_MAX]));
    }

    #[test]
    fn the_gear_is_read_from_the_gearbox_as_a_driver_counts_it() {
        let (f, g) = (facts(), gear_facts());
        let (mut mem, title) = car();
        let read = |mem: &Fake| gears_of(&f, &g, &title, mem, [5, 6]);
        // Seven gears: reverse at 0, forward 1 to 6; in third, shifting to fourth.
        gearbox(&mut mem, 3, 4, 7, 0, 1);
        assert_eq!(read(&mem), Ok(abi::PlmGears { size: 0, gear: 3, next: 4, gears: 6 }));
        gearbox(&mut mem, 0, 0, 7, 0, 1);
        assert_eq!(read(&mem).map(|x| (x.gear, x.next)), Ok((-1, -1)), "reverse");
        gearbox(&mut mem, 6, 6, 7, 0, 1);
        assert_eq!(read(&mem).map(|x| x.gear), Ok(6), "top gear");
        // A gearbox without reverse whose forward gears start at 0.
        gearbox(&mut mem, 0, 1, 5, -1, 0);
        assert_eq!(read(&mem), Ok(abi::PlmGears { size: 0, gear: 1, next: 2, gears: 5 }));
        // An index between reverse and the lowest forward gear drives nothing.
        gearbox(&mut mem, 1, 1, 7, 0, 2);
        assert_eq!(read(&mem).map(|x| (x.gear, x.gears)), Ok((0, 5)));
    }

    #[test]
    fn numbers_that_are_not_a_gearboxs_are_not_shown() {
        let (f, g) = (facts(), gear_facts());
        let (mut mem, title) = car();
        let read = |mem: &Fake| gears_of(&f, &g, &title, mem, [5, 6]);
        assert_eq!(read(&mem), Err(abi::PLM_E_UNSUPPORTED), "the gearbox's bytes cannot be read");
        for (gear, next, count, reverse, first, why) in [
            (7, 7, 7, 0, 1, "a gear past the last"),
            (-1, 0, 7, 0, 1, "a gear below the first"),
            (2, 9, 7, 0, 1, "a next gear past the last"),
            (2, 2, 0, -1, 0, "no gears"),
            (2, 2, 200, 0, 1, "more gears than a gearbox has"),
            (2, 2, 7, 0, 7, "the lowest forward gear past the last"),
            (2, 2, 7, 3, 1, "reverse among the forward gears"),
            (2, 2, 7, -2, 1, "a reverse that is no index"),
        ] {
            gearbox(&mut mem, gear, next, count, reverse, first);
            assert_eq!(read(&mem), Err(abi::PLM_E_UNSUPPORTED), "{why}");
        }
        // Without a gearbox part: none; a stale handle: gone, nothing read.
        gearbox(&mut mem, 3, 3, 7, 0, 1);
        assert!(read(&mem).is_ok());
        assert_eq!(gears_of(&f, &g, &title, &mem, [5, 7]), Err(abi::PLM_E_GONE));
        assert_eq!(gears_of(&f, &g, &title, &mem, [0, 0]), Err(abi::PLM_E_GONE));
        mem.put(0x1000 + f.part, &9u32.to_le_bytes());
        assert_eq!(read(&mem), Err(abi::PLM_E_UNSUPPORTED), "no gearbox");
    }

    #[test]
    fn the_gear_facts_are_the_titles_offsets() {
        let g = gear_facts();
        assert_eq!((g.gear, g.next, g.count, g.reverse, g.first), (0xD4, 0xDC, 0xE4, 0xF4, 0xF8));
        assert_eq!(g.gearbox.rva, 0x505_6860);
        // The column the lookup adds (`add ecx, 10h`) closes its entry.
        assert_eq!(&g.gearbox.entry[g.gearbox.entry.len() - 3..], &[0x83, 0xC1, 0x10]);
    }

    #[test]
    fn the_facts_are_the_commands_numbers() {
        let f = facts();
        assert_eq!(f.ids, [0x1E, 0x1F, 0x22, 0x23, 0x20, 0x21], "front, middle, rear; left, right");
        assert_eq!((f.kind, f.kind_most, f.part, f.tyre), (0xFA, 8, 0x9C, 0x12E8));
        assert_eq!((f.wheel_health, f.wheel_full, f.bend), (0x1310, 1000.0, 0x12AC), "the wheel's health record and bend");
    }
}
