//! The title's pool of 48-byte draw records, made twice its size unless
//! `PALMLINE_RECORD_POOL_ROOM=0`: 40,000 records where its configuration
//! asks for 20,000 (build 1.0.2.1 only).
//!
//! A busy scene fills the pool, from 27 % to 99 % in seven minutes, and a
//! record asked of a full pool is a null the title writes through
//! (+0x4F3FC13). `heap_events::record_rebuilt` keeps most of those writes
//! from happening (the rebuild waits for a freed record, the old record
//! stays on screen); a larger pool keeps the waits from coming.
//!
//! 40,000 is the most the title's code can hold. A record given back
//! (title+0xB4480, from a rebuild and from a set's end) is put in the
//! frame's return list, one of two lists of 40,000 slots each
//! (title+0x8F71F50, 0x27108 bytes apart; the title writes 40,000 into
//! their heads at the start, title+0x37428B0) by a bare `lock xadd` on the
//! count, with no bound; the pool takes them back two frames on
//! (title+0x5244D50). A list never holds more than the pool has records,
//! so a pool of more than 40,000 records lets a frame that gives back more
//! write past the list, over the second list and then over the counts,
//! the frame index and the template of a new record behind it.
//!
//! The check of the pool before the rebuild is not alone enough: between
//! it and the allocator another thread can take the last record. The
//! allocator's last store (title+0x4F3FC06) therefore becomes a call to a
//! stub: where the record it got is null, the record handed back is this
//! thread's own scratch record and its index the title's "none" record
//! (the first the title takes, at its start, title+0x56FDD03), which the
//! title never gives back; the draw goes without its textures until the
//! set is rebuilt.
//!
//! The title sizes the pool's storage at one instruction, carves it from
//! its first graphics arena behind the per-instance constant heap and makes
//! the pool there itself, so the card reads the records where it always
//! did. The graphics side's reader of the pool (`heap_events`, the table's
//! `RecordPool`) takes the records' base and stride from the pool and the
//! index by 22 bits, and the pool's free list ends at a 17-bit mark, so the
//! larger pool reads as the smaller did.
//!
//! The title stops at a break when its layout of that arena passes the
//! arena's end. A jump stub over that check gives the pool the size its
//! configuration asks for where the larger one would not fit (or where the
//! configuration asks for as many records or more), so the arena never
//! overflows for it. A line every ten seconds says the records in use, the
//! most in use since the start and the pool's room, also with the switch
//! off. Every site is compared byte for byte before anything is written.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// The switch: on unless `0`.
const RECORD_POOL_ROOM: &str = "PALMLINE_RECORD_POOL_ROOM";

/// The slots of each of the title's two lists of records given back in a
/// frame, which it fills with no bound.
const RETURN_SLOTS: u32 = 40_000;

/// The records the pool is made with: twice the 20,000 the title's
/// configuration asks for, and no more than a return list holds.
const GROWN: u32 = 40_000;
const _: () = assert!(GROWN <= RETURN_SLOTS);

/// The title's giving back of a record (the tests read it): the place of
/// the return lists, the count taken up by one for every thread at once,
/// the frame's list by the frame index, and the record's index stored at
/// the count's old value, with no bound in between.
#[cfg(test)]
const RELEASE: usize = 0xB_4480;
#[cfg(test)]
const RELEASE_CODE: [u8; 36] = [
    0xB8, 0x01, 0x00, 0x00, 0x00, 0x4C, 0x8D, 0x05, 0xC4, 0xDA, 0xEB, 0x08, 0xF0, 0x0F, 0xC1, 0x05, 0xE4, 0xBC, 0xF0, 0x08, 0x8B,
    0x15, 0xD6, 0xBC, 0xF0, 0x08, 0x48, 0x69, 0xD2, 0x08, 0x71, 0x02, 0x00, 0x49, 0x01, 0xD0,
];
/// The return lists, their distance apart and their count.
#[cfg(test)]
const RETURN_LISTS: usize = 0x8F7_1F50;
#[cfg(test)]
const RETURN_LIST_BYTES: usize = 0x2_7108;
#[cfg(test)]
const RETURNED: usize = 0x8FC_0178;

/// The title's start-up writing of the lists' room, 40,000, into the head
/// of each.
#[cfg(test)]
const LIST_ROOM: usize = 0x374_28B0;
#[cfg(test)]
const LIST_ROOM_CODE: [u8; 19] = [
    0xB8, 0x40, 0x9C, 0x00, 0x00, 0x48, 0x89, 0x05, 0x9C, 0x67, 0x85, 0x05, 0x48, 0x89, 0x05, 0x8D, 0xF6, 0x82, 0x05,
];

/// The allocator's last store: `mov [rsi], eax` (the record's index for
/// the caller), `mov rax, rdi` (the record, null where the pool had none).
/// The title then writes the record's 48 bytes at `rdi`.
const TAKEN: usize = 0x4F3_FC06;
const TAKEN_CODE: [u8; 5] = [0x89, 0x06, 0x48, 0x89, 0xF8];

/// The title's global with the index of its "none" record.
const NONE: usize = 0x6BA_7C30;

/// The most bytes a [`palmline_loader::call_stub`] stub may have.
#[cfg(test)]
const MOST_STUB: usize = 48;

/// Records handed out of a full pool as this thread's scratch record.
static SCRATCHED: AtomicU64 = AtomicU64::new(0);

/// Where a record of a full pool is written: the title writes it before
/// the allocating call returns and never reads it after, so it only needs
/// to be writable, aligned and each thread's own.
#[repr(align(64))]
struct Scratch(UnsafeCell<[u8; 64]>);

thread_local! {
    static SCRATCH: Scratch = const { Scratch(UnsafeCell::new([0; 64])) };
}

/// The allocator had no record: this thread's scratch record, said at the
/// 1st, 2nd, 4th, ... time.
extern "system" fn pool_full() -> *mut u8 {
    let n = SCRATCHED.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::warn!(
            count = n,
            "title draw record pool: full at the allocator; the record is the none record, written to a scratch record"
        );
    }
    SCRATCH.with(|scratch| scratch.0.get().cast())
}

/// The stub in place of [`TAKEN_CODE`], called (so it keeps the stack 16
/// bytes aligned for its own call with 28h): `test rdi, rdi; jnz <the
/// store>`; else `pool_full` gives `rdi`, and `eax` is read from the
/// global `none`; then the title's store and `ret`. Besides `rdi` and
/// `eax` only the registers a call may change do; after the store the
/// title reads none of them but `rdi` and `rax`, which it then holds.
fn taken_stub(full: usize, none: usize) -> Vec<u8> {
    let mut code = vec![0x48, 0x85, 0xFF, 0x75, 0x00]; // test rdi, rdi; jnz <store>
    code.extend_from_slice(&[0x48, 0x83, 0xEC, 0x28]); // sub rsp, 28h
    code.extend_from_slice(&[0x48, 0xB8]); // mov rax, <full>
    code.extend_from_slice(&(full as u64).to_le_bytes());
    code.extend_from_slice(&[0xFF, 0xD0]); // call rax
    code.extend_from_slice(&[0x48, 0x83, 0xC4, 0x28]); // add rsp, 28h
    code.extend_from_slice(&[0x48, 0x89, 0xC7]); // mov rdi, rax
    code.extend_from_slice(&[0x48, 0xB9]); // mov rcx, <none>
    code.extend_from_slice(&(none as u64).to_le_bytes());
    code.extend_from_slice(&[0x8B, 0x01]); // mov eax, [rcx]
    code[4] = short(code.len() - 5);
    code.extend_from_slice(&TAKEN_CODE);
    code.push(0xC3);
    code
}

/// A record's bytes.
const RECORD: u32 = 48;

/// The most bytes the title's maker of the pool takes; past them it makes
/// no pool.
const MOST_BYTES: u32 = 0x5F_FFFF;

/// Where the title sizes the pool's storage: `mov rax, [rsp+58h]` (its
/// configuration), then from [`SIZED_FROM`] `mov eax, [rax+18h]; shl eax,
/// 4; lea ebx, [rax+rax*2]`, 48 times the count it gives.
const SIZED: usize = 0xCC_83E7;
const SIZED_CODE: [u8; 14] = [0x48, 0x8B, 0x44, 0x24, 0x58, 0x8B, 0x40, 0x18, 0xC1, 0xE0, 0x04, 0x8D, 0x1C, 0x40];
/// Where in [`SIZED_CODE`] the part written over starts.
const SIZED_FROM: usize = 5;

/// The layout's check of the first arena: `mov ecx, ebx; lea rcx,
/// [rcx+rax+7Fh]; and rcx, -128` (the arena's bytes up to the pool's end,
/// from the pool's offset in `rax`), `add rdi, r13` (where the pool's
/// empty case joins), then from [`COMPARE_FROM`] `cmp rcx, [rip+..]`
/// against the arena's size and a `jbe` over an `int3`.
const CHECK: usize = 0xCC_84E8;
const CHECK_CODE: [u8; 24] = [
    0x89, 0xD9, 0x48, 0x8D, 0x4C, 0x01, 0x7F, 0x48, 0x83, 0xE1, 0x80, 0x4C, 0x01, 0xEF, 0x48, 0x3B, 0x0D, 0x1B, 0x66, 0xAE, 0x06,
    0x76, 0x01, 0xCC,
];
/// The bytes of [`CHECK_CODE`] that work out the arena's bytes.
const ARENA_SUM: usize = 11;
/// Where in [`CHECK_CODE`] the comparison starts, and its bytes.
const COMPARE_FROM: usize = 14;
const COMPARE: usize = 7;

/// The first arena's size, which the comparison names.
const ARENA_BYTES: usize = 0x77A_EB18;
/// The pool's bytes, stored after the sizing, which the pool's maker reads.
const POOL_BYTES: usize = 0x77A_E300;

/// The maker's refusal of more than [`MOST_BYTES`]: `cmp edi, 5FFFFFh`.
const LIMIT: usize = 0xCC_133D;
const LIMIT_CODE: [u8; 6] = [0x81, 0xFF, 0xFF, 0xFF, 0x5F, 0x00];

/// The maker's store of the pool in its global: `mov [rip+..], rsi`.
const MADE: usize = 0xCC_1385;
const MADE_CODE: [u8; 7] = [0x48, 0x89, 0x35, 0x3C, 0x24, 0x26, 0x08];

/// The pool's global.
const POOL: usize = 0x8F2_37C8;
/// In the pool: the address of its marks, a byte a record, the low bit set
/// while the record is taken.
const TAKEN_AT: usize = 0;
/// In the pool: its count of records.
const COUNT_AT: usize = 0x24;

/// The most records in use at a line.
static MOST: AtomicU32 = AtomicU32::new(0);

/// The code in the sizing's place: `mov ebx, <the bytes of GROWN
/// records>`, `nop` over the rest.
fn sized_code() -> [u8; 9] {
    let mut code = [0x90; 9];
    code[0] = 0xBB;
    code[1..5].copy_from_slice(&(GROWN * RECORD).to_le_bytes());
    code
}

/// `jmp [rip+0]; <to>`.
fn jump_to(to: usize) -> [u8; 14] {
    let mut bytes = [0u8; 14];
    bytes[..2].copy_from_slice(&[0xFF, 0x25]);
    bytes[6..].copy_from_slice(&(to as u64).to_le_bytes());
    bytes
}

/// The jump stub over the comparison, with the arena's size at `arena` and
/// the pool's bytes at `pool`; it runs on the layout's own frame. Where the
/// pool's bytes are no more than those asked, or the arena's bytes pass its
/// size, the bytes asked go back into `ebx` and the pool's global, and the
/// arena's bytes are worked out again as the title works them out; then
/// the comparison, and on at `back` (the title's `jbe`, which reads its
/// flags). `rdx`, `r8` and `r9` are used: the layout writes each before it
/// reads it again.
fn guard_code(arena: u64, pool: u64, back: usize) -> Vec<u8> {
    // mov r8, [rsp+58h]; mov r8d, [r8+18h]; lea r8d, [r8+r8*2]; shl r8d, 4:
    // the bytes the configuration asks for.
    let mut code = vec![0x4C, 0x8B, 0x44, 0x24, 0x58, 0x45, 0x8B, 0x40, 0x18, 0x47, 0x8D, 0x04, 0x40, 0x41, 0xC1, 0xE0, 0x04];
    code.extend_from_slice(&[0x48, 0xBA]); // mov rdx, <arena>
    code.extend_from_slice(&arena.to_le_bytes());
    let mut restore = vec![0x44, 0x89, 0xC3]; // mov ebx, r8d
    restore.extend_from_slice(&[0x49, 0xB9]); // mov r9, <pool>
    restore.extend_from_slice(&pool.to_le_bytes());
    restore.extend_from_slice(&[0x41, 0x89, 0x19]); // mov [r9], ebx
    restore.extend_from_slice(&CHECK_CODE[..ARENA_SUM]);
    restore.extend_from_slice(&[0x48, 0x3B, 0x0A]); // cmp rcx, [rdx]
    let fits = [0x48, 0x3B, 0x0A, 0x76, short(restore.len())]; // cmp rcx, [rdx]; jbe <past restore>
    code.extend_from_slice(&[0x44, 0x39, 0xC3, 0x76, short(fits.len())]); // cmp ebx, r8d; jbe <restore>
    code.extend_from_slice(&fits);
    code.extend_from_slice(&restore);
    code.extend_from_slice(&jump_to(back));
    code
}

/// `bytes` as a short jump's forward reach.
fn short(bytes: usize) -> u8 {
    u8::try_from(bytes).ok().filter(|&reach| reach < 0x80).expect("a short jump inside the stub")
}

/// Whether `rva..rva + len` lies inside an image of `image_size` bytes.
fn inside(rva: usize, len: usize, image_size: usize) -> bool {
    rva.checked_add(len).is_some_and(|end| end <= image_size)
}

/// Whether the image at `base` holds `code` at `rva` (inside the image).
fn holds(base: usize, rva: usize, code: &[u8], image_size: usize) -> bool {
    // SAFETY: inside the mapped image (checked first), read only.
    inside(rva, code.len(), image_size) && unsafe { std::slice::from_raw_parts((base + rva) as *const u8, code.len()) } == code
}

/// Makes the pool of draw records twice its size in the image at `base`,
/// unless `PALMLINE_RECORD_POOL_ROOM=0`, and either way starts its line and
/// catches a full pool at the allocator: every site compared first, the
/// title's code kept where one differs, said once. Call before the title
/// runs.
pub fn record_pool(blake3_hex: &str, base: usize, image_size: usize) {
    const WITHOUT: &str = "the pool keeps the size its configuration asks";
    if blake3_hex != crate::hooks::RETAIL_BUILD {
        tracing::debug!("hook: none for this build (draw record pool)");
        return;
    }
    if !holds(base, MADE, &MADE_CODE, image_size) || !inside(POOL, 8, image_size) {
        tracing::warn!("hook: the title's pool of draw records is not where it is for this build: {WITHOUT}, and is not said");
        return;
    }
    report(base);
    catch_full(base, image_size);
    if palmline_core::switch::asked(RECORD_POOL_ROOM) == Some(false) {
        tracing::info!("hook: the title's pool of draw records keeps the size its configuration asks ({RECORD_POOL_ROOM}=0)");
        return;
    }
    let sites: [(usize, &[u8]); 3] = [(SIZED, &SIZED_CODE), (CHECK, &CHECK_CODE), (LIMIT, &LIMIT_CODE)];
    if let Some((rva, _)) = sites.iter().find(|(rva, code)| !holds(base, *rva, code, image_size)) {
        tracing::warn!("hook: the title's sizing of its pool of draw records at title+{rva:#x} is not this build's: {WITHOUT}");
        return;
    }
    if !inside(ARENA_BYTES, 8, image_size) || !inside(POOL_BYTES, 4, image_size) {
        tracing::warn!("hook: the first arena's size or the pool's bytes lie outside the image: {WITHOUT}");
        return;
    }
    let at = base + CHECK + COMPARE_FROM;
    let stub = guard_code((base + ARENA_BYTES) as u64, (base + POOL_BYTES) as u64, at + COMPARE);
    // SAFETY: build 1.0.2.1 (its hash), mapped at `base`, every site
    // compared above; `jump_stub` compares the comparison's bytes (one whole
    // instruction; the only branch into the check lands before it) before
    // writing; the stub ends in the same comparison and goes on at the
    // title's `jbe`; no title code runs yet.
    if let Err(e) = unsafe { palmline_loader::jump_stub(at, &CHECK_CODE[COMPARE_FROM..COMPARE_FROM + COMPARE], &stub) } {
        tracing::warn!("hook: the first arena's check at title+{:#x} is left as it is ({e}): {WITHOUT}", CHECK + COMPARE_FROM);
        return;
    }
    // SAFETY: as above; the sizing's last three instructions become one
    // `mov ebx` and no-ops, the same length.
    match unsafe { palmline_loader::patch(base + SIZED + SIZED_FROM, &SIZED_CODE[SIZED_FROM..], &sized_code()) } {
        Ok(()) => tracing::info!(
            "hook: the title's pool of draw records is made with {GROWN} records where its first arena has room ({RECORD_POOL_ROOM}=0 keeps the size its configuration asks)"
        ),
        // The stub alone changes nothing: the pool's bytes are then those asked.
        Err(e) => tracing::warn!("hook: the title's sizing of its pool of draw records is left as it is ({e}): {WITHOUT}"),
    }
}

/// Puts [`taken_stub`] over the allocator's last store in the image at
/// `base`, whatever the pool's size: its sites compared first, the title's
/// code kept where one differs, said once. Call before the title runs.
fn catch_full(base: usize, image_size: usize) {
    if !holds(base, TAKEN, &TAKEN_CODE, image_size) || !inside(NONE, 4, image_size) {
        tracing::warn!(
            "hook: the allocator of the title's draw records is not where it is for this build: a full pool is left to the rebuild's wait"
        );
        return;
    }
    let stub = taken_stub(pool_full as *const () as usize, base + NONE);
    // SAFETY: build 1.0.2.1 (its hash), mapped at `base`, the store's bytes
    // compared here and by `call_stub` (two whole instructions; the
    // allocator's branches land before them); the stub does what they did
    // and keeps the registers the title reads after them; no title code
    // runs yet.
    match unsafe { palmline_loader::call_stub(base + TAKEN, &TAKEN_CODE, &stub) } {
        Ok(()) => tracing::info!("hook: a full pool of draw records hands out the none record instead of a null"),
        Err(e) => tracing::warn!("hook: the allocator of the title's draw records is left as it is ({e}): a full pool is left to the rebuild's wait"),
    }
}

/// `len` bytes of this process at `address`; `None` where they cannot be read.
#[cfg(windows)]
fn peek(address: usize, len: usize) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if address < 0x1_0000 {
        return None;
    }
    let mut value = vec![0u8; len];
    let mut done = 0usize;
    // SAFETY: the kernel copies at most `len` bytes into `value`, and fails
    // where nothing can be read.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), address as *const _, value.as_mut_ptr().cast(), len, &mut done) };
    (ok != 0 && done == len).then_some(value)
}

#[cfg(not(windows))]
fn peek(_address: usize, _len: usize) -> Option<Vec<u8>> {
    None
}

fn word(address: usize) -> Option<u32> {
    peek(address, 4).map(|b| u32::from_le_bytes(b[..4].try_into().unwrap()))
}

fn pointer(address: usize) -> Option<usize> {
    peek(address, 8).map(|b| u64::from_le_bytes(b[..8].try_into().unwrap()) as usize).filter(|&p| p >= 0x1_0000)
}

/// The records marked taken among `taken`, a byte each.
fn in_use(taken: &[u8]) -> u32 {
    u32::try_from(taken.iter().filter(|&&byte| byte & 1 != 0).count()).unwrap_or(u32::MAX)
}

/// The pool's records in use and its room, once the title has made it.
fn sample(base: usize) -> Option<(u32, u32)> {
    let pool = pointer(base + POOL)?;
    let room = word(pool + COUNT_AT).filter(|&room| room > 0 && room <= MOST_BYTES / RECORD)?;
    let taken = pointer(pool + TAKEN_AT)?;
    Some((in_use(&peek(taken, room as usize)?), room))
}

/// Says every ten seconds, once the title has made the pool, its records
/// in use, the most in use at a line since the start and its room; the
/// first time, where the pool should have been larger and is not, that its
/// arena had no room for it.
fn report(base: usize) {
    let spawned = std::thread::Builder::new().name("palmline-record-pool".into()).spawn(move || {
        let mut told_size = false;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(10));
            let Some((used, room)) = sample(base) else { continue };
            let most = MOST.fetch_max(used, Ordering::Relaxed).max(used);
            if !told_size {
                told_size = true;
                if room != GROWN && palmline_core::switch::asked(RECORD_POOL_ROOM) != Some(false) {
                    tracing::warn!(
                        room,
                        "hook: the title's pool of draw records keeps the size its configuration asks: its first arena has no room for {GROWN} ({RECORD_POOL_ROOM})"
                    );
                }
            }
            tracing::info!(used, most, room, "title draw record pool (in use/most/room): {used}/{most}/{room}");
        }
    });
    if let Err(e) = spawned {
        tracing::debug!("hook: no thread for the draw record pool's line ({e})");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced_x86::{Code, Decoder, DecoderOptions, Instruction, Register};

    fn decoded(code: &[u8], at: u64) -> Vec<Instruction> {
        let mut decoder = Decoder::with_ip(64, code, at, DecoderOptions::NONE);
        let mut instructions = Vec::new();
        while decoder.can_decode() {
            instructions.push(decoder.decode());
        }
        instructions
    }

    /// The address a RIP-relative operand in the last four bytes of the one
    /// instruction `code` at `at` names.
    fn named(code: &[u8], at: usize) -> usize {
        let displacement = i32::from_le_bytes(code[code.len() - 4..].try_into().unwrap());
        (at + code.len()).wrapping_add_signed(displacement as isize)
    }

    /// The larger pool fits the maker's limit and the sizing's `ebx`.
    #[test]
    fn the_larger_pool_fits_its_maker() {
        const { assert!(GROWN * RECORD <= MOST_BYTES) };
        assert_eq!(MOST_BYTES / RECORD, 0x1_FFFF, "the free list's 17-bit index");
        let instructions = decoded(&sized_code(), 0);
        assert_eq!(instructions[0].code(), Code::Mov_r32_imm32);
        assert_eq!(instructions[0].op0_register(), Register::EBX);
        assert_eq!(instructions[0].immediate32(), 1_920_000);
        assert!(instructions[1..].iter().all(|nop| nop.code() == Code::Nopd));
        assert_eq!(sized_code().len(), SIZED_CODE.len() - SIZED_FROM);
    }

    /// The graphics side's reader of the pool reads the larger pool: a
    /// record's size, the index's bits and the free list's end mark all
    /// leave room for 40,000 records, and its pool is this one.
    #[test]
    fn the_reader_of_the_pool_takes_the_larger_pool() {
        let r = palmline_game::hooks::hooks(crate::hooks::RETAIL_BUILD)
            .and_then(|h| h.heap_events.as_ref())
            .map(|e| e.record_pool)
            .expect("the retail build's record pool");
        assert_eq!(r.pool, POOL);
        assert_eq!(r.record, RECORD as usize);
        assert!(r.index_mask >= u64::from(GROWN - 1), "{:#x}", r.index_mask);
        // No record's index is the end mark, and the head's bits hold every index.
        assert!(r.free_end >= u64::from(GROWN) && r.free_mask >= r.free_end);
    }

    /// The comparison the stub stands in for names the arena's size, and the
    /// stores the maker reads name the pool's bytes and its global.
    #[test]
    fn the_sites_name_the_arena_and_the_pool() {
        let compare = &CHECK_CODE[COMPARE_FROM..COMPARE_FROM + COMPARE];
        assert_eq!(named(compare, CHECK + COMPARE_FROM), ARENA_BYTES);
        assert_eq!(named(&MADE_CODE, MADE), POOL);
        // `mov [rip+..], ebx` right after the sizing.
        let store = [0x89, 0x1D, 0x05, 0x5F, 0xAE, 0x06];
        assert_eq!(named(&store, SIZED + SIZED_CODE.len()), POOL_BYTES);
        // The pool's empty case (`je` to `add rdi, r13`) lands before the stub's site.
        assert_eq!(CHECK_CODE[ARENA_SUM..COMPARE_FROM], [0x4C, 0x01, 0xEF]);
    }

    /// The stub reads the bytes asked from the layout's frame, keeps the
    /// pool's bytes where they are larger and fit, else stores those asked
    /// and works the arena's bytes out again, and ends on the comparison and
    /// the jump back to the title's `jbe`.
    #[test]
    fn the_guard_keeps_the_larger_pool_only_where_it_fits() {
        let back = 0x1_40CC_84FD;
        let code = guard_code(0x1111_2222_3333, 0x4444_5555_6666, back);
        assert!(code.len() <= palmline_loader::MAX_JUMP_STUB);
        // The last eight bytes are the jump's address, not code.
        let instructions = decoded(&code[..code.len() - 8], 0);
        let codes: Vec<Code> = instructions.iter().map(Instruction::code).collect();
        assert_eq!(
            codes,
            [
                Code::Mov_r64_rm64,
                Code::Mov_r32_rm32,
                Code::Lea_r32_m,
                Code::Shl_rm32_imm8,
                Code::Mov_r64_imm64,
                Code::Cmp_rm32_r32,
                Code::Jbe_rel8_64,
                Code::Cmp_r64_rm64,
                Code::Jbe_rel8_64,
                Code::Mov_rm32_r32,
                Code::Mov_r64_imm64,
                Code::Mov_rm32_r32,
                Code::Mov_rm32_r32,
                Code::Lea_r64_m,
                Code::And_rm64_imm8,
                Code::Cmp_r64_rm64,
                Code::Jmp_rm64,
            ]
        );
        // The configuration's count, read where the title reads it: no call pushed anything.
        assert_eq!(instructions[0].memory_base(), Register::RSP);
        assert_eq!(instructions[0].memory_displacement64(), 0x58);
        assert_eq!(instructions[4].immediate64(), 0x1111_2222_3333);
        assert_eq!(instructions[10].immediate64(), 0x4444_5555_6666);
        assert_eq!(instructions[6].near_branch_target(), instructions[9].ip(), "the pool no larger than asked: the bytes asked");
        assert_eq!(instructions[8].near_branch_target(), instructions[16].ip(), "the larger pool fits: the flags of its comparison");
        assert_eq!(&code[code.len() - 8..], &(back as u64).to_le_bytes(), "back at the title's jbe");
        // Registers written: only ebx (as the title's), rcx (as the title's), rdx, r8, r9.
        for i in &instructions[..16] {
            let written = i.op0_register();
            if i.op0_kind() == iced_x86::OpKind::Register && !matches!(i.code(), Code::Cmp_rm32_r32 | Code::Cmp_r64_rm64) {
                assert!(
                    [Register::R8, Register::R8D, Register::RDX, Register::R9, Register::EBX, Register::ECX, Register::RCX].contains(&written),
                    "{written:?}"
                );
            }
        }
    }

    /// The records given back in a frame go to lists of 40,000 slots, as the
    /// title's code names them, and the pool is no larger.
    #[test]
    fn the_pool_stays_inside_the_return_lists() {
        assert!(GROWN <= RETURN_SLOTS);
        assert_eq!(RETURN_LIST_BYTES, 8 + 4 * RETURN_SLOTS as usize, "a list's head, then its slots");
        let release = decoded(&RELEASE_CODE, RELEASE as u64);
        assert_eq!(release[1].code(), Code::Lea_r64_m);
        assert_eq!(release[1].ip_rel_memory_address(), RETURN_LISTS as u64);
        assert_eq!(release[2].code(), Code::Xadd_rm32_r32);
        assert!(release[2].has_lock_prefix());
        assert_eq!(release[2].ip_rel_memory_address(), RETURNED as u64);
        assert_eq!(release[4].code(), Code::Imul_r64_rm64_imm32);
        assert_eq!(release[4].immediate32to64() as usize, RETURN_LIST_BYTES);
        let room = decoded(&LIST_ROOM_CODE, LIST_ROOM as u64);
        assert_eq!(room[0].code(), Code::Mov_r32_imm32);
        assert_eq!(room[0].immediate32(), RETURN_SLOTS);
        let heads: Vec<u64> = room[1..].iter().map(Instruction::ip_rel_memory_address).collect();
        assert_eq!(heads, [(RETURN_LISTS + RETURN_LIST_BYTES) as u64, RETURN_LISTS as u64]);
    }

    /// The stub fits its slot, tests the record, and ends on the title's own
    /// store and a `ret`.
    #[test]
    fn the_taken_stub_ends_on_the_titles_store() {
        let stub = taken_stub(0x1111_2222_3333, 0x4444_5555_6666);
        assert!(stub.len() <= MOST_STUB, "{} bytes", stub.len());
        let instructions = decoded(&stub, 0);
        let codes: Vec<Code> = instructions.iter().map(Instruction::code).collect();
        assert_eq!(
            codes,
            [
                Code::Test_rm64_r64,
                Code::Jne_rel8_64,
                Code::Sub_rm64_imm8,
                Code::Mov_r64_imm64,
                Code::Call_rm64,
                Code::Add_rm64_imm8,
                Code::Mov_rm64_r64,
                Code::Mov_r64_imm64,
                Code::Mov_r32_rm32,
                Code::Mov_rm32_r32,
                Code::Mov_rm64_r64,
                Code::Retnq,
            ]
        );
        assert_eq!(instructions[1].near_branch_target(), instructions[9].ip(), "a record: straight to the store");
        assert_eq!(instructions[3].immediate64(), 0x1111_2222_3333);
        assert_eq!(instructions[7].immediate64(), 0x4444_5555_6666);
        assert_eq!(&stub[stub.len() - 6..stub.len() - 1], &TAKEN_CODE);
        assert!(std::mem::size_of::<Scratch>() >= RECORD as usize && std::mem::align_of::<Scratch>() == 64);
    }

    /// The stub run as the allocator runs it (`rsi` the caller's index word,
    /// `rdi` the record or null, `eax` its index): a record passes as it
    /// was; a null becomes the none record's index and this thread's own
    /// scratch record, also for eight threads at once.
    #[cfg(windows)]
    #[test]
    fn a_full_pool_hands_out_the_none_record_and_each_threads_scratch() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
        static NONE_INDEX: u32 = 77;
        let stub = taken_stub(pool_full as *const () as usize, &raw const NONE_INDEX as usize);
        // push rsi; push rdi; sub rsp, 28h; mov rsi, rcx; mov rdi, rdx;
        // mov eax, r8d; call <stub>; add rsp, 28h; pop rdi; pop rsi; ret.
        let mut code = vec![0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0xCE, 0x48, 0x89, 0xD7, 0x44, 0x89, 0xC0];
        code.extend_from_slice(&[0xE8, 7, 0, 0, 0]);
        code.extend_from_slice(&[0x48, 0x83, 0xC4, 0x28, 0x5F, 0x5E, 0xC3]);
        code.extend_from_slice(&stub);
        // SAFETY: our code in a fresh executable page, called with the
        // signature it is written for.
        let run: extern "system" fn(*mut u32, usize, u32) -> usize = unsafe {
            let page = VirtualAlloc(std::ptr::null(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
            assert!(!page.is_null());
            std::ptr::copy_nonoverlapping(code.as_ptr(), page.cast::<u8>(), code.len());
            std::mem::transmute::<*mut core::ffi::c_void, extern "system" fn(*mut u32, usize, u32) -> usize>(page)
        };
        let before = SCRATCHED.load(Ordering::Relaxed);
        let mut index = 0;
        assert_eq!(run(&mut index, 0x1234_5678_9ABC, 5), 0x1234_5678_9ABC);
        assert_eq!((index, SCRATCHED.load(Ordering::Relaxed)), (5, before));
        let own = SCRATCH.with(|scratch| scratch.0.get() as usize);
        assert_eq!(run(&mut index, 0, 0xDEAD), own);
        assert_eq!((index, SCRATCHED.load(Ordering::Relaxed)), (77, before + 1));

        const THREADS: usize = 8;
        let barrier = std::sync::Barrier::new(THREADS);
        let mut places: Vec<usize> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..THREADS)
                .map(|_| {
                    scope.spawn(|| {
                        let mut index = 0u32;
                        barrier.wait();
                        let place = run(&mut index, 0, 0xDEAD);
                        // SAFETY: what the title does with the record: its
                        // 48 bytes written from this thread alone.
                        unsafe { std::ptr::write_bytes(place as *mut u8, 0xA5, RECORD as usize) };
                        barrier.wait();
                        assert_eq!((index, place % 64), (77, 0));
                        place
                    })
                })
                .collect();
            handles.into_iter().map(|handle| handle.join().unwrap()).collect()
        });
        places.push(own);
        places.sort_unstable();
        assert!(places.windows(2).all(|pair| pair[1] - pair[0] >= 64), "{places:x?}");
        assert_eq!(SCRATCHED.load(Ordering::Relaxed), before + 1 + THREADS as u64);
    }

    /// Records are in use where their byte's low bit is set.
    #[test]
    fn records_in_use_are_the_marked_bytes() {
        assert_eq!(in_use(&[1, 0, 3, 2, 0xFF, 0]), 3);
        assert_eq!(in_use(&[]), 0);
    }

    /// Build 1.0.2.1's executable as `PALMLINE_TEST_GAME_EXE` names it (read
    /// only) holds each site as the code expects it. Nothing to compare
    /// without the variable.
    #[test]
    fn the_executable_holds_the_pools_sites_when_one_is_given() {
        let Some(path) = std::env::var_os("PALMLINE_TEST_GAME_EXE") else { return };
        let file = std::fs::read(path).expect("the executable reads");
        let u16_at = |at: usize| u16::from_le_bytes([file[at], file[at + 1]]) as usize;
        let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let pe = u32_at(0x3C);
        let sections = pe + 24 + u16_at(pe + 20);
        let read = |rva: usize, len: usize| {
            let (va, _, raw) = (0..u16_at(pe + 6))
                .map(|i| sections + i * 40)
                .map(|s| (u32_at(s + 12), u32_at(s + 16), u32_at(s + 20)))
                .find(|&(va, size, _)| rva >= va && rva + len <= va + size)
                .expect("inside a section");
            file[raw + rva - va..raw + rva - va + len].to_vec()
        };
        for (rva, code) in [
            (SIZED, &SIZED_CODE[..]),
            (CHECK, &CHECK_CODE[..]),
            (LIMIT, &LIMIT_CODE[..]),
            (MADE, &MADE_CODE[..]),
            (RELEASE, &RELEASE_CODE[..]),
            (LIST_ROOM, &LIST_ROOM_CODE[..]),
            (TAKEN, &TAKEN_CODE[..]),
        ] {
            assert_eq!(read(rva, code.len()), code, "{rva:#x}");
        }
        // The sizing's store of the pool's bytes follows it.
        assert_eq!(read(SIZED + SIZED_CODE.len(), 6), [0x89, 0x1D, 0x05, 0x5F, 0xAE, 0x06]);
    }
}
