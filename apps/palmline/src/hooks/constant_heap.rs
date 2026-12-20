//! The title's heap of per-drawable shader constants: a bitmap allocator
//! (title+0xF9F00) over 18 MiB of 16-byte units that every shader of a
//! drawable takes its constant buffers from.
//!
//! When no run of free units is left the title's code does not fail: it
//! marks the whole heap used, hands out the 16 bytes before the heap as the
//! block, and no caller checks. A far camera with a narrow field of view
//! can empty the heap; a run then ends in freezes of seconds and a trap at
//! +0x3E42D40 or a device loss.
//!
//! [`constant_heap`] makes the two places where the allocator finds no room
//! (+0xFA018, and +0xF9FE9 where every word of the bitmap is zero, which
//! went on to read past the bitmap) ask an overflow of ours, and the
//! title's free (+0x4FB0330) send every block outside its heap to the
//! overflow too. The heap and all the title does while it has room are
//! untouched.
//!
//! Where the overflow lies matters: the card reads a block as a 32-bit
//! offset into one buffer the title makes at its start over its graphics
//! regions (region 3 and two arenas, +0x1E86440), as wide as the one
//! reservation it makes for them, and the graphics side feeds that buffer
//! as one card buffer only while the runtime's views show every byte of it.
//! So the overflow is a [`TAIL`] behind the last arena that the title
//! reserves, pages and maps itself, with the arena: the call that makes the
//! regions is passed a last arena `TAIL` bytes larger ([`ARGUMENT`], the
//! size it takes from the stack), while the title's own record of the
//! arena's size ([`RECORD`], from `xmm6`) keeps the configured one. Nothing
//! the title lays out moves, its layout never reaches the tail, and the
//! buffer and its views span the tail from the start. The tail costs its
//! bytes of memory and of the card's from the start. The overflow hands
//! the tail out 4 MiB at a time; with it spent a block is the title's own
//! answer again, said in the log.
//!
//! (A first form made the reservation larger at its sum and mapped the tail
//! itself, a chunk at a time when one was asked for. The buffer then
//! spanned address space no view showed, the graphics heap was no longer
//! fed as one card buffer, every buffer in it got a copy of its own, and a
//! house run fell from 40 to 10 fps.)
//!
//! [`watch_free`] says in the log how near the heap comes to full, whether
//! or not the overflow is placed: its free units each time they fall under
//! another half of what was left (1/2, 1/4, 1/8 ... of the heap), and every
//! block the overflow gives at the 1st, 2nd, 4th, 8th... time.
//!
//! On by default; `PALMLINE_CONSTANT_HEAP_GUARD=0` leaves the title's code
//! and its reservation as they are (the log stays).

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::hooks::RETAIL_BUILD;

const SWITCH: &str = "PALMLINE_CONSTANT_HEAP_GUARD";

/// Code of the title compared before anything is written: its offset in
/// the image and its bytes.
struct Site {
    what: &'static str,
    at: usize,
    bytes: &'static [u8],
}

/// The allocator after its second pass over the bitmap found no run: `mov
/// r8d, -1; mov r14d, r15d`, falling into the claim of a run. rcx is where
/// the block goes, rdx the units asked; seven pushes and no other frame.
const NO_RUN: Site = Site {
    what: "the constant heap's allocator finding no run",
    at: 0xF_A018,
    bytes: &[0x41, 0xB8, 0xFF, 0xFF, 0xFF, 0xFF, 0x45, 0x89, 0xFE],
};

/// The allocator finding every word of the bitmap zero: `mov r14d, -1; jmp
/// +0x14`, which goes on to read far outside the bitmap.
const ALL_USED: Site = Site {
    what: "the constant heap's allocator finding no free unit",
    at: 0xF_9FE9,
    bytes: &[0x41, 0xBE, 0xFF, 0xFF, 0xFF, 0xFF, 0xEB, 0x14],
};

/// `jmp` from [`ALL_USED`] to [`NO_RUN`], the rest never run.
const TO_NO_RUN: [u8; 8] = [0xEB, 0x2D, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC];

/// The allocator's end: `mov [rcx], rax; mov qword [rcx+8], 0`, then its
/// pops and `ret`. rax is the block. Only compared: the overflow's stub
/// goes on here.
const GIVEN: Site = Site {
    what: "the constant heap's allocator handing a block out",
    at: 0xF_A09A,
    bytes: &[0x48, 0x89, 0x01, 0x48, 0xC7, 0x41, 0x08, 0x00, 0x00, 0x00, 0x00],
};

/// The free's first instruction, `lea rax, [rdx+r8-1]`: rcx is the block,
/// rdx its bytes, r8 16. Nothing else sets the bitmap's bits.
const FREE: Site = Site { what: "the constant heap's free", at: 0x4FB_0330, bytes: &[0x4A, 0x8D, 0x44, 0x02, 0xFF] };

/// Where the title passes its arenas' sizes to the call that makes its
/// graphics regions (+0x1E86440): `vmovq r9, xmm6` (the first arena's),
/// then from [`LAST_SIZE_FROM`] `vpextrq [rsp+20h], xmm6, 1` (the last
/// arena's, the fifth argument, on the stack), `mov rbx, r15; imul rbx,
/// r14; mov r8, rbx` and the call.
const ARGUMENT: Site = Site {
    what: "the title's passing of its last arena's size to the reservation",
    at: 0x5C5_FFAA,
    bytes: &[
        0xC4, 0xC1, 0xF9, 0x7E, 0xF1, 0xC4, 0xE3, 0xF9, 0x16, 0x74, 0x24, 0x20, 0x01, 0x4C, 0x89, 0xFB, 0x49, 0x0F, 0xAF, 0xDE, 0x49, 0x89,
        0xD8, 0xE8, 0x7A, 0x64, 0x22, 0xFC,
    ],
};
/// Where in [`ARGUMENT`] the last arena's size is stored, and the bytes of
/// that store, which the stub's call covers.
const LAST_SIZE_FROM: usize = 5;
const LAST_SIZE: usize = 8;

/// The title's record of its arenas' sizes after the call: `vmovdqu
/// [rip+..], xmm6` into [`SIZES`]`[1..]`, from `xmm6`, which the stub
/// leaves as it was: the record keeps the configured sizes.
const RECORD: Site = Site {
    what: "the title's record of its arenas' sizes",
    at: 0x5C5_FFDF,
    bytes: &[0xC5, 0xFA, 0x7F, 0x35, 0x89, 0xF1, 0x97, 0x01],
};

/// In +0x1E86440, from the sum of the five sizes (the last arena's from
/// the stack, `add rsi, [rbp+80h]`) to the call that reserves one
/// placeholder for them. Only compared: with the larger argument the sum,
/// the placeholder and the buffer the card reads constants through span
/// the tail by themselves.
const RESERVE: Site = Site {
    what: "the size of the title's reservation for its graphics regions",
    at: 0x1E8_645F,
    bytes: &[
        0x4B, 0x8D, 0x34, 0x08, 0x4D, 0x89, 0xCD, 0x4D, 0x89, 0xC4, 0x49, 0x89, 0xCE, 0x48, 0x89, 0x55, 0x10, 0x48, 0x01, 0xFE, 0x48, 0x03,
        0xB5, 0x80, 0x00, 0x00, 0x00, 0x48, 0x83, 0xEC, 0x30, 0x41, 0xB9, 0x07, 0x00, 0x00, 0x00, 0x31, 0xC9, 0x48, 0x89, 0xF2, 0x41, 0xB8,
        0x00, 0x20, 0x04, 0x00, 0xC7, 0x44, 0x24, 0x20, 0x01, 0x00, 0x00, 0x00, 0x45, 0x31, 0xFF,
    ],
};

/// The reservation's part for the last arena: `mov rbx, [rbp+80h]` (its
/// size from the stack), its first byte, kind, heap and protection, and the
/// call of `XMemVirtualAlloc`; its pages are counted from `rbx` after, and
/// asked and mapped with the other regions'. Only compared: the larger
/// argument makes the title page and map the tail with the arena.
const LAST_PART: Site = Site {
    what: "the title's part of its reservation for the last arena",
    at: 0x1E8_664A,
    bytes: &[
        0x48, 0x8B, 0x9D, 0x80, 0x00, 0x00, 0x00, 0x48, 0x8B, 0x4D, 0x08, 0x41, 0xB9, 0x27, 0x00, 0x00, 0x00, 0x41, 0xB8, 0x00, 0x60, 0x40,
        0x20, 0xC7, 0x44, 0x24, 0x20, 0x04, 0x20, 0x00, 0x00, 0x48, 0x89, 0xDA, 0xE8, 0x4F, 0x96, 0x0B, 0x04,
    ],
};

/// The bytes the last arena is passed larger than the title makes it, the
/// overflow's tail: 32 MiB, near twice the heap. The reservation lies under
/// 4 GiB, which the card's driver and the title's descriptor heap share, so
/// the tail stays small; the buffer's width is a 32-bit count of bytes.
const TAIL: usize = 32 << 20;

/// The stub the call over the last arena's store reaches: the store as it
/// was, at the argument's place past the call's return address, then
/// [`TAIL`] added to it. `xmm6`, the title's record, is left as it was.
fn argument_code() -> Vec<u8> {
    // vpextrq [rsp+28h], xmm6, 1
    let mut code = vec![0xC4, 0xE3, 0xF9, 0x16, 0x74, 0x24, 0x28, 0x01];
    // add qword [rsp+28h], TAIL; ret
    code.extend([0x48, 0x81, 0x44, 0x24, 0x28]);
    code.extend((TAIL as u32).to_le_bytes());
    code.push(0xC3);
    code
}

/// The allocator's own globals: the heap's first byte with its size in
/// bytes after it, the bitmap (a set bit is a free unit), its length in
/// 32-bit words, the units, and the byte the title sets once it is made.
const HEAP: usize = 0x760_E158;
const BITMAP: usize = 0x760_E170;
const WORDS: usize = 0x760_E178;
const UNITS: usize = 0x760_E17C;
const MADE: usize = 0x760_E1E0;

/// The base the title takes a block's address from to hand the card a
/// 32-bit offset: region 3's first byte, where the buffer starts. Then the
/// last arena's first byte, and the sizes of region 3 and of the two
/// arenas (+0x5C5FF00 stores them after the reservation).
const CARD_BASE: usize = 0x75D_F140;
const LAST_ARENA: usize = 0x75D_F150;
const SIZES: [usize; 3] = [0x75D_F168, 0x75D_F170, 0x75D_F178];

/// More words than a heap under 2 GiB has: a count above it is not the
/// allocator's.
const MOST_WORDS: u32 = 1 << 22;

const UNIT: usize = 16;
/// What the overflow opens of the tail at a time.
const CHUNK: usize = 4 << 20;
/// The title's memory pages, on which its arenas lie.
const PAGE: usize = 64 << 10;

/// One piece of the overflow's memory: a bit for each unit of 16 bytes,
/// set while the unit is free, as in the title's own bitmap, since the
/// title may free a block in parts or several as one.
#[derive(Debug)]
struct Chunk {
    at: usize,
    units: usize,
    free: Vec<u64>,
    /// Where the last search ended: the next one starts here, as the
    /// title's does.
    next: usize,
}

impl Chunk {
    fn new(at: usize, bytes: usize) -> Self {
        let units = bytes / UNIT;
        let mut free = vec![u64::MAX; units.div_ceil(64)];
        if let (Some(last), rest @ 1..) = (free.last_mut(), units % 64) {
            *last = (1 << rest) - 1;
        }
        Self { at, units, free, next: 0 }
    }

    fn is_free(&self, unit: usize) -> bool {
        self.free[unit / 64] >> (unit % 64) & 1 != 0
    }

    /// The first run of `need` free units at or after `from` and before `to`.
    fn run(&self, need: usize, from: usize, to: usize) -> Option<usize> {
        let (mut start, mut unit) = (from, from);
        while unit < to {
            if unit % 64 == 0 && unit == start && self.free[unit / 64] == 0 {
                unit += 64;
                start = unit;
            } else if self.is_free(unit) {
                unit += 1;
                if unit - start == need {
                    return Some(start);
                }
            } else {
                unit += 1;
                start = unit;
            }
        }
        None
    }

    fn give(&mut self, need: usize) -> Option<usize> {
        let first = self.run(need, self.next, self.units).or_else(|| self.run(need, 0, self.units.min(self.next + need)))?;
        for unit in first..first + need {
            self.free[unit / 64] &= !(1 << (unit % 64));
        }
        self.next = first + need;
        Some(self.at + first * UNIT)
    }

    fn holds(&self, at: usize) -> bool {
        (self.at..self.at + self.units * UNIT).contains(&at)
    }

    /// Frees `units` from `at`; how many of them were in use.
    fn take_back(&mut self, at: usize, units: usize) -> usize {
        let first = (at - self.at) / UNIT;
        let mut were_used = 0;
        for unit in first..(first + units).min(self.units) {
            were_used += usize::from(!self.is_free(unit));
            self.free[unit / 64] |= 1 << (unit % 64);
        }
        were_used
    }
}

/// Blocks given where the title's heap had no room.
#[derive(Debug, Default)]
struct Overflow {
    chunks: Vec<Chunk>,
    used: usize,
}

impl Overflow {
    /// A block of `units`, from `more` (a chunk's address and bytes) when
    /// what is held has no run for it.
    fn give(&mut self, units: usize, more: impl FnOnce() -> Option<(usize, usize)>) -> Option<usize> {
        if units == 0 {
            return None;
        }
        let at = match self.chunks.iter_mut().rev().find_map(|chunk| chunk.give(units)) {
            Some(at) => at,
            None => {
                let (at, bytes) = more()?;
                let mut chunk = Chunk::new(at, bytes);
                let at = chunk.give(units)?;
                self.chunks.push(chunk);
                at
            }
        };
        self.used += units * UNIT;
        Some(at)
    }

    /// Takes `units` from `at` back; false for an address no chunk holds.
    fn take_back(&mut self, at: usize, units: usize) -> bool {
        let Some(chunk) = self.chunks.iter_mut().find(|chunk| chunk.holds(at)) else {
            return false;
        };
        self.used -= chunk.take_back(at, units) * UNIT;
        true
    }

    fn held(&self) -> usize {
        self.chunks.iter().map(|chunk| chunk.units * UNIT).sum()
    }
}

static BASE: AtomicUsize = AtomicUsize::new(0);
static OVERFLOW: Mutex<Overflow> = Mutex::new(Overflow { chunks: Vec::new(), used: 0 });
static OVERFLOW_USED: AtomicU64 = AtomicU64::new(0);
static OVERFLOW_MOST: AtomicU64 = AtomicU64::new(0);
static GIVEN_TIMES: AtomicU32 = AtomicU32::new(0);
static SPENT_TIMES: AtomicU32 = AtomicU32::new(0);
static STRANGERS: AtomicU32 = AtomicU32::new(0);

fn overflow() -> std::sync::MutexGuard<'static, Overflow> {
    OVERFLOW.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether the title can hand the card `len` bytes at `at` as a 32-bit
/// offset from `card_base`.
fn in_reach(card_base: usize, at: usize, len: usize) -> bool {
    at >= card_base && at - card_base + len <= 1 << 32
}

/// Where the tail starts, from the title's own record of its regions: the
/// last arena's end, which is also the end of the three sizes counted from
/// the buffer's start. `None` while they do not say the same.
fn tail_start(card_base: usize, last_arena: usize, sizes: [usize; 3]) -> Option<usize> {
    let end = last_arena.checked_add(sizes[2])?;
    (card_base != 0 && card_base.checked_add(sizes.iter().sum())? == end && end.is_multiple_of(PAGE)).then_some(end)
}

/// Whether every byte of `[at, at + len)` is committed memory now: the
/// tail, which the title paged and mapped with its last arena.
#[cfg(windows)]
fn committed(at: usize, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, VirtualQuery};
    let Some(end) = at.checked_add(len) else { return false };
    let mut p = at;
    while p < end {
        // SAFETY: plain data, filled by the call.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a query of this process's address space, any address.
        let got = unsafe { VirtualQuery(p as *const c_void, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
        if got == 0 || info.State != MEM_COMMIT || info.RegionSize == 0 {
            return false;
        }
        p = (info.BaseAddress as usize).saturating_add(info.RegionSize);
    }
    true
}

#[cfg(not(windows))]
fn committed(_at: usize, _len: usize) -> bool {
    false
}

/// The next chunk of the tail, `taken` bytes of it already held: its place
/// behind the last arena, which the title mapped with the arena.
fn chunk(base: usize, taken: usize) -> Option<(usize, usize)> {
    let word = |at: usize| {
        // SAFETY: a global of the title's image, written at its start.
        unsafe { ((base + at) as *const usize).read_volatile() }
    };
    let card_base = word(CARD_BASE);
    let Some(start) = tail_start(card_base, word(LAST_ARENA), SIZES.map(word)) else {
        tracing::error!("constant heap: the title's regions are not where the overflow's tail was reserved after");
        return None;
    };
    // The title makes its regions once: an overflow whose chunks lie after
    // other regions than these holds addresses that are no longer the tail's.
    static TAIL_AT: AtomicUsize = AtomicUsize::new(0);
    if let Err(first) = TAIL_AT.compare_exchange(0, start, Ordering::AcqRel, Ordering::Acquire)
        && first != start
    {
        tracing::error!("constant heap: the title made its graphics regions again ({start:#x}, the tail was after {first:#x})");
        return None;
    }
    let at = start + taken;
    if taken + CHUNK > TAIL || !in_reach(card_base, at, CHUNK) {
        return None;
    }
    // The tail is the title's: reserved, paged and mapped with its last
    // arena at its start. Memory that is not there is no tail of ours.
    if !committed(at, CHUNK) {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::error!("constant heap: no mapped tail behind the title's last graphics arena at {at:#x}; the overflow gives nothing"));
        return None;
    }
    tracing::info!(open_mb = (taken + CHUNK) >> 20, tail_mb = TAIL >> 20, "constant heap: the overflow opens 4 MiB more of its tail");
    Some((at, CHUNK))
}

/// Called by the title's allocator where it found no room: the block's
/// address. With the overflow spent, the title's own answer (the 16 bytes
/// before the heap).
extern "system" fn give(units: u64) -> u64 {
    let base = BASE.load(Ordering::Acquire);
    let mut overflow = overflow();
    let taken = overflow.held();
    let Some(at) = overflow.give(units as usize, || chunk(base, taken)) else {
        let times = SPENT_TIMES.fetch_add(1, Ordering::Relaxed).saturating_add(1);
        if times.is_power_of_two() {
            tracing::error!(
                units,
                times,
                held_mb = overflow.held() >> 20,
                "constant heap: the title's heap is full and the overflow has no more room; the title's own answer \
                 is given (said at the 1st, 2nd, 4th... time)"
            );
        }
        // SAFETY: the heap's first byte, a global of the title's image.
        return (unsafe { ((base + HEAP) as *const u64).read_volatile() }).wrapping_sub(UNIT as u64);
    };
    let used = overflow.used as u64;
    let held = overflow.held();
    drop(overflow);
    OVERFLOW_USED.store(used, Ordering::Relaxed);
    OVERFLOW_MOST.fetch_max(used, Ordering::Relaxed);
    let times = GIVEN_TIMES.fetch_add(1, Ordering::Relaxed).saturating_add(1);
    if times.is_power_of_two() {
        let free = free().map_or(0, |f| f.free);
        tracing::warn!(
            units,
            times,
            free_units = free,
            overflow_used_kb = used >> 10,
            overflow_held_mb = held >> 20,
            "constant heap: the title's heap had no room, a block was given from the overflow (said at the 1st, 2nd, 4th... time)"
        );
    }
    at as u64
}

/// Called by the title's free for a block outside its heap.
extern "system" fn take_back(at: u64, bytes: u64) {
    let mut overflow = overflow();
    if overflow.take_back(at as usize, (bytes as usize).div_ceil(UNIT)) {
        OVERFLOW_USED.store(overflow.used as u64, Ordering::Relaxed);
    } else {
        drop(overflow);
        let times = STRANGERS.fetch_add(1, Ordering::Relaxed).saturating_add(1);
        if times.is_power_of_two() {
            tracing::error!(
                times,
                "constant heap: the title frees a block at {at:#x} ({bytes} bytes) that is neither its heap's nor the \
                 overflow's; left alone (said at the 1st, 2nd, 4th... time)"
            );
        }
    }
}

/// `jmp qword [rip]` to `to`.
fn absolute_jump(to: usize) -> [u8; 14] {
    let mut code = [0xFF, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    code[6..].copy_from_slice(&(to as u64).to_le_bytes());
    code
}

/// From [`NO_RUN`]: the units (rdx) go to `give`, the block to the
/// allocator's end (`given`) with rcx kept. The allocator's seven pushes
/// left the stack on 16 bytes, so the saved rcx and 0x28 keep it so.
fn give_stub(give: usize, given: usize) -> Vec<u8> {
    // push rcx; sub rsp, 0x28; mov rcx, rdx; mov rax, give
    let mut code = vec![0x51, 0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0xD1, 0x48, 0xB8];
    code.extend((give as u64).to_le_bytes());
    // call rax; add rsp, 0x28; pop rcx
    code.extend([0xFF, 0xD0, 0x48, 0x83, 0xC4, 0x28, 0x59]);
    code.extend(absolute_jump(given));
    code
}

/// From [`FREE`]: a block inside the heap (`block - [heap] < [heap+8]`,
/// unsigned) goes on in the title's free (`free_on`); any other goes to
/// `take_back`, and the free returns. r10 is free to use: the free writes it
/// before reading it.
fn free_stub(heap: usize, take_back: usize, free_on: usize) -> Vec<u8> {
    // mov r10, heap; mov rax, rcx; sub rax, [r10]; cmp rax, [r10+8]
    let mut code = vec![0x49, 0xBA];
    code.extend((heap as u64).to_le_bytes());
    code.extend([0x48, 0x89, 0xC8, 0x49, 0x2B, 0x02, 0x49, 0x3B, 0x42, 0x08]);
    let inside: Vec<u8> = FREE.bytes.iter().copied().chain(absolute_jump(free_on)).collect();
    // jae <outside>
    code.extend([0x73, inside.len() as u8]);
    code.extend(inside);
    // sub rsp, 0x28; mov rax, take_back; call rax; add rsp, 0x28; ret
    code.extend([0x48, 0x83, 0xEC, 0x28, 0x48, 0xB8]);
    code.extend((take_back as u64).to_le_bytes());
    code.extend([0xFF, 0xD0, 0x48, 0x83, 0xC4, 0x28, 0xC3]);
    code
}

/// The sites, compared with the image at `base` (`image_size` bytes).
fn all_match(base: usize, image_size: usize) -> Result<(), String> {
    for site in [&ARGUMENT, &RECORD, &RESERVE, &LAST_PART, &NO_RUN, &ALL_USED, &GIVEN, &FREE] {
        let inside = site.at + site.bytes.len() <= image_size;
        // SAFETY: inside the mapped image (checked first), read only.
        if !inside || unsafe { std::slice::from_raw_parts((base + site.at) as *const u8, site.bytes.len()) } != site.bytes {
            return Err(format!("{} at title+{:#x} is not the expected code", site.what, site.at));
        }
    }
    Ok(())
}

/// # Safety
/// The image is the retail build's, mapped at `base` and compared
/// ([`all_match`]); no title code runs yet.
unsafe fn place(base: usize) -> Result<(), String> {
    let refused = |site: &Site, e: palmline_loader::DetourError| format!("{} at title+{:#x}: {e}", site.what, site.at);
    // The free first: no block of the overflow exists before the allocator
    // can give one. Each step leaves the title whole if the next fails: the
    // free's stub only sends blocks outside the heap to the overflow, and
    // the larger last arena alone changes nothing but the memory behind it.
    let free = free_stub(base + HEAP, take_back as *const () as usize, base + FREE.at + FREE.bytes.len());
    let store = &ARGUMENT.bytes[LAST_SIZE_FROM..LAST_SIZE_FROM + LAST_SIZE];
    // SAFETY: the caller's word; whole instructions entered only at their first.
    unsafe {
        palmline_loader::jump_stub(base + FREE.at, FREE.bytes, &free).map_err(|e| refused(&FREE, e))?;
        palmline_loader::call_stub(base + ARGUMENT.at + LAST_SIZE_FROM, store, &argument_code()).map_err(|e| refused(&ARGUMENT, e))?;
        let to_give = give_stub(give as *const () as usize, base + GIVEN.at);
        palmline_loader::jump_stub(base + NO_RUN.at, NO_RUN.bytes, &to_give).map_err(|e| refused(&NO_RUN, e))?;
        palmline_loader::patch(base + ALL_USED.at, ALL_USED.bytes, &TO_NO_RUN).map_err(|e| refused(&ALL_USED, e))?;
    }
    Ok(())
}

/// The constant heap's overflow in the image at `base` (`image_size` bytes,
/// the build `blake3_hex`; see the module's notes), and its watch. Call
/// before the title runs.
pub fn constant_heap(blake3_hex: &str, base: usize, image_size: usize) {
    const WHAT: &str = "a request the title's constant heap has no room for is given from an overflow";
    if blake3_hex != RETAIL_BUILD {
        tracing::debug!("title fix: none for this build ({WHAT})");
        return;
    }
    BASE.store(base, Ordering::Release);
    watch_free();
    // On by default since house runs showed the graphics heap still fed
    // whole and the frame rate held (the first form's tail, address space
    // no view showed, had kept the heap from being fed as one card buffer,
    // 40 to 10 fps).
    if palmline_core::switch::asked(SWITCH) == Some(false) {
        tracing::info!("title fix: left out ({SWITCH}=0): {WHAT}");
        return;
    }
    if let Err(why) = all_match(base, image_size) {
        tracing::warn!("title fix: {WHAT}: left out ({why})");
        return;
    }
    // SAFETY: the retail build (its hash), mapped at `base`, its bytes
    // compared just above; no title code runs yet.
    match unsafe { place(base) } {
        Ok(()) => tracing::info!(
            tail_mb = TAIL >> 20,
            "title fix: {WHAT} behind the title's last graphics arena, mapped by the title with the arena (title+{:#x}; {SWITCH}=0 leaves it out)",
            NO_RUN.at
        ),
        Err(why) => tracing::warn!("title fix: {WHAT}: not placed ({why})"),
    }
}

/// The heap's free units now, and all it has, once the title has made it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Free {
    free: u32,
    units: u32,
}

fn free_in(bitmap: &[AtomicU32]) -> u32 {
    bitmap.iter().map(|word| word.load(Ordering::Relaxed).count_ones()).sum()
}

fn free() -> Option<Free> {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return None;
    }
    // SAFETY: the title's own globals, inside its image, which stays
    // mapped; the title writes them once, before it sets `MADE`.
    let (made, bitmap, words, units) = unsafe {
        (
            ((base + MADE) as *const u8).read_volatile(),
            ((base + BITMAP) as *const usize).read_volatile(),
            ((base + WORDS) as *const u32).read_volatile(),
            ((base + UNITS) as *const u32).read_volatile(),
        )
    };
    if made == 0 || bitmap == 0 || words == 0 || words > MOST_WORDS {
        return None;
    }
    // SAFETY: the bitmap is `words` 32-bit words of the title's memory,
    // made once and never given back; the title changes its bits with
    // locked instructions, which an atomic read sits beside.
    let bitmap = unsafe { std::slice::from_raw_parts(bitmap as *const AtomicU32, words as usize) };
    Some(Free { free: free_in(bitmap), units })
}

/// The next mark under `free` units of `units`, as a power of two the heap
/// is divided by (2: half free), from the last one said (`said`, 1 for
/// none yet): `Some` when the heap fell under a mark not said before.
fn fell_under(free: u32, units: u32, said: u32) -> Option<u32> {
    if units == 0 {
        return None;
    }
    let mut mark = said;
    while mark < 1 << 30 && u64::from(free) * u64::from(mark) * 2 < u64::from(units) {
        mark *= 2;
    }
    (mark > said).then_some(mark)
}

/// Starts the thread that looks at the heap's free units once a second and
/// says each new low: under half the heap, under a quarter, an eighth ...
fn watch_free() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new().name("palmline-constant-heap".into()).spawn(|| {
            let mut said = 1u32;
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                let Some(now) = free() else { continue };
                if let Some(mark) = fell_under(now.free, now.units, said) {
                    said = mark;
                    tracing::info!(
                        free = now.free,
                        units = now.units,
                        overflow_used_kb = OVERFLOW_USED.load(Ordering::Relaxed) >> 10,
                        overflow_most_kb = OVERFLOW_MOST.load(Ordering::Relaxed) >> 10,
                        "constant heap: under 1/{mark} of it free"
                    );
                }
            }
        });
        if let Err(why) = spawned {
            tracing::warn!(%why, "constant heap: the thread that watches it could not start");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHUNK_AT: usize = 0x1000_0000;

    #[test]
    fn the_overflow_gives_blocks_apart_and_takes_them_back_unit_by_unit() {
        let mut overflow = Overflow::default();
        let mut asked = 0;
        let mut more = || {
            asked += 1;
            Some((CHUNK_AT * asked, 4 * UNIT))
        };
        let a = overflow.give(2, &mut more).unwrap();
        let b = overflow.give(2, &mut more).unwrap();
        assert_eq!((a, b), (CHUNK_AT, CHUNK_AT + 2 * UNIT), "one after the other in the chunk");
        // The chunk is spent: three units come from a second one.
        assert_eq!(overflow.give(3, &mut more), Some(2 * CHUNK_AT));
        assert_eq!((overflow.held(), overflow.used), (8 * UNIT, 7 * UNIT));
        // The title frees as its own bitmap lets it: a part of one block, then two blocks' units as one.
        assert!(overflow.take_back(a + UNIT, 1));
        assert_eq!(overflow.used, 6 * UNIT);
        assert_eq!(overflow.give(1, &mut more), Some(2 * CHUNK_AT + 3 * UNIT), "the newest chunk's last unit first");
        assert_eq!(overflow.give(1, &mut more), Some(a + UNIT), "the freed unit, and not its used neighbours");
        assert!(overflow.take_back(a, 4));
        assert_eq!(overflow.give(4, &mut more), Some(a), "both blocks' room as one run");
        // A unit freed twice is counted once.
        assert!(overflow.take_back(2 * CHUNK_AT, 3));
        assert!(overflow.take_back(2 * CHUNK_AT, 3));
        assert_eq!(overflow.used, 5 * UNIT);
        drop(more);
        assert_eq!(asked, 2, "no chunk asked while one has room");
    }

    #[test]
    fn a_run_is_found_across_words_and_after_the_search_wraps() {
        let mut chunk = Chunk::new(CHUNK_AT, 200 * UNIT);
        assert_eq!(chunk.give(60), Some(CHUNK_AT));
        assert_eq!(chunk.give(10), Some(CHUNK_AT + 60 * UNIT), "over the end of the first word");
        assert_eq!(chunk.give(130), Some(CHUNK_AT + 70 * UNIT), "to the last unit, the tail of the last word");
        assert_eq!(chunk.give(1), None, "full");
        chunk.take_back(CHUNK_AT + 5 * UNIT, 20);
        assert_eq!(chunk.give(21), None, "no run that long");
        assert_eq!(chunk.give(20), Some(CHUNK_AT + 5 * UNIT), "found from the start after the end");
    }

    #[test]
    fn the_overflow_refuses_what_it_cannot_give_or_does_not_hold() {
        let mut overflow = Overflow::default();
        assert_eq!(overflow.give(4, || None), None, "no memory");
        assert_eq!(overflow.give(0, || Some((CHUNK_AT, 4 * UNIT))), None, "nothing asked");
        assert_eq!(overflow.give(8, || Some((CHUNK_AT, 4 * UNIT))), None, "a chunk smaller than the block");
        assert_eq!((overflow.used, overflow.held()), (0, 0));
        let at = overflow.give(4, || Some((CHUNK_AT, 4 * UNIT))).unwrap();
        for stranger in [CHUNK_AT - UNIT, CHUNK_AT + 4 * UNIT, 0] {
            assert!(!overflow.take_back(stranger, 1), "{stranger:#x} is no block of ours");
        }
        // A free that runs past the chunk's end frees only what the chunk holds.
        assert!(overflow.take_back(at + 2 * UNIT, 100));
        assert_eq!(overflow.used, 2 * UNIT);
    }

    #[test]
    fn a_block_is_in_reach_of_a_32_bit_offset_from_the_card_base() {
        const CARD: usize = 0x5b0_0000;
        let cases = [
            ("the base itself", CARD, 16, true),
            ("under the base", CARD - 16, 16, false),
            ("the last bytes in reach", CARD + (1usize << 32) - CHUNK, CHUNK, true),
            ("one byte past", CARD + (1usize << 32) - CHUNK + 1, CHUNK, false),
        ];
        for (name, at, len, want) in cases {
            assert_eq!(in_reach(CARD, at, len), want, "{name}");
        }
    }

    /// The stub over the last arena's store stores the same lane of `xmm6`
    /// at the argument's place past its own return address, adds the tail
    /// and returns; the title's record from `xmm6` stays the configured size.
    #[test]
    fn the_last_arena_is_passed_the_tail_larger_and_recorded_as_configured() {
        let store = &ARGUMENT.bytes[LAST_SIZE_FROM..LAST_SIZE_FROM + LAST_SIZE];
        assert_eq!(store, [0xC4, 0xE3, 0xF9, 0x16, 0x74, 0x24, 0x20, 0x01], "vpextrq [rsp+20h], xmm6, 1");
        let code = argument_code();
        assert_eq!(code[..8], [0xC4, 0xE3, 0xF9, 0x16, 0x74, 0x24, 0x28, 0x01], "the same store, 8 bytes further for the return address");
        assert_eq!(code[8..13], [0x48, 0x81, 0x44, 0x24, 0x28], "add qword [rsp+28h], imm32");
        assert_eq!(code[13..17], (TAIL as u32).to_le_bytes());
        assert_eq!(code.last(), Some(&0xC3));
        // A call stub's room, and the store is whole instructions of five bytes or more.
        assert!(code.len() <= 48 && store.len() >= 5);
        // The record stores xmm6 itself, which the stub only reads.
        assert_eq!(RECORD.bytes[..4], [0xC5, 0xFA, 0x7F, 0x35], "vmovdqu [rip+d], xmm6");
        // The reservation's part for the last arena and its sum read the stack argument.
        assert_eq!(LAST_PART.bytes[..7], [0x48, 0x8B, 0x9D, 0x80, 0x00, 0x00, 0x00], "mov rbx, [rbp+80h]");
        assert_eq!(RESERVE.bytes[20..27], [0x48, 0x03, 0xB5, 0x80, 0x00, 0x00, 0x00], "add rsi, [rbp+80h]");
        // The tail keeps the arena on the title's 64 KiB pages and opens in whole chunks.
        assert!(TAIL.is_multiple_of(PAGE) && TAIL.is_multiple_of(CHUNK));
    }

    /// The tail counts as there only where it is committed memory.
    #[cfg(windows)]
    #[test]
    fn only_committed_memory_is_a_tail() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        // SAFETY: a fresh reservation of ours, its first half committed.
        unsafe {
            let p = VirtualAlloc(std::ptr::null(), 2 * PAGE, MEM_RESERVE, PAGE_READWRITE) as usize;
            assert_ne!(p, 0);
            assert!(!VirtualAlloc(p as *const c_void, PAGE, MEM_COMMIT, PAGE_READWRITE).is_null());
            assert!(committed(p, PAGE));
            assert!(!committed(p, 2 * PAGE), "address space only behind it");
            assert!(!committed(p + PAGE, 16));
            VirtualFree(p as *mut c_void, 0, MEM_RELEASE);
        }
    }

    #[test]
    fn the_tail_starts_at_the_last_arenas_end_only_when_the_titles_sizes_agree() {
        const CARD: usize = 0x5b0_0000;
        let sizes = [0x1b0_0000, 0x2f0_0000, 0x640_0000];
        assert_eq!(tail_start(CARD, 0xa50_0000, sizes), Some(0x1090_0000));
        let cases = [
            ("an arena that is not after the others", CARD, 0xa51_0000, sizes),
            ("a size that changed", CARD, 0xa50_0000, [0x1b0_0000, 0x2f1_0000, 0x640_0000]),
            ("regions not made yet", 0, 0, [0; 3]),
            ("an end inside a page", CARD + 0x1000, 0xa50_1000, sizes),
        ];
        for (name, card_base, last_arena, sizes) in cases {
            assert_eq!(tail_start(card_base, last_arena, sizes), None, "{name}");
        }
    }

    #[test]
    fn the_jumps_written_land_where_they_are_meant_to() {
        assert_eq!(ALL_USED.at + 2 + TO_NO_RUN[1] as usize, NO_RUN.at, "the full heap's jump");
        assert_eq!(TO_NO_RUN.len(), ALL_USED.bytes.len());
        // The free's stub: a block inside the heap runs the free's own first
        // instruction and jumps back; any other skips exactly those bytes, to
        // the call.
        let stub = free_stub(0x1111, 0x2222, 0x3333);
        let branch = stub.iter().position(|&b| b == 0x73).unwrap();
        let inside = branch + 2;
        let outside = inside + stub[branch + 1] as usize;
        assert_eq!(stub[inside..inside + FREE.bytes.len()], *FREE.bytes);
        assert_eq!(stub[outside - 8..outside], 0x3333u64.to_le_bytes(), "back into the free");
        assert_eq!(stub[outside..outside + 6], [0x48, 0x83, 0xec, 0x28, 0x48, 0xb8], "the call's frame");
        assert_eq!(stub[outside + 6..outside + 14], 0x2222u64.to_le_bytes());
        assert_eq!(stub.last(), Some(&0xc3));
        let stub = give_stub(0x4444, 0x5555);
        assert_eq!(stub[10..18], 0x4444u64.to_le_bytes());
        assert_eq!(stub[stub.len() - 8..], 0x5555u64.to_le_bytes(), "to the allocator's end");
        assert!(stub.len() <= palmline_loader::MAX_JUMP_STUB && free_stub(0, 0, 0).len() <= palmline_loader::MAX_JUMP_STUB);
    }

    #[test]
    fn free_units_are_the_set_bits() {
        let bitmap = [AtomicU32::new(0xffff_ffff), AtomicU32::new(0), AtomicU32::new(0x8000_0001)];
        assert_eq!(free_in(&bitmap), 34);
    }

    #[test]
    fn a_low_is_said_once_for_each_half() {
        const UNITS: u32 = 1024;
        assert_eq!(fell_under(600, UNITS, 1), None, "more than half free");
        assert_eq!(fell_under(500, UNITS, 1), Some(2), "under half");
        assert_eq!(fell_under(400, UNITS, 2), None, "the same half again");
        assert_eq!(fell_under(100, UNITS, 2), Some(8), "past a quarter, to an eighth at once");
        assert_eq!(fell_under(0, UNITS, 8), Some(1 << 30), "none free");
        assert_eq!(fell_under(0, UNITS, 1 << 30), None);
        assert_eq!(fell_under(0, 0, 1), None, "not made");
    }

    /// Build 1.0.2.1's executable as `PALMLINE_TEST_GAME_EXE` names it (read
    /// only): `len` bytes at `rva`; `None` without the variable.
    fn executable(rva: usize, len: usize) -> Option<Vec<u8>> {
        let path = std::env::var_os("PALMLINE_TEST_GAME_EXE")?;
        let file = std::fs::read(path).expect("the executable reads");
        let u16_at = |at: usize| u16::from_le_bytes([file[at], file[at + 1]]) as usize;
        let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let pe = u32_at(0x3C);
        let sections = pe + 24 + u16_at(pe + 20);
        let (va, _, raw) = (0..u16_at(pe + 6))
            .map(|i| sections + i * 40)
            .map(|s| (u32_at(s + 12), u32_at(s + 16), u32_at(s + 20)))
            .find(|&(va, size, _)| rva >= va && rva + len <= va + size)?;
        file.get(raw + rva - va..raw + rva - va + len).map(<[u8]>::to_vec)
    }

    /// The RIP-relative target of the 7-byte instruction at `at` whose
    /// displacement is its last four bytes.
    fn rip_target(at: usize) -> usize {
        let code = executable(at, 7).unwrap();
        (at + 7).wrapping_add_signed(i32::from_le_bytes(code[3..].try_into().unwrap()) as isize)
    }

    /// With the executable: every site is the file's, and the globals are
    /// the ones the title's code reads and writes.
    #[test]
    fn every_site_and_global_is_the_executables_when_one_is_given() {
        for site in [&ARGUMENT, &RECORD, &RESERVE, &LAST_PART, &NO_RUN, &ALL_USED, &GIVEN, &FREE] {
            let Some(found) = executable(site.at, site.bytes.len()) else { return };
            assert_eq!(found, site.bytes, "{}", site.what);
        }
        // The allocator reads the units, the words and the bitmap
        // (`mov r9d / r11d / r10, [rip+d]`), and adds the heap's base to the
        // block (`add rax, [rip+d]`).
        assert_eq!(rip_target(0xF_9F0A), UNITS);
        assert_eq!(rip_target(0xF_9F21), WORDS);
        assert_eq!(rip_target(0xF_9F28), BITMAP);
        assert_eq!(rip_target(0xF_A093), HEAP);
        // The heap's maker stores its base and size (`mov [rip+d], rcx / rdx`),
        // then sets the byte.
        assert_eq!(rip_target(0x5AC_F10D), HEAP);
        assert_eq!(rip_target(0x5AC_F119), HEAP + 8);
        // `mov byte [rip+d], 1`: the displacement before the immediate.
        assert_eq!(executable(0x5AC_F0E9, 2).unwrap(), [0xC6, 0x05]);
        let d = i32::from_le_bytes(executable(0x5AC_F0EB, 4).unwrap().try_into().unwrap());
        assert_eq!((0x5AC_F0F0usize).wrapping_add_signed(d as isize), MADE);
        // The regions' maker stores region 3's start and the last arena's;
        // its caller the three sizes (`mov [rip+d], rbx`, then a 16-byte store).
        assert_eq!(rip_target(0x1E8_6513), CARD_BASE);
        assert_eq!(rip_target(0x1E8_6578), LAST_ARENA);
        assert_eq!(rip_target(0x5C5_FFD8), SIZES[0]);
        assert_eq!(executable(0x5C5_FFDF, 4).unwrap(), [0xC5, 0xFA, 0x7F, 0x35], "vmovdqu [rip+d], xmm6");
        let d = i32::from_le_bytes(executable(0x5C5_FFE3, 4).unwrap().try_into().unwrap());
        assert_eq!((0x5C5_FFE7usize).wrapping_add_signed(d as isize), SIZES[1]);
        // The sizes are passed to the regions' maker, whose parts are compared.
        let call = ARGUMENT.at + ARGUMENT.bytes.len() - 5;
        let d = i32::from_le_bytes(ARGUMENT.bytes[ARGUMENT.bytes.len() - 4..].try_into().unwrap());
        assert_eq!((call + 5).wrapping_add_signed(d as isize), 0x1E8_6440);
        assert!(RESERVE.at > 0x1E8_6440 && LAST_PART.at > RESERVE.at);
        // The free subtracts the heap's base from the block.
        let d = i32::from_le_bytes(executable(0x4FB_034A, 4).unwrap().try_into().unwrap());
        assert_eq!((0x4FB_034Eusize).wrapping_add_signed(d as isize), HEAP);
    }
}
