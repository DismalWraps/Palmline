//! The title's render phases, its in-game tick and render thread's frame
//! token (Reflex), and the frame wait.

use std::sync::atomic::{AtomicUsize, Ordering};

/// The title's function that calls a render phase, as it was; the offset
/// of the phase's number in its record; and for each number the names of
/// its zone on the card's rows and of its zone on the recording thread.
static PHASE_INVOKE: AtomicUsize = AtomicUsize::new(0);

static PHASE_ID: AtomicUsize = AtomicUsize::new(0);

static PHASE_NAMES: std::sync::OnceLock<Vec<(&'static str, &'static str)>> = std::sync::OnceLock::new();

/// In place of the title's call of a render phase: the same call, with the
/// phase named to the layer for as long as it records
/// (`palmline_hle::cardzones::title_records`), and a zone on this thread.
extern "system" fn phase_invoke(phase: usize) -> u64 {
    // SAFETY: the address the detour stored, of the function's moved start.
    let original: extern "system" fn(usize) -> u64 = unsafe { std::mem::transmute(PHASE_INVOKE.load(Ordering::Acquire)) };
    // SAFETY: the title's record of the phase, which it is about to read.
    let id = unsafe { ((phase + PHASE_ID.load(Ordering::Relaxed)) as *const u32).read_unaligned() };
    let names = PHASE_NAMES.get().and_then(|names| names.get(id as usize)).copied();
    let _zone = palmline_tracy::Zone::named(names.map_or("title records a phase", |n| n.1));
    let before = palmline_hle::cardzones::title_records(names.map(|n| n.0));
    let result = original(phase);
    palmline_hle::cardzones::title_records(before);
    result
}

/// In a build that is a profiler's client or when `PALMLINE_CARD_TIMES=1` sums
/// GPU time by render phase: detours the title's call of a render phase in
/// the image at `base`, if it is a build we have it for, so the zones of
/// the card's time are grouped by the phase whose work they are. Call
/// before the title runs.
pub fn render_phases(blake3_hex: &str, base: usize) {
    if !palmline_hle::cardzones::on() {
        return;
    }
    const WITHOUT: &str = "the zones of the card's time are not grouped by the title's phases";
    let Some(phases) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.render_phases) else {
        tracing::warn!("hook: none for this build (render phases): {WITHOUT}");
        return;
    };
    PHASE_ID.store(phases.id, Ordering::Relaxed);
    let _ = PHASE_NAMES.set(
        (0..256u32)
            .map(|id| -> (&'static str, &'static str) {
                let text = match phases.names.iter().find(|(n, _)| *n == id) {
                    Some((_, name)) => format!("phase {id}: {name}"),
                    None => format!("phase {id}"),
                };
                let recorded = format!("title records {text}");
                (Box::leak(text.into_boxed_str()), Box::leak(recorded.into_boxed_str()))
            })
            .collect(),
    );
    let f = phases.invoke;
    // SAFETY: the table is for this exact image (its hash), mapped at
    // `base`, and no title code runs yet.
    match unsafe { palmline_loader::detour(base + f.rva, f.entry, f.rip_relative, phase_invoke as *const () as usize, &PHASE_INVOKE) } {
        Ok(()) => tracing::debug!("hook: frame_render_phase_invoke at title+{:#x} (render phases)", f.rva),
        Err(e) => tracing::warn!("hook: frame_render_phase_invoke at title+{:#x} not placed: {e}; {WITHOUT} (render phases)", f.rva),
    }
}

/// `frame_render_phases_create` as it was.
static PHASES_CREATE: AtomicUsize = AtomicUsize::new(0);

/// In place of `frame_render_phases_create()`: opens the world's load
/// for the pipelines it creates (`make::render_phases_begin`), runs the
/// function, which ends with the title's own wait for all its pipeline
/// jobs, then the layer's wait for the host pipelines of what it created
/// (`palmline_gpu::pipeline`, `make::wait_until_all_made`).
extern "system" fn phases_created() -> u64 {
    // SAFETY: the function as it was; it takes no argument.
    let original: extern "system" fn() -> u64 = unsafe { std::mem::transmute(PHASES_CREATE.load(Ordering::Acquire)) };
    palmline_hle::modules::d3d12x::render_phases_begin();
    palmline_hle::modules::d3d12x::begin_render_phases();
    let result = original();
    palmline_hle::modules::d3d12x::wait_until_all_made();
    result
}

/// Detours the routine that builds the title's render phases in the image
/// at `base`, if it is a build we have it for: the title then waits there
/// for the host pipelines too, and its world does not start before they
/// are made. Call before the title runs.
pub fn render_phases_create(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "a first run's world starts while its pipelines are still being made";
    let Some(f) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.render_phases_create) else {
        tracing::warn!("hook: none for this build (frame_render_phases_create): {WITHOUT}");
        return;
    };
    // SAFETY: the table is for this exact image (its hash), mapped at
    // `base`, and no title code runs yet.
    match unsafe { palmline_loader::detour(base + f.rva, f.entry, f.rip_relative, phases_created as *const () as usize, &PHASES_CREATE) } {
        Ok(()) => {
            palmline_hle::modules::d3d12x::render_phases_hooked();
            tracing::debug!("hook: frame_render_phases_create at title+{:#x} (held until every pipeline is made)", f.rva)
        }
        Err(e) => tracing::warn!("hook: frame_render_phases_create at title+{:#x} not placed: {e}; {WITHOUT}", f.rva),
    }
}

/// The title's render-phase ring as [`queue_room`] reaches it: the lock's
/// helpers and the count of entries, in the mapped image.
struct QueueRoom {
    lock: extern "system" fn(usize),
    unlock: extern "system" fn(usize),
    queued: usize,
    slots: i32,
}

static QUEUE_ROOM: std::sync::OnceLock<QueueRoom> = std::sync::OnceLock::new();

/// The most entries the ring held at a push, the pushes that found it full,
/// and their time waited.
static QUEUE_PEAK: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

static QUEUE_FULL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

static QUEUE_FULL_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The longest a push waits for room: the recording threads take an entry
/// in microseconds while they run, and a ring that stays full that long has
/// threads that do not; the push then goes on to the title's own full path
/// (it drops the entry), as it did without the wait.
const QUEUE_WAIT_MOST: std::time::Duration = std::time::Duration::from_secs(10);

/// Called by [`queue_room_stub`] at a push onto the title's render-phase
/// ring, with the ring's lock (`lock`) held: while the ring is full, gives
/// the lock back so a recording thread can take an entry, and takes it
/// again ([`QUEUE_WAIT_MOST`] at most). Returns with the lock held.
extern "system" fn queue_room(lock: usize) {
    let Some(r) = QUEUE_ROOM.get() else { return };
    // SAFETY: the title's count of entries, a mapped i32 of its image, read
    // under the ring's lock its pushes and takes hold.
    let queued = || unsafe { (r.queued as *const i32).read_volatile() };
    let now = queued();
    let was = QUEUE_PEAK.fetch_max(now, Ordering::Relaxed);
    if now > was {
        for mark in [96, 112, 120] {
            if was < mark && now >= mark {
                tracing::info!(queued = now, "render phases: the title's job ring held {now} of its {} entries at a push", r.slots);
            }
        }
    }
    if now < r.slots {
        return;
    }
    let began = std::time::Instant::now();
    let mut turns = 0u32;
    while queued() >= r.slots {
        if began.elapsed() >= QUEUE_WAIT_MOST {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                tracing::warn!(
                    "render phases: the title's job ring stayed full for {} s: the push goes the title's way (the \
                     entry is dropped)",
                    QUEUE_WAIT_MOST.as_secs()
                )
            });
            break;
        }
        (r.unlock)(lock);
        if turns < 64 {
            std::thread::yield_now();
        } else {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        (r.lock)(lock);
        turns = turns.saturating_add(1);
    }
    let us = began.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
    let n = QUEUE_FULL.fetch_add(1, Ordering::Relaxed) + 1;
    let total = QUEUE_FULL_US.fetch_add(us, Ordering::Relaxed) + us;
    if n <= 4 || n.is_power_of_two() {
        tracing::warn!(
            times = n,
            waited_us = us,
            all_ms = total / 1000,
            "render phases: the title's job ring was full ({} entries); the push waited for room instead of dropping \
             the entry",
            r.slots
        );
    }
}

/// The stub a full test's first two instructions (`mov eax, [queued]`;
/// `cmp eax, slots`) call in their place: [`queue_room`] with the lock's
/// address (from `rdi` or `rbx`), then the same load and compare, so the
/// title's `je` after them decides as before (it drops the entry only if
/// the wait gave up). The stub runs right after the title's `call lock`, so
/// only registers a call keeps are live there; the flags come from its
/// `cmp` (neither `ret` nor `mov` changes them).
fn queue_room_stub(lock_in_rdi: bool, queued: u64, slots: i32) -> Vec<u8> {
    let mut s = Vec::with_capacity(40);
    // sub rsp, 28h (the call left rsp 8 off 16)
    s.extend([0x48, 0x83, 0xEC, 0x28]);
    // mov rcx, rdi | mov rcx, rbx
    s.extend(if lock_in_rdi { [0x48, 0x89, 0xF9] } else { [0x48, 0x89, 0xD9] });
    // mov rax, queue_room; call rax
    s.extend([0x48, 0xB8]);
    s.extend((queue_room as *const () as u64).to_le_bytes());
    s.extend([0xFF, 0xD0]);
    // add rsp, 28h
    s.extend([0x48, 0x83, 0xC4, 0x28]);
    // mov eax, [queued] (moffs64)
    s.push(0xA1);
    s.extend(queued.to_le_bytes());
    // cmp eax, slots
    s.push(0x3D);
    s.extend(slots.to_le_bytes());
    // ret
    s.push(0xC3);
    s
}

/// Has a push onto the title's full render-phase ring wait for room
/// instead of dropping its job or barrier null, which hung the render
/// thread until the 30 s watchdog: more likely with more recording
/// threads. Every site's 17 bytes are compared first, and nothing is placed
/// unless all three are the table's. `PALMLINE_PHASE_QUEUE_WAIT=0` leaves
/// the title's own. From VictoryX-dev/VictoryX f3a7a5e (#92, ported there
/// from Edynu/larp-amd-rdna), its queue wait alone (not its lighting-first
/// order). Call before the title runs.
pub fn phase_queue_wait(blake3_hex: &str, base: usize, image_size: usize) {
    if std::env::var("PALMLINE_PHASE_QUEUE_WAIT").is_ok_and(|v| matches!(v.trim(), "0" | "off")) {
        tracing::info!("render phases: a push onto the title's full job ring drops the entry, as the title does (PALMLINE_PHASE_QUEUE_WAIT=0)");
        return;
    }
    const WITHOUT: &str = "a push onto the title's full render-phase ring drops its entry";
    let Some(j) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.phase_jobs) else {
        tracing::warn!("hook: none for this build (render-phase ring): {WITHOUT}");
        return;
    };
    let fits = |rva: usize, len: usize| rva.checked_add(len).is_some_and(|end| end <= image_size);
    let wrong: Vec<String> = j
        .full_checks
        .iter()
        .filter_map(|c| {
            if !fits(c.rva, c.old.len()) {
                return Some(format!("title+{:#x}: outside the image", c.rva));
            }
            // SAFETY: inside the mapped image of `image_size` bytes.
            let got = unsafe { std::slice::from_raw_parts((base + c.rva) as *const u8, c.old.len()) };
            (got != c.old).then(|| format!("title+{:#x}: {got:02x?}", c.rva))
        })
        .chain([j.lock, j.unlock, j.queued].into_iter().filter(|&rva| !fits(rva, 4)).map(|rva| format!("title+{rva:#x}: outside the image")))
        .collect();
    if !wrong.is_empty() {
        tracing::warn!(places = %wrong.join("; "), "hook: the render-phase ring's full tests are not the table's: nothing placed; {WITHOUT}");
        return;
    }
    // SAFETY: the ring lock's helpers at those offsets of this exact image,
    // each taking the lock's address.
    let (lock, unlock) = unsafe {
        (
            std::mem::transmute::<usize, extern "system" fn(usize)>(base + j.lock),
            std::mem::transmute::<usize, extern "system" fn(usize)>(base + j.unlock),
        )
    };
    let _ = QUEUE_ROOM.set(QueueRoom { lock, unlock, queued: base + j.queued, slots: j.slots });
    let mut placed = 0;
    for c in j.full_checks {
        // The `mov` and the `cmp`; the `je` after them stays.
        let old = &c.old[..11];
        // SAFETY: bytes compared above, of this exact image; after the stub
        // only registers a call keeps are read (it follows the title's own
        // `call lock`), and the stub leaves eax and the flags as the two
        // instructions did; no title code runs yet.
        match unsafe { palmline_loader::call_stub(base + c.rva, old, &queue_room_stub(c.lock_in_rdi, (base + j.queued) as u64, j.slots)) } {
            Ok(()) => placed += 1,
            Err(e) => tracing::warn!("hook: the render-phase ring's full test at title+{:#x} not placed: {e}", c.rva),
        }
    }
    tracing::info!(
        placed,
        of = j.full_checks.len(),
        "render phases: a push onto the title's full job ring ({} entries) waits for room instead of dropping the entry \
         (PALMLINE_PHASE_QUEUE_WAIT=0: as the title does)",
        j.slots
    );
}

/// `frame_game_state_ingame_tick_q` as it was.
static INGAME_TICK: AtomicUsize = AtomicUsize::new(0);

/// Whether the in-game tick is hooked ([`reflex`]): what is called after it
/// (`super::mod_tick::after_tick`) runs.
pub(crate) fn ingame_tick_hooked() -> bool {
    INGAME_TICK.load(Ordering::Acquire) != 0
}

/// In place of `frame_game_state_ingame_tick_q(state)`: the driver's Anti-Lag
/// 2 update just before the tick reads the pad (`palmline_gpu::antilag`), then
/// the driver's sleep with the start of a frame's simulation and that
/// simulation's end (`palmline_gpu::reflex`), then the mod host's calls
/// (`mod_tick`, only with its developer switch). After the sleep, a fresh
/// reading of the host's input for the tick (`PALMLINE_INPUT_POLL_AT_TICK`).
///
/// Anti-Lag 2 goes first, as the SDK asks for its `Update` immediately
/// before the input is read. The two are never on together on one card (a
/// card has NVAPI's driver or AMD's, not both), but the order stays fixed
/// for the day one does.
extern "system" fn ingame_ticking(state: usize) -> usize {
    // SAFETY: the function as it was; its caller passes the state alone.
    let original: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(INGAME_TICK.load(Ordering::Acquire)) };
    #[cfg(windows)]
    palmline_hle::antilag::tick_start();
    palmline_hle::reflex::tick_begin();
    palmline_hle::modules::gameinput::before_tick();
    let result = original(state);
    palmline_hle::reflex::tick_end();
    super::mod_tick::after_tick();
    result
}

/// `frame_post_frame_token` as it was.
pub(super) static POST_FRAME_TOKEN: AtomicUsize = AtomicUsize::new(0);

/// In place of `frame_post_frame_token(token)`, which the render thread
/// calls as it begins a frame: the frame takes its number
/// (`palmline_gpu::reflex`), a change of upscaler not yet taken asks for the
/// title's frame reset (`palmline_gpu::dlss` `render_frame_begins`), then
/// the function, which posts the item the submit thread runs.
extern "system" fn frame_token_posting(token: u64) -> u64 {
    // SAFETY: the function as it was.
    let original: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(POST_FRAME_TOKEN.load(Ordering::Acquire)) };
    palmline_hle::reflex::frame_posted(token);
    palmline_hle::dlss::render_frame_begins();
    crate::hud_virtual::frame_begins();
    original(token)
}

/// Detours the title's in-game tick and its render thread's posting of a
/// frame's token item in the image at `base`, if it is a build we have them
/// for: the driver's low latency mode then decides when a frame's
/// simulation starts, the frame's number goes with it to its present, and
/// the render thread's frame begin is where the upscaler asks for a frame reset
/// (the third place, the frame heaps' flip, is a heap event's hook). Call
/// before the title runs.
pub fn reflex(blake3_hex: &str, base: usize) {
    let hooks = palmline_game::hooks::hooks(blake3_hex);
    const NO_TICK: &str = "Reflex's markers have no simulation and its sleep is not called";
    const NO_POST: &str = "no present carries its tick's frame number, and a change of upscaler waits for the next start";
    let places = [
        ("frame_game_state_ingame_tick_q", hooks.and_then(|h| h.ingame_tick), ingame_ticking as *const () as usize, &INGAME_TICK, NO_TICK),
        ("frame_post_frame_token", hooks.and_then(|h| h.post_frame_token), frame_token_posting as *const () as usize, &POST_FRAME_TOKEN, NO_POST),
    ];
    for (name, function, replacement, original, without) in places {
        let Some(f) = function else {
            tracing::warn!("hook: none for this build ({name}): {without}");
            continue;
        };
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet.
        match unsafe { palmline_loader::detour(base + f.rva, f.entry, f.rip_relative, replacement, original) } {
            Ok(()) => {
                tracing::debug!("hook: {name} at title+{:#x} (Reflex)", f.rva);
                if std::ptr::eq(original, &POST_FRAME_TOKEN) {
                    palmline_hle::dlss::render_thread_hooked();
                }
            }
            Err(e) => tracing::warn!("hook: {name} at title+{:#x} not placed: {e}; {without}", f.rva),
        }
    }
}

/// With `PALMLINE_FRAME_WAIT=1`, points the title's frame wait's call of
/// its `Sleep(0)` helper at `palmline_gpu::fence::frame_wait`, through a
/// stub that passes the fence value's address (`rdi`) and the target
/// (`rsi`), if it is a build we have it for and the loop's bytes are the
/// table's (`palmline_game::hooks::FrameWait`). Call before the title runs.
pub fn frame_wait(blake3_hex: &str, base: usize) {
    if !palmline_gpu::fence::frame_wait_on() {
        return;
    }
    let Some(w) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.frame_wait.as_ref()) else {
        tracing::warn!("frame wait (PALMLINE_FRAME_WAIT=1): no hook for this build: the title's wait spins as before");
        return;
    };
    // SAFETY: the table is for this exact image (its hash), mapped at `base`.
    let found = unsafe { std::slice::from_raw_parts((base + w.loop_rva) as *const u8, w.loop_bytes.len()) };
    let at = w.call_rva - w.loop_rva;
    let Some(old) = (found == w.loop_bytes).then(|| w.loop_bytes.get(at..at + 5)).flatten() else {
        tracing::warn!(
            "frame wait (PALMLINE_FRAME_WAIT=1): the title's loop at title+{:#x} is not the code the table names: the \
             title's wait spins as before",
            w.loop_rva
        );
        return;
    };
    // mov rcx, rdi; mov rdx, rsi; mov rax, frame_wait; jmp rax (which returns
    // to the title's loop after its call).
    let mut stub = vec![0x48, 0x89, 0xF9, 0x48, 0x89, 0xF2, 0x48, 0xB8];
    stub.extend((palmline_gpu::fence::frame_wait as *const () as u64).to_le_bytes());
    stub.extend([0xFF, 0xE0]);
    // SAFETY: a direct call of this exact image, compared above; after it the
    // loop reads only registers a call keeps (rdi, rsi, rbp, r12 to r15),
    // which `frame_wait` keeps as any function does; no title code runs yet.
    match unsafe { palmline_loader::call_stub(base + w.call_rva, old, &stub) } {
        Ok(()) => tracing::info!(
            "frame wait (PALMLINE_FRAME_WAIT=1): the title's Sleep(0) loop at title+{:#x} waits on the fence's value",
            w.loop_rva
        ),
        Err(e) => tracing::warn!("frame wait (PALMLINE_FRAME_WAIT=1): the title's loop not hooked: {e}"),
    }
}

#[cfg(test)]
mod tests {
    /// The stub passes the lock's register, calls the wait, and ends with
    /// the title's own load and compare, then `ret`: 38 bytes, which a
    /// stub slot of the loader holds.
    #[test]
    fn the_queue_room_stub_ends_with_the_titles_load_and_compare() {
        let queued = 0x7FF6_9C3B_BE50u64;
        for (rdi, mov) in [(true, [0x48, 0x89, 0xF9]), (false, [0x48, 0x89, 0xD9])] {
            let s = super::queue_room_stub(rdi, queued, 0x80);
            assert_eq!(s.len(), 38);
            assert_eq!(s[..4], [0x48, 0x83, 0xEC, 0x28], "sub rsp, 28h");
            assert_eq!(s[4..7], mov, "mov rcx, the lock");
            assert_eq!(s[7..9], [0x48, 0xB8], "mov rax, imm64");
            assert_eq!(s[17..19], [0xFF, 0xD0], "call rax");
            assert_eq!(s[19..23], [0x48, 0x83, 0xC4, 0x28], "add rsp, 28h, before the compare");
            assert_eq!(s[23], 0xA1, "mov eax, [moffs64]");
            assert_eq!(s[24..32], queued.to_le_bytes());
            assert_eq!(s[32], 0x3D, "cmp eax, imm32");
            assert_eq!(s[33..37], 0x80i32.to_le_bytes());
            assert_eq!(s[37], 0xC3, "ret");
        }
    }
}
