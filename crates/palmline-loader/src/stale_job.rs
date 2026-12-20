//! The title's job worker on a subject destroyed while its job was queued
//! (build 1.0.2.1).
//!
//! A worker takes the lock of a job's subject, skips the subject when its
//! state is 3, and otherwise calls the subject's method through its vtable
//! (`call [rax+8]` at +0x27efbe). The subject can be destroyed while its job
//! is still queued: its vtable word then reads 0 or a free lock word
//! (`0xffffffff00000000`). The app's stale-job guard
//! (`hooks::title_guards::stale_jobs`) skips such a job before its lock is
//! taken; a subject destroyed in the short time after that check still
//! reaches the virtual call, which faults. That one fault is taken here:
//! the worker goes on at the title's own skip branch (+0x27efc1, the
//! unlock), as for a subject in state 3. Only a read through a vtable word
//! outside the title's `.rdata`, at that one instruction, with the receiver
//! the subject and the code around it the build's, byte for byte,
//! qualifies; any other fault ends the run as before. Said in the log at the
//! 1st, 2nd, 4th, 8th... time. `PALMLINE_STALE_JOB_GUARD=0` leaves it out.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use windows_sys::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION;
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_RECORD};

/// `cmp dword [r15+0Ch], 3`: the worker's skip test.
const TEST_RVA: usize = 0x27_EFB1;
/// `call [rax+8]`: the virtual call that faults on a destroyed subject.
const FAULT_RVA: usize = 0x27_EFBE;
/// Right after the call: `mov rcx, r13` and the unlock, where the skip
/// branch lands too.
const RESUME_RVA: usize = 0x27_EFC1;
/// `cmp dword [r15+0Ch], 3; je +9; mov rax, [r15]; mov rcx, r15; call
/// [rax+8]; mov rcx, r13`: the test, its branch, the call and the code
/// after it.
const SITE_CODE: [u8; 19] = [
    0x41, 0x83, 0x7F, 0x0C, 0x03, 0x74, 0x09, 0x49, 0x8B, 0x07, 0x4C, 0x89, 0xF9, 0xFF, 0x50, 0x08, 0x4C, 0x89, 0xE9,
];
/// The title's `.rdata`, where every vtable lies.
const RDATA_RVA: usize = 0x5F4_1000;
const RDATA_BYTES: usize = 0x8A_0C0C;

/// The title image's base while the recovery is on (0: off).
static TITLE_BASE: AtomicUsize = AtomicUsize::new(0);

/// Turns the recovery on for the title image at `base` whose original
/// BLAKE3 is `hash` (build 1.0.2.1 only, and only when the worker's code is
/// the build's). The caller has read the switch. Whether it is on. Call
/// before the title runs.
pub fn enable_stale_job_recovery(hash: &str, base: usize) -> bool {
    let on = crate::hooks::is_1_0_2_1_hash(hash) && base != 0 && site_is(base, read_mapped);
    TITLE_BASE.store(if on { base } else { 0 }, Relaxed);
    on
}

/// Reads `buf.len()` bytes at `at` if they are committed readable memory.
fn read_mapped(at: usize, buf: &mut [u8]) -> bool {
    if at == 0 || !crate::crash::readable(at, buf.len()) {
        return false;
    }
    // SAFETY: `buf.len()` bytes at `at` are committed readable memory.
    unsafe { std::ptr::copy_nonoverlapping(at as *const u8, buf.as_mut_ptr(), buf.len()) };
    true
}

/// Whether the worker's code at `base` is the build's. No allocation: this
/// runs in the exception handler too.
fn site_is(base: usize, read: impl Fn(usize, &mut [u8]) -> bool) -> bool {
    let mut found = [0u8; SITE_CODE.len()];
    base.checked_add(TEST_RVA).is_some_and(|at| read(at, &mut found)) && found == SITE_CODE
}

/// The fault the recovery takes, as the handler sees it.
struct Fault {
    rip: usize,
    /// The vtable word the call read through (`rax`).
    vtable: usize,
    rcx: usize,
    r15: usize,
    /// 0 a read, 1 a write, 8 an execution.
    kind: usize,
    address: usize,
}

/// Where the worker goes on when `f` is its virtual call on a destroyed
/// subject in the image at `base`: the title's skip branch. `None` for
/// anything else.
fn resume_at(base: usize, f: &Fault, read: impl Fn(usize, &mut [u8]) -> bool) -> Option<usize> {
    let in_rdata = f.vtable.wrapping_sub(base.checked_add(RDATA_RVA)?) < RDATA_BYTES;
    // A read above the user address range (a free lock word's slot) can be
    // reported with the address unknown (all ones) instead of the slot.
    let slot = f.vtable.wrapping_add(8);
    let user = slot <= 0x7FFF_FFFF_FFFF;
    let address_fits = f.address == slot || (!user && f.address == usize::MAX);
    if f.kind != 0 || !address_fits || in_rdata || f.rcx != f.r15 || f.rip != base.checked_add(FAULT_RVA)? {
        return None;
    }
    if !site_is(base, read) {
        return None;
    }
    base.checked_add(RESUME_RVA)
}

/// For the vectored handler: the worker's virtual call on a subject
/// destroyed after the stale-job guard's check goes on at the title's skip
/// branch (`true`: continue execution there). See the module's notes.
pub(crate) fn past_destroyed_subject(record: &EXCEPTION_RECORD, context: &mut CONTEXT) -> bool {
    static PASSED: AtomicU64 = AtomicU64::new(0);
    let base = TITLE_BASE.load(Relaxed);
    // The cheap tests first: most faults stop here.
    if base == 0
        || record.ExceptionCode != EXCEPTION_ACCESS_VIOLATION
        || record.ExceptionFlags != 0
        || record.NumberParameters < 2
        || record.ExceptionAddress as usize != context.Rip as usize
        || context.Rip as usize != base.wrapping_add(FAULT_RVA)
    {
        return false;
    }
    let fault = Fault {
        rip: context.Rip as usize,
        vtable: context.Rax as usize,
        rcx: context.Rcx as usize,
        r15: context.R15 as usize,
        kind: record.ExceptionInformation[0],
        address: record.ExceptionInformation[1],
    };
    let Some(resume) = resume_at(base, &fault, read_mapped) else {
        return false;
    };
    // The call never ran: no return address was pushed, the stack is as the
    // skip branch leaves it.
    context.Rip = resume as u64;
    let n = PASSED.fetch_add(1, Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::warn!(
            at = format_args!("title+{FAULT_RVA:#x}"),
            subject = format_args!("{:#x}", fault.r15),
            vtable = format_args!("{:#x}", fault.vtable),
            passed = n,
            "stale job guard: a job's subject was destroyed after its check and before its call: the job is \
             skipped and the worker goes on (said at the 1st, 2nd, 4th... time; PALMLINE_STALE_JOB_GUARD=0 ends \
             the run there instead)"
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: usize = 0x7ff6_1000_0000;

    /// The worker's code as the build has it, with `patch` over it.
    fn code(patch: Option<(usize, u8)>) -> impl Fn(usize, &mut [u8]) -> bool {
        let mut bytes = SITE_CODE.to_vec();
        if let Some((i, b)) = patch {
            bytes[i] = b;
        }
        move |at: usize, buf: &mut [u8]| {
            let start = BASE + TEST_RVA;
            if at < start || at + buf.len() > start + bytes.len() {
                return false;
            }
            buf.copy_from_slice(&bytes[at - start..at - start + buf.len()]);
            true
        }
    }

    fn fault(vtable: usize) -> Fault {
        let address = if vtable == 0xffff_ffff_0000_0000 { usize::MAX } else { vtable + 8 };
        Fault { rip: BASE + FAULT_RVA, vtable, rcx: 0x1_4756_2750, r15: 0x1_4756_2750, kind: 0, address }
    }

    #[test]
    fn a_destroyed_subjects_call_takes_the_skip_branch() {
        for vtable in [0, 0xffff_ffff_0000_0000] {
            assert_eq!(resume_at(BASE, &fault(vtable), code(None)), Some(BASE + RESUME_RVA), "{vtable:#x}");
        }
        // A free lock word whose slot read is reported as itself also qualifies.
        let mut f = fault(0xffff_ffff_0000_0000);
        f.address = f.vtable + 8;
        assert!(resume_at(BASE, &f, code(None)).is_some());
    }

    #[test]
    fn any_other_fault_is_left_to_end_the_run() {
        // A vtable in .rdata: a live subject, not ours to skip.
        assert!(resume_at(BASE, &fault(BASE + RDATA_RVA + 8), code(None)).is_none());
        // Another instruction.
        let mut f = fault(0);
        f.rip += 1;
        assert!(resume_at(BASE, &f, code(None)).is_none());
        // A write, an execution, another address (all ones only stands for
        // a slot above the user range).
        for (kind, address) in [(1, 8), (8, 8), (0, 0x20), (0, usize::MAX)] {
            let mut f = fault(0);
            (f.kind, f.address) = (kind, address);
            assert!(resume_at(BASE, &f, code(None)).is_none(), "{kind} {address:#x}");
        }
        // The receiver is not the subject.
        let mut f = fault(0);
        f.rcx = 1;
        assert!(resume_at(BASE, &f, code(None)).is_none());
        // Other code: a change of any byte checked, or code that cannot be read.
        for i in 0..SITE_CODE.len() {
            assert!(resume_at(BASE, &fault(0), code(Some((i, SITE_CODE[i] ^ 0xFF)))).is_none(), "{i}");
        }
        assert!(resume_at(BASE, &fault(0), |_: usize, _: &mut [u8]| false).is_none());
    }

    #[test]
    fn the_sites_lie_in_the_checked_code() {
        // The faulting call and the resume are among the bytes checked.
        assert_eq!(SITE_CODE[FAULT_RVA - TEST_RVA..][..3], [0xFF, 0x50, 0x08]);
        assert_eq!(SITE_CODE[RESUME_RVA - TEST_RVA..][..3], [0x4C, 0x89, 0xE9]);
        // The test's own branch lands at the resume.
        assert_eq!(TEST_RVA + 7 + SITE_CODE[6] as usize, RESUME_RVA);
    }

    /// Off without the build's hash.
    #[test]
    fn another_build_leaves_it_off() {
        assert!(!enable_stale_job_recovery("0000000000000000", BASE));
        assert_eq!(TITLE_BASE.load(Relaxed), 0);
    }
}
