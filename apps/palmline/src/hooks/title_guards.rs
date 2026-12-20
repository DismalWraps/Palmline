//! Guards over faults of the title's own code, keyed by the build's hash
//! and placed before it runs.
//!
//! - [`pool_bounds`]: a pool scan that reads a slot's bounds through a
//!   pointer it does not test for null.
//! - [`fw_pool_worker`]: a load phase whose eight workers race on shared
//!   pool state.
//! - [`stall_break`]: a watchdog's break for a debugger, which ends the
//!   game on the PC.
//! - [`frame_batch_take`]: a job batch's take of a context that breaks
//!   when the small pool is empty instead of waiting for one.
//! - [`frame_pool_wait`]: a frame pool's allocation at the start that
//!   breaks on a pool its set-up has not written yet instead of waiting
//!   for the set-up.
//! - [`world_unload`] and [`ground_check`]: null reads of the title's
//!   (an object of the old world already gone when it is destroyed on a
//!   save load or a mode change; a character's ground contacts gone at a
//!   teleport), ported from sixm's native crash guards (traidy2222,
//!   GPL-3.0-or-later). `PALMLINE_TITLE_NULL_GUARDS=0` leaves both out.
//! - [`child_guard`]: a composite entity's child that is gone (a null
//!   vtable) is skipped instead of called. `PALMLINE_CHILD_GUARD=0`
//!   leaves it out.
//! - [`frame_flip`]: a per-frame flip of two buffers that deletes an object
//!   already torn down (its vtable an abstract base's, whose first entry is
//!   the title's stop) skips the delete instead of ending the game.
//!   `PALMLINE_FLIP_GUARD=0` leaves it out.
//! - [`stale_jobs`]: a title job whose object was destroyed while it was
//!   queued is skipped before its lock is taken, instead of waiting on a
//!   garbage lock until the title's watchdog ends the game.
//!   `PALMLINE_STALE_JOB_GUARD=0` leaves it out.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// An empty box (`min > max` on every axis), on 16 bytes as the scan's
/// `vmovaps` loads want it: what the guarded getter gives for a slot whose
/// bounds pointer is null, so the scan's own test skips the slot.
#[repr(C, align(16))]
struct EmptyBounds {
    min: [f32; 4],
    max: [f32; 4],
}

static EMPTY_BOUNDS: EmptyBounds = EmptyBounds { min: [1.0, 1.0, 1.0, 0.0], max: [-1.0, -1.0, -1.0, 0.0] };

/// In place of the pool scan's bounds getter (`lea rax, [rcx + 0x70]; ret`):
/// the same for a pointer, the empty box for null. Written in assembly so
/// that, like the getter, it changes `rax` and the flags only: the scan
/// may rely on more of its registers across this call than the calling
/// convention promises it.
#[unsafe(naked)]
extern "system" fn bounds_or_empty() {
    core::arch::naked_asm!(
        "test rcx, rcx",
        "jz 2f",
        "lea rax, [rcx + 0x70]",
        "ret",
        "2:",
        "lea rax, [rip + {empty}]",
        "ret",
        empty = sym EMPTY_BOUNDS,
    )
}

/// Retargets the pool scan's call of its bounds getter in the image at
/// `base` (`palmline_game::hooks::PoolBounds`) to [`bounds_or_empty`]: a
/// slot whose bounds pointer is null (a slot being streamed out or torn
/// down) is skipped by the scan's own test instead of ending the game
/// with a read of 0x70. Before, that fault also left a lock of the title's
/// held while it unwound, until its 31 s watchdog ended the run. Only when
/// the code around the call and the getter are the table's, byte for byte.
/// Call before the title runs.
pub fn pool_bounds(blake3_hex: &str, base: usize, image_size: usize) {
    const WITHOUT: &str = "a pool slot with no bounds ends the game as before";
    let Some(b) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.pool_bounds) else {
        tracing::debug!("hook: none for this build (pool bounds scan)");
        return;
    };
    let inside = |rva: usize, len: usize| rva.checked_add(len).is_some_and(|end| end <= image_size);
    if !inside(b.context_rva, b.context.len()) || !inside(b.getter_rva, b.getter.len()) {
        tracing::warn!("hook: the pool bounds scan's code lies outside the image: {WITHOUT}");
        return;
    }
    // SAFETY: inside the mapped image (checked above), read only.
    let same = unsafe {
        std::slice::from_raw_parts((base + b.context_rva) as *const u8, b.context.len()) == b.context
            && std::slice::from_raw_parts((base + b.getter_rva) as *const u8, b.getter.len()) == b.getter
    };
    if !same {
        tracing::warn!("hook: the pool bounds scan at title+{:#x} is not the code the table names: {WITHOUT}", b.call.rva);
        return;
    }
    // SAFETY: a direct call of this exact image, compared above; the guard
    // stands for the getter at this one site; no title code runs yet.
    match unsafe { palmline_loader::call_site(base + b.call.rva, &b.call.bytes, bounds_or_empty as *const () as usize) } {
        Ok(()) => tracing::debug!("hook: the pool bounds scan's getter at title+{:#x} skips a slot with no bounds", b.call.rva),
        Err(e) => tracing::warn!("hook: the pool bounds scan's call at title+{:#x} not changed: {e}; {WITHOUT}", b.call.rva),
    }
}

/// The load phase's worker as it was.
static FW_POOL_WORKER: AtomicUsize = AtomicUsize::new(0);

/// The lock that serialises the worker's runs: a critical section, which
/// is re-entrant on its thread (a worker may reach the function again from
/// inside it). Made before the detour is placed, never moved or deleted.
static FW_POOL_LOCK: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

/// In place of the load phase's worker: the function as it was, one run at
/// a time. Its four argument registers and its result are passed through
/// as they are (it takes one 32-bit argument and returns nothing, so the
/// rest are unused).
extern "system" fn fw_pool_worker_serialised(a: usize, b: usize, c: usize, d: usize) -> usize {
    use windows_sys::Win32::System::Threading::{CRITICAL_SECTION, EnterCriticalSection, LeaveCriticalSection};
    let lock = FW_POOL_LOCK.get().copied().map(|l| l as *mut CRITICAL_SECTION);
    // SAFETY: made in `fw_pool_worker` before the detour went in; it lives
    // for the process.
    if let Some(lock) = lock {
        unsafe { EnterCriticalSection(lock) };
    }
    // SAFETY: the function as it was, with the registers it was called with.
    let original: extern "system" fn(usize, usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(FW_POOL_WORKER.load(Ordering::Acquire)) };
    let result = original(a, b, c, d);
    if let Some(lock) = lock {
        // SAFETY: entered above on this thread.
        unsafe { LeaveCriticalSection(lock) };
    }
    result
}

/// Detours the load-time pool phase's worker in the image at `base`
/// (`palmline_game::hooks::Hooks::fw_pool_worker`) so that its eight
/// workers run it one at a time. Run at once, they race on shared state of
/// the title's pools: one loop frees what another still reads (an
/// access violation, or a call through a null table), and bit sets and
/// hash tables are written without atomics. Loading is a moment of the
/// start, so serialising it costs little. `PALMLINE_FWPOOL_GUARD=0` leaves
/// the function as it is. Call before the title runs.
pub fn fw_pool_worker(blake3_hex: &str, base: usize, image_size: usize) {
    const NAME: &str = "PALMLINE_FWPOOL_GUARD";
    let Some(f) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.fw_pool_worker) else {
        tracing::debug!("hook: none for this build (pool load phase)");
        return;
    };
    if std::env::var_os(NAME).is_some() && !palmline_core::switch::on(NAME) {
        tracing::info!("hook: the pool load phase's workers run at once, as the title's ({NAME}=0)");
        return;
    }
    if f.rva.checked_add(f.entry.len()).is_none_or(|end| end > image_size) {
        tracing::warn!("hook: the pool load phase's worker lies outside the image; its workers run at once");
        return;
    }
    FW_POOL_LOCK.get_or_init(|| {
        use windows_sys::Win32::System::Threading::{CRITICAL_SECTION, InitializeCriticalSectionAndSpinCount};
        // Never freed: the lock is used for the whole run.
        // SAFETY: plain data, initialised in place before any use.
        let lock: &'static mut CRITICAL_SECTION = Box::leak(Box::new(unsafe { std::mem::zeroed() }));
        // SAFETY: an unused critical section of ours; a spin before sleeping
        // suits the workers' short runs.
        unsafe { InitializeCriticalSectionAndSpinCount(lock, 4000) };
        std::ptr::from_mut(lock) as usize
    });
    // SAFETY: the table is for this exact image (its hash), mapped at `base`;
    // `detour` compares the prologue; no title code runs yet.
    match unsafe {
        palmline_loader::detour(
            base + f.rva,
            f.entry,
            f.rip_relative,
            fw_pool_worker_serialised as *const () as usize,
            &FW_POOL_WORKER,
        )
    } {
        Ok(()) => tracing::debug!("hook: the pool load phase's worker at title+{:#x} runs one at a time", f.rva),
        Err(e) => tracing::warn!("hook: the pool load phase's worker at title+{:#x} not placed: {e}; its workers run at once", f.rva),
    }
}

/// Has the crash handler step over the frame-stall watchdog's `int3` in the
/// image at `base` (`palmline_game::hooks::Hooks::stall_break`), as a
/// debugger would; the title's own jump after it goes on. Players on 6 and
/// 8 GB cards had the game end there. Only when the site is `int3; jmp
/// short`, as the table says. Call before the title runs.
pub fn stall_break(blake3_hex: &str, base: usize, image_size: usize) {
    let Some(rva) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.stall_break) else {
        tracing::debug!("hook: none for this build (frame-stall break)");
        return;
    };
    if rva.checked_add(2).is_none_or(|end| end > image_size) {
        tracing::warn!("hook: the frame-stall break lies outside the image; it ends the game as before");
        return;
    }
    // SAFETY: inside the mapped image (checked above), read only.
    let bytes = unsafe { ((base + rva) as *const [u8; 2]).read_unaligned() };
    if bytes != [0xCC, 0xEB] {
        tracing::warn!("hook: title+{rva:#x} is not the frame-stall break the table names; it ends the game as before");
        return;
    }
    palmline_loader::step_over_breaks(vec![base + rva]);
    tracing::debug!("hook: the frame-stall break at title+{rva:#x} is stepped over");
}

// ------------------------------------------------------ null-read guards

/// The switch of [`world_unload`] and [`ground_check`]: on unless `0`.
const NULL_GUARDS: &str = "PALMLINE_TITLE_NULL_GUARDS";

/// How often the world teardown met an object already gone and left it be.
static GONE_OBJECTS: AtomicU64 = AtomicU64::new(0);
/// How often a ground check found a count of contacts and no list.
static NO_CONTACT_LIST: AtomicU64 = AtomicU64::new(0);
/// How often a composite entity met a child with no vtable and skipped it.
static GONE_CHILDREN: AtomicU64 = AtomicU64::new(0);
/// How often the frame flip met an object already torn down and skipped its delete.
static TORN_DOWN: AtomicU64 = AtomicU64::new(0);

/// `jmp [rip+0]; <to>`.
fn jump_to(to: usize) -> [u8; 14] {
    let mut bytes = [0u8; 14];
    bytes[..2].copy_from_slice(&[0xFF, 0x25]);
    bytes[6..].copy_from_slice(&(to as u64).to_le_bytes());
    bytes
}

/// A conditional near jump (`0F <cc> rel32`) whose target is set later by
/// [`aim`]; where its displacement lies.
fn branch(code: &mut Vec<u8>, condition: u8) -> usize {
    code.extend_from_slice(&[0x0F, condition, 0, 0, 0, 0]);
    code.len() - 4
}

/// Aims the branch whose displacement lies at `displacement` at `target`,
/// both offsets in `code`.
fn aim(code: &mut [u8], displacement: usize, target: usize) {
    let relative = i32::try_from(target as isize - displacement as isize - 4).expect("a branch inside the stub");
    code[displacement..displacement + 4].copy_from_slice(&relative.to_le_bytes());
}

/// `mov rax, <counter>; lock inc qword [rax]`.
fn count(code: &mut Vec<u8>, counter: &'static AtomicU64) {
    code.extend_from_slice(&[0x48, 0xB8]);
    code.extend_from_slice(&(counter.as_ptr() as u64).to_le_bytes());
    code.extend_from_slice(&[0xF0, 0x48, 0xFF, 0x00]);
}

const JE: u8 = 0x84;

/// The stub over the world teardown's head (`head`, the table's
/// `WorldUnload::bytes`): its prologue as it was, the registry's check
/// (`registered`, called by its address); a live object goes on at
/// `resume` (the code after the `int3`, with the flags of `jne` taken),
/// a gone one is counted and the function returns 0 by its own epilogue
/// (`add rsp, 30h; pop rbx; pop rdi; pop rsi; ret`) instead of breaking.
fn world_unload_stub(head: &[u8], resume: usize, registered: usize, counter: &'static AtomicU64) -> Vec<u8> {
    // push rsi; push rdi; push rbx; sub rsp, 30h; mov esi, ecx
    let mut code = head[..9].to_vec();
    code.extend_from_slice(&[0x48, 0xB8]); // mov rax, registered
    code.extend_from_slice(&(registered as u64).to_le_bytes());
    code.extend_from_slice(&[0xFF, 0xD0, 0x84, 0xC0]); // call rax; test al, al
    let gone = branch(&mut code, JE);
    code.extend_from_slice(&jump_to(resume));
    let out = code.len();
    aim(&mut code, gone, out);
    count(&mut code, counter);
    code.extend_from_slice(&[0x31, 0xC0]); // xor eax, eax
    code.extend_from_slice(&[0x48, 0x83, 0xC4, 0x30, 0x5B, 0x5F, 0x5E, 0xC3]);
    code
}

/// The stub over the ground check's bytes (`bytes`, the table's
/// `GroundCheck::bytes`): the count's load and test as they were; no
/// contacts takes the check's own way out (`none`) as before; a count with
/// no list (`[rsi]` null) is counted and takes it too, with a count of 0;
/// otherwise the `cmp` as it was and on at `resume`, which reads its flags.
/// `rax` is kept around the counting (pushed below the frame, which the
/// stub does not move).
fn ground_check_stub(bytes: &[u8], resume: usize, none: usize, counter: &'static AtomicU64) -> Vec<u8> {
    // movzx ebx, word [rsi+1Eh]; test bx, bx
    let mut code = bytes[..7].to_vec();
    let no_count = branch(&mut code, JE);
    code.extend_from_slice(&[0x48, 0x83, 0x3E, 0x00]); // cmp qword [rsi], 0
    let no_list = branch(&mut code, JE);
    code.extend_from_slice(&bytes[13..]); // cmp byte [rsp+D8h], 0
    code.extend_from_slice(&jump_to(resume));
    let counted = code.len();
    aim(&mut code, no_list, counted);
    code.push(0x50); // push rax
    count(&mut code, counter);
    code.push(0x58); // pop rax
    let out = code.len();
    aim(&mut code, no_count, out);
    code.extend_from_slice(&[0x31, 0xDB]); // xor ebx, ebx
    code.extend_from_slice(&jump_to(none));
    code
}

/// Whether the null-read guards are wanted (`PALMLINE_TITLE_NULL_GUARDS`,
/// on unless `0`); said once when they are not.
fn null_guards_wanted() -> bool {
    if std::env::var_os(NULL_GUARDS).is_some() && !palmline_core::switch::on(NULL_GUARDS) {
        return false;
    }
    true
}

/// Says in the log, every 10 s at most and only when they grew, how often
/// the guards acted; one thread for both, started with the first guard.
fn report_guards() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new().name("palmline-title-guards".into()).spawn(|| {
            let mut said = (0, 0, 0, 0, 0);
            loop {
                std::thread::sleep(std::time::Duration::from_secs(10));
                let now = (
                    GONE_OBJECTS.load(Ordering::Relaxed),
                    NO_CONTACT_LIST.load(Ordering::Relaxed),
                    GONE_CHILDREN.load(Ordering::Relaxed),
                    TORN_DOWN.load(Ordering::Relaxed),
                    STALE_JOBS.load(Ordering::Relaxed),
                );
                if now.0 != said.0 {
                    tracing::warn!(
                        "title guard: the world teardown met {} object(s) already gone and left them be (title+0x810bb0; the title would have stopped)",
                        now.0
                    );
                }
                if now.1 != said.1 {
                    tracing::warn!(
                        "title guard: {} ground check(s) found contacts counted and no list, and took no ground (title+0x33ae923; the title would have read near 0)",
                        now.1
                    );
                }
                if now.2 != said.2 {
                    tracing::warn!(
                        "title guard: composite entities met {} child(ren) with no vtable and skipped them (title+0xdab0ee / title+0xdab157; the title would have read 0x28)",
                        now.2
                    );
                }
                if now.3 != said.3 {
                    tracing::warn!(
                        "title guard: the frame flip met {} object(s) already torn down and skipped their delete (title+0x9b2af4; the title would have stopped at title+0x21b9c40)",
                        now.3
                    );
                }
                if now.4 != said.4 {
                    tracing::warn!(
                        "title guard: {} title job(s) on objects destroyed while queued skipped before their lock (title+0x27efac; the title would have waited on a garbage lock)",
                        now.4
                    );
                }
                said = now;
            }
        });
        if let Err(e) = spawned {
            tracing::debug!("title guard: no thread to report the guards' counts ({e})");
        }
    });
}

/// Whether `rva..rva + len` lies inside an image of `image_size` bytes.
fn inside(rva: usize, len: usize, image_size: usize) -> bool {
    rva.checked_add(len).is_some_and(|end| end <= image_size)
}

/// Guards the world teardown's destroy of one object in the image at
/// `base` (`palmline_game::hooks::Hooks::world_unload`): loading a save or
/// changing the mode destroys the old world's objects from a list, and
/// destroying one can take others of the list along; the title asks its
/// registry whether each is live and breaks (ending the game) on one that
/// is not. With the guard a gone object is left be and the teardown goes
/// on; a live one is destroyed as before. Only for the build the table is
/// for and only when the function's head is the table's, byte for byte;
/// what was done is said in the log. Call before the title runs.
pub fn world_unload(blake3_hex: &str, base: usize, image_size: usize) {
    const WITHOUT: &str = "an object already gone stops the game as before";
    let Some(w) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.world_unload) else {
        tracing::debug!("title guard: none for this build (world teardown)");
        return;
    };
    if !null_guards_wanted() {
        tracing::info!("title guard: the world teardown is left as the title's ({NULL_GUARDS}=0)");
        return;
    }
    if !inside(w.rva, w.bytes.len(), image_size) || !inside(w.registered_rva, 1, image_size) {
        tracing::warn!("title guard: the world teardown lies outside the image: {WITHOUT}");
        return;
    }
    let stub = world_unload_stub(w.bytes, base + w.rva + w.bytes.len(), base + w.registered_rva, &GONE_OBJECTS);
    // SAFETY: the table is for this exact image (its hash), mapped at
    // `base`; `jump_stub` compares the head (whole instructions, entered
    // only at the function's start) before writing; the stub does what they
    // did and leaves by the title's own code; no title code runs yet.
    match unsafe { palmline_loader::jump_stub(base + w.rva, w.bytes, &stub) } {
        Ok(_) => {
            tracing::info!("title guard: the world teardown at title+{:#x} leaves an object already gone be instead of stopping the game", w.rva);
            report_guards();
        }
        Err(e) => tracing::warn!("title guard: the world teardown at title+{:#x} is left as it is ({e}): {WITHOUT}", w.rva),
    }
}

/// Guards a character's ground check in the image at `base`
/// (`palmline_game::hooks::Hooks::ground_check`): moved at that moment (a
/// teleport), its list of contacts can be gone while their count is not,
/// and the check reads the missing list. With the guard such a check takes
/// its own way out for no contacts (no ground this once; the next check
/// finds it). Only for the build the table is for and only when the bytes
/// and the way out are the table's; what was done is said in the log. Call
/// before the title runs.
pub fn ground_check(blake3_hex: &str, base: usize, image_size: usize) {
    const WITHOUT: &str = "a ground check with no list reads near 0 as before";
    let Some(g) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.ground_check) else {
        tracing::debug!("title guard: none for this build (ground check)");
        return;
    };
    if !null_guards_wanted() {
        tracing::info!("title guard: the ground check is left as the title's ({NULL_GUARDS}=0)");
        return;
    }
    if !inside(g.rva, g.bytes.len(), image_size) || !inside(g.none_rva, g.none_bytes.len(), image_size) {
        tracing::warn!("title guard: the ground check lies outside the image: {WITHOUT}");
        return;
    }
    // SAFETY: inside the mapped image (checked above), read only.
    let none_same = unsafe { std::slice::from_raw_parts((base + g.none_rva) as *const u8, g.none_bytes.len()) } == g.none_bytes;
    if !none_same {
        tracing::warn!("title guard: the ground check's way out at title+{:#x} is not the table's: {WITHOUT}", g.none_rva);
        return;
    }
    let stub = ground_check_stub(g.bytes, base + g.rva + g.bytes.len(), base + g.none_rva, &NO_CONTACT_LIST);
    // SAFETY: the table is for this exact image (its hash), mapped at
    // `base`; `jump_stub` compares the bytes (whole instructions, entered
    // only at the first) before writing; the stub does what they did, on
    // the same frame; no title code runs yet.
    match unsafe { palmline_loader::jump_stub(base + g.rva, g.bytes, &stub) } {
        Ok(_) => {
            tracing::info!("title guard: the ground check at title+{:#x} finds no ground when its list of contacts is gone", g.rva);
            report_guards();
        }
        Err(e) => tracing::warn!("title guard: the ground check at title+{:#x} is left as it is ({e}): {WITHOUT}", g.rva),
    }
}

// ------------------------------------------------------ worker-object pools

/// The switch of [`worker_pools`]: on unless `0`.
const POOL_ROOM: &str = "PALMLINE_POOL_ROOM";

/// The most objects a worker pool may hold: its free list numbers them in 17 bits, and 0x1FFFE
/// marks it empty.
const POOL_MOST: u32 = 0x1_FFF0;

/// How many times the size its configuration asks a worker pool takes.
const POOL_TIMES: u32 = 2;

/// The objects a pool whose configuration asks `asked` holds room for: [`POOL_TIMES`] as many,
/// at most [`POOL_MOST`], and never fewer than asked.
const fn pool_grown(asked: u32) -> u32 {
    let wanted = asked.saturating_mul(POOL_TIMES);
    let most = if asked > POOL_MOST { asked } else { POOL_MOST };
    if wanted > most { most } else { wanted }
}

/// The table's worker pools and the image's base, once [`worker_pools`] found them.
static WORKER_POOLS: std::sync::OnceLock<(palmline_game::hooks::WorkerPools, usize)> = std::sync::OnceLock::new();

/// The size each pool's configuration asked, in the table's order (0: not asked yet).
static POOL_ASKED: [std::sync::atomic::AtomicU32; 3] = [const { std::sync::atomic::AtomicU32::new(0) }; 3];

/// The most objects each pool held in use when looked at, in the table's order.
static POOL_PEAKS: [std::sync::atomic::AtomicU32; 3] = [const { std::sync::atomic::AtomicU32::new(0) }; 3];

/// In place of the title's configuration lookup at the three calls that make the worker pools:
/// its answer, grown for a pool of the table (by the hash asked), and said.
extern "system" fn pool_size(buckets: usize, count: u32, hash: u32, fallback: u32) -> u32 {
    let Some(&(pools, base)) = WORKER_POOLS.get() else { return fallback };
    // SAFETY: the title's lookup of this exact image (compared before the calls were changed),
    // with the arguments its call passed.
    let lookup: extern "system" fn(usize, u32, u32, u32) -> u32 =
        unsafe { std::mem::transmute(base + pools.lookup_rva) };
    let asked = lookup(buckets, count, hash, fallback);
    let Some(at) = pools.pools.iter().position(|p| p.hash == hash) else { return asked };
    let room = pool_grown(asked);
    POOL_ASKED[at].store(asked, Ordering::Relaxed);
    tracing::info!(
        "title guard: the worker pool of {}-byte objects (hash {hash:#010x}) holds {room} objects, its configuration asked {asked} ({POOL_ROOM}=0 keeps that)",
        pools.pools[at].bytes,
    );
    room
}

/// `N` bytes of this process at `address`; `None` where they cannot be read.
#[cfg(windows)]
fn peek<const N: usize>(address: usize) -> Option<[u8; N]> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if address < 0x1_0000 {
        return None;
    }
    let mut value = [0u8; N];
    let mut done = 0usize;
    // SAFETY: the kernel copies at most `N` bytes into `value`, and fails where nothing can be
    // read.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), address as *const _, value.as_mut_ptr().cast(), N, &mut done) };
    (ok != 0 && done == N).then_some(value)
}

#[cfg(not(windows))]
fn peek<const N: usize>(_address: usize) -> Option<[u8; N]> {
    None
}

/// One pool's objects in use and its room, read from the pool its global holds; `None` before
/// the title made it.
fn pool_now(base: usize, pool: &palmline_game::hooks::WorkerPool) -> Option<(u32, u32)> {
    let made = usize::try_from(u64::from_le_bytes(peek::<8>(base + pool.global_rva)?)).ok()?;
    let room = u32::from_le_bytes(peek::<4>(made.checked_add(0xC)?)?);
    let used = u32::from_le_bytes(peek::<4>(made.checked_add(0x10)?)?);
    Some((used, room))
}

/// The pool line: each pool's objects in use, the most seen in use since the start and its
/// room, by the bytes of its objects, and the sizes their configuration asked. `-` for a pool
/// not made yet.
fn pool_line(pools: &palmline_game::hooks::WorkerPools, base: usize, grown: bool) -> Option<String> {
    let mut any = false;
    let parts: Vec<String> = pools
        .pools
        .iter()
        .enumerate()
        .map(|(at, p)| match pool_now(base, p) {
            Some((used, room)) => {
                any = true;
                let most = POOL_PEAKS[at].fetch_max(used, Ordering::Relaxed).max(used);
                format!("{} B {used}/{most}/{room}", p.bytes)
            }
            None => format!("{} B -", p.bytes),
        })
        .collect();
    let asked: Vec<String> = POOL_ASKED.iter().map(|a| a.load(Ordering::Relaxed).to_string()).collect();
    any.then(|| {
        format!(
            "title worker pools (in use/most/room): {}; asked {}; grown {grown} ({POOL_ROOM})",
            parts.join(", "),
            asked.join("/"),
        )
    })
}

/// Starts the thread of the pool line: every 10 s the pools are looked at for their peak, and
/// every 60 s (and at the first look that finds them made) the line is said.
fn report_pools(pools: palmline_game::hooks::WorkerPools, base: usize, grown: bool) {
    let spawned = std::thread::Builder::new().name("palmline-worker-pools".into()).spawn(move || {
        let mut looks = 0u32;
        let mut said = false;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(10));
            looks = looks.wrapping_add(1);
            let line = pool_line(&pools, base, grown);
            if let Some(line) = line
                && (!said || looks.is_multiple_of(6))
            {
                tracing::info!("{line}");
                said = true;
            }
        }
    });
    if let Err(e) = spawned {
        tracing::debug!("title guard: no thread for the worker pool line ({e})");
    }
}

/// Grows the title's three worker-object pools in the image at `base`
/// (`palmline_game::hooks::Hooks::worker_pools`) to twice the size their configuration asks,
/// at most what their free lists can number: [`pool_size`] takes the place of the three calls
/// asking it. A worker that finds one empty stops the title at its own assertion; a session ended
/// so 27 minutes in, seven workers at once. Only for the build the table is for, and only when the
/// lookup's start and each call with the `mov r8d` naming its hash are the table's, byte for
/// byte; a pool whose call differs keeps its size. `PALMLINE_POOL_ROOM=0` leaves the sizes as
/// asked; the pool line is said either way. Call before the title runs.
pub fn worker_pools(blake3_hex: &str, base: usize, image_size: usize) {
    let Some(w) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.worker_pools) else {
        tracing::debug!("hook: none for this build (worker pools)");
        return;
    };
    let grown = !(std::env::var_os(POOL_ROOM).is_some() && !palmline_core::switch::on(POOL_ROOM));
    let fits = inside(w.lookup_rva, w.lookup_start.len(), image_size)
        && w.pools.iter().all(|p| inside(p.names_rva, 6, image_size) && inside(p.call.rva, 5, image_size))
        && w.pools.iter().all(|p| inside(p.global_rva, 8, image_size));
    if !fits {
        tracing::warn!("hook: the worker pools' code lies outside the image; they keep the sizes their configuration asks");
        return;
    }
    if WORKER_POOLS.set((w, base)).is_err() {
        return;
    }
    report_pools(w, base, grown);
    if !grown {
        tracing::info!("hook: the title's worker pools keep the sizes their configuration asks ({POOL_ROOM}=0)");
        return;
    }
    // SAFETY: inside the mapped image (checked above), read only.
    let lookup_same =
        unsafe { std::slice::from_raw_parts((base + w.lookup_rva) as *const u8, w.lookup_start.len()) } == w.lookup_start;
    if !lookup_same {
        tracing::warn!("hook: the worker pools' size lookup at title+{:#x} is not the table's; they keep their sizes", w.lookup_rva);
        return;
    }
    let mut placed = 0;
    for p in &w.pools {
        let mut names = vec![0x41, 0xB8];
        names.extend_from_slice(&p.hash.to_le_bytes());
        // SAFETY: inside the mapped image (checked above), read only.
        let names_same = unsafe { std::slice::from_raw_parts((base + p.names_rva) as *const u8, names.len()) } == names;
        if !names_same {
            tracing::warn!("hook: the worker pool call at title+{:#x} does not name hash {:#010x}; that pool keeps its size", p.call.rva, p.hash);
            continue;
        }
        // SAFETY: a direct call of this exact image to the lookup, compared by `call_site`;
        // `pool_size` takes the lookup's arguments and calls it; no title code runs yet.
        match unsafe { palmline_loader::call_site(base + p.call.rva, &p.call.bytes, pool_size as *const () as usize) } {
            Ok(()) => placed += 1,
            Err(e) => tracing::warn!("hook: the worker pool call at title+{:#x} not changed: {e}; that pool keeps its size", p.call.rva),
        }
    }
    tracing::info!("hook: {placed} of the title's 3 worker pools are made twice the size their configuration asks ({POOL_ROOM}=0 keeps it)");
}

/// Keeps the title's take of a frame batch context from breaking on an
/// empty pool, in the image at `base`, if it is a build we have it for
/// (`palmline_game::hooks::FrameBatchTake`, issue #2989): the take's breakpoint
/// is caught and the take sent back to its test once a context is back
/// (`palmline_loader::frame_batch_take`). Call before the title runs.
/// Registration adds a process-wide exception callback, so it is placed only
/// where the image's own code matches the table byte for byte, and the
/// handler acts on that one breakpoint with the pool reading empty: every
/// other exception goes on to the search as it would, including a debugger's
/// breakpoint anywhere else.
pub fn frame_batch_take(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "a take that finds the frame batch pool empty breaks the title (#2989)";
    let Some(t) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.frame_batch_take.as_ref()) else {
        tracing::debug!("hook: none for this build (frame batch take): {WITHOUT}");
        return;
    };
    let (retest, breaks) = (base + t.retest.rva, base + t.breaks);
    // SAFETY: the table is for this exact image (its hash), mapped at `base`;
    // the test's bytes and the int3 lie in its code.
    let (test, int3) = unsafe { (std::slice::from_raw_parts(retest as *const u8, t.retest.old.len()), *(breaks as *const u8)) };
    if test != t.retest.old || int3 != 0xCC {
        tracing::warn!(
            "hook: frame batch take at title+{:#x} not placed: the take's test or its int3 is not the code expected; {WITHOUT}",
            t.retest.rva
        );
        return;
    }
    let take = palmline_loader::frame_batch_take::EmptyTake {
        pool: base + t.pool,
        free_head: t.free_head,
        free_index: t.free_index,
        free_none: t.free_none,
        breaks,
        retest,
        empty_rsi: t.empty_rsi,
    };
    // SAFETY: the bytes just compared are the take's test of the head (rcx
    // and rax only) and the int3 it jumps to; `pool` is the image's pointer
    // to the pool, which once made stays committed.
    use palmline_loader::frame_batch_take::Install;
    match unsafe { palmline_loader::frame_batch_take::install(take) } {
        Install::Done => tracing::info!(
            site = format_args!("{:#x}", t.breaks),
            "hook: a frame batch take that finds the pool empty waits for a context and tests again (#2989)"
        ),
        Install::AlreadyInstalled => tracing::debug!("hook: frame batch take already in place"),
        Install::RegistrationFailed => tracing::warn!(
            "hook: frame batch take at title+{:#x} not placed: the system did not register the exception handler; {WITHOUT}",
            t.breaks
        ),
    }
}

/// Keeps a frame pool's allocation asked before the pools' set-up wrote its
/// word from stopping the start, in the image at `base`, if it is a build we
/// have it for (`palmline_game::hooks::FramePoolWait`): the allocation's
/// breakpoint with the word read as 0 is caught, and the allocation goes on
/// behind its read once the set-up has written the word
/// (`palmline_loader::frame_pool_wait`). Call before the title runs. Placed
/// only where the image's code matches the table byte for byte; a pool set
/// up and full, and every other exception, go on as they would.
pub fn frame_pool_wait(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "a frame pool asked before its set-up wrote it stops the start";
    let Some(w) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.frame_pool_wait.as_ref()) else {
        tracing::debug!("hook: none for this build (frame pool wait): {WITHOUT}");
        return;
    };
    // SAFETY: the table is for this exact image (its hash), mapped at `base`;
    // the compared bytes lie in its code.
    let matches = |l: &palmline_game::hooks::Load| unsafe { std::slice::from_raw_parts((base + l.rva) as *const u8, l.old.len()) == l.old };
    if !(matches(&w.breaks) && matches(&w.state_read) && matches(&w.flag_test)) {
        tracing::warn!(
            "hook: frame pool wait at title+{:#x} not placed: the allocation's read, test or break is not the code expected; {WITHOUT}",
            w.breaks.rva
        );
        return;
    }
    let wait = palmline_loader::frame_pool_wait::PoolWait {
        breaks: base + w.breaks.rva,
        goes_on: base + w.goes_on,
        states: base + w.states,
        pools: w.pools,
    };
    // SAFETY: the bytes just compared are the allocation's read of the
    // pool's word into r14 (by r12), the flag's test behind it, and the int3;
    // from `goes_on` the allocation makes again what it had made on the way to
    // the break, and the words lie in the image's data.
    use palmline_loader::frame_pool_wait::Install;
    match unsafe { palmline_loader::frame_pool_wait::install(wait) } {
        Install::Done => tracing::info!(
            site = format_args!("{:#x}", w.breaks.rva),
            "hook: a frame pool allocation at the start that finds its pool not yet set up waits for the set-up"
        ),
        Install::AlreadyInstalled => tracing::debug!("hook: frame pool wait already in place"),
        Install::RegistrationFailed => tracing::warn!(
            "hook: frame pool wait at title+{:#x} not placed: the system did not register the exception handler; {WITHOUT}",
            w.breaks.rva
        ),
    }
}

#[cfg(test)]
mod frame_batch_take_tests {
    use crate::hooks::RETAIL_BUILD;

    /// The table's test of the head says what its fields say: the load of
    /// the pool's pointer (RIP-relative), the head's offset, the empty
    /// index compared, and the `je` to the int3.
    #[test]
    fn the_takes_test_names_the_pool_the_head_and_the_int3() {
        let t = palmline_game::hooks::hooks(RETAIL_BUILD).and_then(|h| h.frame_batch_take).expect("the build's entry");
        let code = t.retest.old;
        let rel = |at: usize| i32::from_le_bytes(code[at..at + 4].try_into().unwrap()) as i64;
        assert_eq!(code.len(), 22);
        // mov rcx, [rip+disp32]: the pointer to the pool.
        assert_eq!(&code[..3], &[0x48, 0x8B, 0x0D]);
        assert_eq!(t.retest.rva as i64 + 7 + rel(3), t.pool as i64);
        // mov rax, [rcx+disp8]: the head. disp8 is signed, not a byte value.
        assert_eq!(&code[7..10], &[0x48, 0x8B, 0x41]);
        assert_eq!(code[10] as i8 as i64, t.free_head as i64);
        // cmp eax, imm32: the empty index, inside the index bits. imm32 is an
        // unsigned immediate, not a sign-extended number.
        assert_eq!(code[11], 0x3D);
        assert_eq!(
            u32::from_le_bytes(code[12..16].try_into().unwrap()) as u64,
            t.free_none
        );
        assert_eq!(t.free_none & t.free_index, t.free_none);
        // je rel32 to the int3.
        assert_eq!(&code[16..18], &[0x0F, 0x84]);
        assert_eq!(t.retest.rva as i64 + 22 + rel(18), t.breaks as i64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The empty box fails `min <= max` on all three axes, so the scan's
    /// `vcmpleps; vmovmskps; not al; test al, 7; jne` skips the slot; and it
    /// lies on 16 bytes for `vmovaps`.
    #[test]
    fn the_empty_box_is_skipped_by_the_scans_test() {
        let at = std::ptr::from_ref(&EMPTY_BOUNDS) as usize;
        assert_eq!(at % 16, 0);
        let mut le = 0u8;
        for axis in 0..3 {
            if EMPTY_BOUNDS.min[axis] <= EMPTY_BOUNDS.max[axis] {
                le |= 1 << axis;
            }
        }
        assert_eq!(!le & 7, 7);
    }

    /// The guarded getter gives the getter's answer for a pointer and the
    /// empty box for null.
    #[test]
    fn the_guarded_getter_adds_the_offset_or_gives_the_empty_box() {
        // SAFETY: the stub reads rcx and returns rax, as this signature says.
        let getter: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(bounds_or_empty as *const ()) };
        assert_eq!(getter(0x1234_5000), 0x1234_5070);
        assert_eq!(getter(0), std::ptr::from_ref(&EMPTY_BOUNDS) as usize);
    }

    /// Executable memory for a stub test: `entry` at 0 (then a jump to the
    /// stub), the title's code that follows the guarded bytes at 64, its
    /// way out at 128, the stub at 192.
    struct Harness(*mut u8);

    impl Drop for Harness {
        fn drop(&mut self) {
            use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
            // SAFETY: our allocation.
            unsafe { VirtualFree(self.0.cast(), 0, MEM_RELEASE) };
        }
    }

    impl Harness {
        fn new(entry: &[u8], on: &[u8], out: &[u8], make: impl FnOnce(usize, usize) -> Vec<u8>) -> Self {
            use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
            use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            // SAFETY: a fresh page of ours, written inside its 512 bytes.
            unsafe {
                let p = VirtualAlloc(std::ptr::null(), 512, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE).cast::<u8>();
                assert!(!p.is_null());
                let h = Self(p);
                let stub = make(p.add(64) as usize, p.add(128) as usize);
                let to_stub = jump_to(p.add(192) as usize);
                for (offset, bytes) in [(0, entry), (entry.len(), &to_stub[..]), (64, on), (128, out), (192, &stub[..])] {
                    assert!(offset + bytes.len() <= 512);
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.add(offset), bytes.len());
                }
                FlushInstructionCache(GetCurrentProcess(), p.cast(), 512);
                h
            }
        }

        fn call(&self, a: usize, b: usize) -> u64 {
            // SAFETY: the harness's code is a function of two arguments.
            let f: extern "system" fn(usize, usize) -> u64 = unsafe { std::mem::transmute(self.0) };
            f(a, b)
        }
    }

    extern "system" fn registered(handle: u32) -> u8 {
        u8::from(handle != 7)
    }

    /// The table's head of the world teardown, from sixm's
    /// `native_guards.rs` (the call's displacement is not run: the stub
    /// calls the check by its address).
    const WORLD_HEAD: [u8; 19] = [
        0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x89, 0xCE, 0xE8, 0x22, 0x5A, 0x75, 0x04, 0x84, 0xC0, 0x75, 0x01, 0xCC,
    ];

    /// A gone object returns 0 through the function's own epilogue and is
    /// counted; live ones go on to the code after the break.
    #[test]
    fn an_object_already_gone_is_left_be_and_the_next_is_destroyed() {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        // What the title does on from its check, with its own frame's end:
        // mov eax, esi; add rsp, 30h; pop rbx; pop rdi; pop rsi; ret.
        let on = [0x89, 0xF0, 0x48, 0x83, 0xC4, 0x30, 0x5B, 0x5F, 0x5E, 0xC3];
        let h = Harness::new(&[], &on, &[0xCC], |resume, _| {
            world_unload_stub(&WORLD_HEAD, resume, registered as *const () as usize, &COUNT)
        });
        assert_eq!(h.call(7, 0), 0, "gone: the check's own no");
        assert_eq!(COUNT.load(Ordering::Relaxed), 1);
        assert_eq!(h.call(0xFB797, 0), 0xFB797);
        assert_eq!(h.call(0xFB798, 0), 0xFB798);
        assert_eq!(COUNT.load(Ordering::Relaxed), 1);
    }

    /// From sixm: no list with a count takes the way out with no contacts
    /// and is counted; the flag compared after the count reaches the code
    /// that follows.
    #[test]
    fn a_ground_check_without_its_list_finds_no_ground() {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let g = palmline_game::hooks::hooks(crate::hooks::RETAIL_BUILD)
            .and_then(|h| h.ground_check)
            .expect("the retail build's ground check");
        // rbx, rsi kept; rsi = the contacts; the second argument at +D8h,
        // where the title's frame has its flag.
        let entry = [
            0x53, 0x56, 0x48, 0x81, 0xEC, 0xE8, 0, 0, 0, // push rbx; push rsi; sub rsp, E8h
            0x48, 0x89, 0xCE, // mov rsi, rcx
            0x88, 0x94, 0x24, 0xD8, 0, 0, 0, // mov [rsp+D8h], dl
        ];
        let end = [0x48, 0x81, 0xC4, 0xE8, 0, 0, 0, 0x5E, 0x5B, 0xC3];
        // setne al; movzx eax, al; shl eax, 16; or eax, ebx: the flag, the count.
        let on = [&[0x0F, 0x95, 0xC0, 0x0F, 0xB6, 0xC0, 0xC1, 0xE0, 0x10, 0x09, 0xD8][..], &end].concat();
        // The title's own way out, then movzx eax, al.
        let none = [g.none_bytes, &[0x0F, 0xB6, 0xC0], &end].concat();
        let h = Harness::new(&entry, &on, &none, |resume, out| ground_check_stub(g.bytes, resume, out, &COUNT));
        let list = [0u64; 8];
        let contacts = |list: usize, count: u64| [list, 0, 0, (count << 48) as usize];
        let call = |c: &[usize; 4], flag: usize| h.call(c.as_ptr() as usize, flag);
        let at = list.as_ptr() as usize;
        assert_eq!(call(&contacts(at, 3), 0), 3);
        assert_eq!(call(&contacts(at, 3), 1), (1 << 16) | 3);
        assert_eq!(call(&contacts(at, 0), 0), 0);
        assert_eq!(COUNT.load(Ordering::Relaxed), 0);
        assert_eq!(call(&contacts(0, 3), 0), 0, "a count and no list");
        assert_eq!(COUNT.load(Ordering::Relaxed), 1);
    }

    /// A worker pool takes twice the size asked, at most what its free list can number, and
    /// never less than asked.
    #[test]
    fn worker_pools_take_twice_the_size_asked() {
        assert_eq!(pool_grown(0), 0);
        assert_eq!(pool_grown(1), 2);
        assert_eq!(pool_grown(20_000), 40_000);
        assert_eq!(pool_grown(POOL_MOST / 2 + 1), POOL_MOST);
        assert_eq!(pool_grown(POOL_MOST), POOL_MOST);
        assert_eq!(pool_grown(POOL_MOST + 5), POOL_MOST + 5);
        assert_eq!(pool_grown(u32::MAX), u32::MAX);
    }

    /// The table's head of the world teardown is the one the stub test
    /// runs.
    #[test]
    fn the_world_teardown_test_runs_the_tables_head() {
        let w = palmline_game::hooks::hooks(crate::hooks::RETAIL_BUILD)
            .and_then(|h| h.world_unload)
            .expect("the retail build's world teardown");
        assert_eq!(w.bytes, WORLD_HEAD);
    }
}

// ------------------------------------------------------------ child guard

/// The switch of [`child_guard`]: on unless `0`.
const CHILD_GUARD: &str = "PALMLINE_CHILD_GUARD";

/// `add qword [rsp], <by>; ret`: back to the title `by` bytes past where
/// the call over the site returns.
fn skip_return(code: &mut Vec<u8>, by: u8) {
    code.extend_from_slice(&[0x48, 0x83, 0x04, 0x24, by, 0xC3]);
}

/// The stub called over the first loop's `mov rax, [r15]; call [rax+28h]`
/// (the table's `pass_on.bytes`): a child with a vtable gets the call as
/// before (a jump, so the callee returns where the call would have); one
/// with none is counted and the loop goes on at its test (`by` bytes past
/// the return), past the copy of the state into the child. `rax` is free
/// there (the test loads it again).
fn pass_on_stub(by: u8, counter: &'static AtomicU64) -> Vec<u8> {
    // mov rax, [r15]; test rax, rax; jz +3; jmp [rax+28h]
    let mut code = vec![0x49, 0x8B, 0x07, 0x48, 0x85, 0xC0, 0x74, 0x03, 0xFF, 0x60, 0x28];
    count(&mut code, counter);
    skip_return(&mut code, by);
    code
}

/// The stub called over the second loop's `mov edx, <type>` (the table's
/// `ask.bytes`, kept): a child with a vtable is asked as before; one with
/// none is counted and the loop goes on at its next child (`by` bytes past
/// the return), with `rax` as it was.
fn ask_stub(site: &[u8], by: u8, counter: &'static AtomicU64) -> Vec<u8> {
    // cmp qword [rdi], 0; je <skip>
    let mut code = vec![0x48, 0x83, 0x3F, 0x00, 0x74, site.len() as u8 + 1];
    code.extend_from_slice(site); // mov edx, <type>
    code.push(0xC3);
    code.push(0x50); // push rax
    count(&mut code, counter);
    code.push(0x58); // pop rax
    skip_return(&mut code, by);
    code
}

/// Guards a composite entity's two loops over its children in the image at
/// `base` (`palmline_game::hooks::Hooks::child_guard`): a child whose
/// vtable is null (gone, its memory given back or cleared) is skipped,
/// nothing is called on it and nothing is written to it, instead of the
/// title faulting with a read of 0x28. Only for the build the table is for
/// and only when the sites and the places they go on at are the table's,
/// byte for byte; `PALMLINE_CHILD_GUARD=0` leaves both as they are. Call
/// before the title runs.
pub fn child_guard(blake3_hex: &str, base: usize, image_size: usize) {
    const WITHOUT: &str = "a child with no vtable ends the game as before";
    let Some(c) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.child_guard) else {
        tracing::debug!("title guard: none for this build (composite children)");
        return;
    };
    if std::env::var_os(CHILD_GUARD).is_some() && !palmline_core::switch::on(CHILD_GUARD) {
        tracing::info!("title guard: a composite entity's children are left as the title's ({CHILD_GUARD}=0)");
        return;
    }
    let sites = [c.pass_on, c.ask];
    for s in sites {
        if !inside(s.rva, s.bytes.len(), image_size) || !inside(s.skip_rva, s.skip_bytes.len(), image_size) {
            tracing::warn!("title guard: a composite entity's loop lies outside the image: {WITHOUT}");
            return;
        }
        // SAFETY: inside the mapped image (checked above), read only.
        let same = unsafe { std::slice::from_raw_parts((base + s.skip_rva) as *const u8, s.skip_bytes.len()) } == s.skip_bytes;
        let by = s.skip_rva.checked_sub(s.rva + 5).and_then(|by| u8::try_from(by).ok()).filter(|&by| by < 0x80);
        if !same || by.is_none() {
            tracing::warn!("title guard: a composite entity's loop at title+{:#x} is not the table's: {WITHOUT}", s.rva);
            return;
        }
    }
    let by = |s: palmline_game::hooks::SkipSite| (s.skip_rva - (s.rva + 5)) as u8;
    let stubs = [pass_on_stub(by(c.pass_on), &GONE_CHILDREN), ask_stub(c.ask.bytes, by(c.ask), &GONE_CHILDREN)];
    let mut placed = 0;
    for (s, stub) in sites.iter().zip(&stubs) {
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`; `call_stub` compares the bytes (whole instructions, entered
        // only at the first) before writing; the stub does what they did
        // for a child with a vtable; no title code runs yet.
        match unsafe { palmline_loader::call_stub(base + s.rva, s.bytes, stub) } {
            Ok(()) => placed += 1,
            Err(e) => tracing::warn!("title guard: a composite entity's loop at title+{:#x} is left as it is ({e})", s.rva),
        }
    }
    if placed == sites.len() {
        tracing::info!(
            "title guard: composite entities skip a child with no vtable (title+{:#x}, title+{:#x}; {CHILD_GUARD}=0 leaves them out)",
            c.pass_on.rva,
            c.ask.rva
        );
        report_guards();
    }
}

#[cfg(test)]
mod child_guard_tests {
    use super::*;

    static NONE: AtomicU64 = AtomicU64::new(0);

    /// The stubs are those of the disassembly: the call kept for a child
    /// with a vtable, the way on `by` bytes past the return for one
    /// without, and room in a stub slot.
    #[test]
    fn the_child_stubs_skip_by_the_tables_distance() {
        let p = pass_on_stub(0x2C, &NONE);
        assert_eq!(p[..11], [0x49, 0x8B, 0x07, 0x48, 0x85, 0xC0, 0x74, 0x03, 0xFF, 0x60, 0x28]);
        assert_eq!(p[p.len() - 6..], [0x48, 0x83, 0x04, 0x24, 0x2C, 0xC3]);
        let a = ask_stub(&[0xBA, 0x90, 0x82, 0x45, 0x1D], 0x3A, &NONE);
        // cmp qword [rdi], 0; je over `mov edx, ..; ret`
        assert_eq!(a[..6], [0x48, 0x83, 0x3F, 0x00, 0x74, 6]);
        assert_eq!(a[6..12], [0xBA, 0x90, 0x82, 0x45, 0x1D, 0xC3]);
        assert_eq!(a[12], 0x50);
        assert_eq!(a[a.len() - 7..], [0x58, 0x48, 0x83, 0x04, 0x24, 0x3A, 0xC3]);
        assert!(p.len() <= 48 && a.len() <= 48, "{} / {}", p.len(), a.len());
    }
}

// ------------------------------------------------------- frame flip guard

/// The switch of [`frame_flip`]: on unless `0`.
const FLIP_GUARD: &str = "PALMLINE_FLIP_GUARD";

/// A per-frame flip of two buffers resets the one it moves to and deletes
/// that buffer's object at +18h through its vtable: `mov rcx, [rsi+18h];
/// test rcx, rcx; jz <past the call>; mov rax, [rcx]; mov edx, 1`, then the
/// delete's `call [rax]` ([`FLIP_CALL`]) and the slot cleared after it.
/// Whole instructions; the `jz` lands right after the call.
const FLIP_AT: usize = 0x9B_2AF4;
const FLIP_BYTES: [u8; 17] = [0x48, 0x8B, 0x4E, 0x18, 0x48, 0x85, 0xC9, 0x74, 0x0A, 0x48, 0x8B, 0x01, 0xBA, 0x01, 0x00, 0x00, 0x00];
/// The title's `call [rax]` right after [`FLIP_BYTES`]; it stays the
/// title's own, so the destructor returns into the title's frame.
const FLIP_CALL: [u8; 2] = [0xFF, 0x10];
/// The title's stop (`ud2`): the first entry of an abstract base's vtable,
/// which an object already torn down is left with.
const STOP_AT: usize = 0x21B_9C40;
const STOP_BYTES: [u8; 2] = [0x0F, 0x0B];

/// The stub over [`FLIP_BYTES`]: their loads and test as they were; an
/// object whose first vtable entry is `stop` is counted and the delete is
/// skipped (on at `after`, past the call, where the slot is cleared as
/// before); any other goes back to the title's own `call [rax]` at
/// `call_at` with `rcx`, `rax` and `edx` as the bytes left them. `r8`, which
/// the stub uses for the compare, is not kept across the title's call
/// either. The stub calls nothing itself.
fn flip_stub(call_at: usize, after: usize, stop: usize, counter: &'static AtomicU64) -> Vec<u8> {
    let mut code = FLIP_BYTES[..7].to_vec(); // mov rcx, [rsi+18h]; test rcx, rcx
    let none = branch(&mut code, JE);
    code.extend_from_slice(&FLIP_BYTES[9..12]); // mov rax, [rcx]
    code.extend_from_slice(&[0x49, 0xB8]); // mov r8, stop
    code.extend_from_slice(&(stop as u64).to_le_bytes());
    code.extend_from_slice(&[0x4C, 0x39, 0x00]); // cmp [rax], r8
    let gone = branch(&mut code, JE);
    code.extend_from_slice(&FLIP_BYTES[12..]); // mov edx, 1
    code.extend_from_slice(&jump_to(call_at));
    let counted = code.len();
    aim(&mut code, gone, counted);
    count(&mut code, counter);
    let out = code.len();
    aim(&mut code, none, out);
    code.extend_from_slice(&jump_to(after));
    code
}

/// Guards the frame flip's delete in the image at `base`: after fast
/// teleports the object it deletes can be torn down already, and the call
/// through its vtable reaches the title's stop, which ends the game. With
/// the guard such an object's delete is skipped (its slot is cleared as
/// before); any other is deleted by the title's own call. Only for build
/// 1.0.2.1 and only when the flip's bytes, the call after them and the stop
/// are as expected, byte for byte; `PALMLINE_FLIP_GUARD=0` leaves it out.
/// Call before the title runs.
pub fn frame_flip(blake3_hex: &str, base: usize, image_size: usize) {
    const WITHOUT: &str = "an object already torn down ends the game as before";
    if blake3_hex != crate::hooks::RETAIL_BUILD {
        tracing::debug!("title guard: none for this build (frame flip)");
        return;
    }
    if palmline_core::switch::asked(FLIP_GUARD) == Some(false) {
        tracing::info!("title guard: the frame flip is left as the title's ({FLIP_GUARD}=0)");
        return;
    }
    let call_at = FLIP_AT + FLIP_BYTES.len();
    if !inside(FLIP_AT, FLIP_BYTES.len() + FLIP_CALL.len(), image_size) || !inside(STOP_AT, STOP_BYTES.len(), image_size) {
        tracing::warn!("title guard: the frame flip lies outside the image: {WITHOUT}");
        return;
    }
    // SAFETY: inside the mapped image (checked above), read only.
    let (call, stop) = unsafe {
        (
            std::slice::from_raw_parts((base + call_at) as *const u8, FLIP_CALL.len()),
            std::slice::from_raw_parts((base + STOP_AT) as *const u8, STOP_BYTES.len()),
        )
    };
    if call != FLIP_CALL || stop != STOP_BYTES {
        tracing::warn!("title guard: the frame flip's call or the title's stop is not as expected: {WITHOUT}");
        return;
    }
    let stub = flip_stub(base + call_at, base + call_at + FLIP_CALL.len(), base + STOP_AT, &TORN_DOWN);
    // SAFETY: build 1.0.2.1 (its hash), mapped at `base`; `jump_stub`
    // compares the bytes (whole instructions; the only branch into the
    // code around them, their own `jz`, lands past the call) before
    // writing; the stub does what they did, on the same frame, and leaves by
    // the title's own code; no title code runs yet.
    match unsafe { palmline_loader::jump_stub(base + FLIP_AT, &FLIP_BYTES, &stub) } {
        Ok(_) => {
            tracing::info!("title guard: the frame flip at title+{FLIP_AT:#x} skips deleting an object already torn down ({FLIP_GUARD}=0 leaves it out)");
            report_guards();
        }
        Err(e) => tracing::warn!("title guard: the frame flip at title+{FLIP_AT:#x} is left as it is ({e}): {WITHOUT}"),
    }
}

#[cfg(test)]
mod frame_flip_tests {
    use super::*;

    static TORN: AtomicU64 = AtomicU64::new(0);
    static DELETES: AtomicU64 = AtomicU64::new(0);
    static FLAG: AtomicU64 = AtomicU64::new(0);
    /// Where the title's stop would be: only compared, never run.
    static STOP: [u8; 2] = STOP_BYTES;

    extern "system" fn delete(_this: usize, flag: u32) {
        DELETES.fetch_add(1, Ordering::SeqCst);
        FLAG.store(u64::from(flag), Ordering::SeqCst);
    }

    /// The flip in a page of ours: at 0 `push rsi; sub rsp, 20h; mov rsi,
    /// rcx` (the holder) and the jump to the stub; at 64 the title's `call
    /// [rax]` and right after it the function's end; the stub at 128. A
    /// function of the holder.
    struct Flip(*mut u8);

    impl Drop for Flip {
        fn drop(&mut self) {
            use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
            // SAFETY: our allocation.
            unsafe { VirtualFree(self.0.cast(), 0, MEM_RELEASE) };
        }
    }

    impl Flip {
        fn new() -> Self {
            use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
            use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            let entry = [0x56, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x89, 0xCE];
            // call [rax]; add rsp, 20h; pop rsi; ret
            let call = [0xFF, 0x10, 0x48, 0x83, 0xC4, 0x20, 0x5E, 0xC3];
            // SAFETY: a fresh page of ours, written inside its 512 bytes.
            unsafe {
                let p = VirtualAlloc(std::ptr::null(), 512, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE).cast::<u8>();
                assert!(!p.is_null());
                let f = Self(p);
                let stub = flip_stub(p.add(64) as usize, p.add(64 + FLIP_CALL.len()) as usize, STOP.as_ptr() as usize, &TORN);
                let to_stub = jump_to(p.add(128) as usize);
                for (offset, bytes) in [(0, &entry[..]), (entry.len(), &to_stub[..]), (64, &call[..]), (128, &stub[..])] {
                    assert!(offset + bytes.len() <= 512);
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.add(offset), bytes.len());
                }
                FlushInstructionCache(GetCurrentProcess(), p.cast(), 512);
                f
            }
        }

        /// Runs the flip on a holder whose object at +18h is `object`.
        fn run(&self, object: usize) {
            let holder = [0usize, 0, 0, object];
            // SAFETY: the page's code is a function of one argument.
            let f: extern "system" fn(usize) = unsafe { std::mem::transmute(self.0) };
            f(holder.as_ptr() as usize);
        }
    }

    /// No object: nothing deleted, nothing counted. A live one: the title's
    /// own call with edx 1. One whose first vtable entry is the stop: no
    /// delete, counted.
    #[test]
    fn the_flip_skips_an_object_torn_down_and_deletes_a_live_one() {
        let flip = Flip::new();
        flip.run(0);
        assert_eq!((DELETES.load(Ordering::SeqCst), TORN.load(Ordering::SeqCst)), (0, 0));
        let live_vtable = [delete as *const () as usize];
        let live = [live_vtable.as_ptr() as usize];
        flip.run(live.as_ptr() as usize);
        assert_eq!((DELETES.load(Ordering::SeqCst), FLAG.load(Ordering::SeqCst), TORN.load(Ordering::SeqCst)), (1, 1, 0));
        let torn_vtable = [STOP.as_ptr() as usize];
        let torn = [torn_vtable.as_ptr() as usize];
        flip.run(torn.as_ptr() as usize);
        assert_eq!((DELETES.load(Ordering::SeqCst), TORN.load(Ordering::SeqCst)), (1, 1));
        flip.run(live.as_ptr() as usize);
        assert_eq!((DELETES.load(Ordering::SeqCst), TORN.load(Ordering::SeqCst)), (2, 1));
    }

    /// The stub keeps the bytes' loads, and its ways out are the jumps to
    /// the title's own call and past it; it fits a jump stub.
    #[test]
    fn the_stub_keeps_the_titles_call() {
        let (call_at, after) = (0x1111_2222_3333_4444, 0x1111_2222_3333_4446);
        let stub = flip_stub(call_at, after, 0xAAAA_BBBB_CCCC_DDDD, &TORN);
        assert_eq!(stub[..7], FLIP_BYTES[..7]);
        let to_call = jump_to(call_at);
        let past = jump_to(after);
        assert_eq!(stub.windows(14).filter(|w| *w == to_call).count(), 1);
        assert_eq!(&stub[stub.len() - 14..], past, "the last way out is past the call");
        // mov edx, 1 right before the jump to the call, as the bytes left it.
        let at = stub.windows(14).position(|w| w == to_call).unwrap();
        assert_eq!(stub[at - 5..at], FLIP_BYTES[12..]);
        assert!(stub.len() <= palmline_loader::MAX_JUMP_STUB);
        // The bytes' own jz lands right after the call.
        assert_eq!((FLIP_BYTES[7], 9 + FLIP_BYTES[8] as usize), (0x74, FLIP_BYTES.len() + FLIP_CALL.len()));
    }

    /// Build 1.0.2.1's executable as `PALMLINE_TEST_GAME_EXE` names it (read
    /// only): the flip's bytes, the call after them and the stop are the
    /// file's. Nothing to compare without the variable.
    #[test]
    fn the_flip_is_the_executables_when_one_is_given() {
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
        assert_eq!(read(FLIP_AT, FLIP_BYTES.len()), FLIP_BYTES);
        assert_eq!(read(FLIP_AT + FLIP_BYTES.len(), FLIP_CALL.len()), FLIP_CALL);
        assert_eq!(read(STOP_AT, STOP_BYTES.len()), STOP_BYTES);
    }
}

// ------------------------------------------------------- stale-job guard

/// The switch of [`stale_jobs`]: on unless `0`.
const STALE_JOB_GUARD: &str = "PALMLINE_STALE_JOB_GUARD";

/// A title job worker's take of its subject's lock: `mov rcx, r13` (the
/// lock, at +10h of the subject in r15), the `call` of the lock
/// ([`STALE_LOCK_CALL`], at [`STALE_AT`]), the skip test of a subject in
/// state 3, the virtual call of its method and the unlock. Whole
/// instructions; the test's own `je` lands at the unlock.
const STALE_CONTEXT_AT: usize = 0x27_EFA9;
const STALE_CONTEXT: [u8; 32] = [
    0x4C, 0x89, 0xE9, 0xE8, 0x8F, 0x5B, 0xD8, 0xFF, 0x41, 0x83, 0x7F, 0x0C, 0x03, 0x74, 0x09, 0x49, 0x8B, 0x07, 0x4C, 0x89, 0xF9,
    0xFF, 0x50, 0x08, 0x4C, 0x89, 0xE9, 0xE8, 0xE7, 0xEA, 0xB1, 0x04,
];
/// The lock's call, the jump stub's site.
const STALE_AT: usize = 0x27_EFAC;
const STALE_LOCK_CALL: [u8; 5] = [0xE8, 0x8F, 0x5B, 0xD8, 0xFF];
/// The title's lock (`push r15; push r14; push rsi; push rdi; push rbp;
/// push rbx`), the call's target.
const STALE_LOCK_AT: usize = 0x4B40;
const STALE_LOCK_HEAD: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53];
/// After the unlock: where a job goes on when it is done, holding no lock.
const STALE_AFTER_UNLOCK: usize = 0x27_EFC9;
/// The title's `.rdata`, where every vtable lies.
const STALE_RDATA_AT: usize = 0x5F4_1000;
const STALE_RDATA_BYTES: u32 = 0x8A_0C0C;

/// How often a job's subject was found destroyed and its job skipped.
static STALE_JOBS: AtomicU64 = AtomicU64::new(0);

/// The jump stub over the lock's call: a subject (its vtable word at the
/// lock's -10h) whose vtable lies in `rdata` (`start`, `bytes`) gets its
/// lock taken as before: the call's return address (`back`) is pushed and
/// the title's lock (`lock`) is entered, so it returns where the call would
/// have. One outside `.rdata` has been destroyed while its job was queued
/// (0, or a free lock word): it is counted and the job goes on at `after`,
/// past the unlock, as a job that is done, its lock never touched. `rax`,
/// `r11` and the flags are used; the lock would not keep them either.
fn stale_job_stub(rdata: (usize, u32), lock: usize, back: usize, after: usize, counter: &'static AtomicU64) -> Vec<u8> {
    assert!(rdata.1 < 0x8000_0000, "an rdata size a sign-extended compare takes");
    let mut code = vec![0x48, 0x8B, 0x41, 0xF0]; // mov rax, [rcx-10h]
    code.extend_from_slice(&[0x49, 0xBB]); // mov r11, <rdata start>
    code.extend_from_slice(&(rdata.0 as u64).to_le_bytes());
    code.extend_from_slice(&[0x4C, 0x29, 0xD8]); // sub rax, r11
    code.extend_from_slice(&[0x48, 0x3D]); // cmp rax, <rdata bytes>
    code.extend_from_slice(&rdata.1.to_le_bytes());
    let live = branch(&mut code, 0x82); // jb <live>
    count(&mut code, counter);
    code.extend_from_slice(&jump_to(after));
    let at = code.len();
    aim(&mut code, live, at);
    code.extend_from_slice(&[0x48, 0xB8]); // mov rax, <back>
    code.extend_from_slice(&(back as u64).to_le_bytes());
    code.push(0x50); // push rax
    code.extend_from_slice(&jump_to(lock));
    code
}

/// Guards the title job worker's take of its subject's lock in the image
/// at `base`: a subject destroyed while its job was queued has a vtable
/// word of 0 or a free lock word, and its lock word is garbage, so taking
/// it could spin or sleep until the title's 30 s watchdog ended the game
/// (and a lock taken led to a faulting virtual call). With the guard such
/// a job is skipped as done, before its lock; a live subject's job runs as
/// before. A subject destroyed in the short time after the check still
/// faults at the virtual call; the loader's handler then takes the title's
/// own skip branch (`palmline_loader::enable_stale_job_recovery`). Only for
/// build 1.0.2.1 and only when the worker's code and the lock's head are as
/// expected, byte for byte; `PALMLINE_STALE_JOB_GUARD=0` leaves both out.
/// Call after `palmline_loader::report_crashes`, before the title runs.
pub fn stale_jobs(blake3_hex: &str, base: usize, image_size: usize) {
    const WITHOUT: &str = "a job on a destroyed object waits for its lock as before";
    if blake3_hex != crate::hooks::RETAIL_BUILD {
        tracing::debug!("title guard: none for this build (stale jobs)");
        return;
    }
    if palmline_core::switch::asked(STALE_JOB_GUARD) == Some(false) {
        tracing::info!("title guard: title jobs on destroyed objects are left as the title's ({STALE_JOB_GUARD}=0)");
        return;
    }
    if !inside(STALE_CONTEXT_AT, STALE_CONTEXT.len(), image_size)
        || !inside(STALE_LOCK_AT, STALE_LOCK_HEAD.len(), image_size)
        || !inside(STALE_RDATA_AT, STALE_RDATA_BYTES as usize, image_size)
    {
        tracing::warn!("title guard: the job worker lies outside the image: {WITHOUT}");
        return;
    }
    // SAFETY: inside the mapped image (checked above), read only.
    let (context, lock) = unsafe {
        (
            std::slice::from_raw_parts((base + STALE_CONTEXT_AT) as *const u8, STALE_CONTEXT.len()),
            std::slice::from_raw_parts((base + STALE_LOCK_AT) as *const u8, STALE_LOCK_HEAD.len()),
        )
    };
    if context != STALE_CONTEXT || lock != STALE_LOCK_HEAD {
        tracing::warn!("title guard: the job worker at title+{STALE_AT:#x} or the lock it calls is not as expected: {WITHOUT}");
        return;
    }
    let recovery = palmline_loader::enable_stale_job_recovery(blake3_hex, base);
    let stub = stale_job_stub(
        (base + STALE_RDATA_AT, STALE_RDATA_BYTES),
        base + STALE_LOCK_AT,
        base + STALE_AT + STALE_LOCK_CALL.len(),
        base + STALE_AFTER_UNLOCK,
        &STALE_JOBS,
    );
    // SAFETY: build 1.0.2.1 (its hash), mapped at `base`; `jump_stub`
    // compares the call's bytes (one whole instruction, no branch into it)
    // before writing; for a live subject the stub makes the call the title
    // made, with the same return address and registers the lock reads; no
    // title code runs yet.
    match unsafe { palmline_loader::jump_stub(base + STALE_AT, &STALE_LOCK_CALL, &stub) } {
        Ok(_) => {
            tracing::info!(
                recovery,
                "title guard: a title job whose object was destroyed while queued is skipped before its lock (title+{STALE_AT:#x}; {STALE_JOB_GUARD}=0 leaves it out)"
            );
            report_guards();
        }
        Err(e) => tracing::warn!(recovery, "title guard: the job worker at title+{STALE_AT:#x} is left as it is ({e}): {WITHOUT}"),
    }
}

#[cfg(test)]
mod stale_job_tests {
    use super::*;

    static SKIPPED: AtomicU64 = AtomicU64::new(0);

    /// The title's lock as the test has it: counts its calls at the lock's +8.
    extern "system" fn lock(at: usize) {
        // SAFETY: the test's subject, live for the call.
        unsafe { std::ptr::write_volatile((at + 8) as *mut u64, std::ptr::read_volatile((at + 8) as *const u64) + 1) };
    }

    /// The worker in a page of ours: at 0 `sub rsp, 28h` and the jump to
    /// the stub where the lock's call was; at 9, where the call returns,
    /// `mov eax, 1`; at 33, past the unlock, `mov eax, 2`; each then `add
    /// rsp, 28h; ret`. The stub at 128. A function of the lock.
    struct Worker(*mut u8);

    impl Drop for Worker {
        fn drop(&mut self) {
            use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
            // SAFETY: our allocation.
            unsafe { VirtualFree(self.0.cast(), 0, MEM_RELEASE) };
        }
    }

    impl Worker {
        fn new(rdata: (usize, u32)) -> Self {
            use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
            use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            // SAFETY: a fresh page of ours, written inside its 512 bytes.
            unsafe {
                let p = VirtualAlloc(std::ptr::null(), 512, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE).cast::<u8>();
                assert!(!p.is_null());
                let w = Self(p);
                std::ptr::write_bytes(p, 0xCC, 512);
                let stub = stale_job_stub(rdata, lock as *const () as usize, p.add(9) as usize, p.add(33) as usize, &SKIPPED);
                let to_stub = (128i32 - 9).to_le_bytes();
                let head = [0x48, 0x83, 0xEC, 0x28, 0xE9, to_stub[0], to_stub[1], to_stub[2], to_stub[3]];
                let back = [0xB8, 1, 0, 0, 0, 0x48, 0x83, 0xC4, 0x28, 0xC3];
                let after = [0xB8, 2, 0, 0, 0, 0x48, 0x83, 0xC4, 0x28, 0xC3];
                for (offset, bytes) in [(0, &head[..]), (9, &back[..]), (33, &after[..]), (128, &stub[..])] {
                    assert!(offset + bytes.len() <= 512);
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.add(offset), bytes.len());
                }
                FlushInstructionCache(GetCurrentProcess(), p.cast(), 512);
                w
            }
        }

        fn run(&self, lock: usize) -> u32 {
            // SAFETY: the page's code is a function of one argument.
            let f: extern "system" fn(usize) -> u32 = unsafe { std::mem::transmute(self.0) };
            f(lock)
        }
    }

    /// A live subject's lock is taken and the call returns where it would
    /// have; one with a vtable word of 0 or a free lock word is skipped past
    /// the unlock, its lock untouched, and counted.
    #[test]
    fn a_destroyed_subject_is_skipped_before_its_lock() {
        let rdata = [0u64; 4];
        let worker = Worker::new((rdata.as_ptr() as usize, 32));
        let live = rdata.as_ptr() as u64 + 8;
        for (vtable, expected, locks) in [(live, 1, 1), (0, 2, 0), (0xFFFF_FFFF_0000_0000, 2, 0), (live + 32, 2, 0)] {
            // The vtable word, the state, then the lock at +10h (its +8 counts the lock's calls).
            let mut subject = [vtable, 0, 0, 0];
            let before = SKIPPED.load(Ordering::SeqCst);
            assert_eq!(worker.run(subject.as_mut_ptr() as usize + 0x10), expected, "{vtable:#x}");
            // SAFETY: the array is live; the test's lock wrote it behind the compiler's back.
            assert_eq!(unsafe { std::ptr::read_volatile(&subject[3]) }, locks, "{vtable:#x}");
            assert_eq!(SKIPPED.load(Ordering::SeqCst) - before, 1 - locks, "{vtable:#x}");
        }
    }

    /// The sites lie where the context says, the call names the lock, and
    /// the stub fits a jump stub.
    #[test]
    fn the_sites_are_the_contexts() {
        let call = STALE_AT - STALE_CONTEXT_AT;
        assert_eq!(STALE_CONTEXT[call..call + 5], STALE_LOCK_CALL);
        let rel = i32::from_le_bytes(STALE_LOCK_CALL[1..].try_into().unwrap());
        assert_eq!((STALE_AT + 5).wrapping_add_signed(rel as isize), STALE_LOCK_AT);
        // The unlock's call ends the context, right before where a skipped job goes on.
        assert_eq!(STALE_CONTEXT_AT + STALE_CONTEXT.len(), STALE_AFTER_UNLOCK);
        let stub = stale_job_stub((0x1_4000_0000, STALE_RDATA_BYTES), 0x1_4000_4B40, 0x1_4027_EFB1, 0x1_4027_EFC9, &SKIPPED);
        assert!(stub.len() <= palmline_loader::MAX_JUMP_STUB);
        assert_eq!(stub[..4], [0x48, 0x8B, 0x41, 0xF0]);
        assert_eq!(&stub[stub.len() - 14..], jump_to(0x1_4000_4B40), "the last way out is the lock");
    }

    /// Build 1.0.2.1's executable as `PALMLINE_TEST_GAME_EXE` names it (read
    /// only): the worker's code, the lock's head and the `.rdata` section are
    /// the file's. Nothing to compare without the variable.
    #[test]
    fn the_worker_is_the_executables_when_one_is_given() {
        let Some(path) = std::env::var_os("PALMLINE_TEST_GAME_EXE") else { return };
        let file = std::fs::read(path).expect("the executable reads");
        let u16_at = |at: usize| u16::from_le_bytes([file[at], file[at + 1]]) as usize;
        let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let pe = u32_at(0x3C);
        let sections = pe + 24 + u16_at(pe + 20);
        let headers: Vec<_> = (0..u16_at(pe + 6)).map(|i| sections + i * 40).collect();
        let read = |rva: usize, len: usize| {
            let (va, _, raw) = headers
                .iter()
                .map(|&s| (u32_at(s + 12), u32_at(s + 8), u32_at(s + 20)))
                .find(|&(va, size, _)| rva >= va && rva + len <= va + size)
                .expect("inside a section");
            file[raw + rva - va..raw + rva - va + len].to_vec()
        };
        assert_eq!(read(STALE_CONTEXT_AT, STALE_CONTEXT.len()), STALE_CONTEXT);
        assert_eq!(read(STALE_LOCK_AT, STALE_LOCK_HEAD.len()), STALE_LOCK_HEAD);
        let rdata = headers.iter().find(|&&s| &file[s..s + 8] == b".rdata\0\0").expect("an .rdata section");
        assert_eq!((u32_at(rdata + 12), u32_at(rdata + 8)), (STALE_RDATA_AT, STALE_RDATA_BYTES as usize));
    }
}
