// SPDX-License-Identifier: GPL-3.0-or-later
//! Calling the title's script command handlers directly, the way its script
//! machine does.
//!
//! A handler is `void handler(Ctx*)`. The context holds a pointer to the
//! argument slots, one to the result slots, and the two counts; every slot
//! is 8 bytes. An integer, float or bool takes the low bytes of one slot,
//! the rest zero; an entity handle takes two slots (16 bytes), and so does
//! a vector (`x, y` in the first, `z` in the second). Which handlers exist
//! and where is `palmline_game::commands`, checked against the image before
//! any is called.
//!
//! Threads and locks: a handler that touches shared game state takes the
//! game's script lock itself, for its own length only. Calls belong on the
//! title's update thread, inside its in-game tick, where its own scripts'
//! commands run too. The commands called this way read no "current script"
//! state; those that act for a script (script-owned entities, script
//! events) need a script context and are not called through here.

/// Most argument slots a call passes.
pub const MAX_ARGS: usize = 32;
/// Most result slots a call takes.
pub const MAX_RESULTS: usize = 8;

/// The context a handler takes in `rcx`.
#[repr(C)]
struct Ctx {
    args: *mut u64,
    results: *mut u64,
    arg_count: u32,
    result_count: u32,
}

const _: () = {
    assert!(std::mem::offset_of!(Ctx, args) == 0x00);
    assert!(std::mem::offset_of!(Ctx, results) == 0x08);
    assert!(std::mem::offset_of!(Ctx, arg_count) == 0x10);
    assert!(std::mem::offset_of!(Ctx, result_count) == 0x14);
    assert!(std::mem::size_of::<Ctx>() == 0x18);
};

/// Why a call was not made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallError {
    /// More than [`MAX_ARGS`] arguments or [`MAX_RESULTS`] results.
    TooMany,
}

/// Calls the handler at `handler` with `args`, and returns `n_results`
/// result slots (the rest of the buffer it writes into is zero).
///
/// # Safety
///
/// `handler` is a script command handler of the running build whose bytes
/// were checked (`palmline_game::commands::verify`); `args` are what it
/// expects (any pointer in them valid for what it does with it); the call
/// is made on the title's update thread, inside its tick.
pub unsafe fn call(handler: usize, args: &[u64], n_results: usize) -> Result<[u64; MAX_RESULTS], CallError> {
    if args.len() > MAX_ARGS || n_results > MAX_RESULTS {
        return Err(CallError::TooMany);
    }
    // The handler may write through the argument pointer (a negative count
    // makes it store its hash there), so it gets its own copy, aligned as
    // the script machine's stack is.
    #[repr(C, align(16))]
    struct Slots<const N: usize>([u64; N]);
    let mut a = Slots([0u64; MAX_ARGS]);
    a.0[..args.len()].copy_from_slice(args);
    let mut r = Slots([0u64; MAX_RESULTS]);
    let mut ctx = Ctx {
        args: a.0.as_mut_ptr(),
        results: r.0.as_mut_ptr(),
        arg_count: args.len() as u32,
        result_count: n_results as u32,
    };
    // SAFETY: as the caller promises, a handler of this build taking its
    // context in the first argument register.
    let f: extern "C" fn(*mut Ctx) = unsafe { std::mem::transmute::<usize, extern "C" fn(*mut Ctx)>(handler) };
    f(&mut ctx);
    Ok(r.0)
}

/// The handshake: calls the handler at `handler` with a negative argument
/// count, which makes it store its own hash in the first argument slot,
/// and returns that slot. The handler's body still runs after the store,
/// with that hash in its first slot and the rest zero; give it only to a
/// handler for which that is harmless (one that reads a model by its hash:
/// an unknown model).
///
/// # Safety
///
/// As [`call`], and the body's run with those slots is harmless.
pub unsafe fn handshake(handler: usize, n_results: usize) -> Result<u64, CallError> {
    if n_results > MAX_RESULTS {
        return Err(CallError::TooMany);
    }
    #[repr(C, align(16))]
    struct Slots<const N: usize>([u64; N]);
    let mut a = Slots([0u64; MAX_ARGS]);
    let mut r = Slots([0u64; MAX_RESULTS]);
    let mut ctx =
        Ctx { args: a.0.as_mut_ptr(), results: r.0.as_mut_ptr(), arg_count: u32::MAX, result_count: n_results as u32 };
    // SAFETY: as the caller promises.
    let f: extern "C" fn(*mut Ctx) = unsafe { std::mem::transmute::<usize, extern "C" fn(*mut Ctx)>(handler) };
    f(&mut ctx);
    Ok(a.0[0])
}

/// A position from two result slots: `x, y` in the first, `z` in the second.
pub fn vec3(slots: &[u64]) -> [f32; 3] {
    let a = slots.first().copied().unwrap_or(0);
    let b = slots.get(1).copied().unwrap_or(0);
    [f32::from_bits(a as u32), f32::from_bits((a >> 32) as u32), f32::from_bits(b as u32)]
}

/// A position as two argument slots: `x, y` in the first, `z` in the
/// second (the inverse of [`vec3`]).
pub fn vec_slots([x, y, z]: [f32; 3]) -> [u64; 2] {
    [u64::from(x.to_bits()) | (u64::from(y.to_bits()) << 32), u64::from(z.to_bits())]
}

/// One argument slot from an `i32`.
pub fn int(v: i32) -> u64 {
    u64::from(v as u32)
}

/// One argument slot from an `f32`: its bits in the low four bytes.
pub fn float(v: f32) -> u64 {
    u64::from(v.to_bits())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in handler: writes the sum of its arguments and their count.
    extern "C" fn sum(ctx: *mut Ctx) {
        // SAFETY: the context `call` built.
        let ctx = unsafe { &mut *ctx };
        // SAFETY: `arg_count` slots behind `args`, `result_count` behind `results`.
        let args = unsafe { std::slice::from_raw_parts(ctx.args, ctx.arg_count as usize) };
        let results = unsafe { std::slice::from_raw_parts_mut(ctx.results, ctx.result_count as usize) };
        results[0] = args.iter().sum();
        results[1] = u64::from(ctx.arg_count);
    }

    #[test]
    fn a_handler_gets_its_slots_and_counts() {
        // SAFETY: `sum` is a handler of the context's shape.
        let r = unsafe { call(sum as *const () as usize, &[1, 2, int(3)], 2) }.unwrap();
        assert_eq!(&r[..3], &[6, 3, 0]);
    }

    /// A stand-in handler as the title's: a negative count stores its hash.
    extern "C" fn tagged(ctx: *mut Ctx) {
        // SAFETY: the context `handshake` or `call` built.
        let ctx = unsafe { &mut *ctx };
        if (ctx.arg_count as i32) < 0 {
            // SAFETY: at least one argument slot.
            unsafe { *ctx.args = 0x1122_3344_5566_7788 };
        }
    }

    #[test]
    fn the_handshake_reads_the_stored_hash() {
        // SAFETY: `tagged` is a handler of the context's shape.
        assert_eq!(unsafe { handshake(tagged as *const () as usize, 1) }, Ok(0x1122_3344_5566_7788));
        // SAFETY: as above; a positive count stores nothing.
        assert_eq!(unsafe { call(tagged as *const () as usize, &[5], 1) }.map(|r| r[0]), Ok(0));
        // SAFETY: refused before anything is called.
        assert_eq!(unsafe { handshake(0, MAX_RESULTS + 1) }, Err(CallError::TooMany));
    }

    #[test]
    fn too_many_slots_are_refused_before_the_call() {
        // SAFETY: refused before anything is called.
        assert_eq!(unsafe { call(0, &[0; MAX_ARGS + 1], 1) }, Err(CallError::TooMany));
        assert_eq!(unsafe { call(0, &[], MAX_RESULTS + 1) }, Err(CallError::TooMany));
    }

    #[test]
    fn vectors_and_ints_take_the_low_bytes() {
        let a = u64::from(1.5f32.to_bits()) | u64::from((-2.0f32).to_bits()) << 32;
        assert_eq!(vec3(&[a, u64::from(8.25f32.to_bits())]), [1.5, -2.0, 8.25]);
        assert_eq!(vec_slots([1.5, -2.0, 8.25]), [a, u64::from(8.25f32.to_bits())]);
        assert_eq!(vec3(&vec_slots([-1293.5, 400.25, 1.9])), [-1293.5, 400.25, 1.9]);
        assert_eq!(int(-1), 0xFFFF_FFFF);
        assert_eq!(float(1.0), 0x3F80_0000);
        assert_eq!(float(0.0), 0);
    }
}
