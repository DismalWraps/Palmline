//! The jobs' game (`super::jobs::Inner`) in the running title: the title's
//! own functions at their checked addresses (`palmline_game::title_code`),
//! called on the game's task queue, and reads of its memory that cannot
//! fault (the kernel's copy of our own process' memory).
//!
//! Ported from ReVictory (VGLALALA/ReVictory-RDNA3 9052c60,
//! `crates/larp-hle/src/rv/cheats.rs`: `Cheat::Heal`, god mode's refill in
//! `periodic_tick`, `spawn_vehicle_by_hash` with its callbacks,
//! `last_spawned_vehicle`, `warp_into_last_vehicle`, `equip_clothing`,
//! `remove_clothing`; GPL-3.0, NOTICE.md), in our own shape. The reading of
//! what the player wears ([`Live::worn`]) is ours: the worn set the game's
//! own removal searches (`title_code::WORN`).

use std::sync::Mutex;

use palmline_game::title_code as t;
use palmline_game::trainer::Piece;

use super::catalog::{self, Scan, VehicleEntry};
use super::clothes::Worn;
use super::jobs::{Equipped, Inner, LookProbe, Player};

/// `n` (at most 8) bytes at `address` as a little-endian number; `None`
/// where nothing can be read.
#[cfg(windows)]
pub(crate) fn peek(address: usize, n: usize) -> Option<u64> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if n > 8 || address == 0 {
        return None;
    }
    let mut value = [0u8; 8];
    let mut done = 0usize;
    // SAFETY: the kernel copies at most `n` bytes into `value`, and fails
    // where nothing can be read.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), address as *const _, value.as_mut_ptr().cast(), n, &mut done) };
    (ok != 0 && done == n).then(|| u64::from_le_bytes(value))
}

#[cfg(not(windows))]
pub(crate) fn peek(_address: usize, _n: usize) -> Option<u64> {
    None
}

/// `n` bytes at `address`; `None` where they cannot all be read.
#[cfg(windows)]
fn peek_bytes(address: usize, n: usize) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if address == 0 {
        return None;
    }
    let mut out = vec![0u8; n];
    let mut done = 0usize;
    // SAFETY: as in `peek`: the kernel copies at most `n` bytes into `out`.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), address as *const _, out.as_mut_ptr().cast(), n, &mut done) };
    (ok != 0 && done == n).then_some(out)
}

#[cfg(not(windows))]
fn peek_bytes(_address: usize, _n: usize) -> Option<Vec<u8>> {
    None
}

/// `buf.len()` bytes at `address` into `buf`; false where they cannot all
/// be read (`buf` is then left as it is, or partly written).
#[cfg(windows)]
pub(crate) fn peek_into(address: usize, buf: &mut [u8]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if address == 0 || buf.is_empty() {
        return false;
    }
    let mut done = 0usize;
    // SAFETY: as in `peek`: the kernel copies at most `buf.len()` bytes into `buf`.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), address as *const _, buf.as_mut_ptr().cast(), buf.len(), &mut done) };
    ok != 0 && done == buf.len()
}

#[cfg(not(windows))]
pub(crate) fn peek_into(_address: usize, _buf: &mut [u8]) -> bool {
    false
}

/// The first region at or after `from` (below `below`) whose memory is
/// committed, not an image (the process' own, or a view of a section, as
/// some of the title's memory is) and plainly
/// readable and writable (no guard, no write-combining, not uncached):
/// its start and length, cut to `from..below`. Where the game's heaps and
/// the title's own memory lie; the developer probe walks them.
#[cfg(windows)]
pub(crate) fn region_after(from: usize, below: usize) -> Option<(usize, usize)> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_MAPPED, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_GUARD, PAGE_NOCACHE, PAGE_READWRITE, PAGE_WRITECOMBINE,
        VirtualQuery,
    };
    let mut at = from;
    while at < below {
        // SAFETY: `info` is plain data the call fills; it only describes memory.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: as above, with the size of `info`.
        let n = unsafe { VirtualQuery(at as *const _, &mut info, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) };
        if n == 0 {
            return None;
        }
        let start = info.BaseAddress as usize;
        let end = start.checked_add(info.RegionSize)?;
        if end <= at {
            return None;
        }
        let plain = info.Protect & (PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE) == 0;
        let writable = info.Protect & 0xFF == PAGE_READWRITE || info.Protect & 0xFF == PAGE_EXECUTE_READWRITE;
        if info.State == MEM_COMMIT && (info.Type == MEM_PRIVATE || info.Type == MEM_MAPPED) && plain && writable {
            let from = start.max(at);
            return Some((from, end.min(below) - from));
        }
        at = end;
    }
    None
}

#[cfg(not(windows))]
pub(crate) fn region_after(_from: usize, _below: usize) -> Option<(usize, usize)> {
    None
}

/// The C string at `address`, at most `most` bytes, read at most 32 bytes
/// at a time and never across a page's end (a string that ends just before
/// a page that cannot be read is still read whole); `None` where nothing
/// can be read.
fn peek_cstr(address: usize, most: usize) -> Option<String> {
    const PAGE: usize = 0x1000;
    let mut out = Vec::new();
    while out.len() < most {
        let at = address + out.len();
        let Some(chunk) = peek_bytes(at, (most - out.len()).min(32).min(PAGE - at % PAGE)) else { break };
        match chunk.iter().position(|&b| b == 0) {
            Some(end) => {
                out.extend_from_slice(&chunk[..end]);
                return Some(String::from_utf8_lossy(&out).into_owned());
            }
            None => out.extend_from_slice(&chunk),
        }
    }
    (!out.is_empty()).then(|| String::from_utf8_lossy(&out).into_owned())
}

fn peek_f32(address: usize) -> Option<f32> {
    peek(address, 4).map(|v| f32::from_bits(v as u32))
}

fn peek_ptr(address: usize) -> Option<usize> {
    peek(address, 8).map(|v| v as usize).filter(|&p| p != 0)
}

/// A closure as the game's factory and streaming take it (as the task queue's).
#[repr(C)]
struct Closure {
    data: *const u8,
    invoke: usize,
    manage: usize,
    finish: usize,
}

/// A clothing item's or outfit's id as the game builds it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct ClothingId([u32; 3]);

/// The vehicle the trainer spawned last: its address, id and model info
/// when it was made (an id the game gives to another entity since resolves
/// to another address or model).
#[derive(Clone, Copy, Debug)]
struct Spawned {
    vehicle: usize,
    id: u32,
    model_info: usize,
}

static LAST_SPAWNED: Mutex<Option<Spawned>> = Mutex::new(None);

/// Pieces the game refused when they were put on, and how often each was
/// tried again since ([`RETRY_MOST`] at most, a job every
/// `super::RETRY_EVERY`).
static REFUSED: Mutex<Vec<(ClothingId, u32)>> = Mutex::new(Vec::new());
/// How often a refused piece is tried again before it is given up.
const RETRY_MOST: u32 = 20;

fn refused() -> std::sync::MutexGuard<'static, Vec<(ClothingId, u32)>> {
    REFUSED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether refused pieces wait to be tried again.
pub(crate) fn refused_waiting() -> bool {
    !refused().is_empty()
}

/// A refused piece kept to be tried again (once: a piece already kept is not added twice).
fn keep_refused(id: ClothingId) {
    let mut list = refused();
    if !list.iter().any(|(k, _)| k.0 == id.0) {
        list.push((id, 0));
    }
}

fn last_spawned() -> std::sync::MutexGuard<'static, Option<Spawned>> {
    LAST_SPAWNED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Outfits asked to be streamed that are not wanted any more (a look taken
/// off before its outfit arrived): not put on when they arrive.
static DROPPED: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn dropped() -> std::sync::MutexGuard<'static, Vec<u32>> {
    DROPPED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The vehicle the trainer spawned last as the factory gave it (not looked
/// up again), for the probe's log.
pub(crate) fn last_spawned_address() -> Option<usize> {
    last_spawned().map(|s| s.vehicle)
}

/// The title's functions, by the checked addresses.
pub(crate) struct Live {
    base: usize,
    code: &'static [(&'static str, usize)],
}

impl Live {
    pub(crate) fn new(base: usize, code: &'static [(&'static str, usize)]) -> Live {
        Live { base, code }
    }

    /// The address of a checked function; `None` when it did not pass.
    fn at(&self, name: &str) -> Option<usize> {
        self.code.iter().find(|(n, _)| *n == name).map(|&(_, a)| a)
    }

    /// The checked function `name` as a function pointer of type `F`.
    ///
    /// # Safety
    /// `F` is an `extern "system"` function pointer type of the function's signature.
    unsafe fn f<F: Copy>(&self, name: &str) -> Option<F> {
        debug_assert_eq!(std::mem::size_of::<F>(), std::mem::size_of::<usize>());
        let a = self.at(name)?;
        // SAFETY: by the caller.
        Some(unsafe { std::mem::transmute_copy::<usize, F>(&a) })
    }

    fn pool_free(&self) -> Option<i64> {
        let pool = peek_ptr(self.base + t::SPAWN_POOL_GLOBAL)?;
        Some(peek(pool + t::POOL_SIZE, 4)? as u32 as i64 - peek(pool + t::POOL_USED, 4)? as u32 as i64)
    }

    /// The player's clothing bucket (bit 0 of the game's answer for the model).
    fn bucket(&self, p: &Player) -> Option<u32> {
        self.bucket_of(p.model)
    }

    /// A model's clothing bucket.
    fn bucket_of(&self, model: u64) -> Option<u32> {
        type Bucket = unsafe extern "system" fn(u64) -> u8;
        // SAFETY: the checked function, with a model hash.
        let f: Bucket = unsafe { self.f(t::PED_CLOTHING_BUCKET) }?;
        Some(u32::from(unsafe { f(model) } & 1))
    }

    /// A model's info by the checked lookup (null: none), and its index.
    fn model_info(&self, model: u64) -> Option<(usize, u32)> {
        type Lookup = unsafe extern "system" fn(u64, *mut u32, u8) -> usize;
        // SAFETY: the checked lookup with a model hash, as the spawn calls it.
        let lookup: Lookup = unsafe { self.f(t::MODEL_LOOKUP) }?;
        let mut index = t::NO_MODEL;
        let info = unsafe { lookup(model, &mut index, 0) };
        Some((info, index & t::NO_MODEL))
    }

    /// The model's own outfit table (0: none), by the checked function.
    fn outfit_table(&self, model: u64) -> Result<usize, String> {
        type Table = unsafe extern "system" fn(u64) -> usize;
        // SAFETY: the checked function, with a model hash (own reading: it looks the model up itself).
        let f: Table = unsafe { self.f(t::MODEL_OUTFIT_TABLE) }.ok_or("the model outfit table is not checked")?;
        Ok(unsafe { f(model) })
    }

    /// The id of the model's outfit `outfit` (its first word 0: none), by the checked function.
    fn model_outfit_id(&self, model: u64, outfit: u32) -> Result<ClothingId, String> {
        type OutfitId = unsafe extern "system" fn(*mut ClothingId, u64, u32) -> *mut ClothingId;
        // SAFETY: the checked function, with room for the id, a model hash and an outfit hash.
        let f: OutfitId = unsafe { self.f(t::MODEL_OUTFIT_ID) }.ok_or("the model outfit id is not checked")?;
        let mut id = ClothingId::default();
        unsafe { f(&mut id, model, outfit) };
        Ok(id)
    }

    /// The id's loaded record as the equip checks it: there or not, its load
    /// mask and its owner; '' when the record lookup is not checked.
    fn record_state(&self, id: &ClothingId) -> String {
        type Record = unsafe extern "system" fn(*const ClothingId) -> usize;
        // SAFETY: the checked function, with an id the builder made.
        let Some(f) = (unsafe { self.f::<Record>(t::CLOTHING_RECORD) }) else { return String::new() };
        let record = unsafe { f(id) };
        if record == 0 {
            return " (its record is not loaded)".to_owned();
        }
        let mask = peek(record + t::CLOTHING_RECORD_MASK, 1);
        let owner = peek(record + t::CLOTHING_RECORD_OWNER, 8);
        format!(" (record {record:#x}: load mask {mask:?}, the equip needs both low bits; owner {owner:?}, it needs 0)")
    }

    /// `id` put on `ped` at once.
    fn equip_now(&self, ped: usize, id: &ClothingId) -> Result<bool, String> {
        type Equip = unsafe extern "system" fn(usize, *const ClothingId, u8, usize, *const [u64; 4], *const [u64; 4]) -> u8;
        let none = [0u64; 4];
        // SAFETY: the checked function, as the game's wardrobe calls it: 1 puts it on at once.
        let f: Equip = unsafe { self.f(t::CLOTHING_EQUIP) }.ok_or("the equip is not checked")?;
        Ok(unsafe { f(ped, id, 1, 0, &none, &none) } != 0)
    }
}

/// The live jobs' game from the trainer's checked addresses, if armed.
pub(crate) fn from_armed() -> Option<Live> {
    let (base, code) = super::armed_code()?;
    Some(Live::new(base, code))
}

impl Inner for Live {
    fn player(&mut self) -> Option<Player> {
        let ped = peek_ptr(self.base + t::PLAYER_PED_GLOBAL)?;
        let id = peek(ped + t::ENTITY_ID, 4)? as u32;
        let model = peek_ptr(ped + t::ENTITY_MODEL_INFO).and_then(|info| peek(info + t::MODEL_INFO_HASH, 8)).unwrap_or(0);
        Some(Player { ped, id, model })
    }

    fn heal_blocked(&mut self, p: &Player) -> bool {
        type Guard = unsafe extern "system" fn(u32) -> u8;
        // SAFETY: the checked function, with the player's entity id, as the game's heal cheat calls it.
        let Some(f) = (unsafe { self.f::<Guard>(t::HEAL_GUARD) }) else { return true };
        (unsafe { f(p.id) } & 1) != 0
    }

    fn health(&mut self, p: &Player) -> Option<(f32, f32)> {
        type HealthOf = unsafe extern "system" fn(usize, u8) -> usize;
        // SAFETY: the checked function, with the ped and 0.
        let f: HealthOf = unsafe { self.f(t::HEALTH_COMPONENT) }?;
        let component = unsafe { f(p.ped, 0) };
        if component == 0 {
            return None;
        }
        Some((peek_f32(component + t::HEALTH_NOW)?, peek_f32(component + t::HEALTH_MOST)?))
    }

    fn refill(&mut self, p: &Player) {
        type Refill = unsafe extern "system" fn(usize);
        // SAFETY: the checked function, with the ped, as the game's heal cheat calls it.
        if let Some(f) = unsafe { self.f::<Refill>(t::HEALTH_REFILL) } {
            unsafe { f(p.ped) };
        }
    }

    fn spawn(&mut self, p: &Player, model: u64, seat: bool) -> Result<String, String> {
        spawn(self, p, model, seat)
    }

    fn last_vehicle(&mut self) -> Option<usize> {
        let s = (*last_spawned())?;
        type Resolve = unsafe extern "system" fn(u32) -> usize;
        // SAFETY: the checked function, with an entity id.
        let f: Resolve = unsafe { self.f(t::RESOLVE_ENTITY_ID) }?;
        let now = unsafe { f(s.id) };
        let same = now != 0 && now == s.vehicle && peek(now + t::ENTITY_MODEL_INFO, 8).map(|v| v as usize) == Some(s.model_info);
        if !same {
            *last_spawned() = None;
            return None;
        }
        Some(now)
    }

    fn warp(&mut self, p: &Player, vehicle: usize) {
        warp(self, p.ped, vehicle);
    }

    fn worn(&mut self, p: &Player) -> Option<Worn> {
        type Component = unsafe extern "system" fn(u32) -> usize;
        // SAFETY: the checked function, a lookup by entity id.
        let f: Component = unsafe { self.f(t::CLOTHING_COMPONENT) }?;
        let component = unsafe { f(p.id) };
        if component == 0 {
            return None;
        }
        read_worn(component + t::WORN)
    }

    fn describe_worn(&mut self, p: &Player) -> Vec<String> {
        type Component = unsafe extern "system" fn(u32) -> usize;
        // SAFETY: the checked function, a lookup by entity id.
        let Some(f) = (unsafe { self.f::<Component>(t::CLOTHING_COMPONENT) }) else { return Vec::new() };
        let component = unsafe { f(p.id) };
        if component == 0 {
            return Vec::new();
        }
        describe_worn(component + t::WORN)
    }

    fn remove(&mut self, p: &Player, piece: Piece) {
        if piece.outfit {
            type RemoveOutfit = unsafe extern "system" fn(u32, u32);
            // SAFETY: the checked function, with the player's entity id and a hash it wears.
            if let Some(f) = unsafe { self.f::<RemoveOutfit>(t::CLOTHING_REMOVE_OUTFIT) } {
                unsafe { f(p.id, piece.hash) };
            }
        } else {
            type RemoveItem = unsafe extern "system" fn(u32, u32, u32);
            // SAFETY: as above, and 0 as the game's wardrobe passes.
            if let Some(f) = unsafe { self.f::<RemoveItem>(t::CLOTHING_REMOVE_ITEM) } {
                unsafe { f(p.id, piece.hash, 0) };
            }
        }
    }

    fn equip(&mut self, p: &Player, piece: Piece) -> Result<Equipped, String> {
        equip(self, p, piece)
    }

    fn model_outfits(&mut self, model: u64) -> Result<Vec<(u32, bool)>, String> {
        let table = self.outfit_table(model)?;
        if table == 0 {
            return Err("the game has no outfit table for the model (not registered now, or not a ped's)".to_owned());
        }
        read_outfit_table(table)
    }

    fn equip_model_outfit(&mut self, p: &Player, model: u64, outfit: u32) -> Result<Equipped, String> {
        let id = self.model_outfit_id(model, outfit)?;
        if id.0[0] == 0 {
            return Err("the game made no id for it (not one of the model's outfits)".to_owned());
        }
        dropped().retain(|&h| h != outfit);
        put_id_on(self, p, id)
    }

    fn drop_pending(&mut self, hash: u32) {
        {
            let mut d = dropped();
            if !d.contains(&hash) {
                d.push(hash);
            }
        }
        refused().retain(|(id, _)| id.0[0] != hash);
    }

    fn look_probe(&mut self, _p: &Player, what: LookProbe, say: &mut dyn FnMut(String)) {
        look_probe(self, what, say);
    }

    fn vehicles(&mut self) -> Result<Scan, String> {
        vehicles(self)
    }

    fn retry_refused(&mut self, p: &Player, say: &mut dyn FnMut(String)) {
        type Loaded = unsafe extern "system" fn(*const ClothingId) -> u8;
        // SAFETY: the checked function, with ids the builder made.
        let loaded: Option<Loaded> = unsafe { self.f(t::CLOTHING_IS_LOADED) };
        let waiting = std::mem::take(&mut *refused());
        let mut again = Vec::new();
        for (id, tries) in waiting {
            if dropped().contains(&id.0[0]) {
                continue;
            }
            let ready = loaded.is_some_and(|f| unsafe { f(&id) } != 0);
            let put = ready && matches!(self.equip_now(p.ped, &id), Ok(true));
            if put {
                say(format!("clothing {:08x} put on at try {}", id.0[0], tries + 1));
            } else if tries + 1 < RETRY_MOST {
                again.push((id, tries + 1));
            } else {
                say(format!("clothing {:08x}: still refused after {RETRY_MOST} tries, given up{}", id.0[0], self.record_state(&id)));
            }
        }
        let mut list = refused();
        for kept in again {
            if !list.iter().any(|(k, _)| k.0 == kept.0.0) {
                list.push(kept);
            }
        }
    }
}

/// The worn set at `set`: its items (by their records' hashes) and outfits.
fn read_worn(set: usize) -> Option<Worn> {
    let count = peek(set + t::WORN_ITEM_COUNT, 4)? as usize;
    if count > t::WORN_MOST_CHUNKS * t::WORN_ITEMS_PER_CHUNK {
        return None;
    }
    let mut items = Vec::with_capacity(count);
    for i in 0..count {
        let chunk = peek_ptr(set + t::WORN_ITEM_CHUNKS + (i / t::WORN_ITEMS_PER_CHUNK) * 8)?;
        let record = peek_ptr(chunk + (i % t::WORN_ITEMS_PER_CHUNK) * t::WORN_ITEM_ENTRY)?;
        items.push(peek(record + t::WORN_ITEM_HASH, 4)? as u32);
    }
    let outfit_count = peek(set + t::WORN_OUTFIT_COUNT, 4)? as usize;
    if outfit_count > 64 {
        return None;
    }
    let mut outfits = Vec::with_capacity(outfit_count);
    if outfit_count > 0 {
        let list = peek_ptr(set + t::WORN_OUTFITS)?;
        for i in 0..outfit_count {
            let record = peek_ptr(list + i * 8)?;
            outfits.push(peek(record, 4)? as u32);
        }
    }
    Some(Worn { items, outfits })
}

/// Bytes of a worn record the probe says.
const RECORD_BYTES: usize = 0xA0;

/// The worn set at `set` described for the probe: each item's record (its
/// hash, then its first [`RECORD_BYTES`] as words, and the text a word
/// points to where it reads as a name), then each outfit's. Reads only.
fn describe_worn(set: usize) -> Vec<String> {
    let mut out = Vec::new();
    let words = |record: usize, bytes: usize| -> String {
        let mut parts = Vec::new();
        for off in (0..bytes).step_by(8) {
            let Some(w) = peek(record + off, 8) else { break };
            let mut part = format!("+{off:02x}={w:x}");
            if w > 0x10000 && w < 0x7FFF_FFFF_FFFF {
                if let Some(text) = peek_cstr(w as usize, 48) {
                    if text.len() >= 3 && text.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
                        part.push_str(&format!("({text:?})"));
                    }
                }
            }
            parts.push(part);
        }
        parts.join(" ")
    };
    let count = peek(set + t::WORN_ITEM_COUNT, 4).unwrap_or(0) as usize;
    if count > t::WORN_MOST_CHUNKS * t::WORN_ITEMS_PER_CHUNK {
        return vec![format!("worn items: {count} is past what the set holds")];
    }
    for i in 0..count {
        let Some(chunk) = peek_ptr(set + t::WORN_ITEM_CHUNKS + (i / t::WORN_ITEMS_PER_CHUNK) * 8) else { continue };
        let entry = chunk + (i % t::WORN_ITEMS_PER_CHUNK) * t::WORN_ITEM_ENTRY;
        let Some(record) = peek_ptr(entry) else { continue };
        let hash = peek(record + t::WORN_ITEM_HASH, 4).unwrap_or(0);
        out.push(format!("item {i} {hash:08x}: entry {} | record {}", words(entry, t::WORN_ITEM_ENTRY), words(record, RECORD_BYTES)));
    }
    let outfit_count = peek(set + t::WORN_OUTFIT_COUNT, 4).unwrap_or(0) as usize;
    if outfit_count <= 64 && outfit_count > 0 {
        if let Some(list) = peek_ptr(set + t::WORN_OUTFITS) {
            for i in 0..outfit_count {
                let Some(record) = peek_ptr(list + i * 8) else { continue };
                let hash = peek(record, 4).unwrap_or(0);
                out.push(format!("outfit {i} {hash:08x}: record {}", words(record, 0x60)));
            }
        }
    }
    out
}

/// The game's own list of the vehicles it has registered now (ReVictory-RDNA3's
/// `refresh_vehicle_catalog`, see `super::catalog`): the vehicle metadata
/// store walked as the game's own check walks it, each valid entry's model
/// looked up (registered: an index other than none), kept when its model
/// info is a vehicle's, named by the game's text for the info's name hash
/// (else the metadata's label, name, the model hash's low half), its class
/// from the info and its words from the game's `VEH_CLASS_<n>`. Every read
/// goes through the kernel; only the checked lookup and text are called.
fn vehicles(live: &Live) -> Result<Scan, String> {
    type Lookup = unsafe extern "system" fn(u64, *mut u32, u8) -> usize;
    type Text = unsafe extern "system" fn(u32, u32) -> usize;
    let missing = |what: &str| format!("{what} did not pass its check");
    // SAFETY (both): checked functions with their ReVictory signatures.
    let lookup: Lookup = unsafe { live.f(t::MODEL_LOOKUP) }.ok_or_else(|| missing(t::MODEL_LOOKUP))?;
    let text: Text = unsafe { live.f(t::LOCALIZED_TEXT) }.ok_or_else(|| missing(t::LOCALIZED_TEXT))?;
    for proof in [t::VEHICLE_METADATA, t::VEHICLE_CLASS_OF_MODEL, t::VEHICLE_NAME_OF_MODEL] {
        live.at(proof).ok_or_else(|| missing(proof))?;
    }
    let localized = |hash: u32| -> Option<String> {
        if hash == 0 {
            return None;
        }
        // SAFETY: the checked text lookup with a hash and 0: a C string or null.
        let at = unsafe { text(hash, 0) };
        peek_cstr(at, 160).and_then(|s| catalog::clean_text(&s))
    };
    let store = peek_ptr(live.base + t::VEHICLE_STORE_GLOBAL).ok_or("the game's vehicle store is empty (no world loaded yet?)")?;
    let pool = peek_ptr(live.base + t::METADATA_POOL_GLOBAL).ok_or("the game's vehicle metadata pool is empty")?;
    let count = peek(store + t::STORE_COUNT, 4).ok_or("the vehicle store's count cannot be read")? as usize;
    if count == 0 || count > t::STORE_MOST {
        return Err(format!("the vehicle store says {count} entries (1 to {} are read)", t::STORE_MOST));
    }
    let offsets = peek_ptr(store + t::STORE_OFFSETS)
        .and_then(|at| peek_bytes(at, count * 4))
        .ok_or("the vehicle store's entries cannot be read")?;
    let mut scan = Scan { store: count, ..Scan::default() };
    let mut classes: std::collections::HashMap<u8, Option<String>> = std::collections::HashMap::new();
    let mut seen = std::collections::HashSet::new();
    for chunk in offsets.chunks_exact(4) {
        let offset = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as usize;
        if offset == 0 {
            continue;
        }
        let entry = pool.wrapping_add(offset);
        if peek(entry + t::METADATA_VALID, 1) != Some(1) {
            continue;
        }
        scan.valid += 1;
        let Some(model) = peek(entry + t::METADATA_MODEL, 8).filter(|&m| m != 0) else { continue };
        if !seen.insert(model) {
            continue;
        }
        let mut index = t::NO_MODEL;
        // SAFETY: the checked lookup with a model hash, as the spawn calls it.
        let info = unsafe { lookup(model, &mut index, 0) };
        if index & t::NO_MODEL == t::NO_MODEL || info == 0 {
            scan.not_registered += 1;
            continue;
        }
        if peek(info + t::MODEL_INFO_TYPE, 1).map(|b| b as u8 & t::MODEL_TYPE_MASK) != Some(t::MODEL_TYPE_VEHICLE) {
            scan.not_vehicle += 1;
            continue;
        }
        let class = peek(info + t::MODEL_INFO_CLASS, 1).map_or(catalog::NO_CLASS, |b| b as u8 & t::VEHICLE_CLASS_MASK);
        let class_text = if class == catalog::NO_CLASS {
            None
        } else {
            classes.entry(class).or_insert_with(|| localized(catalog::class_key(class))).clone()
        };
        let info_name = peek(info + t::MODEL_INFO_NAME, 4).and_then(|h| localized(h as u32));
        let meta = peek_ptr(entry + t::METADATA_INFO);
        let meta_text = |at: usize| meta.and_then(|m| peek(m + at, 4)).and_then(|h| localized(h as u32));
        let (meta_name, meta_make, meta_label) = (meta_text(t::METADATA_NAME), meta_text(t::METADATA_MAKE), meta_text(t::METADATA_LABEL));
        // The make: the metadata's, else its label where that differs from the name and the class.
        let make = meta_make.or_else(|| match (&info_name, &meta_label) {
            (Some(n), Some(l)) if !n.eq_ignore_ascii_case(l) && class_text.as_ref().is_none_or(|c| !c.eq_ignore_ascii_case(l)) => Some(l.clone()),
            _ => None,
        });
        let name = info_name.or(meta_label).or(meta_name).or_else(|| localized(model as u32));
        scan.entries.push(VehicleEntry { hash: model, name, make, class, class_text });
    }
    Ok(scan)
}

fn warp(live: &Live, ped: usize, vehicle: usize) {
    type Warp = unsafe extern "system" fn(usize, usize, u8, i32);
    // SAFETY: the checked function, as ReVictory calls it: the ped, the vehicle, seat 0 (the driver's), 0.
    if let Some(f) = unsafe { live.f::<Warp>(t::WARP_PED_INTO_VEHICLE) } {
        unsafe { f(ped, vehicle, 0, 0) };
    }
}

/// The game's spawn description (0x740 bytes), as ReVictory fills it for a
/// vehicle standing on the ground, not frozen.
#[repr(C, align(16))]
struct SpawnDescription([u8; 0x740]);

impl SpawnDescription {
    fn put(&mut self, at: usize, bytes: &[u8]) {
        self.0[at..at + bytes.len()].copy_from_slice(bytes);
    }
    fn f32(&mut self, at: usize, v: f32) {
        self.put(at, &v.to_le_bytes());
    }
}

/// A unit vector along the ped's forward direction in the ground's plane
/// (`+y` when it has none).
fn forward(x: f32, y: f32) -> (f32, f32) {
    let len = (x * x + y * y).sqrt();
    if len > 1e-4 && len.is_finite() { (x / len, y / len) } else { (0.0, 1.0) }
}

/// Where a vehicle whose lowest point lies `bottom` under its origin stands
/// on ground at `ground` (or, when that is no answer near the player, at the
/// player's height `player_z`).
fn stand_height(ground: f32, bottom: Option<f32>, player_z: f32) -> f32 {
    let bottom = bottom.filter(|z| z.is_finite() && (-5.0..=0.5).contains(z)).unwrap_or(-0.75);
    if ground.is_finite() && (ground - player_z).abs() < 25.0 { ground - bottom + 0.12 } else { player_z - bottom + 0.25 }
}

/// A vehicle of `model` asked of the factory in front of the player; the
/// player put in when it stands if `seat`.
fn spawn(live: &Live, p: &Player, model: u64, seat: bool) -> Result<String, String> {
    type Lookup = unsafe extern "system" fn(u64, *mut u32, u8) -> usize;
    type Request = unsafe extern "system" fn(*mut u8, u32);
    type Loaded = unsafe extern "system" fn(*const u8) -> u8;
    type Release = unsafe extern "system" fn(*mut u8);
    type Position = unsafe extern "system" fn(*mut [f32; 4]);
    type Ground = unsafe extern "system" fn(f32, f32) -> f32;
    type Init = unsafe extern "system" fn(*mut u8);
    type Cleanup1 = unsafe extern "system" fn(*mut u8);
    type Cleanup2 = unsafe extern "system" fn(u64);
    type Factory = unsafe extern "system" fn(*const Closure, *const Closure, *mut u8, *const [u64; 4]) -> i32;
    let missing = |what: &str| format!("{what} is not checked");
    // SAFETY (each `f`): checked functions with their ReVictory signatures.
    let lookup: Lookup = unsafe { live.f(t::MODEL_LOOKUP) }.ok_or_else(|| missing(t::MODEL_LOOKUP))?;
    let request: Request = unsafe { live.f(t::STREAMING_REQUEST_LOAD) }.ok_or_else(|| missing(t::STREAMING_REQUEST_LOAD))?;
    let loaded: Loaded = unsafe { live.f(t::STREAMING_IS_LOADED) }.ok_or_else(|| missing(t::STREAMING_IS_LOADED))?;
    let release: Release = unsafe { live.f(t::STREAMING_RELEASE) }.ok_or_else(|| missing(t::STREAMING_RELEASE))?;
    let position: Position = unsafe { live.f(t::PLAYER_WORLD_POS) }.ok_or_else(|| missing(t::PLAYER_WORLD_POS))?;
    let ground: Ground = unsafe { live.f(t::GET_GROUND_Z) }.ok_or_else(|| missing(t::GET_GROUND_Z))?;
    let init: Init = unsafe { live.f(t::SPAWN_DESC_INIT) }.ok_or_else(|| missing(t::SPAWN_DESC_INIT))?;
    let cleanup1: Cleanup1 = unsafe { live.f(t::SPAWN_DESC_CLEANUP1) }.ok_or_else(|| missing(t::SPAWN_DESC_CLEANUP1))?;
    let cleanup2: Cleanup2 = unsafe { live.f(t::SPAWN_DESC_CLEANUP2) }.ok_or_else(|| missing(t::SPAWN_DESC_CLEANUP2))?;
    let factory: Factory = unsafe { live.f(t::VEHICLE_FACTORY_SPAWN) }.ok_or_else(|| missing(t::VEHICLE_FACTORY_SPAWN))?;
    let copy_u32 = live.at(t::CLOSURE_COPY).ok_or_else(|| missing(t::CLOSURE_COPY))?;
    let nothing = live.at(t::EMPTY_FUNCTION).ok_or_else(|| missing(t::EMPTY_FUNCTION))?;

    let mut index = t::NO_MODEL;
    let info = unsafe { lookup(model, &mut index, 0) };
    let index = index & t::NO_MODEL;
    if index == t::NO_MODEL || info == 0 {
        return Err(format!("model {model:#018x} is not registered in the game now"));
    }
    if let Some(free) = live.pool_free().filter(|&f| f < i64::from(t::SPAWN_POOL_LEAST_FREE)) {
        return Err(format!("the vehicles' pool is full ({free} slots free)"));
    }
    let mut stream = [0u8; 16];
    unsafe { request(stream.as_mut_ptr(), index) };
    if unsafe { loaded(stream.as_ptr()) } == 0 {
        unsafe { release(stream.as_mut_ptr()) };
        return Err("the model is still being streamed in: ask again in a moment".to_owned());
    }

    let mut place = [0.0f32; 4];
    unsafe { position(&mut place) };
    let (fx, fy) = forward(peek_f32(p.ped + t::ENTITY_FORWARD).unwrap_or(0.0), peek_f32(p.ped + t::ENTITY_FORWARD + 4).unwrap_or(1.0));
    let ahead = if seat { 4.0 } else { 6.5 };
    let (x, y) = (place[0] + fx * ahead, place[1] + fy * ahead);
    let z = stand_height(unsafe { ground(x, y) }, peek_f32(info + t::MODEL_BOTTOM), place[2]);

    // The description as the script's vehicle creation fills it (ReVictory's reading).
    let mut d = Box::new(SpawnDescription([0u8; 0x740]));
    unsafe { init(d.0.as_mut_ptr()) };
    d.put(0x730, &0x10u16.to_le_bytes());
    d.put(0x630, &index.to_le_bytes());
    d.put(0x634, &0x0000_0007_0000_0005u64.to_le_bytes());
    // The matrix at +0x650: right, forward, up, position.
    for (i, v) in [fy, -fx, 0.0, 0.0, fx, fy, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, x, y, z, 0.0].into_iter().enumerate() {
        d.f32(0x650 + 4 * i, v);
    }
    for at in [0x691, 0x695, 0x696, 0x6C6] {
        d.0[at] = 1;
    }
    d.0[0x6E0] = 6;

    let seat_capture = u32::from(seat);
    let fail_capture = 0u32;
    let made = Closure { data: (&seat_capture as *const u32).cast(), invoke: vehicle_made as *const () as usize, manage: copy_u32, finish: nothing };
    let failed =
        Closure { data: (&fail_capture as *const u32).cast(), invoke: vehicle_failed as *const () as usize, manage: copy_u32, finish: nothing };
    let extra = [0u64; 4];
    let request_id = unsafe { factory(&made, &failed, d.0.as_mut_ptr(), &extra) };

    // The description and the stream request let go as the game's own spawn does.
    d.put(0x350, &0x16u64.to_le_bytes());
    unsafe { cleanup1(d.0.as_mut_ptr().add(0x280)) };
    d.put(0x158, &0x10u64.to_le_bytes());
    let inner = u64::from_le_bytes(d.0[0x130..0x138].try_into().unwrap_or_default());
    unsafe { cleanup2(inner) };
    unsafe { release(stream.as_mut_ptr()) };

    if request_id == -1 {
        return Err("the factory refused the request (try again in open space)".to_owned());
    }
    Ok(format!(
        "spawn {model:#018x}: asked of the factory (request {request_id}) {ahead} m ahead at height {z:.1}{}",
        if seat { "; the player is put in once it stands" } else { "" }
    ))
}

/// The factory's call once the vehicle stands, on the game's thread: it is
/// remembered, not frozen, and with the capture set the player is put in.
extern "system" fn vehicle_made(capture: *const u32, _request: i32, vehicle: usize) {
    let _ = std::panic::catch_unwind(|| {
        if vehicle == 0 {
            return;
        }
        // SAFETY: the 4-byte capture the factory copied from ours.
        let seat = !capture.is_null() && unsafe { capture.read_unaligned() } != 0;
        if let Some(id) = peek(vehicle + t::ENTITY_ID, 4) {
            let model_info = peek(vehicle + t::ENTITY_MODEL_INFO, 8).unwrap_or(0) as usize;
            *last_spawned() = Some(Spawned { vehicle, id: id as u32, model_info });
        }
        if let Some(flags) = peek(vehicle + t::ENTITY_FROZEN, 1).filter(|f| f & 1 != 0) {
            // SAFETY: the new vehicle's flag byte (ReVictory: bit 0 frozen), on the game's thread.
            unsafe { std::ptr::write_volatile((vehicle + t::ENTITY_FROZEN) as *mut u8, (flags as u8) & !1) };
        }
        let Some(mut live) = from_armed() else { return };
        match live.player().filter(|_| seat) {
            Some(p) => {
                warp(&live, p.ped, vehicle);
                tracing::info!("trainer: the factory made the vehicle at {vehicle:#x}; the player was put into its driver's seat");
            }
            None => tracing::info!("trainer: the factory made the vehicle at {vehicle:#x}, on the ground in front of the player"),
        }
    });
}

extern "system" fn vehicle_failed(_capture: *const u32) {
    let _ = std::panic::catch_unwind(|| {
        tracing::info!("trainer: the factory gave up on the vehicle (the model busy or the place blocked; ask again)");
    });
}

/// `piece` put on the player: at once when its asset is in memory, else
/// once it is streamed.
fn equip(live: &Live, p: &Player, piece: Piece) -> Result<Equipped, String> {
    type Build = unsafe extern "system" fn(*mut ClothingId, u32, u32) -> *mut ClothingId;
    let bucket = live.bucket(p).ok_or("the clothing bucket of the player's model is not known")?;
    // SAFETY: the checked function with its ReVictory signature.
    let build: Build = unsafe { live.f(t::CLOTHING_BUILD_ID) }.ok_or("the id builder is not checked")?;
    let mut id = ClothingId::default();
    unsafe { build(&mut id, piece.hash, bucket) };
    if id.0[0] == 0 {
        return Err("not valid for this character".to_owned());
    }
    put_id_on(live, p, id)
}

/// The piece or outfit `id` names put on the player: at once when its asset
/// is in memory, else once it is streamed.
fn put_id_on(live: &Live, p: &Player, id: ClothingId) -> Result<Equipped, String> {
    type Loaded = unsafe extern "system" fn(*const ClothingId) -> u8;
    type Stream = unsafe extern "system" fn(*mut ClothingId, *const ClothingId, u32, *const [u64; 2], *const Closure, *const Closure);
    // SAFETY (each `f`): checked functions with their ReVictory signatures.
    let loaded: Loaded = unsafe { live.f(t::CLOTHING_IS_LOADED) }.ok_or("the asset check is not checked")?;
    let stream: Stream = unsafe { live.f(t::CLOTHING_STREAM_ASYNC) }.ok_or("the streaming is not checked")?;
    let copy_12 = live.at(t::COPY_12_BYTES).ok_or("the 12-byte copy is not checked")?;
    let nothing = live.at(t::EMPTY_FUNCTION).ok_or("the empty finish is not checked")?;
    if unsafe { loaded(&id) } != 0 {
        if live.equip_now(p.ped, &id)? {
            return Ok(Equipped::Now);
        }
        let state = live.record_state(&id);
        keep_refused(id);
        return Err(format!("the game refused it now{state}; tried again for a few seconds"));
    }
    let ok = Closure { data: (&id as *const ClothingId).cast(), invoke: clothing_streamed as *const () as usize, manage: copy_12, finish: nothing };
    let failed =
        Closure { data: (&id as *const ClothingId).cast(), invoke: clothing_failed as *const () as usize, manage: copy_12, finish: nothing };
    let context = [0u64; 2];
    let mut out = ClothingId::default();
    unsafe { stream(&mut out, &id, 6, &context, &ok, &failed) };
    if out.0[0] == 0 {
        return Err("the game could not queue its asset".to_owned());
    }
    Ok(Equipped::Streaming)
}

/// The streaming's call once a piece's asset is in memory: it goes on the player.
extern "system" fn clothing_streamed(id: *const ClothingId) {
    let _ = std::panic::catch_unwind(|| {
        if id.is_null() {
            return;
        }
        // SAFETY: the 12-byte capture the streaming copied from ours.
        let id = unsafe { id.read_unaligned() };
        {
            let mut d = dropped();
            if let Some(i) = d.iter().position(|&h| h == id.0[0]) {
                d.remove(i);
                tracing::info!("trainer: clothing {:08x} streamed; not wanted any more (its look was taken off): not put on", id.0[0]);
                return;
            }
        }
        let Some(mut live) = from_armed() else { return };
        let Some(p) = live.player() else { return };
        match live.equip_now(p.ped, &id) {
            Ok(true) => tracing::info!("trainer: clothing {:08x} streamed and put on", id.0[0]),
            Ok(false) => {
                tracing::info!("trainer: clothing {:08x} streamed; the game refused it now{}; tried again for a few seconds", id.0[0], live.record_state(&id));
                keep_refused(id);
            }
            Err(e) => tracing::info!("trainer: clothing {:08x} streamed; not put on: {e}", id.0[0]),
        }
    });
}

extern "system" fn clothing_failed(id: *const ClothingId) {
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: as above.
        let hash = if id.is_null() { 0 } else { unsafe { id.read_unaligned() }.0[0] };
        tracing::info!("trainer: clothing {hash:08x}: its asset could not be streamed");
    });
}

/// A model's outfit table at `table` ([`t::MODEL_OUTFIT_TABLE`]): each
/// entry's hash and whether it is in use, in its order.
fn read_outfit_table(table: usize) -> Result<Vec<(u32, bool)>, String> {
    let count = peek(table + t::OUTFIT_TABLE_COUNT, 4).ok_or("the outfit table cannot be read")? as usize;
    if count == 0 || count > t::OUTFIT_TABLE_MOST {
        return Err(format!("the outfit table says {count} entries (1 to {} are read)", t::OUTFIT_TABLE_MOST));
    }
    let entries = peek_ptr(table + t::OUTFIT_TABLE_ENTRIES).ok_or("the outfit table has no entries")?;
    let bytes = peek_bytes(entries, count * t::OUTFIT_ENTRY_SIZE).ok_or("the outfit table's entries cannot be read")?;
    Ok(bytes
        .chunks_exact(t::OUTFIT_ENTRY_SIZE)
        .map(|e| (u32::from_le_bytes([e[0], e[1], e[2], e[3]]), e[t::OUTFIT_ENTRY_ENABLED] != 0))
        .collect())
}

/// The models the look probe reads: the two looks', Lucia's and Jason's.
const PROBE_MODELS: [&str; 4] = ["cs_mandy", "cs_monalisa", "player_story000_00", "player_story000_01"];
/// Hashes the research found beside Mandy's model in the game's state
/// (guessed to be her outfits; the tables say).
const MANDY_STATE_HASHES: [u32; 3] = [0x18BB_2550, 0x73E8_3886, 0x57DD_FFC2];
/// The most ids the probe streams.
const PROBE_STREAM_MOST: usize = 12;

/// An id's words, for the log.
fn id_text(id: &ClothingId) -> String {
    format!("[{:08x} {:08x} {:08x}]", id.0[0], id.0[1], id.0[2])
}

/// The probe's look at the outfit route (`super::probe`, steps L0-L2): the
/// player is not changed; each call said before it is made and with what
/// it gave.
fn look_probe(live: &Live, what: LookProbe, say: &mut dyn FnMut(String)) {
    use palmline_game::models::model_hash;
    match what {
        LookProbe::Models => {
            for name in PROBE_MODELS {
                let model = model_hash(name);
                say(format!("call model lookup ({name}, {model:#018x})"));
                let Some((info, index)) = live.model_info(model) else {
                    say("the model lookup is not checked: not called".to_owned());
                    return;
                };
                say(format!("model lookup gave info {info:#x}, index {index:#x}"));
                if info != 0 {
                    let kind = peek(info + t::MODEL_INFO_TYPE, 1).map(|b| b as u8 & t::MODEL_TYPE_MASK);
                    let hash = peek(info + t::MODEL_INFO_HASH, 8);
                    let key = peek(info + t::MODEL_INFO_OUTFIT_KEY, 4);
                    let set = peek(info + t::MODEL_INFO_CLOTHING_SET, 4);
                    say(format!(
                        "{name}: type {kind:?} (a ped's is {}), hash {}, outfit key +0x21c {}, clothing set +0x264 {}",
                        t::MODEL_TYPE_PED,
                        hash.map_or("unread".to_owned(), |h| format!("{h:#018x}")),
                        key.map_or("unread".to_owned(), |k| format!("{k:08x}")),
                        set.map_or("unread".to_owned(), |k| format!("{k:08x}"))
                    ));
                }
                say(format!("call ped clothing bucket ({name})"));
                say(format!("ped clothing bucket gave {:?}", live.bucket_of(model)));
            }
        }
        LookProbe::Tables => {
            for name in PROBE_MODELS {
                let model = model_hash(name);
                say(format!("call model outfit table ({name}, {model:#018x})"));
                let table = match live.outfit_table(model) {
                    Ok(at) => at,
                    Err(why) => {
                        say(format!("not called: {why}"));
                        return;
                    }
                };
                say(format!("model outfit table gave {table:#x}"));
                if table == 0 {
                    continue;
                }
                let head = peek_bytes(table, 0x18).map(|b| b.chunks_exact(4).map(|w| format!("{:08x}", u32::from_le_bytes([w[0], w[1], w[2], w[3]]))).collect::<Vec<_>>().join(" "));
                say(format!("{name}: table head (6 words) {}", head.unwrap_or_else(|| "unread".to_owned())));
                let count = peek(table + t::OUTFIT_TABLE_COUNT, 4).unwrap_or(0) as usize;
                let entries = peek_ptr(table + t::OUTFIT_TABLE_ENTRIES);
                say(format!("{name}: {count} entries at {entries:x?}"));
                let Some(entries) = entries.filter(|_| count > 0 && count <= t::OUTFIT_TABLE_MOST) else { continue };
                let mut hashes = Vec::new();
                for i in 0..count {
                    let Some(e) = peek_bytes(entries + i * t::OUTFIT_ENTRY_SIZE, t::OUTFIT_ENTRY_SIZE) else {
                        say(format!("{name}: entry {i} cannot be read"));
                        break;
                    };
                    let words: Vec<String> = e.chunks_exact(4).map(|w| format!("{:08x}", u32::from_le_bytes([w[0], w[1], w[2], w[3]]))).collect();
                    let hash = u32::from_le_bytes([e[0], e[1], e[2], e[3]]);
                    hashes.push(hash);
                    say(format!("{name}: entry {i}: hash {hash:08x}, in use {} | {}", e[t::OUTFIT_ENTRY_ENABLED], words.join(" ")));
                }
                if name == "cs_mandy" {
                    for h in MANDY_STATE_HASHES {
                        say(format!("state hash {h:08x}: {}", if hashes.contains(&h) { "in Mandy's table" } else { "NOT in Mandy's table" }));
                    }
                }
            }
        }
        LookProbe::Ids { stream } => look_probe_ids(live, stream, say),
    }
}

/// L2: Mandy's ids made (each table entry and the research's state hashes),
/// whether each is in memory, its record, and (`stream`) the ones that are
/// not asked for, with callbacks that only say they came. Nothing is put on.
fn look_probe_ids(live: &Live, stream: bool, say: &mut dyn FnMut(String)) {
    use palmline_game::models::model_hash;
    type Loaded = unsafe extern "system" fn(*const ClothingId) -> u8;
    type Stream = unsafe extern "system" fn(*mut ClothingId, *const ClothingId, u32, *const [u64; 2], *const Closure, *const Closure);
    let mandy = model_hash("cs_mandy");
    let key = live.model_info(mandy).filter(|&(info, _)| info != 0).and_then(|(info, _)| peek(info + t::MODEL_INFO_OUTFIT_KEY, 4));
    let table = live.outfit_table(mandy).ok().filter(|&at| at != 0).and_then(|at| read_outfit_table(at).ok()).unwrap_or_default();
    let mut hashes: Vec<u32> = table.into_iter().map(|(h, _)| h).collect();
    for h in MANDY_STATE_HASHES {
        if !hashes.contains(&h) {
            hashes.push(h);
        }
    }
    say(format!("{} hashes; Mandy's outfit key {}", hashes.len(), key.map_or("unread".to_owned(), |k| format!("{k:08x}"))));
    // SAFETY (each `f`): checked functions with their ReVictory signatures.
    let loaded: Option<Loaded> = unsafe { live.f(t::CLOTHING_IS_LOADED) };
    let streamer: Option<Stream> = unsafe { live.f(t::CLOTHING_STREAM_ASYNC) };
    let (copy_12, nothing) = (live.at(t::COPY_12_BYTES), live.at(t::EMPTY_FUNCTION));
    let mut streamed = 0;
    for &h in &hashes {
        say(format!("call model outfit id (out, cs_mandy, {h:08x})"));
        let id = match live.model_outfit_id(mandy, h) {
            Ok(id) => id,
            Err(why) => {
                say(format!("not called: {why}"));
                return;
            }
        };
        let kind = id.0[2] & 0xFF;
        say(format!(
            "model outfit id gave {}: {}; [4] {} the model's key; [8] {kind:02x} (0x14 read: bucket 1, kind 4)",
            id_text(&id),
            if id.0[0] == 0 { "none" } else { "an id" },
            if key.is_some_and(|k| k as u32 == id.0[1]) { "is" } else { "is NOT" }
        ));
        if id.0[0] == 0 {
            continue;
        }
        let Some(loaded) = loaded else { continue };
        say(format!("call clothing is loaded {}", id_text(&id)));
        // SAFETY: an id the game's builder made.
        let is = unsafe { loaded(&id) } != 0;
        say(format!("clothing is loaded gave {is}{}", live.record_state(&id)));
        let (Some(f), Some(copy_12), Some(nothing)) = (streamer, copy_12, nothing) else { continue };
        if !stream || is || streamed >= PROBE_STREAM_MOST {
            continue;
        }
        streamed += 1;
        let ok = Closure { data: (&id as *const ClothingId).cast(), invoke: look_probe_streamed as *const () as usize, manage: copy_12, finish: nothing };
        let failed = Closure { data: (&id as *const ClothingId).cast(), invoke: look_probe_failed as *const () as usize, manage: copy_12, finish: nothing };
        let context = [0u64; 2];
        let mut out = ClothingId::default();
        say(format!("call clothing stream async {} (its callbacks only say it came; nothing is put on)", id_text(&id)));
        // SAFETY: as the equip's streaming: the id, 6, a zero context, closures whose captures the game copies.
        unsafe { f(&mut out, &id, 6, &context, &ok, &failed) };
        say(format!("clothing stream async gave {}", id_text(&out)));
    }
    // Lucia's model with Mandy's first outfit: the builder's own check of the model.
    if let Some(&h) = hashes.first() {
        let lucia = model_hash("player_story000_00");
        say(format!("call model outfit id (out, player_story000_00, {h:08x}): Lucia's model with Mandy's outfit"));
        if let Ok(id) = live.model_outfit_id(lucia, h) {
            say(format!("model outfit id gave {}: {}", id_text(&id), if id.0[0] == 0 { "none (the builder checks the model)" } else { "an id" }));
        }
    }
}

/// The look probe's streaming callback: it says the outfit came, nothing more.
extern "system" fn look_probe_streamed(id: *const ClothingId) {
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: the 12-byte capture the streaming copied from ours.
        let id = if id.is_null() { ClothingId::default() } else { unsafe { id.read_unaligned() } };
        let record = from_armed().map(|live| live.record_state(&id)).unwrap_or_default();
        tracing::info!("trainer probe: look: {} streamed (not put on){record}", id_text(&id));
    });
}

extern "system" fn look_probe_failed(id: *const ClothingId) {
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: as above.
        let id = if id.is_null() { ClothingId::default() } else { unsafe { id.read_unaligned() } };
        tracing::info!("trainer probe: look: {} could not be streamed", id_text(&id));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_is_a_unit_vector_in_the_plane() {
        assert_eq!(forward(3.0, 4.0), (0.6, 0.8));
        assert_eq!(forward(0.0, 0.0), (0.0, 1.0));
        assert_eq!(forward(f32::NAN, 1.0), (0.0, 1.0));
    }

    #[test]
    fn a_vehicle_stands_on_the_ground_near_the_player_else_at_the_players_height() {
        assert!((stand_height(10.0, Some(-0.5), 11.0) - 10.62).abs() < 1e-4);
        assert!((stand_height(10.0, None, 11.0) - 10.87).abs() < 1e-4, "an unknown bottom is 0.75 down");
        assert!((stand_height(10.0, Some(-9.0), 11.0) - 10.87).abs() < 1e-4, "a bottom out of range is unknown");
        assert!((stand_height(-200.0, Some(-0.5), 11.0) - 11.75).abs() < 1e-4, "no ground near: the player's height");
        assert!((stand_height(f32::NAN, Some(-0.5), 11.0) - 11.75).abs() < 1e-4);
    }

    #[test]
    fn the_shapes_are_the_games() {
        assert_eq!(std::mem::size_of::<ClothingId>(), 12);
        assert_eq!(std::mem::size_of::<Closure>(), 32);
        assert_eq!(std::mem::size_of::<SpawnDescription>(), 0x740);
        assert_eq!(std::mem::align_of::<SpawnDescription>(), 16);
    }

    #[cfg(windows)]
    #[test]
    fn a_models_outfit_table_is_read_with_its_count_bounded() {
        let mut entries = [0u8; 3 * t::OUTFIT_ENTRY_SIZE];
        for (i, (hash, on)) in [(0x18BB_2550u32, 1u8), (0x73E8_3886, 0), (0x57DD_FFC2, 1)].into_iter().enumerate() {
            let e = &mut entries[i * t::OUTFIT_ENTRY_SIZE..(i + 1) * t::OUTFIT_ENTRY_SIZE];
            e[..4].copy_from_slice(&hash.to_le_bytes());
            e[t::OUTFIT_ENTRY_ENABLED] = on;
        }
        let mut table = [0u8; 0x10];
        table[t::OUTFIT_TABLE_COUNT..t::OUTFIT_TABLE_COUNT + 4].copy_from_slice(&3u32.to_le_bytes());
        table[t::OUTFIT_TABLE_ENTRIES..t::OUTFIT_TABLE_ENTRIES + 8].copy_from_slice(&(entries.as_ptr() as usize as u64).to_le_bytes());
        let at = table.as_ptr() as usize;
        assert_eq!(read_outfit_table(at), Ok(vec![(0x18BB_2550, true), (0x73E8_3886, false), (0x57DD_FFC2, true)]));
        table[t::OUTFIT_TABLE_COUNT..t::OUTFIT_TABLE_COUNT + 4].copy_from_slice(&5000u32.to_le_bytes());
        assert!(read_outfit_table(table.as_ptr() as usize).unwrap_err().contains("5000"));
        table[t::OUTFIT_TABLE_COUNT..t::OUTFIT_TABLE_COUNT + 4].copy_from_slice(&0u32.to_le_bytes());
        assert!(read_outfit_table(table.as_ptr() as usize).is_err());
        assert_eq!(id_text(&ClothingId([0x18BB_2550, 0xD7C0_CDFF, 0xFF03_0014])), "[18bb2550 d7c0cdff ff030014]");
    }

    #[cfg(windows)]
    #[test]
    fn the_worn_set_is_read_as_the_games_search_walks_it() {
        // A worn set of 4 items in two chunks and 1 outfit, in our own memory.
        let records: Vec<[u8; 0x60]> = (0..4u32)
            .map(|i| {
                let mut r = [0u8; 0x60];
                r[t::WORN_ITEM_HASH..t::WORN_ITEM_HASH + 4].copy_from_slice(&(0xA0 + i).to_le_bytes());
                r
            })
            .collect();
        let entry = |r: &[u8; 0x60]| {
            let mut e = [0u8; t::WORN_ITEM_ENTRY];
            e[..8].copy_from_slice(&(r.as_ptr() as usize as u64).to_le_bytes());
            e
        };
        let chunk0: Vec<u8> = records[..3].iter().flat_map(entry).collect();
        let chunk1: Vec<u8> = records[3..].iter().flat_map(entry).chain([0u8; 2 * t::WORN_ITEM_ENTRY]).collect();
        let outfit = 0xBEEF_u32.to_le_bytes();
        let outfits = [outfit.as_ptr() as usize as u64];
        let mut set = vec![0u8; 0x210];
        set[t::WORN_ITEM_COUNT..t::WORN_ITEM_COUNT + 4].copy_from_slice(&4u32.to_le_bytes());
        set[t::WORN_ITEM_CHUNKS..t::WORN_ITEM_CHUNKS + 8].copy_from_slice(&(chunk0.as_ptr() as usize as u64).to_le_bytes());
        set[t::WORN_ITEM_CHUNKS + 8..t::WORN_ITEM_CHUNKS + 16].copy_from_slice(&(chunk1.as_ptr() as usize as u64).to_le_bytes());
        set[t::WORN_OUTFIT_COUNT..t::WORN_OUTFIT_COUNT + 4].copy_from_slice(&1u32.to_le_bytes());
        set[t::WORN_OUTFITS..t::WORN_OUTFITS + 8].copy_from_slice(&(outfits.as_ptr() as usize as u64).to_le_bytes());
        let worn = read_worn(set.as_ptr() as usize).expect("readable");
        assert_eq!(worn.items, [0xA0, 0xA1, 0xA2, 0xA3]);
        assert_eq!(worn.outfits, [0xBEEF]);
        // A count past the set's chunks is no reading.
        set[t::WORN_ITEM_COUNT..t::WORN_ITEM_COUNT + 4].copy_from_slice(&500u32.to_le_bytes());
        assert_eq!(read_worn(set.as_ptr() as usize), None);
        // A null chunk is no reading either.
        set[t::WORN_ITEM_COUNT..t::WORN_ITEM_COUNT + 4].copy_from_slice(&4u32.to_le_bytes());
        set[t::WORN_ITEM_CHUNKS + 8..t::WORN_ITEM_CHUNKS + 16].copy_from_slice(&0u64.to_le_bytes());
        assert_eq!(read_worn(set.as_ptr() as usize), None);
        assert_eq!(peek(0, 8), None);
    }
}
