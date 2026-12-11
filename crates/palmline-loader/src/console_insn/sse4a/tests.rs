use super::*;

/// A small deterministic generator (xorshift64*).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

/// `insertq` bit by bit, as AMD's manual describes it: `len` (1 to 64)
/// low bits of `src` into `dst` from bit `index`, the field inside 64 bits.
fn model_insertq(dst: u64, src: u64, len: u32, index: u32) -> u64 {
    let mut out = dst;
    for i in 0..len {
        let to = index + i;
        out = (out & !(1 << to)) | ((src >> i) & 1) << to;
    }
    out
}

/// `extrq` bit by bit: `len` bits of `value` from bit `index`, at bit 0.
fn model_extrq(value: u64, len: u32, index: u32) -> u64 {
    (0..len).fold(0, |out, i| out | ((value >> (index + i)) & 1) << i)
}

/// `insertq xmm<dst>, xmm<src>, len, index` as the processor encodes it.
fn insertq_bytes(dst: usize, src: usize, len: u8, index: u8) -> Vec<u8> {
    let mut code = vec![0xF2];
    let rex = 0x40 | (dst as u8 >> 3) << 2 | src as u8 >> 3;
    if rex != 0x40 {
        code.push(rex);
    }
    code.extend([
        0x0F,
        0x78,
        0xC0 | (dst as u8 & 7) << 3 | (src as u8 & 7),
        len,
        index,
    ]);
    code
}

/// `extrq xmm<dst>, len, index`.
fn extrq_bytes(dst: usize, len: u8, index: u8) -> Vec<u8> {
    let mut code = vec![0x66];
    if dst > 7 {
        code.push(0x41);
    }
    code.extend([0x0F, 0x78, 0xC0 | (dst as u8 & 7), len, index]);
    code
}

/// The register forms: `insertq xmm<dst>, xmm<src>` (`F2`) and `extrq
/// xmm<dst>, xmm<src>` (`66`).
fn register_form_bytes(prefix: u8, dst: usize, src: usize) -> Vec<u8> {
    let mut code = vec![prefix];
    let rex = 0x40 | (dst as u8 >> 3) << 2 | src as u8 >> 3;
    if rex != 0x40 {
        code.push(rex);
    }
    code.extend([0x0F, 0x79, 0xC0 | (dst as u8 & 7) << 3 | (src as u8 & 7)]);
    code
}

fn insertq_op(dst: usize, src: usize, len: u8, index: u8) -> Op {
    Op::Insertq {
        dst,
        src,
        field: Field::Immediate { len, index },
    }
}

fn extrq_op(dst: usize, len: u8, index: u8) -> Op {
    Op::Extrq {
        dst,
        field: Field::Immediate { len, index },
    }
}

#[test]
fn the_switch_reads_its_words() {
    assert_eq!(mode_of(None), Mode::On);
    assert_eq!(mode_of(Some("1")), Mode::On);
    assert_eq!(mode_of(Some("on")), Mode::On);
    assert_eq!(mode_of(Some("0")), Mode::Off);
    assert_eq!(mode_of(Some("off")), Mode::Off);
    assert_eq!(mode_of(Some("force")), Mode::Force);
}

#[test]
fn a_place_becomes_a_call_and_a_nop_of_its_length() {
    assert_eq!(
        site_bytes(0x1000, 0x1000 + 5 + 0x1234, 6),
        Some([0xE8, 0x34, 0x12, 0, 0, 0x90, 0])
    );
    assert_eq!(
        site_bytes(0x1000, 0x1000, 7),
        Some([0xE8, 0xFB, 0xFF, 0xFF, 0xFF, 0x66, 0x90])
    );
    assert_eq!(site_bytes(0, 0, 5), None);
    assert_eq!(site_bytes(0, 0, 8), None);
    assert_eq!(
        site_bytes(0x1000, 0x9000_0000_0000, 6),
        None,
        "out of reach"
    );
}

#[test]
fn fields_past_bit_63_and_register_forms_are_left_to_emulation() {
    assert!(thunk(insertq_op(1, 2, 16, 56)).is_none());
    assert!(
        thunk(insertq_op(1, 2, 0, 1)).is_none(),
        "64 bits from bit 1"
    );
    assert!(
        thunk(insertq_op(1, 2, 0, 0)).is_some(),
        "64 bits from bit 0"
    );
    assert!(thunk(insertq_op(1, 2, 1, 63)).is_some());
    assert!(thunk(insertq_op(16, 2, 8, 0)).is_none());
    assert!(thunk(extrq_op(3, 2, 63)).is_none());
    assert!(thunk(extrq_op(3, 1, 63)).is_some());
    // Only the low six bits of each immediate count.
    assert!(thunk(insertq_op(1, 2, 0x48, 0x40)).is_some());
    let register = Op::Insertq {
        dst: 1,
        src: 2,
        field: Field::Register(2),
    };
    assert!(thunk(register).is_none() && !replaceable(register));
    for (len, index) in (0..=255u8).flat_map(|l| (0..=255u8).map(move |i| (l, i))) {
        assert_eq!(
            replaceable(insertq_op(1, 2, len, index)),
            thunk(insertq_op(1, 2, len, index)).is_some()
        );
        assert_eq!(
            replaceable(extrq_op(9, len, index)),
            thunk(extrq_op(9, len, index)).is_some()
        );
    }
}

/// The unwind data says what each thunk does to the stack: an `insertq`'s
/// allocates 16 bytes with a 5-byte prolog and frees them before its `ret`;
/// an `extrq`'s leaves the stack alone. The function table follows,
/// offsets from the region.
#[test]
fn the_unwind_data_matches_the_code() {
    for (dst, src) in [(1, 2), (9, 14), (0, 0), (15, 15)] {
        let t = thunk(insertq_op(dst, src, 8, 0)).expect("a thunk");
        assert_eq!(t.bytes[..5], PROLOG);
        let [(0, ret, unwind), (ret_start, ret_end, unwind_ret)] = t.functions[..] else {
            panic!("two functions: {:?}", t.functions);
        };
        assert_eq!((ret_start, ret_end), (ret, ret + 1));
        assert_eq!(t.bytes[ret], 0xC3);
        assert_eq!(t.bytes[ret - 5..ret], EPILOG);
        assert_eq!(t.bytes[unwind..unwind + 8], [0x01, 5, 1, 0, 5, 0x12, 0, 0]);
        assert_eq!(t.bytes[unwind_ret..unwind_ret + 4], [0x01, 0, 0, 0]);
        assert_eq!((unwind % 4, unwind_ret % 4), (0, 0));
        let (bytes, table, count) = t.placed(0x7000_1080, 0x7000_0000).expect("placed");
        assert!(bytes.len() <= THUNK_LEN);
        assert_eq!((table % 4, count), (0, 2));
        let entry = |i: usize, f: usize| {
            u32::from_le_bytes(bytes[table + 12 * i + 4 * f..][..4].try_into().unwrap())
        };
        assert_eq!(
            [entry(0, 0), entry(0, 1), entry(0, 2)],
            [0x1080, 0x1080 + ret as u32, 0x1080 + unwind as u32]
        );
        assert_eq!(entry(1, 0), 0x1080 + ret as u32);
    }
    let t = thunk(extrq_op(12, 16, 8)).expect("a thunk");
    let [(0, end, unwind)] = t.functions[..] else {
        panic!("one function: {:?}", t.functions);
    };
    assert_eq!(t.bytes[end - 1], 0xC3);
    assert_eq!(t.bytes[unwind..unwind + 4], [0x01, 0, 0, 0]);
    assert!(t.placed(0x1000, 0x2000).is_none(), "below its region");
}

/// Hits of the bytes count only where the function's decoding arrives at
/// them, in a function of the table, in the forms a call fits.
#[test]
fn find_lists_only_instructions_of_functions() {
    let mut code = vec![0xCCu8; 0x10];
    let function = code.len();
    // mov rax, imm64 whose immediate holds an insertq's bytes.
    code.extend([0x48, 0xB8, 0xF2, 0x0F, 0x78, 0xC1, 0x08, 0x18, 0x90, 0x90]);
    let plain = code.len();
    code.extend(insertq_bytes(1, 2, 8, 0x18));
    let rex = code.len();
    code.extend(insertq_bytes(8, 1, 16, 16));
    let extract = code.len();
    code.extend(extrq_bytes(3, 16, 8));
    code.extend(register_form_bytes(0xF2, 1, 2));
    code.extend(register_form_bytes(0x66, 9, 2));
    // Past bit 63: left to emulation.
    code.extend(insertq_bytes(0, 1, 16, 56));
    code.push(0xC3);
    let end = code.len();
    // Outside every function.
    code.extend([0xCC, 0xCC]);
    code.extend(insertq_bytes(1, 1, 8, 8));
    code.extend([0xCC; 4]);
    let rva = 0x4000u32;
    let at = |offset: usize| rva + offset as u32;
    let found = find(&code, rva, &[(at(function), at(end))]);
    assert_eq!(
        found,
        vec![
            Place {
                rva: at(plain),
                len: 6,
                op: insertq_op(1, 2, 8, 0x18)
            },
            Place {
                rva: at(rex),
                len: 7,
                op: insertq_op(8, 1, 16, 16)
            },
            Place {
                rva: at(extract),
                len: 6,
                op: extrq_op(3, 16, 8)
            },
        ]
    );
    assert!(find(&code, rva, &[]).is_empty(), "no function table");
    // A function that runs past the section is not decoded.
    assert!(find(&code, rva, &[(at(function), rva + code.len() as u32 + 1)]).is_empty());
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod native {
    use super::super::super::{CONTEXT, Replacing, emulate, extrq, insertq};
    use super::super::host::{host_has_sse4a, place, replace_at_fault, replace_found};
    use super::*;
    use std::arch::x86_64::__m128i;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
        VirtualAlloc, VirtualFree, VirtualProtect,
    };

    /// A page of code of the test's own.
    struct Page(usize);

    impl Page {
        fn new() -> Page {
            // SAFETY: a fresh page, freed on drop.
            let page = unsafe {
                VirtualAlloc(
                    std::ptr::null(),
                    4096,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_EXECUTE_READWRITE,
                )
            };
            assert!(!page.is_null());
            Page(page as usize)
        }

        fn at(&self, offset: usize) -> usize {
            self.0 + offset
        }

        fn write(&self, offset: usize, code: &[u8]) {
            assert!(offset + code.len() <= 4096);
            // SAFETY: inside the page, which no thread runs meanwhile.
            unsafe {
                std::ptr::copy_nonoverlapping(code.as_ptr(), self.at(offset) as *mut u8, code.len())
            };
        }

        fn read(&self, offset: usize, len: usize) -> Vec<u8> {
            // SAFETY: inside the page.
            unsafe { std::slice::from_raw_parts(self.at(offset) as *const u8, len) }.to_vec()
        }

        fn protect(&self, protection: u32) {
            let mut was = 0;
            // SAFETY: the page.
            assert_ne!(
                unsafe { VirtualProtect(self.0 as *const _, 4096, protection, &mut was) },
                0
            );
        }
    }

    impl Drop for Page {
        fn drop(&mut self) {
            // SAFETY: the page, which nothing runs any more.
            unsafe { VirtualFree(self.0 as *mut _, 0, MEM_RELEASE) };
        }
    }

    type Regs = [[u64; 2]; 16];

    /// What a call of the code at `at` leaves: the XMM registers, and the
    /// flags and stack pointer before and after.
    ///
    /// # Safety
    /// `at` is code that returns and touches nothing but XMM registers,
    /// the flags and the stack below its return address.
    unsafe fn call(at: usize, regs: Regs) -> (Regs, [u64; 2], [u64; 2]) {
        // SAFETY: both are 16 bytes of plain data.
        let mut x: [__m128i; 16] = unsafe { std::mem::transmute(regs) };
        let (flags_in, flags_out, rsp_in, rsp_out): (u64, u64, u64, u64);
        // SAFETY: by contract.
        unsafe {
            std::arch::asm!(
                "stc",
                "pushfq", "pop {fi}",
                "mov {ri}, rsp",
                "call {code}",
                "mov {ro}, rsp",
                "pushfq", "pop {fo}",
                code = in(reg) at,
                fi = out(reg) flags_in, fo = out(reg) flags_out,
                ri = out(reg) rsp_in, ro = out(reg) rsp_out,
                inout("xmm0") x[0], inout("xmm1") x[1], inout("xmm2") x[2], inout("xmm3") x[3],
                inout("xmm4") x[4], inout("xmm5") x[5], inout("xmm6") x[6], inout("xmm7") x[7],
                inout("xmm8") x[8], inout("xmm9") x[9], inout("xmm10") x[10], inout("xmm11") x[11],
                inout("xmm12") x[12], inout("xmm13") x[13], inout("xmm14") x[14], inout("xmm15") x[15],
            );
            (
                std::mem::transmute::<[__m128i; 16], Regs>(x),
                [flags_in, flags_out],
                [rsp_in, rsp_out],
            )
        }
    }

    fn random_regs(rng: &mut Rng) -> Regs {
        std::array::from_fn(|_| [rng.next(), rng.next()])
    }

    /// Every field the thunks take, with random values and registers
    /// across xmm0..xmm15: the destination as the manual's bit-by-bit
    /// model (and as this processor's own instruction, where it has
    /// SSE4a) and as the emulation leaves it, the high quadword cleared;
    /// every other register, the flags and the stack pointer unchanged.
    #[test]
    fn thunks_do_what_the_instruction_does_for_every_field() {
        let page = Page::new();
        let native = host_has_sse4a();
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut checked = 0;
        for len_imm in 0..64u8 {
            for index_imm in 0..64u8 {
                let Some((len, index)) = field(len_imm, index_imm) else {
                    continue;
                };
                for round in 0..3 {
                    let dst = (rng.next() % 16) as usize;
                    // src == dst now and then.
                    let src = if round == 0 {
                        dst
                    } else {
                        (rng.next() % 16) as usize
                    };
                    for (op, instruction) in [
                        (
                            insertq_op(dst, src, len_imm, index_imm),
                            insertq_bytes(dst, src, len_imm, index_imm),
                        ),
                        (
                            extrq_op(dst, len_imm, index_imm),
                            extrq_bytes(dst, len_imm, index_imm),
                        ),
                    ] {
                        let regs = random_regs(&mut rng);
                        let (d, s) = (regs[dst][0], regs[src][0]);
                        let (model, emulated) = match op {
                            Op::Insertq { .. } => (
                                model_insertq(d, s, len, index),
                                insertq(d, s, len_imm, index_imm),
                            ),
                            _ => (model_extrq(d, len, index), extrq(d, len_imm, index_imm)),
                        };
                        assert_eq!(emulated, model, "emulated {op:?}");
                        let t = thunk(op).expect("a thunk");
                        page.write(0, &t.bytes);
                        // SAFETY: the thunk, which returns.
                        let (out, flags, rsp) = unsafe { call(page.at(0), regs) };
                        for (r, v) in out.iter().enumerate() {
                            let want = if r == dst { [model, 0] } else { regs[r] };
                            assert_eq!(*v, want, "xmm{r} after {op:?} (thunk)");
                        }
                        assert_eq!(flags[0], flags[1], "flags");
                        assert_eq!(rsp[0], rsp[1], "stack pointer");
                        if native {
                            let mut code = instruction.clone();
                            code.push(0xC3);
                            let decoded = classify(&code, 0x1000);
                            assert_eq!(
                                (decoded.op, decoded.next),
                                (Some(op), 0x1000 + instruction.len() as u64)
                            );
                            page.write(0x100, &code);
                            // SAFETY: the instruction and a `ret`.
                            let (out, ..) = unsafe { call(page.at(0x100), regs) };
                            assert_eq!(out[dst], [model, 0], "{op:?} on this processor");
                            for (r, v) in out.iter().enumerate().filter(|&(r, _)| r != dst) {
                                assert_eq!(*v, regs[r], "xmm{r} after {op:?} on this processor");
                            }
                        }
                        checked += 1;
                    }
                }
            }
        }
        // 64 + 63 + ... + 1 fields, three rounds, two instructions.
        assert_eq!(checked, 2080 * 3 * 2);
    }

    /// The emulation of all four forms (the register forms through
    /// `emulate`, as a fault runs it; the immediate forms' arithmetic,
    /// which `emulate` uses) for every field, also those running past bit
    /// 63 that the manual leaves undefined: against this processor's own
    /// instructions where it has SSE4a, and against the model for the
    /// fields it defines.
    #[test]
    fn the_emulation_matches_the_processor_in_every_form() {
        let page = Page::new();
        let native = host_has_sse4a();
        let mut rng = Rng(0xD1B5_4A32_D192_ED03);
        for len_imm in 0..64u8 {
            for index_imm in 0..64u8 {
                let defined = field(len_imm, index_imm);
                let (dst, src) = ((rng.next() % 16) as usize, (rng.next() % 16) as usize);
                let src = if src == dst { (src + 1) % 16 } else { src };
                // (form, its bytes, the quadword of the source holding the
                // field for a register form)
                let forms = [
                    (
                        "insertq imm",
                        insertq_bytes(dst, src, len_imm, index_imm),
                        None,
                    ),
                    ("extrq imm", extrq_bytes(dst, len_imm, index_imm), None),
                    ("insertq reg", register_form_bytes(0xF2, dst, src), Some(1)),
                    ("extrq reg", register_form_bytes(0x66, dst, src), Some(0)),
                ];
                for (form, code, control) in forms {
                    let mut regs = random_regs(&mut rng);
                    // The register forms' field; the control word's other
                    // bits random.
                    if let Some(half) = control {
                        regs[src][half] =
                            (rng.next() & !0x3F3F) | u64::from(len_imm) | u64::from(index_imm) << 8;
                    }
                    let (d, s) = (regs[dst][0], regs[src][0]);
                    let insert = form.starts_with("insertq");
                    let emulated = if control.is_none() {
                        let low = if insert {
                            insertq(d, s, len_imm, index_imm)
                        } else {
                            extrq(d, len_imm, index_imm)
                        };
                        [low, 0]
                    } else {
                        page.write(0x200, &code);
                        page.write(0x200 + code.len(), &[0xC3]);
                        // SAFETY: a context of our own for the instruction
                        // on our page; only its registers are read and written.
                        unsafe {
                            let mut context: CONTEXT = std::mem::zeroed();
                            context.Rip = page.at(0x200) as u64;
                            let xmm = &mut context.Anonymous.FltSave.XmmRegisters;
                            for (r, v) in regs.iter().enumerate() {
                                xmm[r].Low = v[0];
                                xmm[r].High = v[1] as i64;
                            }
                            assert_eq!(emulate(&mut context), -1);
                            assert_eq!(context.Rip, page.at(0x200 + code.len()) as u64);
                            let xmm = &context.Anonymous.FltSave.XmmRegisters;
                            for r in (0..16).filter(|&r| r != dst) {
                                assert_eq!([xmm[r].Low, xmm[r].High as u64], regs[r]);
                            }
                            [xmm[dst].Low, xmm[dst].High as u64]
                        }
                    };
                    if let Some((len, index)) = defined {
                        let model = if insert {
                            model_insertq(d, s, len, index)
                        } else {
                            model_extrq(d, len, index)
                        };
                        assert_eq!(
                            emulated,
                            [model, 0],
                            "{form} emulated, field ({len_imm}, {index_imm})"
                        );
                    }
                    if native {
                        page.write(0x300, &code);
                        page.write(0x300 + code.len(), &[0xC3]);
                        // SAFETY: the instruction and a `ret`.
                        let (out, ..) = unsafe { call(page.at(0x300), regs) };
                        assert_eq!(
                            out[dst], emulated,
                            "{form} on this processor, field ({len_imm}, {index_imm})"
                        );
                        for r in (0..16).filter(|&r| r != dst) {
                            assert_eq!(out[r], regs[r]);
                        }
                    }
                }
            }
        }
    }

    /// An `insertq` that faults is emulated and replaced by a call; a
    /// thread that faulted on the old bytes resumes at the call, which does
    /// the same. One whose bytes cross an aligned 16 stays emulated.
    #[test]
    fn a_place_is_replaced_at_its_first_fault() {
        if mode() == Mode::Off {
            return;
        }
        let page = Page::new();
        // Over the end of its aligned eight, as the title's +0x455bac7 is.
        let at = 0x26;
        let crossing = 0x6C;
        let op = insertq_op(1, 2, 8, 0x10);
        for offset in [at, crossing] {
            page.write(offset, &insertq_bytes(1, 2, 8, 0x10));
            page.write(offset + 6, &[0xC3]);
        }
        page.protect(PAGE_EXECUTE_READ);
        let mut rng = Rng(7);
        let regs = random_regs(&mut rng);
        let want = model_insertq(regs[1][0], regs[2][0], 8, 0x10);
        // SAFETY: contexts of our own for the code on our page.
        unsafe {
            let fault = |offset: usize| {
                let mut context: CONTEXT = std::mem::zeroed();
                context.Rip = page.at(offset) as u64;
                let xmm = &mut context.Anonymous.FltSave.XmmRegisters;
                for (r, v) in regs.iter().enumerate() {
                    xmm[r].Low = v[0];
                    xmm[r].High = v[1] as i64;
                }
                assert_eq!(emulate(&mut context), -1);
                let x = context.Anonymous.FltSave.XmmRegisters[1];
                (context.Rip, [x.Low, x.High as u64])
            };
            assert_eq!(fault(at), (page.at(at + 6) as u64, [want, 0]), "emulated");
            assert_eq!(page.read(at, 1), [0xE8], "now a call");
            assert_eq!(page.read(at + 5, 2), [0x90, 0xC3]);
            assert_eq!(
                fault(at),
                (page.at(at) as u64, regs[1]),
                "resumes at the call"
            );
            // SAFETY: the call, its thunk and the `ret`.
            let (out, flags, rsp) = call(page.at(at), regs);
            assert_eq!(out[1], [want, 0]);
            assert_eq!((flags[0], rsp[0]), (flags[1], rsp[1]));
            assert!(
                !replace_at_fault(page.at(at) as u64, page.at(at + 6) as u64, op),
                "replaced once"
            );
            for _ in 0..2 {
                assert_eq!(
                    fault(crossing),
                    (page.at(crossing + 6) as u64, [want, 0]),
                    "emulated"
                );
                assert_eq!(
                    page.read(crossing, 6),
                    insertq_bytes(1, 2, 8, 0x10),
                    "left as it was"
                );
            }
        }
    }

    /// Another thread runs the instruction all the while its place is
    /// replaced: every one of its executions has the instruction's result.
    /// (On a processor without SSE4a its executions fault and are emulated
    /// until the call is there; the first fault may replace it itself.)
    #[test]
    fn a_place_replaced_while_another_thread_runs_it() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        use windows_sys::Win32::Foundation::EXCEPTION_ILLEGAL_INSTRUCTION;
        use windows_sys::Win32::System::Diagnostics::Debug::{
            AddVectoredExceptionHandler, EXCEPTION_POINTERS, RemoveVectoredExceptionHandler,
        };
        if mode() == Mode::Off {
            return;
        }
        unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
            // SAFETY: the system passes the exception being dispatched.
            unsafe {
                if (*(*info).ExceptionRecord).ExceptionCode != EXCEPTION_ILLEGAL_INSTRUCTION {
                    return 0;
                }
                emulate(&mut *(*info).ContextRecord)
            }
        }
        // SAFETY: removed below.
        let veh = unsafe { AddVectoredExceptionHandler(1, Some(handler)) };
        assert!(!veh.is_null());
        let page = Arc::new(Page::new());
        // Over the end of its aligned eight, inside its sixteen.
        let at = 0x45;
        page.write(at, &insertq_bytes(9, 3, 0x18, 0x08));
        page.write(at + 7, &[0xC3]);
        page.protect(PAGE_EXECUTE_READ);
        let stop = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicU64::new(0));
        let worker = {
            let (page, stop, calls) = (Arc::clone(&page), Arc::clone(&stop), Arc::clone(&calls));
            std::thread::spawn(move || {
                let mut rng = Rng(11);
                while !stop.load(Ordering::Acquire) {
                    let regs = random_regs(&mut rng);
                    // SAFETY: the instruction or the call, and the `ret`.
                    let (out, ..) = unsafe { call(page.at(at), regs) };
                    assert_eq!(out[9][0], model_insertq(regs[9][0], regs[3][0], 0x18, 0x08));
                    calls.fetch_add(1, Ordering::Relaxed);
                }
            })
        };
        while calls.load(Ordering::Relaxed) < 10_000 {
            std::thread::yield_now();
        }
        // SAFETY: the instruction at `at`, as a fault would pass it.
        unsafe {
            replace_at_fault(
                page.at(at) as u64,
                page.at(at + 7) as u64,
                insertq_op(9, 3, 0x18, 0x08),
            )
        };
        assert_eq!(page.read(at, 1), [0xE8]);
        let before = calls.load(Ordering::Relaxed);
        while calls.load(Ordering::Relaxed) < before + 10_000 {
            std::thread::yield_now();
        }
        stop.store(true, Ordering::Release);
        let joined = worker.join();
        // SAFETY: the handler added above.
        unsafe { RemoveVectoredExceptionHandler(veh) };
        assert!(
            joined.is_ok(),
            "every execution had the instruction's result"
        );
    }

    /// Places found before the start are replaced, also one across an
    /// aligned 16 (no thread runs the code), and the function then does
    /// what it did.
    #[test]
    fn places_found_before_the_start_are_replaced_also_across_sixteen_bytes() {
        let page = Page::new();
        // A function: nops up to 0x0C, an insertq over the end of the first
        // 16, an extrq with REX, an insertq with REX, a register form, ret.
        let mut code = vec![0x90u8; 0x0C];
        code.extend(insertq_bytes(0, 0, 8, 8));
        code.extend(extrq_bytes(12, 0x10, 0x18));
        code.extend(insertq_bytes(14, 13, 0x10, 0x10));
        code.extend(register_form_bytes(0xF2, 5, 6));
        code.push(0xC3);
        let original = code.clone();
        page.write(0, &code);
        page.protect(PAGE_EXECUTE_READ);
        let places = find(&page.read(0, code.len()), 0, &[(0, code.len() as u32)]);
        assert_eq!(places.len(), 3);
        // SAFETY: the places found on our page, which nothing runs.
        assert_eq!(unsafe { replace_found(page.at(0), &places) }, 3);
        for p in &places {
            assert_eq!(page.read(p.rva as usize, 1), [0xE8]);
        }
        assert_eq!(
            page.read(0x20, 5),
            original[0x20..0x25],
            "the register form stays"
        );
        let mut rng = Rng(3);
        for _ in 0..1000 {
            let mut regs = random_regs(&mut rng);
            // The register form's field (in xmm6's high quadword): 4 bits at 60.
            regs[6][1] = 4 | 60 << 8;
            let mut want = regs;
            want[0] = [model_insertq(regs[0][0], regs[0][0], 8, 8), 0];
            want[12] = [model_extrq(regs[12][0], 0x10, 0x18), 0];
            want[14] = [model_insertq(regs[14][0], regs[13][0], 0x10, 0x10), 0];
            if host_has_sse4a() {
                // SAFETY: the replaced function, which returns.
                let (out, ..) = unsafe { call(page.at(0), regs) };
                want[5] = [model_insertq(regs[5][0], regs[6][0], 4, 60), 0];
                assert_eq!(out, want);
            }
        }
    }

    /// A stack walk from inside a thunk finds its caller: the unwind data
    /// registered for it says where the return address is.
    #[test]
    fn a_stack_walk_through_a_thunk_finds_the_caller() {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            RtlLookupFunctionEntry, RtlVirtualUnwind,
        };
        fn anchor() {}
        let near = anchor as *const () as usize;
        for op in [insertq_op(3, 4, 8, 8), extrq_op(3, 8, 8)] {
            let t = thunk(op).expect("a thunk");
            let at = {
                let _one = Replacing::take();
                // SAFETY: this thread holds `Replacing`.
                unsafe { place(near, &t) }.expect("placed")
            };
            let ret = t.functions.last().map_or(1, |f| f.1) - 1;
            // (Where in the code, the return address's offset from the stack pointer.)
            let points: Vec<(usize, usize)> = match op {
                Op::Insertq { .. } => vec![
                    (0, 0),
                    (PROLOG.len(), 16),
                    (ret - EPILOG.len(), 16),
                    (ret, 0),
                ],
                _ => vec![(0, 0), (ret, 0)],
            };
            for (offset, slot) in points {
                let mut stack = [0u64; 8];
                stack[slot / 8] = 0x1234_5678_9ABC;
                // SAFETY: a context of our own, unwound over our array.
                unsafe {
                    let mut base = 0u64;
                    let pc = (at + offset) as u64;
                    let entry = RtlLookupFunctionEntry(pc, &mut base, std::ptr::null_mut());
                    assert!(!entry.is_null(), "{op:?} at +{offset}: no unwind data");
                    let mut context: CONTEXT = std::mem::zeroed();
                    context.Rip = pc;
                    context.Rsp = stack.as_ptr() as u64;
                    let (mut data, mut frame) = (std::ptr::null_mut(), 0u64);
                    RtlVirtualUnwind(
                        0,
                        base,
                        pc,
                        entry,
                        &mut context,
                        &mut data,
                        &mut frame,
                        std::ptr::null_mut(),
                    );
                    assert_eq!(context.Rip, 0x1234_5678_9ABC, "{op:?} at +{offset}");
                    assert_eq!(
                        context.Rsp,
                        stack.as_ptr() as u64 + slot as u64 + 8,
                        "{op:?} at +{offset}"
                    );
                }
            }
        }
    }
}
