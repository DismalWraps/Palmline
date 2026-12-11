//! SSE4a's `insertq` and `extrq` with immediates done by native code: the
//! instruction becomes a call to a thunk of SSE2 code that does its work,
//! so it no longer raises an exception at every execution.
//!
//! The title runs `insertq` (the console's Zen 2 has SSE4a) in code that
//! runs every frame: 19 places in build 1.0.2.1, all `insertq xmm, xmm,
//! len, index`, no `extrq`. On a processor without SSE4a (every Intel one)
//! each execution was an illegal-instruction exception, about 7,500 a
//! second in play on an i9-13900K (measured by the larpcity author). The
//! thunks and the emulation give what a processor with SSE4a gives for
//! every field the tests try (checked on a Zen 5), the high quadword
//! cleared. The immediate forms are 6 or 7 bytes,
//! so a 5-byte `call rel32` and a NOP fit in the instruction's own bytes: no
//! other instruction changes, and nothing can jump into the middle of the
//! replacement that could not before. (The register forms are 4 or 5 bytes
//! and stay emulated; the title has none.)
//!
//! A place is replaced in one of two ways:
//!
//! - before the title runs, by [`find`]: the image's executable sections
//!   are searched for the immediate forms' bytes, and a hit counts only
//!   where decoding its function from its start (the image's function
//!   table) arrives at it as an instruction. No title thread runs yet, so
//!   the bytes are written as they are, also where they cross an aligned
//!   16. In build 1.0.2.1 that is 17 of the 19 places; the function table
//!   does not cover the other two.
//! - at its first fault, as the waits and the zeroing loop are (see the
//!   parent module): the faulting address is an instruction the processor
//!   ran. The bytes change in one 16-byte compare-exchange, so a thread
//!   running the code sees the old instruction or the call, never a mix; a
//!   thread that faulted on the old one and then finds the call resumes at
//!   the same address ([`Op::Patched`](super::Op)). Where the bytes cross
//!   an aligned 16 the place stays emulated.
//!
//! By default both run only on a processor without SSE4a: one that has it
//! (Zen) never faults on the instructions, and the search before the start
//! is skipped. `PALMLINE_PATCH_INSERTQ=force` does the search on any
//! processor, to try the thunks on one that has SSE4a; `0` turns both off
//! and every execution is emulated, as before. Anything that cannot be
//! replaced stays emulated.
//!
//! Each thunk is a function with unwind data, registered with
//! `RtlAddFunctionTable`, so a stack walk (an exception, a profiler, a crash
//! report) inside one finds the title's frame.
//!
//! Ported from larpcity/larp d540178 (Noologos, #5559) and db509d5 (yaro,
//! #5616), GPL-3.0: the thunk's code and unwind data, and the call over the
//! instruction. Here the thunks live in the parent module's stub regions,
//! a thread that faulted on the old bytes is resumed by the parent module's
//! decoding of the call, the search before the start is new, and so is
//! `extrq`.

use iced_x86::{Code, Decoder, DecoderOptions, Instruction};

use super::{Field, Op, classify};

/// The variable that turns the replacement off (`0`) or on for a processor
/// with SSE4a too (`force`).
pub(super) const SWITCH: &str = "PALMLINE_PATCH_INSERTQ";

/// What [`SWITCH`] says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    /// Every execution emulated.
    Off,
    /// Replaced on a processor without SSE4a (the default).
    On,
    /// Replaced before the title runs on any processor.
    Force,
}

/// The mode of the word [`SWITCH`] holds (as `palmline_core::switch::word`
/// gives it; None when unset or not one of [`WORDS`]).
pub(super) fn mode_of(word: Option<&str>) -> Mode {
    match word {
        Some("0" | "off") => Mode::Off,
        Some("force") => Mode::Force,
        _ => Mode::On,
    }
}

/// The words [`SWITCH`] takes.
pub(super) const WORDS: [&str; 5] = ["0", "off", "1", "on", "force"];

/// The bytes a thunk takes in a stub region: code, constant, unwind data
/// and its function table.
pub(super) const THUNK_LEN: usize = 128;

/// `lea rsp, [rsp - 16]`: room for the scratch register, the flags kept.
const PROLOG: [u8; 5] = [0x48, 0x8D, 0x64, 0x24, 0xF0];
/// `lea rsp, [rsp + 16]`.
const EPILOG: [u8; 5] = [0x48, 0x8D, 0x64, 0x24, 0x10];

/// A thunk, before it has a place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Thunk {
    /// Code, the 16-byte constant (aligned to 16 from the start), the
    /// unwind data; [`Thunk::placed`] adds the function table after them.
    bytes: Vec<u8>,
    /// Its functions: start, end and unwind data, as offsets in `bytes`.
    functions: Vec<(usize, usize, usize)>,
}

/// A field's length (1 to 64; the immediate's 0 is 64) and index, as the
/// instruction takes them from its immediates' low six bits; None for a
/// field that runs past bit 63, whose result the manual leaves undefined
/// (such places stay emulated).
fn field(len: u8, index: u8) -> Option<(u32, u32)> {
    let len = match len & 63 {
        0 => 64,
        n => u32::from(n),
    };
    let index = u32::from(index & 63);
    (len + index <= 64).then_some((len, index))
}

/// The mask of `len` low bits (1 to 64).
fn low_bits(len: u32) -> u64 {
    if len >= 64 {
        u64::MAX
    } else {
        (1u64 << len) - 1
    }
}

/// `prefix [REX] 0F op ModRM`, `reg` in ModRM.reg and `rm` in ModRM.rm,
/// `mode` the ModRM's mod bits.
fn sse(code: &mut Vec<u8>, prefix: u8, op: u8, reg: u8, rm: u8, mode: u8) {
    code.push(prefix);
    let rex = 0x40 | (reg >> 3) << 2 | rm >> 3;
    if rex != 0x40 {
        code.push(rex);
    }
    code.extend_from_slice(&[0x0F, op, mode | (reg & 7) << 3 | (rm & 7)]);
}

/// `pand xmm<reg>, [rip + constant]`, the displacement filled in by
/// [`finish`]: its field's offset.
fn pand_constant(code: &mut Vec<u8>, reg: u8) -> usize {
    sse(code, 0x66, 0xDB, reg, 5, 0x00);
    let at = code.len();
    code.extend_from_slice(&[0; 4]);
    at
}

/// Appends the 16-byte `constant` (aligned to 16) and the unwind data to
/// `code`, whose `pand` reads the constant through the displacement at
/// `disp`. `prolog`: the code allocates 16 bytes with [`PROLOG`] and frees
/// them with [`EPILOG`] right before its `ret` at `ret`.
fn finish(mut code: Vec<u8>, disp: usize, constant: [u64; 2], ret: usize, prolog: bool) -> Thunk {
    code.resize(code.len().next_multiple_of(16), 0xCC);
    let at = code.len();
    code.extend_from_slice(&constant[0].to_le_bytes());
    code.extend_from_slice(&constant[1].to_le_bytes());
    let rel = (at - (disp + 4)) as i32;
    code[disp..disp + 4].copy_from_slice(&rel.to_le_bytes());
    // UNWIND_INFO, version 1. Its codes are padded to an even count.
    let functions = if prolog {
        // The code before the `ret`: its prolog allocates 16 bytes
        // (UWOP_ALLOC_SMALL, (16 - 8) / 8 = 1, at the prolog's end).
        let unwind = code.len();
        code.extend_from_slice(&[
            0x01,
            PROLOG.len() as u8,
            1,
            0,
            PROLOG.len() as u8,
            0x12,
            0,
            0,
        ]);
        // The `ret`: the return address is at the stack pointer again.
        let unwind_ret = code.len();
        code.extend_from_slice(&[0x01, 0, 0, 0]);
        vec![(0, ret, unwind), (ret, ret + 1, unwind_ret)]
    } else {
        let unwind = code.len();
        code.extend_from_slice(&[0x01, 0, 0, 0]);
        vec![(0, ret + 1, unwind)]
    };
    Thunk {
        bytes: code,
        functions,
    }
}

/// The thunk for `op`, an `insertq` or `extrq` with immediates: called in
/// place of it, it leaves the destination as the parent module's
/// emulation does (the field's work in the low quadword, the high one
/// zeroed) and every other register, the flags and the stack pointer as
/// they were. None for another instruction, a register past xmm15, or a
/// field past bit 63.
pub(super) fn thunk(op: Op) -> Option<Thunk> {
    let mut code = Vec::with_capacity(THUNK_LEN);
    match op {
        Op::Insertq {
            dst,
            src,
            field: Field::Immediate { len, index },
        } => {
            let (len, index) = field(len, index)?;
            if dst > 15 || src > 15 {
                return None;
            }
            // A scratch register, kept in the 16 bytes the prolog takes.
            let s = (0..16u8).find(|&r| usize::from(r) != dst && usize::from(r) != src)?;
            let (d, from) = (dst as u8, src as u8);
            code.extend_from_slice(&PROLOG);
            // movdqu [rsp], xmm<s>
            sse(&mut code, 0xF3, 0x7F, s, 4, 0x00);
            code.push(0x24);
            // xmm<s> = src's low `len` bits at `index`, nothing else:
            // movdqa xmm<s>, xmm<src>; psllq xmm<s>, 64 - len;
            // psrlq xmm<s>, 64 - len - index; movq xmm<s>, xmm<s>
            sse(&mut code, 0x66, 0x6F, s, from, 0xC0);
            sse(&mut code, 0x66, 0x73, 6, s, 0xC0);
            code.push((64 - len) as u8);
            sse(&mut code, 0x66, 0x73, 2, s, 0xC0);
            code.push((64 - len - index) as u8);
            sse(&mut code, 0xF3, 0x7E, s, s, 0xC0);
            // pand xmm<dst>, [keep]; por xmm<dst>, xmm<s>
            let disp = pand_constant(&mut code, d);
            sse(&mut code, 0x66, 0xEB, d, s, 0xC0);
            // movdqu xmm<s>, [rsp]
            sse(&mut code, 0xF3, 0x6F, s, 4, 0x00);
            code.push(0x24);
            code.extend_from_slice(&EPILOG);
            let ret = code.len();
            code.push(0xC3);
            // keep: the bits of dst outside the field; its high quadword is cleared.
            let keep = !(low_bits(len) << index);
            let thunk = finish(code, disp, [keep, 0], ret, true);
            (thunk.bytes.len() + 12 * thunk.functions.len() <= THUNK_LEN).then_some(thunk)
        }
        Op::Extrq {
            dst,
            field: Field::Immediate { len, index },
        } => {
            let (len, index) = field(len, index)?;
            if dst > 15 {
                return None;
            }
            let d = dst as u8;
            // psrlq xmm<dst>, index; pand xmm<dst>, [mask]: the field at bit
            // 0, zero-extended, the high quadword cleared.
            sse(&mut code, 0x66, 0x73, 2, d, 0xC0);
            code.push(index as u8);
            let disp = pand_constant(&mut code, d);
            let ret = code.len();
            code.push(0xC3);
            let thunk = finish(code, disp, [low_bits(len), 0], ret, false);
            (thunk.bytes.len() + 12 * thunk.functions.len() <= THUNK_LEN).then_some(thunk)
        }
        _ => None,
    }
}

impl Thunk {
    /// Its bytes for the place `at`, in a region at `base`: the bytes and,
    /// 4-aligned after them, a RUNTIME_FUNCTION entry (start, end, unwind
    /// data, offsets from `base`) for each of its functions. With the
    /// offset of the entries in the bytes, and their count.
    pub(super) fn placed(&self, at: usize, base: usize) -> Option<(Vec<u8>, usize, usize)> {
        let offset = u32::try_from(at.checked_sub(base)?).ok()?;
        let mut bytes = self.bytes.clone();
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        let table = bytes.len();
        for &(start, end, unwind) in &self.functions {
            for field in [start, end, unwind] {
                bytes.extend_from_slice(&offset.checked_add(field as u32)?.to_le_bytes());
            }
        }
        (bytes.len() <= THUNK_LEN).then_some((bytes, table, self.functions.len()))
    }
}

/// The bytes a place of `n` bytes at `at` becomes: `call rel32` to `to`,
/// then a NOP over the rest, where the thunk returns.
pub(super) fn site_bytes(at: u64, to: u64, n: usize) -> Option<[u8; 7]> {
    let rel = i32::try_from(to as i64 - (at as i64 + 5)).ok()?;
    let mut new = [0u8; 7];
    new[0] = 0xE8;
    new[1..5].copy_from_slice(&rel.to_le_bytes());
    match n {
        6 => new[5] = 0x90,
        7 => new[5..7].copy_from_slice(&[0x66, 0x90]),
        _ => return None,
    }
    Some(new)
}

/// Whether `op` is one this module replaces (an immediate form whose field
/// ends by bit 63), told without building its thunk.
pub(super) fn replaceable(op: Op) -> bool {
    match op {
        Op::Insertq {
            dst,
            src,
            field: Field::Immediate { len, index },
        } => dst < 16 && src < 16 && field(len, index).is_some(),
        Op::Extrq {
            dst,
            field: Field::Immediate { len, index },
        } => dst < 16 && field(len, index).is_some(),
        _ => false,
    }
}

/// A place [`find`] found: its offset in the image, its length, and the
/// instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) rva: u32,
    pub(super) len: usize,
    pub(super) op: Op,
}

/// The `insertq` and `extrq` with immediates in `code`, an executable
/// section at offset `rva` in its image, that begin an instruction of a
/// function of `functions` (the image's function table: start and end,
/// sorted): each hit of their bytes counts only where decoding its function
/// from the start arrives at it as an instruction, with nothing undecodable
/// before it. Places outside every function, or of another length than 6
/// or 7 bytes, are not listed (left to their first fault).
pub(super) fn find(code: &[u8], rva: u32, functions: &[(u32, u32)]) -> Vec<Place> {
    let end_of = rva as u64 + code.len() as u64;
    // Where an immediate form could begin: `66` or `F2`, a REX prefix or
    // none, `0F 78`, a ModRM with two registers.
    let mut hits: Vec<u32> = memchr::memmem::find_iter(code, &[0x0F, 0x78])
        .filter(|&j| code.get(j + 2).is_some_and(|m| m >> 6 == 3))
        .flat_map(|j| {
            let prefix = |k: usize| matches!(code.get(k), Some(0x66 | 0xF2));
            let plain = j.checked_sub(1).filter(|&k| prefix(k));
            let rex = j
                .checked_sub(2)
                .filter(|&k| prefix(k) && matches!(code.get(k + 1), Some(0x40..=0x4F)));
            [plain, rex]
        })
        .flatten()
        .filter_map(|k| u32::try_from(k).ok()?.checked_add(rva))
        .collect();
    hits.sort_unstable();
    hits.dedup();
    let mut found = Vec::new();
    let mut i = 0;
    while let Some(&hit) = hits.get(i) {
        let f = functions.partition_point(|&(start, _)| start <= hit);
        let Some(&(start, end)) = f.checked_sub(1).and_then(|f| functions.get(f)) else {
            i += 1;
            continue;
        };
        if hit >= end {
            i += 1;
            continue;
        }
        // Every hit in this function, decoded in one pass.
        let last = i + hits[i..].partition_point(|&h| h < end);
        let wanted = &hits[i..last];
        i = last;
        if start < rva || u64::from(end) > end_of {
            continue;
        }
        let bytes = &code[(start - rva) as usize..(end - rva) as usize];
        let mut decoder = Decoder::with_ip(64, bytes, u64::from(start), DecoderOptions::NONE);
        let mut ins = Instruction::default();
        let mut k = 0;
        while k < wanted.len() && decoder.can_decode() {
            decoder.decode_out(&mut ins);
            if ins.is_invalid() {
                break;
            }
            let ip = ins.ip() as u32;
            while wanted.get(k).is_some_and(|&w| w < ip) {
                k += 1;
            }
            if wanted.get(k) != Some(&ip) {
                continue;
            }
            k += 1;
            if !matches!(
                ins.code(),
                Code::Insertq_xmm_xmm_imm8_imm8 | Code::Extrq_xmm_imm8_imm8
            ) || !matches!(ins.len(), 6 | 7)
            {
                continue;
            }
            let at = (ip - start) as usize;
            let decoded = classify(&bytes[at..at + ins.len()], u64::from(ip));
            if let Some(op) = decoded.op
                && replaceable(op)
            {
                found.push(Place {
                    rva: ip,
                    len: ins.len(),
                    op,
                });
            }
        }
    }
    found
}

#[cfg(windows)]
pub(super) use host::{mode, replace_at_fault, replace_before_start};

#[cfg(windows)]
mod host {
    use super::super::{Replacing, classify, stub_room, swap16};
    use super::{
        Mode, Op, Place, SWITCH, THUNK_LEN, Thunk, WORDS, find, mode_of, replaceable, site_bytes,
        thunk,
    };
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        FlushInstructionCache, IMAGE_RUNTIME_FUNCTION_ENTRY, RtlAddFunctionTable,
    };
    use windows_sys::Win32::System::Memory::{
        PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, VirtualProtect,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    /// [`SWITCH`], read once.
    pub(in super::super) fn mode() -> Mode {
        static MODE: std::sync::OnceLock<Mode> = std::sync::OnceLock::new();
        *MODE.get_or_init(|| mode_of(palmline_core::switch::word(SWITCH, &WORDS)))
    }

    /// Whether this processor has SSE4a (CPUID 8000_0001h, ECX bit 6).
    pub(super) fn host_has_sse4a() -> bool {
        use std::arch::x86_64::__cpuid;
        // (CPUID exists on every x86-64 processor.)
        __cpuid(0x8000_0000).eax >= 0x8000_0001 && __cpuid(0x8000_0001).ecx & 1 << 6 != 0
    }

    /// Places refused at their fault (the address; 0: free), so that each
    /// is tried once.
    static REFUSED: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];

    fn refused(at: u64) -> bool {
        REFUSED.iter().any(|r| r.load(Relaxed) == at)
    }

    /// Remembers `at` as refused; the caller holds [`Replacing`].
    fn refuse(at: u64) {
        if let Some(free) = REFUSED.iter().find(|r| r.load(Relaxed) == 0) {
            free.store(at, Relaxed);
        }
    }

    /// Writes `thunk` into a stub region within reach of `at` and registers
    /// its unwind data: its address. The caller holds [`Replacing`].
    ///
    /// # Safety
    /// As the stub regions' other users ([`stub_room`]).
    pub(super) unsafe fn place(at: usize, thunk: &Thunk) -> Option<usize> {
        let (stub, region, used) = stub_room(at, THUNK_LEN)?;
        let (bytes, table, count) = thunk.placed(stub, region)?;
        let mut was = 0u32;
        // SAFETY: our region, which no code runs in past `used` yet; the
        // pages already holding code stay executable while they are written.
        unsafe {
            if VirtualProtect(
                stub as *const _,
                THUNK_LEN,
                PAGE_EXECUTE_READWRITE,
                &mut was,
            ) == 0
            {
                return None;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), stub as *mut u8, bytes.len());
            VirtualProtect(stub as *const _, THUNK_LEN, PAGE_EXECUTE_READ, &mut was);
            FlushInstructionCache(GetCurrentProcess(), stub as *const _, THUNK_LEN);
        }
        // Counted before any call goes there: a thread that faulted on the
        // old bytes and finds the call knows the thunk ([`Op::Patched`]).
        used.store((stub - region + THUNK_LEN) as u64, Relaxed);
        // SAFETY: the entries lie in the region, as long as the code they
        // describe (it is never freed).
        let entries = (stub + table) as *const IMAGE_RUNTIME_FUNCTION_ENTRY;
        unsafe { RtlAddFunctionTable(entries, count as u32, region as u64) }.then_some(stub)
    }

    /// Replaces the `op` at `at`, which ends at `next`, that a thread just
    /// faulted on, by a call to its thunk, in one 16-byte store: whether it
    /// is a call now. Tried once per place.
    ///
    /// # Safety
    /// `at` is the address of an instruction the processor ran, in code
    /// that stays mapped.
    pub(in super::super) unsafe fn replace_at_fault(at: u64, next: u64, op: Op) -> bool {
        let n = next.wrapping_sub(at) as usize;
        if mode() == Mode::Off
            || !matches!(n, 6 | 7)
            || (at & 15) as usize + n > 16
            || !replaceable(op)
            || refused(at)
        {
            return false;
        }
        let _one = Replacing::take();
        let mut was = [0u8; 7];
        // SAFETY: the instruction's bytes, which the processor fetched.
        unsafe { std::ptr::copy_nonoverlapping(at as *const u8, was.as_mut_ptr(), n) };
        // Another thread replaced it meanwhile (or it is not the same).
        let decoded = classify(&was[..n], at);
        if decoded.op != Some(op) || decoded.next != next {
            return false;
        }
        let done = thunk(op)
            // SAFETY: this thread holds `Replacing`.
            .and_then(|t| unsafe { place(at as usize, &t) })
            .and_then(|to| site_bytes(at, to as u64, n))
            // SAFETY: the title's code, as the caller says; the call does
            // what the instruction did.
            .is_some_and(|new| unsafe { swap16(at as usize, &was[..n], &new[..n]) });
        if !done {
            refuse(at);
        }
        done
    }

    /// Replaces, before the title runs, each `insertq` and `extrq` with
    /// immediates that [`find`] finds in the image at `base`: how many it
    /// replaced (0 when [`SWITCH`] says off, or by default on a processor
    /// with SSE4a), and how many it found.
    ///
    /// # Safety
    /// `base` is the title's mapped image, and no thread runs its code yet.
    pub(in super::super) unsafe fn replace_before_start(base: usize) -> (usize, usize) {
        match mode() {
            Mode::Off => return (0, 0),
            Mode::On if host_has_sse4a() => {
                tracing::debug!(
                    "console instructions: this processor has SSE4a; insertq and extrq run as they are"
                );
                return (0, 0);
            }
            Mode::On | Mode::Force => {}
        }
        // SAFETY: by contract.
        let Some(layout) = (unsafe { crate::relocate::layout(base) }) else {
            return (0, 0);
        };
        let mut places: Vec<Place> = Vec::new();
        for section in &layout.code {
            // SAFETY: an executable section of the mapped image, readable.
            let code = unsafe {
                std::slice::from_raw_parts(
                    (base + section.start as usize) as *const u8,
                    section.len(),
                )
            };
            places.extend(find(code, section.start, &layout.functions));
        }
        // SAFETY: as the caller says.
        let replaced = unsafe { replace_found(base, &places) };
        tracing::info!(
            replaced,
            found = places.len(),
            forced = mode() == Mode::Force,
            "console instructions: insertq/extrq with immediates replaced by calls to native code before the start"
        );
        (replaced, places.len())
    }

    /// Replaces each of `places` (offsets from `base`) by a call to its
    /// thunk: how many it replaced.
    ///
    /// # Safety
    /// Each place is whole instructions [`find`] found in code at `base`
    /// that stays mapped, and no thread runs that code.
    pub(super) unsafe fn replace_found(base: usize, places: &[Place]) -> usize {
        let mut replaced = 0;
        for spot in places {
            let at = base + spot.rva as usize;
            // SAFETY: the bytes `find` decoded.
            let old = unsafe { std::slice::from_raw_parts(at as *const u8, spot.len) }.to_vec();
            let _one = Replacing::take();
            let new = thunk(spot.op)
                // SAFETY: this thread holds `Replacing`.
                .and_then(|t| unsafe { place(at, &t) })
                .and_then(|to| site_bytes(at as u64, to as u64, spot.len));
            // SAFETY: whole instructions, which no thread runs (so a write
            // across an aligned 16 is safe too).
            if let Some(new) = new
                && unsafe { crate::detour::patch(at, &old, &new[..spot.len]) }.is_ok()
            {
                replaced += 1;
            } else {
                tracing::debug!(
                    at = format_args!("{:#x}", spot.rva),
                    "console instruction: left to emulation"
                );
            }
        }
        if replaced > 0 {
            super::super::REPLACED.fetch_add(replaced as u64, Relaxed);
        }
        replaced
    }
}

#[cfg(test)]
mod tests;
