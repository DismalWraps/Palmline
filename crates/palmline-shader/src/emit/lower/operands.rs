//! Operands and the arithmetic every kind of instruction shares: sources, float and
//! integer views, fused and narrowed operations, atomics.


use crate::emit::bitcode::{Attr, Bin, Cast, V, pred};
use crate::gfx10::{Fields, NULL, Operand};
use crate::ir::{Inst, Reg, Value};
use crate::structure::{Atom, Bool};

use super::{Lower, TWO_PI, Val, Why, inline_f16};
use crate::emit::bitcode::Term;
use super::IeeeMode;
use super::rcp::F16_RNE_K;
use super::rcp::F16_RNE_STEP;

/// How many instructions back the short legacy multiply looks for a factor's being a number
/// (`bounded`), as Darner's.
const LEGACY_DEPTH: u32 = 12;

/// What the short legacy multiply knows of one factor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Factor {
    /// A number and no infinity, whatever the program reads.
    pub number: bool,
    /// A constant that is a number other than 0.
    pub not_zero: bool,
}

/// What the short legacy multiply tests for 0 before it takes the plain product.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LegacyTest {
    /// Nothing: the plain product is the legacy one (but for the sign of a zero).
    Plain,
    /// The first factor, a number: where it is 0 the product is +0; where the second is 0 and
    /// the first a number, the plain product is a zero too.
    A,
    /// The second factor, likewise.
    B,
    /// `min(|a|, |b|)`: 0 where either factor is (DXIL's FMin takes the number of a number and
    /// a NaN), so an infinity or NaN times 0 is +0.
    Min,
}

/// The short legacy multiply's test (`PALMLINE_INTEL_LEGACY_MUL`) of factors `a` and `b`;
/// `same`: they are one value. The product of the legacy multiply differs from the plain one
/// only where one factor is 0 and the other an infinity or no number.
pub(crate) fn legacy_test(same: bool, a: Factor, b: Factor) -> LegacyTest {
    if same || a.number && b.number || a.not_zero || b.not_zero {
        LegacyTest::Plain
    } else if a.number {
        LegacyTest::A
    } else if b.number {
        LegacyTest::B
    } else {
        LegacyTest::Min
    }
}

impl<'a> Lower<'a> {
    pub(super) fn operand(&mut self, inst: &Inst, op: &Operand) -> Result<V, Why> {
        match *op {
            Operand::Scalar { code: NULL, .. } => Ok(self.s.m.i32(0)),
            Operand::Scalar { code, .. } => {
                let v = inst.read(Reg::S(code)).ok_or("an unread operand")?;
                self.i32_of(v)
            }
            Operand::Vector { reg, .. } => {
                let v = inst.read(Reg::V(reg)).ok_or("an unread operand")?;
                self.i32_of(v)
            }
            Operand::Const(c) => crate::resource::inline(c)
                .map(|x| self.s.m.i32(x))
                .ok_or("a special operand (vccz, execz, scc, lds_direct)"),
            Operand::Literal(x) => Ok(self.s.m.i32(x)),
            Operand::Attr { .. } => Err("an attribute operand"),
        }
    }

    /// An operand read as f16 data: GFX10 puts an inline f16 constant in
    /// the low half of the operand (upstream PR #637, checked there against
    /// the instruction encodings; the half-and-half reading taken from PR
    /// #458 gave the high half the constant too).
    pub(super) fn f16_operand(&mut self, inst: &Inst, op: &Operand) -> Result<V, Why> {
        match *op {
            Operand::Const(c @ 240..=248) => Ok(self.s.m.i32(inline_f16(c))),
            _ => self.operand(inst, op),
        }
    }

    pub(super) fn as_float(&mut self, x: V) -> V {
        self.s.m.cast(self.cur, Cast::Bitcast, x, self.s.t.f32)
    }

    pub(super) fn as_int(&mut self, f: V) -> V {
        self.s.m.cast(self.cur, Cast::Bitcast, f, self.s.t.i32)
    }

    /// The SDWA operand selection of source `k`: a byte or word of the
    /// dword, zero- or sign-extended (none: the whole dword).
    fn sdwa_src(inst: &Inst, k: usize) -> Option<(u8, bool)> {
        let Fields::Valu(v) = &inst.fields else {
            return None;
        };
        let s = v.sdwa?;
        let sel = *s.src_sel.get(k)?;
        let sext = s.sext >> k & 1 != 0;
        (sel < 6).then_some((sel, sext))
    }

    /// Bits `sel` (0-3 a byte, 4-5 a word) of `x`, extended.
    pub(super) fn select_bits(&mut self, x: V, sel: u8, sext: bool) -> V {
        let c = self.cur;
        let (width, at) = if sel < 4 {
            (8, 8 * sel)
        } else {
            (16, 16 * (sel - 4))
        };
        let left = self.s.m.i32(u32::from(32 - width - at));
        let t = self.s.m.bin(c, Bin::Shl, x, left);
        let right = self.s.m.i32(32 - u32::from(width));
        let op = if sext { Bin::AShr } else { Bin::LShr };
        self.s.m.bin(c, op, t, right)
    }

    /// A float source with its abs/neg modifiers.
    pub(super) fn fsrc(&mut self, inst: &Inst, k: usize) -> Result<V, Why> {
        let Fields::Valu(v) = &inst.fields else {
            unreachable!()
        };
        let op = *v.src.get(k).ok_or("a missing operand")?;
        let selected = Self::sdwa_src(inst, k);
        let mut f = match op {
            _ if selected.is_some() => {
                let (sel, sext) = selected.expect("checked");
                let x = self.operand(inst, &op)?;
                let x = self.select_bits(x, sel, sext);
                self.as_float(x)
            }
            _ if k == 0 && self.src0.is_some() => {
                let x = self.src0.expect("checked");
                self.as_float(x)
            }
            Operand::Vector { reg, .. } | Operand::Scalar { code: reg, .. }
                if !matches!(op, Operand::Scalar { code: NULL, .. }) =>
            {
                let r = if matches!(op, Operand::Vector { .. }) {
                    Reg::V(reg)
                } else {
                    Reg::S(reg)
                };
                let val = inst.read(r).ok_or("an unread operand")?;
                match self.floats.get(&val) {
                    Some(&f) => f,
                    None => {
                        let x = self.i32_of(val)?;
                        self.as_float(x)
                    }
                }
            }
            _ => {
                let x = self.operand(inst, &op)?;
                self.as_float(x)
            }
        };
        if v.abs >> k & 1 != 0 {
            f = self.unary(6, f);
        }
        if v.neg >> k & 1 != 0 {
            let z = self.s.m.f32(0x8000_0000);
            f = self.s.m.bin(self.cur, Bin::Sub, z, f);
        }
        Ok(f)
    }

    /// Whether [`Self::fsrc`] reads sources `j` and `k` of `inst` as one value: the
    /// same operand with the same selection and modifiers, neither replaced by
    /// another lane's value ([`Self::src0`]).
    fn same_fsrc(&self, inst: &Inst, j: usize, k: usize) -> bool {
        let Fields::Valu(v) = &inst.fields else {
            return false;
        };
        let replaced = |i: usize| i == 0 && self.src0.is_some();
        let modifiers = |i: usize| (v.abs >> i & 1, v.neg >> i & 1);
        v.src.get(j).is_some()
            && v.src.get(j) == v.src.get(k)
            && !replaced(j)
            && !replaced(k)
            && Self::sdwa_src(inst, j) == Self::sdwa_src(inst, k)
            && modifiers(j) == modifiers(k)
    }

    pub(super) fn src(&mut self, inst: &Inst, k: usize) -> Result<V, Why> {
        let Fields::Valu(v) = &inst.fields else {
            unreachable!()
        };
        let op = v.src.get(k).ok_or("a missing operand")?;
        if v.abs >> k & 1 != 0 || v.neg >> k & 1 != 0 {
            return Err("integer operand modifiers");
        }
        self.src_bits(inst, k, &op)
    }

    /// Source `k` (`op`) as bits with its SDWA selection; its `abs`/`neg`
    /// modifiers are the caller's to apply or refuse.
    fn src_bits(&mut self, inst: &Inst, k: usize, op: &Operand) -> Result<V, Why> {
        match self.src0 {
            Some(x) if k == 0 => Ok(x),
            _ => {
                let x = self.operand(inst, op)?;
                Ok(match Self::sdwa_src(inst, k) {
                    Some((sel, sext)) => self.select_bits(x, sel, sext),
                    None => x,
                })
            }
        }
    }

    /// Source `k` as bits, with its SDWA selection and its `abs`/`neg`
    /// modifiers as moves of the sign bit, as the hardware applies them to
    /// a move or a select: a denormal or a NaN's payload passes through,
    /// where a host `fabs`/`fneg` may flush or quiet it.
    pub(super) fn modified_src_bits(&mut self, inst: &Inst, k: usize) -> Result<V, Why> {
        let Fields::Valu(v) = &inst.fields else {
            unreachable!()
        };
        let (abs, neg) = (v.abs >> k & 1 != 0, v.neg >> k & 1 != 0);
        let op = *v.src.get(k).ok_or("a missing operand")?;
        let mut x = self.src_bits(inst, k, &op)?;
        let c = self.cur;
        if abs {
            let m = self.s.m.i32(0x7FFF_FFFF);
            x = self.s.m.bin(c, Bin::And, x, m);
        }
        if neg {
            let m = self.s.m.i32(0x8000_0000);
            x = self.s.m.bin(c, Bin::Xor, x, m);
        }
        Ok(x)
    }

    pub(super) fn unary(&mut self, op: u32, f: V) -> V {
        self.s.op(
            self.cur,
            "unary.f32",
            Attr::ReadNone,
            self.s.t.f32,
            op,
            &[f],
        )
    }

    pub(super) fn binary(&mut self, op: u32, a: V, b: V) -> V {
        self.s.op(
            self.cur,
            "binary.f32",
            Attr::ReadNone,
            self.s.t.f32,
            op,
            &[a, b],
        )
    }

    /// The hardware's maximum (`max`) or minimum of two floats: as DXIL's
    /// FMax/FMin, but -0 orders below +0 (RDNA2 ISA, `v_max_f32`), where
    /// the compare and select DXIL specifies gives either zero.
    pub(super) fn max_min(&mut self, max: bool, a: V, b: V) -> V {
        let c = self.cur;
        let r = self.binary(if max { 35 } else { 36 }, a, b);
        // NVIDIA's native FMax/FMin (`PALMLINE_HOST_FLOAT` bit 0; longroad 630bdb4 /
        // VIctory-RTX 7ef45ba4, through larp #484).
        // Also unconditionally skip the 9-op -0/+0 ordering fixup whenever (-0, +0) is
        // impossible: identical operands, either operand a non-zero non-subnormal constant,
        // or both operands provably non-negative (sign bit 0).
        let nonzero_const = |x: V| {
            self.s
                .m
                .float_k(x)
                .is_some_and(|k| k.is_normal() || k.is_infinite() || k.is_nan())
        };
        if super::switches::host_float_bits() & 1 != 0
            || a == b
            || nonzero_const(a)
            || nonzero_const(b)
            || (self.s.m.is_provably_nonneg_f32(a, 4) && self.s.m.is_provably_nonneg_f32(b, 4))
        {
            return r;
        }
        let (ia, ib) = (self.as_int(a), self.as_int(b));
        let either = self.s.m.bin(c, Bin::Or, ia, ib);
        let magnitude = self.s.m.i32(0x7FFF_FFFF);
        let either = self.s.m.bin(c, Bin::And, either, magnitude);
        let zero = self.s.m.i32(0);
        let zeros = self.s.m.cmp(c, pred::EQ, either, zero);
        // Of two zeros, +0 unless both are -0 (max), -0 unless neither (min).
        let op = if max { Bin::And } else { Bin::Or };
        let sign = self.s.m.bin(c, op, ia, ib);
        let signed = self.as_float(sign);
        self.s.m.select(c, zeros, signed, r)
    }

    pub(super) fn fmad(&mut self, a: V, b: V, c: V) -> V {
        self.s.op(
            self.cur,
            "tertiary.f32",
            Attr::ReadNone,
            self.s.t.f32,
            46,
            &[a, b, c],
        )
    }

    /// `f` narrowed to an f16 in the low bits as the console's 16-bit float results are:
    /// rounded as MODE's field for them says at this point ([`FloatMode`]), toward zero
    /// where the program set that (the title does around its 16-bit interpolation), else
    /// to nearest even ([`Self::f16_bits`]). (`f` is an f32 result of halves here;
    /// rounding it again to 16 bits gives the rounding of the exact result, 24 bits being
    /// more than twice 11 and two.)
    // shortcut: rounding toward +-infinity, or a mode not known at this point (paths that
    // set it differently join, or a write of a register), rounds to nearest even; the
    // title has neither.
    pub(super) fn f16_narrow(&mut self, f: V) -> V {
        match self.float_mode.round16 {
            Some(0) => self.f16_bits(f, false),
            Some(3) => self.f16_bits(f, true),
            // Not known to be to nearest: no native operation either ([`Self::native_rne`]).
            _ => self.f16_bits_rne(f),
        }
    }

    /// `f` as an f16 in the low bits, rounded toward zero (`rtz`) or to nearest even, on
    /// the bits: the host's own conversion rounds as it likes (D3D lets `f32tof16` round
    /// toward zero; NVIDIA's, AMD's and WARP's do). f32 denormals read as zero (they round
    /// to a zero either way); an overflow is infinity to nearest, the largest half toward
    /// zero; a NaN keeps the top of its payload, quieted (as RDNA2 converts).
    pub(super) fn f16_bits(&mut self, f: V, rtz: bool) -> V {
        if !rtz {
            if let Some(h) = self.f16_bits_native(f) {
                return h;
            }
            // The nearest-even branches below are kept as the reference this
            // conversion-free form must match; `rne_tests` compares them.
            return self.f16_bits_rne(f);
        }
        let c = self.cur;
        let x = self.as_int(f);
        let k = |l: &mut Self, v: u32| l.s.m.i32(v);
        let (k13, k16, k31) = (k(self, 13), k(self, 16), k(self, 31));
        let t = self.s.m.bin(c, Bin::LShr, x, k16);
        let m = k(self, 0x8000);
        let sign = self.s.m.bin(c, Bin::And, t, m);
        let m = k(self, 0x7FFF_FFFF);
        let a = self.s.m.bin(c, Bin::And, x, m);
        // Normal halves: the exponent rebased, the mantissa rounded.
        let bias = k(self, 0x3800_0000);
        let rebased = self.s.m.bin(c, Bin::Sub, a, bias);
        let normal = if rtz {
            self.s.m.bin(c, Bin::LShr, rebased, k13)
        } else {
            let one = k(self, 1);
            let lsb = self.s.m.bin(c, Bin::LShr, rebased, k13);
            let lsb = self.s.m.bin(c, Bin::And, lsb, one);
            let half = k(self, 0xFFF);
            let up = self.s.m.bin(c, Bin::Add, rebased, half);
            let up = self.s.m.bin(c, Bin::Add, up, lsb);
            self.s.m.bin(c, Bin::LShr, up, k13)
        };
        let (inf, big) = (k(self, 0x7C00), k(self, if rtz { 0x7BFF } else { 0x7C00 }));
        let over = self.s.m.cmp(c, pred::IUGE, normal, inf);
        let normal = self.s.m.select(c, over, big, normal);
        let infinity = k(self, 0x7F80_0000);
        let is_inf = self.s.m.cmp(c, pred::EQ, a, infinity);
        let normal = self.s.m.select(c, is_inf, inf, normal);
        // Denormal halves: the mantissa shifted into units of 2^-24.
        let k23 = k(self, 23);
        let e = self.s.m.bin(c, Bin::LShr, a, k23);
        let k126 = k(self, 126);
        let s = self.s.m.bin(c, Bin::Sub, k126, e);
        let far = self.s.m.cmp(c, pred::IUGT, s, k31);
        let s = self.s.m.select(c, far, k31, s);
        let (frac, hidden, zero) = (k(self, 0x7F_FFFF), k(self, 0x80_0000), k(self, 0));
        let mant = self.s.m.bin(c, Bin::And, a, frac);
        let mant = self.s.m.bin(c, Bin::Or, mant, hidden);
        let f32_denormal = self.s.m.cmp(c, pred::EQ, e, zero);
        let mant = self.s.m.select(c, f32_denormal, zero, mant);
        let q = self.s.m.bin(c, Bin::LShr, mant, s);
        let den = if rtz {
            q
        } else {
            let one = k(self, 1);
            let s1 = self.s.m.bin(c, Bin::Sub, s, one);
            let half = self.s.m.bin(c, Bin::LShr, mant, s1);
            let half = self.s.m.bin(c, Bin::And, half, one);
            let below = self.s.m.bin(c, Bin::Shl, one, s1);
            let below = self.s.m.bin(c, Bin::Sub, below, one);
            let rest = self.s.m.bin(c, Bin::And, mant, below);
            let rest = self.s.m.cmp(c, pred::NE, rest, zero);
            let rest = self.s.m.cast(c, Cast::ZExt, rest, self.s.t.i32);
            let lsb = self.s.m.bin(c, Bin::And, q, one);
            let tie = self.s.m.bin(c, Bin::Or, rest, lsb);
            let up = self.s.m.bin(c, Bin::And, half, tie);
            self.s.m.bin(c, Bin::Add, q, up)
        };
        let min_normal = k(self, 0x3880_0000);
        let small = self.s.m.cmp(c, pred::IULT, a, min_normal);
        let r = self.s.m.select(c, small, den, normal);
        let is_nan = self.s.m.cmp(c, pred::IUGT, a, infinity);
        let payload = self.s.m.bin(c, Bin::LShr, a, k13);
        let (low10, quiet) = (k(self, 0x3FF), k(self, 0x7E00));
        let payload = self.s.m.bin(c, Bin::And, payload, low10);
        let nan = self.s.m.bin(c, Bin::Or, payload, quiet);
        let r = self.s.m.select(c, is_nan, nan, r);
        self.s.m.bin(c, Bin::Or, r, sign)
    }

    /// [`Self::f16_bits`] to nearest even, on every host, with no conversion instruction
    /// (17 DXIL operations against the bit path's 42; issue 3299). `s = |f| + C` with
    /// `C = 2^(max(e, -14) + 13)` stays in C's binade, where one f32 ULP is one f16 ULP at
    /// f's exponent (2^-24 in the f16 denormal range) and C is an even multiple of it, so
    /// the `fadd` rounds |f| to the f16 grid, ties to even. Inside one binade the bits are
    /// affine in the value, and so are the f16 bits: with `n` the biased exponent, at least
    /// 113, `half = bits(s) - bits(C) + (n - 113) * 2^10`. f16 denormals (`n = 113`) are
    /// `bits(s) - bits(C)`; the carry out of the binade is the next exponent, and |f|
    /// clamped to 65520 carries to infinity (the clamp also takes infinity and NaN there).
    /// An f32 denormal that the `fadd` flushes reads as zero, which is its f16 result too.
    /// It needs only a correctly rounded `fadd`, as the pre-round of #2575 does. The same
    /// bits as the bit path for all 2^32 inputs on the CPU (with and without FTZ) and on an
    /// RTX 5070 Ti (driver 610.88); `rne_tests` checks the model below.
    pub(super) fn f16_bits_rne(&mut self, f: V) -> V {
        let c = self.cur;
        let k = |l: &mut Self, v: u32| l.s.m.i32(v);
        let i32t = self.s.t.i32;
        let x = self.as_int(f);
        let m = k(self, 0x7FFF_FFFF);
        let a = self.s.m.bin(c, Bin::And, x, m);
        let top = k(self, 0x477F_F000);
        let ac = self.s.op(c, "binary.i32", Attr::ReadNone, i32t, 40, &[a, top]); // UMin
        let k23 = k(self, 23);
        let n = self.s.m.bin(c, Bin::LShr, ac, k23);
        let lo = k(self, 113);
        let n = self.s.op(c, "binary.i32", Attr::ReadNone, i32t, 39, &[n, lo]); // UMax
        let cb = self.s.m.bin(c, Bin::Shl, n, k23);
        let k13 = k(self, 13 << 23);
        let cb = self.s.m.bin(c, Bin::Add, cb, k13);
        let (af, cf) = (self.as_float(ac), self.as_float(cb));
        // This add must stay a plain, flagless fadd: fast-math flags or a
        // (a + C) - C fold would break the exact rounding below.
        let s = self.s.m.bin(c, Bin::Add, af, cf);
        let s = self.as_int(s);
        let step = k(self, F16_RNE_STEP);
        let h = self.s.m.bin(c, Bin::Mul, n, step);
        let h = self.s.m.bin(c, Bin::Add, h, s);
        // A NaN keeps the top of its payload, quieted: ((a >> 13) | 0x200) - 0x38000 is
        // 0x7E00 | a[22:13]. Both arms carry +K, taken off with the sign below.
        let infinity = k(self, 0x7F80_0000);
        let is_nan = self.s.m.cmp(c, pred::IUGT, a, infinity);
        let k13 = k(self, 13);
        let p = self.s.m.bin(c, Bin::LShr, a, k13);
        let quiet = k(self, 0x200);
        let p = self.s.m.bin(c, Bin::Or, p, quiet);
        let nk = k(self, F16_RNE_K.wrapping_sub(0x38000));
        let nan = self.s.m.bin(c, Bin::Add, p, nk);
        let h = self.s.m.select(c, is_nan, nan, h);
        // The half is below 0x8000, so its sign is added.
        let k16 = k(self, 16);
        let t = self.s.m.bin(c, Bin::LShr, x, k16);
        let sm = k(self, 0x8000);
        let sign = self.s.m.bin(c, Bin::And, t, sm);
        let mk = k(self, F16_RNE_K.wrapping_neg());
        let sign = self.s.m.bin(c, Bin::Add, sign, mk);
        self.s.m.bin(c, Bin::Add, h, sign)
    }

    /// `(a >> off[4:0]) & ((1 << width) - 1)`, sign-extended from the field's
    /// top bit when `signed`; widths from 32 on take every bit. A signed
    /// field that runs past bit 31 extends from bit 31, as the hardware
    /// does: the shift is arithmetic then.
    pub(super) fn bfe(&mut self, a: V, off: V, width: V, signed: bool) -> V {
        let c = self.cur;
        let (k31, k32, zero, one, ones) = (
            self.s.m.i32(31),
            self.s.m.i32(32),
            self.s.m.i32(0),
            self.s.m.i32(1),
            self.s.m.i32(u32::MAX),
        );
        let off = self.s.m.bin(c, Bin::And, off, k31);
        let shift = if signed { Bin::AShr } else { Bin::LShr };
        let shifted = self.s.m.bin(c, shift, a, off);
        let full = self.s.m.cmp(c, pred::IUGE, width, k32);
        let w = self.s.m.bin(c, Bin::And, width, k31);
        let mask = self.s.m.bin(c, Bin::Shl, one, w);
        let mask = self.s.m.bin(c, Bin::Sub, mask, one);
        let mask = self.s.m.select(c, full, ones, mask);
        let r = self.s.m.bin(c, Bin::And, shifted, mask);
        if !signed {
            return r;
        }
        // Sign-extend a field narrower than 32 bits (none for width 0).
        let left = self.s.m.bin(c, Bin::Sub, k32, w);
        let left = self.s.m.bin(c, Bin::And, left, k31);
        let t = self.s.m.bin(c, Bin::Shl, r, left);
        let t = self.s.m.bin(c, Bin::AShr, t, left);
        let is0 = self.s.m.cmp(c, pred::EQ, w, zero);
        let keep = self.s.m.bin(c, Bin::Or, full, is0);
        self.s.m.select(c, keep, r, t)
    }

    /// Whether an f32 value is NaN, tested in integer arithmetic so host
    /// drivers (such as NVIDIA) do not fold `fcmp uno` away under fast-math.
    pub(super) fn is_nan_f32(&mut self, f: V) -> V {
        let c = self.cur;
        let bits = self.as_int(f);
        let mask = self.s.m.i32(0x7FFF_FFFF);
        let abs = self.s.m.bin(c, Bin::And, bits, mask);
        let inf = self.s.m.i32(0x7F80_0000);
        self.s.m.cmp(c, pred::IUGT, abs, inf)
    }

    /// Specialize an integer median when its bounds are known or one input is
    /// the smallest or largest value of the type.
    pub(super) fn integer_median_bounds(&mut self, signed: bool, operands: [V; 3]) -> Option<V> {
        // DXIL IMin/IMax or UMin/UMax and their domains.
        let (min, max, floor, ceiling) = if signed {
            (38, 37, i64::from(i32::MIN), i64::from(i32::MAX))
        } else {
            (40, 39, 0, i64::from(u32::MAX))
        };
        let ordered = |k: i64| if signed { i64::from(k as i32) } else { i64::from(k as u32) };
        let mut inputs = operands.map(|v| (v, self.s.m.int_value(v).map(ordered)));
        inputs.sort_by_key(|(_, constant)| constant.is_none());
        let [(_, first), (b, second), (d, third)] = inputs;
        let first = first?;
        let Some(second) = second else {
            // Removing a known extreme leaves the nearer of the two other values.
            let op = if first == floor {
                min
            } else if first == ceiling {
                max
            } else {
                return None;
            };
            return Some(self.s.op(self.cur, "binary.i32", Attr::ReadNone, self.s.t.i32, op, &[b, d]));
        };
        let (lo, hi) = (first.min(second), first.max(second));
        if let Some(v) = third {
            return Some(self.s.m.i32(v.clamp(lo, hi) as u32));
        }
        if lo == hi {
            return Some(self.s.m.i32(lo as u32));
        }
        let mut value = d;
        if lo > floor {
            let lo = self.s.m.i32(lo as u32);
            value = self.s.op(self.cur, "binary.i32", Attr::ReadNone, self.s.t.i32, max, &[value, lo]);
        }
        if hi < ceiling {
            let hi = self.s.m.i32(hi as u32);
            value = self.s.op(self.cur, "binary.i32", Attr::ReadNone, self.s.t.i32, min, &[value, hi]);
        }
        Some(value)
    }

    /// Numeric median given the first pair's minimum, which MED3's NaN path also uses.
    pub(super) fn median_with_pair_min(&mut self, a: V, b: V, third: V, lo: V) -> V {
        let hi = self.binary(35, a, b);
        let t = self.binary(36, hi, third);
        self.binary(35, lo, t)
    }

    /// With `PALMLINE_NAN_SCRUB` ([`crate::emit::nan_scrub`]), `f`, or 0 where it is NaN or an
    /// infinity. For the colours pixel programs write and the values of float image stores: one
    /// such value reaching the title's exposure average, bloom, blur or temporal passes spreads
    /// into specks or a white picture that stay in their history. Not what the console does, so
    /// it is a switch. Tested in integer arithmetic (the exponent's bits all set), as
    /// [`Self::is_nan_f32`] is, so that a driver under fast math cannot fold it away. From
    /// VIctory-RT bb9a80f3, there from ToLIManl/VIctory-Hydra (rorodev6's
    /// victory-nvidia-megafork); GPL-3.0.
    pub(super) fn scrub_nan(&mut self, f: V) -> V {
        if !crate::emit::nan_scrub() {
            return f;
        }
        let c = self.cur;
        let bits = self.as_int(f);
        let mask = self.s.m.i32(0x7FFF_FFFF);
        let abs = self.s.m.bin(c, Bin::And, bits, mask);
        let inf = self.s.m.i32(0x7F80_0000);
        let bad = self.s.m.cmp(c, pred::IUGE, abs, inf);
        let zero = self.s.m.f32(0);
        self.s.m.select(c, bad, zero, f)
    }

    /// With `PALMLINE_HDR_CLAMP` ([`crate::emit::hdr_clamp`]): a colour a pixel program writes,
    /// held to [-65024, 65024]. The title renders light into R9G9B9E5 targets, which clamp at
    /// 65408 on the console; the host has no such target and gives it a 16-bit float one, where
    /// a value past 65504 is stored as an infinity (the black sun, black glitter on water and
    /// bright sky of VIctory-RT; NaN in the passes after it). A NaN is written as it is (held at
    /// the maximum, a NaN in a pass the title averages for its exposure darkened the whole
    /// picture; with [`Self::scrub_nan`] there is none left by then). The view's format is not
    /// known to the translation, so every float colour output is held. From VIctory-RT
    /// bb9a80f3, there from tshadofr/Leila patches 0011 and 0013 (tshado); GPL-3.0.
    pub(super) fn clamp_hdr(&mut self, f: V) -> V {
        if !crate::emit::hdr_clamp() {
            return f;
        }
        let c = self.cur;
        let min = self.s.m.f32((-crate::emit::HDR_MAX).to_bits());
        let max = self.s.m.f32(crate::emit::HDR_MAX.to_bits());
        let lo = self.binary(35, f, min); // FMax
        let hi = self.binary(36, lo, max); // FMin
        let nan = self.is_nan_f32(f);
        self.s.m.select(c, nan, f, hi)
    }

    /// A float colour a pixel program writes: [`Self::scrub_nan`], then [`Self::clamp_hdr`]
    /// (each as its switch says).
    pub(super) fn colour_out(&mut self, f: V) -> V {
        let f = self.scrub_nan(f);
        self.clamp_hdr(f)
    }

    /// The median of three. With a NaN among them the hardware gives the
    /// minimum of the three instead (the host's minimum skips NaNs, so that
    /// is the smallest number among them).
    pub(super) fn med3(&mut self, a: V, b: V, third: V) -> V {
        let c = self.cur;
        // A native clamp for med3(x, lo constant, hi constant) (`PALMLINE_HOST_FLOAT` bit 2;
        // longroad 630bdb4 / Darner, through larp #484).
        if super::switches::host_float_bits() & 4 != 0 {
            let k = [a, b, third].map(|x| self.s.m.float_k(x));
            let ordered = match k {
                [None, Some(x), Some(y)] => Some((a, b, third, x, y)),
                [Some(x), None, Some(y)] => Some((b, a, third, x, y)),
                [Some(x), Some(y), None] => Some((third, a, b, x, y)),
                _ => None,
            };
            if let Some((v, k1, k2, x, y)) = ordered
                && !x.is_nan()
                && !y.is_nan()
            {
                let (lo, hi) = if x.total_cmp(&y).is_le() { (k1, k2) } else { (k2, k1) };
                let raised = self.binary(35, v, lo);
                return self.binary(36, raised, hi);
            }
        }
        let lo = self.binary(36, a, b);
        let median = self.median_with_pair_min(a, b, third, lo);
        let least = self.binary(36, lo, third);
        let nan_a = self.is_nan_f32(a);
        let nan_b = self.is_nan_f32(b);
        let nan_3 = self.is_nan_f32(third);
        let nan_ab = self.s.m.bin(c, Bin::Or, nan_a, nan_b);
        let nan = self.s.m.bin(c, Bin::Or, nan_ab, nan_3);
        self.s.m.select(c, nan, least, median)
    }

    pub(super) fn med3_ieee_words(&mut self, inst: &Inst) -> Result<[V; 3], Why> {
        let Fields::Valu(v) = &inst.fields else {
            unreachable!()
        };
        let c = self.cur;
        let abs_mask = self.s.m.i32(0x7FFF_FFFF);
        let sign = self.s.m.i32(0x8000_0000);
        let src = |l: &mut Self, k| -> Result<V, Why> {
            // Floating arithmetic in a negation could itself quiet a signaling NaN.
            let op = v.src.get(k).ok_or("a missing operand")?;
            let mut bits = l.src_bits(inst, k, op)?;
            if v.abs >> k & 1 != 0 {
                bits = l.s.m.bin(c, Bin::And, bits, abs_mask);
            }
            if v.neg >> k & 1 != 0 {
                bits = l.s.m.bin(c, Bin::Xor, bits, sign);
            }
            Ok(bits)
        };
        Ok([src(self, 0)?, src(self, 1)?, src(self, 2)?])
    }

    /// With MODE.IEEE set, each min in MED3's NaN path takes a signaling NaN
    /// first and quiets it. With two NaNs of equal priority it takes the first.
    pub(super) fn med3_ieee(&mut self, words: [V; 3]) -> V {
        let c = self.cur;
        let abs_mask = self.s.m.i32(0x7FFF_FFFF);
        let [a, b, third] = words.map(|bits| self.as_float(bits));
        // Keep operand order even with two constant bounds. The native clamp
        // shortcut can otherwise hide which min sees a signaling NaN (#4612).
        let lo = self.binary(36, a, b);

        let inf = self.s.m.i32(0x7F80_0000);
        let abs = words.map(|bits| self.s.m.bin(c, Bin::And, bits, abs_mask));
        let nans = abs.map(|bits| self.s.m.cmp(c, pred::IUGT, bits, inf));
        let [nan_a, nan_b, nan_c] = nans;
        let nan_ab = self.s.m.bin(c, Bin::Or, nan_a, nan_b);
        let any_nan = self.s.m.bin(c, Bin::Or, nan_ab, nan_c);
        // Take the payload and quieting path only on lanes with a NaN input.
        let numeric = self.s.m.new_block();
        let unordered = self.s.m.new_block();
        let join = self.s.m.new_block();
        self.s.m.terminate(c, Term::CondBr(any_nan, unordered, numeric));

        self.cur = numeric;
        let median = self.median_with_pair_min(a, b, third, lo);
        let median = self.as_int(median);
        self.s.m.terminate(numeric, Term::Br(join));

        self.cur = unordered;
        let c = unordered;
        let qnan_min = self.s.m.i32(0x7FC0_0000);
        let quiet_bit = self.s.m.i32(0x0040_0000);
        let [snan_a, snan_b, snan_c] = [0, 1, 2].map(|i| {
            let abs = abs[i];
            let below_quiet = self.s.m.cmp(c, pred::IULT, abs, qnan_min);
            self.s.m.bin(c, Bin::And, nans[i], below_quiet)
        });

        let snan_pair = self.s.m.bin(c, Bin::Or, snan_a, snan_b);
        let both_nan = self.s.m.bin(c, Bin::And, nan_a, nan_b);
        let first_is_nan = self.s.m.bin(c, Bin::Or, snan_pair, both_nan);
        let first_nan = self.s.m.select(c, snan_b, words[1], words[0]);
        let first_nan = self.s.m.select(c, snan_a, words[0], first_nan);
        let first_nan = self.s.m.bin(c, Bin::Or, first_nan, quiet_bit);
        let lo_bits = self.as_int(lo);
        let first = self.s.m.select(c, first_is_nan, first_nan, lo_bits);
        let first = self.as_float(first);

        let least = self.binary(36, first, third);
        let least = self.as_int(least);
        let both_nan = self.s.m.bin(c, Bin::And, first_is_nan, nan_c);
        let least = self.s.m.select(c, both_nan, first_nan, least);
        let quiet_third = self.s.m.bin(c, Bin::Or, words[2], quiet_bit);
        let least = self.s.m.select(c, snan_c, quiet_third, least);
        self.s.m.terminate(unordered, Term::Br(join));

        self.cur = join;
        let result = self.s.m.phi(join, self.s.t.i32);
        self.s.m.set_phi(result, vec![(median, numeric), (least, unordered)]);
        self.as_float(result)
    }

    /// The same MODE.IEEE value supplies both MED3 and the guest's readback.
    pub(super) fn ieee_mode_value(&mut self, inst: &Inst) -> Result<V, Why> {
        match self.float_mode.ieee {
            IeeeMode::Fixed(on) => Ok(self.s.m.i32(u32::from(on))),
            IeeeMode::Runtime => self.i32_of(inst.read(Reg::ModeIeee).ok_or("an untracked MODE.IEEE")?),
            IeeeMode::Unknown => Err("initial HW_REG_MODE.IEEE"),
        }
    }

    pub(super) fn med3_runtime_ieee(&mut self, inst: &Inst, omod: u8) -> Result<V, Why> {
        let mode = self.ieee_mode_value(inst)?;
        // Materialize both sets of sources in the common block, before either
        // arm can populate a shared cache of lazily lowered operands.
        let words = self.med3_ieee_words(inst)?;
        let (a, b, third) = (self.fsrc(inst, 0)?, self.fsrc(inst, 1)?, self.fsrc(inst, 2)?);
        let zero = self.s.m.i32(0);
        let enabled = self.s.m.cmp(self.cur, pred::NE, mode, zero);
        let on = self.s.m.new_block();
        let off = self.s.m.new_block();
        let join = self.s.m.new_block();
        self.s.m.terminate(self.cur, Term::CondBr(enabled, on, off));

        self.cur = off;
        let value = self.med3(a, b, third);
        let value = self.float_scale(value, omod);
        let off_bits = self.as_int(value);
        self.s.m.terminate(off, Term::Br(join));

        self.cur = on;
        let value = self.med3_ieee(words);
        let on_bits = self.as_int(value);
        let on_tail = self.cur;
        self.s.m.terminate(on_tail, Term::Br(join));

        self.cur = join;
        let result = self.s.m.phi(join, self.s.t.i32);
        self.s.m.set_phi(result, vec![(on_bits, on_tail), (off_bits, off)]);
        Ok(self.as_float(result))
    }

    /// `a - floor(a)`, which on the hardware never reaches 1.0: where it
    /// would round to it (a tiny negative `a`), the result is `below_one`,
    /// the largest value under 1.0 in the operation's width. Hosts differ
    /// here (some give 1.0). Comparing against a `threshold` distinct from
    /// `below_one` prevents drivers (observed on NVIDIA) from folding
    /// `r > k ? k : r` into `minNum` (`FMNMX`) and swallowing NaN.
    pub(super) fn fract(&mut self, a: V, threshold: f32, below_one: f32) -> V {
        let c = self.cur;
        let r = self.unary(22, a);
        let limit = self.s.m.f32(threshold.to_bits());
        let k = self.s.m.f32(below_one.to_bits());
        let over = self.s.m.cmp(c, pred::OGE, r, limit);
        self.s.m.select(c, over, k, r)
    }

    /// Sine, or cosine, of an angle in turns, as the hardware takes it. The
    /// whole turns are taken off first (`x - round_even(x)`, exact, within
    /// half a turn), so a large angle keeps its fraction; scaling to radians
    /// first rounds it away. A zero passes unreduced (the sine of -0 is -0).
    /// The sine of a half turn and the cosine of a quarter turn are exactly
    /// +0 on the hardware, where the host's function of the rounded angle
    /// gives about 1e-7. Infinities and NaN give NaN.
    /// shortcut: below 2^-12 turns the hardware scales by a slightly
    /// different constant than 2π (a last-place difference).
    pub(super) fn trig_turns(&mut self, x: V, cosine: bool) -> V {
        let c = self.cur;
        let zero = self.s.m.f32(0);
        let whole = self.unary(26, x);
        let part = self.s.m.bin(c, Bin::Sub, x, whole);
        let is_zero = self.s.m.cmp(c, pred::OEQ, x, zero);
        let part = self.s.m.select(c, is_zero, x, part);
        let k = self.s.m.f32(TWO_PI.to_bits());
        let angle = self.s.m.bin(c, Bin::Mul, part, k);
        let r = self.unary(if cosine { 12 } else { 13 }, angle);
        let at = if cosine { 0.25f32 } else { 0.5 };
        let at = self.s.m.f32(at.to_bits());
        let size = self.unary(6, part);
        let exact = self.s.m.cmp(c, pred::OEQ, size, at);
        self.s.m.select(c, exact, zero, r)
    }

    /// The high dword of a 32 × 32-bit product: DXIL's own two-result product
    /// (`IMul` 41, `UMul` 42), whose first result is the upper half.
    ///
    /// Not a 64-bit product shifted down by 32: where the factors are the same for
    /// the whole group, NVIDIA's compiler (seen with driver 610.88 on an RTX 3060 Ti)
    /// takes the product's lower half in `select(c, high + 1, high)` over that form.
    /// That is the step every division of the console's programs ends with, so light
    /// cells and tiles were looked up in the wrong place (bright areas in lighting and
    /// GI). The two-result product gives the right value there, and needs no 64-bit
    /// integers.
    pub(super) fn mul_hi(&mut self, a: V, b: V, signed: bool) -> V {
        let c = self.cur;
        let i32t = self.s.t.i32;
        let two = self.s.m.named_struct("dx.types.twoi32", vec![i32t, i32t]);
        let op = if signed { 41 } else { 42 };
        let product = self.s.op(c, "binaryWithTwoOuts.i32", Attr::ReadNone, two, op, &[a, b]);
        self.s.m.extract(c, product, 0)
    }

    /// `0 × anything = 0`, as in D3D9: the product of sources 0 and 1 of `inst`, `a`
    /// and `b` as [`Self::fsrc`] reads them.
    ///
    /// A source multiplied by itself is the plain product, which gives the same bits for
    /// every value: the legacy rule gives +0 where `x == 0` holds (±0, and a denormal
    /// where the host's compare flushes it), and there `x × x` is +0 too (a denormal's
    /// square is below half the least denormal, so +0 to nearest whether the host
    /// flushes or not); everywhere else the legacy product is the plain one.
    ///
    /// With `PALMLINE_INTEL_LEGACY_MUL` ([`crate::emit::intel_legacy_mul`]) the short form
    /// ([`legacy_test`]): the plain product where no factor can be an infinity or no number
    /// while the other is 0, else one compare.
    pub(super) fn legacy_mul(&mut self, inst: &Inst, a: V, b: V) -> V {
        let c = self.cur;
        if self.same_fsrc(inst, 0, 1) {
            return self.s.m.bin(c, Bin::Mul, a, a);
        }
        // `0 * anything = +0.0` (even for Inf/NaN).
        let is_zero = |x: V| self.s.m.float_k(x).is_some_and(|k| k == 0.0);
        if is_zero(a) || is_zero(b) {
            return self.s.m.f32(0);
        }
        let m = self.s.m.bin(c, Bin::Mul, a, b);
        // Both provably finite and non-negative: neither can be Inf/NaN/-0.0, so
        // plain `fmul` is 100% bit-exact everywhere and unlocks hardware FFMA.
        if self.s.m.is_provably_finite_f32(a, 6)
            && self.s.m.is_provably_finite_f32(b, 6)
            && self.s.m.is_provably_nonneg_f32(a, 6)
            && self.s.m.is_provably_nonneg_f32(b, 6)
        {
            return m;
        }
        // A factor that is never zero (a normal constant, or a value proven to lie away
        // from zero, which no host's compare flushes) needs no compare: with both such,
        // the plain product is the legacy one.
        let nonzero_a = self.s.m.is_provably_nonzero_finite_f32(a);
        let nonzero_b = self.s.m.is_provably_nonzero_finite_f32(b);
        if nonzero_a && nonzero_b {
            return m;
        }
        if crate::emit::intel_legacy_mul() {
            let zero = self.s.m.f32(0);
            let known = |l: &Self, x: V| Factor {
                number: l.s.m.bounded(x, LEGACY_DEPTH).is_some(),
                not_zero: l.s.m.float_k(x).is_some_and(|k| k != 0.0 && k.is_finite()),
            };
            let asked = match legacy_test(a == b, known(self, a), known(self, b)) {
                LegacyTest::Plain => return m,
                LegacyTest::A => a,
                LegacyTest::B => b,
                LegacyTest::Min => {
                    let (x, y) = (self.unary(6, a), self.unary(6, b));
                    self.binary(36, x, y)
                }
            };
            let z = self.s.m.cmp(c, pred::OEQ, asked, zero);
            return self.s.m.select(c, z, zero, m);
        }
        // NVIDIA host float fast-path (default ON on NVIDIA): with one never-zero
        // factor, only the other one's compare is left. Finite factors are not enough
        // to drop a compare: `-3 * 0` is -0 where the legacy product is +0.
        if super::switches::host_float_bits() & 2 != 0 {
            let asked = if nonzero_a {
                Some(b)
            } else if nonzero_b {
                Some(a)
            } else {
                None
            };
            if let Some(asked) = asked {
                let zero = self.s.m.f32(0);
                let z = self.s.m.cmp(c, pred::OEQ, asked, zero);
                return self.s.m.select(c, z, zero, m);
            }
        }
        let zero = self.s.m.f32(0);
        let az = self.s.m.cmp(c, pred::OEQ, a, zero);
        let bz = self.s.m.cmp(c, pred::OEQ, b, zero);
        let z = self.s.m.bin(c, Bin::Or, az, bz);
        self.s.m.select(c, z, zero, m)
    }

    // ---- lane booleans ----

    /// The code of lane boolean `b` in DXIL block `at`: compares the exact number of
    /// uncached BDD nodes in `st.bools` vs [`Reordered`] for block `at`, choosing the
    /// smaller DAG (preferring [`Reordered`] on ties) so exponential reversal blowups
    /// never bloat emitted DXIL. `self.bools` stays strictly per-block `(at, reordered, b)`.
    pub(super) fn boolean(&mut self, b: Bool, at: usize) -> Result<V, Why> {
        if b == Bool::TRUE || b == Bool::FALSE {
            return Ok(self.s.m.bool(b == Bool::TRUE));
        }
        let st = self.x.st;
        let orig_ops = st
            .bools
            .uncached_ops(b, usize::MAX, |n| self.bools.contains_key(&(at, false, n)));
        if orig_ops == 0 {
            return self.lowered(b, false, at);
        }
        if let Some(r) = self.reordered.import(&st.bools, b) {
            let reordered_ops = self.reordered.uncached_ops(
                r,
                orig_ops.saturating_add(1),
                |n| self.bools.contains_key(&(at, true, n)),
            );
            if reordered_ops <= orig_ops {
                return self.lowered(r, true, at);
            }
        }
        self.lowered(b, false, at)
    }

    /// The code of `b`, a node of [`Self::reordered`] (`reordered`) or of the
    /// structurisation's table, node by node: a node's code is made once per block.
    fn lowered(&mut self, b: Bool, reordered: bool, at: usize) -> Result<V, Why> {
        if b == Bool::TRUE || b == Bool::FALSE {
            return Ok(self.s.m.bool(b == Bool::TRUE));
        }
        if let Some(&v) = self.bools.get(&(at, reordered, b)) {
            return Ok(v);
        }
        let node = if reordered {
            self.reordered.node(b)
        } else {
            self.x.st.bools.node(b)
        };
        let (atom, lo, hi) = node.expect("not a constant");
        let a = self.atom(atom, at)?;
        let m = &mut self.s.m;
        let v = match (lo, hi) {
            (Bool::FALSE, Bool::TRUE) => a,
            (Bool::TRUE, Bool::FALSE) => {
                let t = m.bool(true);
                m.bin(at, Bin::Xor, a, t)
            }
            (Bool::FALSE, h) => {
                let h = self.lowered(h, reordered, at)?;
                self.s.m.bin(at, Bin::And, a, h)
            }
            (l, Bool::TRUE) => {
                let l = self.lowered(l, reordered, at)?;
                self.s.m.bin(at, Bin::Or, a, l)
            }
            (l, Bool::FALSE) => {
                let l = self.lowered(l, reordered, at)?;
                let t = self.s.m.bool(true);
                let na = self.s.m.bin(at, Bin::Xor, a, t);
                self.s.m.bin(at, Bin::And, na, l)
            }
            (Bool::TRUE, h) => {
                let h = self.lowered(h, reordered, at)?;
                let t = self.s.m.bool(true);
                let na = self.s.m.bin(at, Bin::Xor, a, t);
                self.s.m.bin(at, Bin::Or, na, h)
            }
            (l, h) => {
                let l = self.lowered(l, reordered, at)?;
                let h = self.lowered(h, reordered, at)?;
                self.s.m.select(at, a, h, l)
            }
        };
        self.bools.insert((at, reordered, b), v);
        Ok(v)
    }

    pub(super) fn atom(&mut self, atom: Atom, at: usize) -> Result<V, Why> {
        match atom {
            Atom::Lane(v) => self.lane_bits.get(&v).copied().ok_or_else(|| {
                self.lane_fail
                    .get(&v)
                    .copied()
                    .unwrap_or("a lane mask from a carry")
            }),
            Atom::Uniform(v) => match self.get(v)? {
                Val::Bit(x) => Ok(x),
                Val::I32(x) => {
                    let z = self.s.m.i32(0);
                    Ok(self.s.m.cmp(at, pred::NE, x, z))
                }
                Val::Missing(w) => Err(w),
            },
            Atom::Phi(id) => {
                if let Some(&v) = self.mask_phis.get(&id) {
                    return Ok(v);
                }
                let &(b, i) = self
                    .phi_at
                    .get(&id)
                    .ok_or("a lane-mask join without a phi")?;
                let blk = self.block[b].ok_or("an unreachable join")?;
                let v = self.s.m.phi(blk, self.s.t.i1);
                self.mask_phis.insert(id, v);
                self.pending_masks.push((v, b, i));
                Ok(v)
            }
            // shortcut: "some lane of the quad is set" is taken as true: the
            // lanes it adds only feed derivatives, and exports keep their own
            // masks. Wrong if such a section had a side effect.
            Atom::Quad(_) => Ok(self.s.m.bool(true)),
            Atom::QuadLive(v) => self.quad_live(v),
            // With console lanes, a mask held as a number is the console's:
            // the lane tests its own bit, lanes 32-63 in the high dword the
            // use reads. A dword with no number refuses the program.
            Atom::Opaque(lo, hi) if self.console_lanes => {
                let word = |l: &mut Self, v: Value| match l.get(v)? {
                    Val::I32(x) => Ok(x),
                    _ => Err("an opaque lane mask"),
                };
                let lo = word(self, lo)?;
                let hi = if self.x.native.wave64 { Some(word(self, hi)?) } else { None };
                Ok(self.lane_bit(at, lo, hi))
            }
            Atom::Constant(k) if self.console_lanes => {
                let lo = self.s.m.i32(k as u32);
                let hi = self.s.m.i32((k >> 32) as u32);
                Ok(self.lane_bit(at, lo, Some(hi)))
            }
            Atom::Opaque(..) => Err("an opaque lane mask"),
            Atom::Constant(_) => Err("a constant lane mask"),
        }
    }
}
