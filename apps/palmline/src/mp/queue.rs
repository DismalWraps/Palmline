//! A ped asked of the game's spawn queue without a game script ("Route B",
//! `PALMLINE_MP_CREATE=queue`, a developer switch): what the game's own ped
//! request does after its script checks (`title_code::PED_SPAWN_REQUEST`),
//! done by us. The four `CREATE_PED` candidates need a running game script
//! and fault without one; this does not.
//!
//! The steps (own reading of the executable; the bytes are certain, what
//! several fields mean is not):
//! 1. The model's index by the game's model lookup; its type must be a
//!    ped's (`MODEL_TYPE_PED`), as the enqueue checks itself.
//! 2. The queue's manager must be there and its two counters unequal (the
//!    game's request fails when they are equal: no room, it seems).
//! 3. A zeroed, 16-aligned parameter block made ready by the game
//!    (`PED_PARAMS_INIT`, with the index and a matrix: right, forward, up,
//!    the place with w = 1), then the fields the game's request sets after
//!    it ([`fill_params`]).
//! 4. The enqueue with three closures of ours (created, failed, wanted),
//!    under the lock the `CREATE_PED` handlers hold. It gives a request id
//!    or -1. The ped comes later, on the game's thread, to "created".
//!
//! The closures and the parameters are never freed (a few hundred bytes a
//! request): the game keeps the closures' captures and may call them at
//! any time; nothing it holds can point into freed memory. The callbacks
//! only store what they are given (atomics); the probe and the puppets
//! read it from the next tick on.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use palmline_game::title_code as tc;

use super::game::Game;
use super::local;

/// A 4x4 matrix as the game takes it, by rows.
pub(crate) type Matrix = [[f32; 4]; 4];

/// The spawn queue as read: its manager and its two counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SpawnQueue {
    pub manager: usize,
    pub first: u32,
    pub second: u32,
}

/// One request of ours: the address of what its callbacks write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Ticket(pub usize);

/// What a request's callbacks reported so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Heard {
    /// The ped "created" gave (0: not yet).
    pub ped: usize,
    /// The `u32` "created" came with.
    pub created_with: Option<u32>,
    /// The request id "failed" gave.
    pub failed: Option<u32>,
    /// How often "wanted" was asked.
    pub asked: u32,
}

/// The `+0x62` flag of the parameters: 0 as `CREATE_PED_CF902F3C` passes
/// it, 1 as `0565F19B` does (what it changes is not known).
pub(crate) const VARIANT: u8 = 0;

/// The parameters' fields the game's request sets after their init (at
/// `0x115B7CA..0x115B82F`), with no script and no definition: the rest
/// stays as the init made it. Meaning low confidence: `+0x154` is the
/// calling script's thread id (0: none).
pub(crate) fn fill_params(p: &mut [u8]) {
    p[0..2].copy_from_slice(&1u16.to_le_bytes());
    p[4..8].copy_from_slice(&7u32.to_le_bytes());
    p[8] = 6;
    p[0x60] = 0;
    p[0x61] = 1;
    p[0x62] = VARIANT;
    p[0x63] = 1;
    p[0x64] = 1;
    p[0x6D] = 1;
    p[0x73] = 1;
    p[0x154..0x158].copy_from_slice(&0u32.to_le_bytes());
}

/// The matrix of a ped at `at` facing `heading` (radians; forward is
/// `(-sin h, cos h)`, the game's way): right, forward, up, the place (w 1).
pub(crate) fn matrix(at: [f32; 3], heading: f32) -> Matrix {
    let (s, c) = heading.sin_cos();
    [[c, s, 0.0, 0.0], [-s, c, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [at[0], at[1], at[2], 1.0]]
}

/// Why the queue is not asked, from what was read; `None`: it may be.
pub(crate) fn refusal(kind: Option<u8>, queue: Option<SpawnQueue>) -> Option<String> {
    match (kind, queue) {
        (None, _) => Some("the model is not registered in the game (or the model lookup is not checked)".to_owned()),
        (Some(k), _) if k & tc::MODEL_TYPE_MASK != tc::MODEL_TYPE_PED => {
            Some(format!("the model's type is {} (byte +{:#x}), not a ped's ({})", k & tc::MODEL_TYPE_MASK, tc::MODEL_INFO_TYPE, tc::MODEL_TYPE_PED))
        }
        (_, None) => Some("the spawn queue's manager is null or cannot be read (or its code is not checked)".to_owned()),
        (_, Some(q)) if q.first == q.second => {
            Some(format!("the spawn queue has no room: +{:#x} and +{:#x} are both {}", tc::SPAWN_QUEUE_FIRST, tc::SPAWN_QUEUE_SECOND, q.first))
        }
        _ => None,
    }
}

/// A ped of `model` asked of the spawn queue at `at` facing `heading`; each
/// step said. The model must be in memory (the caller asks for it first).
pub(crate) fn ask(game: &mut dyn Game, model: u64, at: [f32; 3], heading: f32, say: &mut dyn FnMut(String)) -> Result<Ticket, String> {
    let found = game.model_index(model);
    match found {
        Some((index, kind)) => say(format!("model {model:#018x}: index {index:#x}, type byte {kind:#04x} (& 7 = {})", kind & tc::MODEL_TYPE_MASK)),
        None => say(format!("model {model:#018x}: not found by the model lookup")),
    }
    let queue = game.spawn_queue();
    match queue {
        Some(q) => say(format!("the spawn queue's manager {:#x}: +{:#x} = {}, +{:#x} = {}", q.manager, tc::SPAWN_QUEUE_FIRST, q.first, tc::SPAWN_QUEUE_SECOND, q.second)),
        None => say("the spawn queue's manager: none".to_owned()),
    }
    if let Some(why) = refusal(found.map(|f| f.1), queue) {
        return Err(why);
    }
    let Some((index, _)) = found else { return Err("no model index".to_owned()) };
    let m = matrix(at, heading);
    say(format!(
        "call the parameters' init, then the enqueue under the handlers' lock: index {index:#x} at {:.2}, {:.2}, {:.2}, heading {heading:.3} rad (matrix {m:?})",
        at[0], at[1], at[2]
    ));
    let (id, ticket) = game.queue_ped(index, &m)?;
    if id == -1 {
        say("the enqueue gave -1: refused".to_owned());
        return Err("the spawn queue refused the request (-1)".to_owned());
    }
    say(format!("the enqueue gave request id {id}; the ped comes to our \"created\" callback on the game's thread"));
    Ok(ticket)
}

/// How a request stands.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Settled {
    /// Nothing yet.
    Waiting,
    /// "failed" came (with this request id).
    Failed(u32),
    /// "created" gave a ped, and this is its handle and place.
    Made { ped: usize, handle: [u64; 2], at: [f32; 3] },
    /// "created" gave something that is no ped of the model, or has no handle.
    NotUsable { ped: usize, why: String },
}

/// What `ticket`'s callbacks reported, turned into a handle when they gave
/// a ped of `model` (never the player's).
pub(crate) fn settle(game: &mut dyn Game, ticket: Ticket, model: u64) -> (Heard, Settled) {
    let heard = game.heard(ticket);
    if heard.ped == 0 {
        return (heard, heard.failed.map_or(Settled::Waiting, Settled::Failed));
    }
    let ped = heard.ped;
    if Some(ped) == game.player_entity() {
        return (heard, Settled::NotUsable { ped, why: "it is the player's own ped".to_owned() });
    }
    let read = game.entity_model(ped);
    if read != Some(model) {
        return (heard, Settled::NotUsable { ped, why: format!("it reads model {read:#x?}, not {model:#018x}") });
    }
    let Some(handle) = game.handle_of(ped) else {
        return (heard, Settled::NotUsable { ped, why: "it has no script handle".to_owned() });
    };
    if local::player_ped(game) == Some(handle) {
        return (heard, Settled::NotUsable { ped, why: "its handle is the player's".to_owned() });
    }
    match local::coords(game, handle) {
        Some(at) if at != [0.0; 3] => (heard, Settled::Made { ped, handle, at }),
        other => (heard, Settled::NotUsable { ped, why: format!("its handle {:#x}:{:#x} reads {other:?}", handle[0], handle[1]) }),
    }
}

// The live side: the request's memory, our callbacks, the calls.

/// Marks a request of ours (read back before anything is written).
const MAGIC: u64 = 0x5155_4555_4550_4544; // "DEPEUEUQ"

/// A closure as the game's spawn queue takes it: a pointer to the capture,
/// the call, the capture's copy into the game's storage, its finish.
#[repr(C)]
struct Closure {
    data: usize,
    invoke: usize,
    copy: usize,
    finish: usize,
}

#[repr(C, align(16))]
struct Params([u8; tc::PED_PARAMS_SIZE]);

#[repr(C, align(16))]
struct Aligned(Matrix);

/// One request's memory, never freed. Its first field is its own address:
/// the closures' capture is the request itself, so the eight bytes the game
/// copies into its storage are that address, and each call finds the
/// request by reading its storage's first eight bytes.
#[repr(C)]
struct Request {
    me: usize,
    magic: u64,
    ped: AtomicUsize,
    created_with: AtomicU64,
    failed: AtomicU64,
    asked: AtomicU32,
    dropped: AtomicBool,
    index: u32,
    closures: [Closure; 3],
    zeros: [u64; 4],
    matrix: Aligned,
    params: Params,
}

const NONE: u64 = u64::MAX;

/// The request at `me`, if it is one of ours (its own address and the mark
/// read back so that a wrong address cannot fault).
fn request(me: usize) -> Option<&'static Request> {
    if me == 0 || !me.is_multiple_of(std::mem::align_of::<Request>()) {
        return None;
    }
    if crate::trainer::peek(me, 8)? as usize != me || crate::trainer::peek(me + 8, 8)? != MAGIC {
        return None;
    }
    // SAFETY: a leaked `Request` of ours, never freed; through shared
    // references only its atomics are written.
    Some(unsafe { &*(me as *const Request) })
}

/// The request whose address the game's storage at `storage` holds.
fn request_at(storage: usize) -> Option<&'static Request> {
    request(crate::trainer::peek(storage, 8)? as usize)
}

/// "created": the ped, on the game's thread.
extern "system" fn ped_created(storage: usize, with: u32, ped: usize) {
    let _ = std::panic::catch_unwind(|| {
        if let Some(r) = request_at(storage) {
            r.created_with.store(u64::from(with), Ordering::Release);
            r.ped.store(ped, Ordering::Release);
        }
    });
}

/// "failed": the request given up.
extern "system" fn ped_failed(storage: usize, request: u32) {
    let _ = std::panic::catch_unwind(|| {
        if let Some(r) = request_at(storage) {
            r.failed.store(u64::from(request), Ordering::Release);
        }
    });
}

/// "wanted": 1 while the request is still wanted; 0 once we dropped it, or
/// when the storage is not ours.
extern "system" fn ped_wanted(storage: usize) -> u8 {
    std::panic::catch_unwind(|| match request_at(storage) {
        Some(r) => {
            r.asked.fetch_add(1, Ordering::Relaxed);
            u8::from(!r.dropped.load(Ordering::Acquire))
        }
        None => 0,
    })
    .unwrap_or(0)
}

/// The capture's copy: eight bytes from `from` to `to` (as the game's own
/// `0x1167B0` does), nothing when either is null or `from` cannot be read.
extern "system" fn copy_capture(to: *mut u64, from: usize) {
    if to.is_null() {
        return;
    }
    if let Some(v) = crate::trainer::peek(from, 8) {
        // SAFETY: the game's storage for the capture, at least eight bytes
        // (its own copy writes eight there).
        unsafe { to.write_unaligned(v) };
    }
}

/// The capture's finish: nothing to let go.
extern "system" fn finish_capture(_storage: usize) {}

/// The title's thread-local block of the calling thread (its TLS index's
/// slot, `palmline_loader::title_tls_index`), read so that it cannot
/// fault; `None` when the thread has none.
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn title_block() -> Option<usize> {
    let array: usize;
    // SAFETY: reads the calling thread's TEB field ThreadLocalStoragePointer
    // (gs:[0x58]); nothing is written.
    unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly, preserves_flags)) };
    let index = palmline_loader::title_tls_index()? as usize;
    crate::trainer::peek(array.checked_add(index * 8)?, 8).map(|v| v as usize).filter(|&b| b != 0)
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(crate) fn title_block() -> Option<usize> {
    None
}

/// The spawn queue read at the image `base`.
pub(crate) fn read_queue(base: usize) -> Option<SpawnQueue> {
    let manager = crate::trainer::peek(base + tc::SPAWN_MANAGER_GLOBAL, 8)? as usize;
    if manager == 0 {
        return None;
    }
    let first = crate::trainer::peek(manager + tc::SPAWN_QUEUE_FIRST, 4)? as u32;
    let second = crate::trainer::peek(manager + tc::SPAWN_QUEUE_SECOND, 4)? as u32;
    Some(SpawnQueue { manager, first, second })
}

/// The model's index and type byte by the checked model lookup at `lookup`.
pub(crate) fn lookup_model(lookup: usize, model: u64) -> Option<(u32, u8)> {
    type Lookup = unsafe extern "system" fn(u64, *mut u32, u8) -> usize;
    // SAFETY: the checked model lookup with the signature the trainer's
    // vehicle spawn calls it with (and the game's vehicle helper).
    let f: Lookup = unsafe { std::mem::transmute::<usize, Lookup>(lookup) };
    let mut index = tc::NO_MODEL;
    let info = unsafe { f(model, &mut index, 0) };
    let index = index & tc::NO_MODEL;
    if info == 0 || index == tc::NO_MODEL {
        return None;
    }
    let kind = crate::trainer::peek(info + tc::MODEL_INFO_TYPE, 1)? as u8;
    Some((index, kind))
}

/// The checked code a live request calls, by address.
pub(crate) struct Code {
    pub base: usize,
    pub init: usize,
    pub enqueue: usize,
    pub enter: usize,
    pub leave: usize,
}

/// A ped of model `index` asked of the spawn queue with `m`, on the
/// title's update thread: the request's memory leaked, the parameters made
/// ready by the game and filled, the enqueue called under the handlers'
/// lock. The request id and the ticket; `Err` when nothing was called.
pub(crate) fn enqueue(code: &Code, index: u32, m: &Matrix) -> Result<(i32, Ticket), String> {
    type Init = unsafe extern "system" fn(*mut u8, *const u32, *const Matrix) -> *mut u8;
    type Enqueue = unsafe extern "system" fn(*const Closure, *const Closure, *const Closure, *mut u8, u16, *const [u64; 4]) -> i32;
    type Lock = unsafe extern "system" fn(usize);
    if index >= tc::NO_MODEL {
        return Err(format!("the model index {index:#x} is none"));
    }
    if m.iter().flatten().any(|v| !v.is_finite()) {
        return Err("the matrix is not finite".to_owned());
    }
    // The lock reads the owner's id from the title's block of this thread.
    let Some(block) = title_block() else {
        return Err("this thread has no block of the title's thread-local data (the lock needs it): not called".to_owned());
    };
    if crate::trainer::peek(block + 0x1454, 4).is_none() {
        return Err("the title's thread-local block cannot be read at +0x1454 (the lock's owner id): not called".to_owned());
    }
    let queue = read_queue(code.base);
    if let Some(why) = refusal(Some(tc::MODEL_TYPE_PED), queue) {
        return Err(why);
    }
    let lock = code.base + tc::SCRIPT_LOCK_GLOBAL;
    // The lock object's owner word and count must read (it is a global of the image).
    if crate::trainer::peek(lock, 8).is_none() || crate::trainer::peek(lock + 0x1C, 4).is_none() {
        return Err(format!("the handlers' lock at +{:#x} cannot be read", tc::SCRIPT_LOCK_GLOBAL));
    }
    // Leaked: the game may hold the captures (our address) for as long as it likes.
    let r: *mut Request = Box::into_raw(Box::new(Request {
        me: 0,
        magic: MAGIC,
        ped: AtomicUsize::new(0),
        created_with: AtomicU64::new(NONE),
        failed: AtomicU64::new(NONE),
        asked: AtomicU32::new(0),
        dropped: AtomicBool::new(false),
        index,
        closures: [
            Closure { data: 0, invoke: ped_created as *const () as usize, copy: 0, finish: 0 },
            Closure { data: 0, invoke: ped_failed as *const () as usize, copy: 0, finish: 0 },
            Closure { data: 0, invoke: ped_wanted as *const () as usize, copy: 0, finish: 0 },
        ],
        zeros: [0; 4],
        matrix: Aligned(*m),
        params: Params([0; tc::PED_PARAMS_SIZE]),
    }));
    let me = r as usize;
    // SAFETY (each): the checked functions with the signatures their
    // callers in the title use (`PED_SPAWN_REQUEST`, `PED_CREATE_HANDLER`);
    // every pointer into our leaked, 16-aligned request, written only
    // before the game is given it (after, only its atomics); on the title's
    // update thread after its in-game tick, the lock taken and let go as a
    // ped handler does.
    unsafe {
        (*r).me = me;
        for c in &mut (*r).closures {
            c.data = me;
            c.copy = copy_capture as *const () as usize;
            c.finish = finish_capture as *const () as usize;
        }
        let init: Init = std::mem::transmute::<usize, Init>(code.init);
        let enqueue: Enqueue = std::mem::transmute::<usize, Enqueue>(code.enqueue);
        let enter: Lock = std::mem::transmute::<usize, Lock>(code.enter);
        let leave: Lock = std::mem::transmute::<usize, Lock>(code.leave);
        let params = std::ptr::addr_of_mut!((*r).params.0);
        init(params.cast(), std::ptr::addr_of!((*r).index), std::ptr::addr_of!((*r).matrix.0));
        fill_params(&mut *params);
        let closures = std::ptr::addr_of!((*r).closures).cast::<Closure>();
        enter(lock);
        let id = enqueue(closures, closures.add(1), closures.add(2), params.cast(), 1, std::ptr::addr_of!((*r).zeros));
        leave(lock);
        Ok((id, Ticket(me)))
    }
}

/// What the callbacks of `ticket` stored.
pub(crate) fn heard(ticket: Ticket) -> Heard {
    let Some(r) = request(ticket.0) else { return Heard::default() };
    let some = |v: u64| (v != NONE).then_some(v as u32);
    Heard {
        ped: r.ped.load(Ordering::Acquire),
        created_with: some(r.created_with.load(Ordering::Acquire)),
        failed: some(r.failed.load(Ordering::Acquire)),
        asked: r.asked.load(Ordering::Relaxed),
    }
}

/// From now on "wanted" answers no for `ticket`.
pub(crate) fn drop_request(ticket: Ticket) {
    if let Some(r) = request(ticket.0) {
        r.dropped.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp::game::tests::Fake;
    use palmline_game::models::model_hash;

    #[test]
    fn the_params_get_the_fields_the_games_request_sets() {
        let mut p = [0u8; tc::PED_PARAMS_SIZE];
        fill_params(&mut p);
        let mut want = [0u8; tc::PED_PARAMS_SIZE];
        for (at, v) in [(0, 1), (4, 7), (8, 6), (0x61, 1), (0x63, 1), (0x64, 1), (0x6D, 1), (0x73, 1)] {
            want[at] = v;
        }
        assert_eq!(p, want);
        // What the init made stays where the request does not write.
        let mut p = [0xAAu8; tc::PED_PARAMS_SIZE];
        fill_params(&mut p);
        assert_eq!((p[0x0C], p[0x10], p[0x54], p[0x98], p[0x158]), (0xAA, 0xAA, 0xAA, 0xAA, 0xAA));
        assert_eq!((p[0x60], p[0x62], &p[0x154..0x158]), (0, VARIANT, &[0u8; 4][..]));
    }

    #[test]
    fn the_matrix_is_right_forward_up_and_the_place() {
        let m = matrix([1.0, 2.0, 3.0], 0.0);
        assert_eq!(m, [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [1.0, 2.0, 3.0, 1.0]]);
        // A quarter turn left: forward is -x, right is +y (as `create::beside`).
        let m = matrix([0.0; 3], std::f32::consts::FRAC_PI_2);
        let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-6);
        assert!(near(m[0], [0.0, 1.0, 0.0, 0.0]) && near(m[1], [-1.0, 0.0, 0.0, 0.0]), "{m:?}");
        let r = crate::mp::create::beside([0.0; 3], std::f32::consts::FRAC_PI_2, 1.0);
        assert!((r[0] - m[0][0]).abs() < 1e-6 && (r[1] - m[0][1]).abs() < 1e-6);
    }

    #[test]
    fn the_queue_is_not_asked_for_another_model_type_or_without_room() {
        let q = SpawnQueue { manager: 0x5000, first: 1, second: 2 };
        assert!(refusal(Some(6), Some(q)).is_none());
        assert!(refusal(Some(0x86), Some(q)).is_none(), "only the low three bits are the type");
        assert!(refusal(None, Some(q)).unwrap().contains("not registered"));
        assert!(refusal(Some(5), Some(q)).unwrap().contains("not a ped's"));
        assert!(refusal(Some(6), None).unwrap().contains("null"));
        assert!(refusal(Some(6), Some(SpawnQueue { second: 1, ..q })).unwrap().contains("no room"));
    }

    fn ready() -> (Fake, u64) {
        let mut game = Fake::with_player();
        let model = model_hash("player_story000_00");
        game.model_indexes.insert(model, (0x1234, 6));
        game.queue = Some(SpawnQueue { manager: 0x5000, first: 3, second: 9 });
        game.queue_id = 7;
        (game, model)
    }

    #[test]
    fn ask_queues_one_request_with_the_index_and_matrix() {
        let (mut game, model) = ready();
        let mut lines = Vec::new();
        let t = ask(&mut game, model, [1.0, 2.0, 3.0], 0.0, &mut |l| lines.push(l)).unwrap();
        assert_eq!(game.queued, [(0x1234, matrix([1.0, 2.0, 3.0], 0.0))]);
        assert_eq!(t, Ticket(1));
        assert!(lines.iter().any(|l| l.contains("index 0x1234")) && lines.iter().any(|l| l.contains("request id 7")), "{lines:?}");
    }

    #[test]
    fn ask_refuses_before_any_call() {
        let model = model_hash("player_story000_00");
        // Not registered; not a ped; no manager; no room; refused by the game.
        let (mut game, _) = ready();
        game.model_indexes.clear();
        assert!(ask(&mut game, model, [0.0; 3], 0.0, &mut |_| {}).is_err());
        let (mut game, _) = ready();
        game.model_indexes.insert(model, (0x1234, 5));
        assert!(ask(&mut game, model, [0.0; 3], 0.0, &mut |_| {}).is_err());
        let (mut game, _) = ready();
        game.queue = None;
        assert!(ask(&mut game, model, [0.0; 3], 0.0, &mut |_| {}).is_err());
        let (mut game, _) = ready();
        game.queue = Some(SpawnQueue { manager: 0x5000, first: 4, second: 4 });
        assert!(ask(&mut game, model, [0.0; 3], 0.0, &mut |_| {}).unwrap_err().contains("no room"));
        assert!(game.queued.is_empty());
        let (mut game, _) = ready();
        game.queue_id = -1;
        assert!(ask(&mut game, model, [0.0; 3], 0.0, &mut |_| {}).unwrap_err().contains("-1"));
        assert_eq!(game.queued.len(), 1, "called once, refused by the game");
        let (mut game, _) = ready();
        game.queue_unchecked = true;
        assert!(ask(&mut game, model, [0.0; 3], 0.0, &mut |_| {}).is_err());
        assert!(game.queued.is_empty());
    }

    #[test]
    fn settle_takes_a_ped_of_the_model_never_the_player() {
        let (mut game, model) = ready();
        let t = ask(&mut game, model, [13.0, 20.0, 5.0], 0.0, &mut |_| {}).unwrap();
        assert_eq!(settle(&mut game, t, model).1, Settled::Waiting);
        game.heard.failed = Some(7);
        assert_eq!(settle(&mut game, t, model).1, Settled::Failed(7));
        // The player's own ped: not taken.
        game.heard = Heard { ped: 0x1000, created_with: Some(7), ..Heard::default() };
        assert!(matches!(settle(&mut game, t, model).1, Settled::NotUsable { .. }));
        // Another model: not taken.
        game.heard.ped = 0x2000;
        game.models.insert(0x2000, 0x55);
        assert!(matches!(settle(&mut game, t, model).1, Settled::NotUsable { .. }));
        // A ped of the model with a handle that reads a place.
        game.models.insert(0x2000, model);
        game.handles.insert(0x2000, [0xB, 0xC]);
        game.coords.insert([0xB, 0xC], [13.0, 20.0, 5.0]);
        assert_eq!(settle(&mut game, t, model).1, Settled::Made { ped: 0x2000, handle: [0xB, 0xC], at: [13.0, 20.0, 5.0] });
    }

    #[test]
    fn a_ticket_that_is_not_ours_reads_nothing() {
        // An address on our stack: no mark, so nothing read and nothing written.
        let not_ours = [0u64; 4];
        let t = Ticket(not_ours.as_ptr() as usize);
        assert_eq!(heard(t), Heard::default());
        drop_request(t);
        assert_eq!(ped_wanted(not_ours.as_ptr() as usize), 0);
    }
}
