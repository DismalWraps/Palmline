//! The reciprocal a rounding reads soon after, corrected to the rounded one (larpcity/larp
//! 9b3d8db, #3251: SSR reflections in 4x4 squares).

use std::collections::HashMap;

use crate::emit::bitcode::{Bin, Cast, V, pred};
use crate::ir::{Inst, Reg, Value};

use super::Lower;
use super::interp::is_type_neutral_passthrough;

impl<'a> Lower<'a> {
    /// Whether a rounding to a whole number ([`RCP_QUANTIZERS`]) reads the reciprocal `inst`
    /// writes after at most [`RCP_QUANT_DEPTH`] float multiplies or adds ([`RCP_CARRIERS`]);
    /// moves, selects and phis count none. Only there is a quotient one ULP off a whole step
    /// off (the title's `ceil(w * rcp(w / 2))`); elsewhere it stays one ULP, which is not worth
    /// [`Self::rcp_rounded`]'s cost in every shader.
    // shortcut: not followed, so left one ULP off where the host is: float compares
    // (`x * rcp(y) >= k` steps as `ceil` does), two carriers or more before the rounding, a
    // clamp (`v_med3_f32`) before it, the reciprocal as `v_mac`/`v_fmac`'s accumulator, and a
    // select with a modifier on either input.
    pub(super) fn rcp_quantized(&self, inst: &Inst) -> bool {
        let p = self.x.p;
        let r = &self.readers;
        let mut best: HashMap<Value, u32> = HashMap::new();
        let mut work: Vec<(Value, u32)> =
            inst.writes.iter().filter(|w| matches!(w.0, Reg::V(_))).map(|w| (w.1, 0)).collect();
        while let Some((val, depth)) = work.pop() {
            if best.get(&val).is_some_and(|&d| d <= depth) {
                continue;
            }
            best.insert(val, depth);
            for &phi in r.phis.get(&val).into_iter().flatten() {
                work.push((phi, depth));
            }
            for &(b, i) in r.insts.get(&val).into_iter().flatten() {
                let u = &p.blocks[b].insts[i];
                let operands = crate::ir::operand_reads(p, u);
                let regs: Vec<Reg> = u
                    .reads
                    .iter()
                    .filter(|rd| rd.1 == val && operands.contains(&rd.0))
                    .map(|rd| rd.0)
                    .collect();
                if regs.is_empty() {
                    continue;
                }
                if RCP_QUANTIZERS.contains(&u.name()) {
                    return true;
                }
                let next = if is_type_neutral_passthrough(u, &regs) {
                    depth
                } else if RCP_CARRIERS.contains(&u.name()) && depth < RCP_QUANT_DEPTH {
                    depth + 1
                } else {
                    continue;
                };
                for &(wr, w) in &u.writes {
                    if matches!(wr, Reg::V(_) | Reg::S(_)) {
                        work.push((w, next));
                    }
                }
            }
        }
        false
    }

    /// `r`, the host's quotient `1 / a` (within a few ULP), moved to the reciprocal rounded
    /// to nearest. With `a = ma * 2^i` and `r = mr * 2^j` (24-bit mantissas, the hidden bit
    /// set), `ma * mr` is near 2^46 or 2^47, both multiples of 2^32, so its low 32 bits
    /// taken as signed are `d`, the product's distance from that power of two, exactly. One
    /// ULP of `r` moves `d` by `ma`, so `d / ma` (taken as `d` times `r` scaled to `1 / ma`,
    /// powers of two only) estimates how many ULPs `r` is off; `r` steps back by that, rounded,
    /// and one check then takes the last step: `r` is the rounded reciprocal where
    /// `|2d| < ma` (never equal: `1 / a` is not a midpoint). The estimate is within a ULP even
    /// when `r` sits across a power of two from the answer. `a` outside exponents 1..=251
    /// (zero, denormals, infinities, NaN, and those whose reciprocal is near or below the
    /// smallest normal, where the host may flush it) keeps the quotient as it is
    /// ([`rcp_rounded_bits`] is the same on the CPU).
    pub(super) fn rcp_rounded(&mut self, a: V, r: V) -> V {
        let c = self.cur;
        let k = |l: &mut Self, v: u32| l.s.m.i32(v);
        let ab = self.as_int(a);
        let r0 = self.as_int(r);
        let (frac, hidden) = (k(self, 0x7F_FFFF), k(self, 0x80_0000));
        let (zero, one, k23, k255) = (k(self, 0), k(self, 1), k(self, 23), k(self, 255));
        let ma = self.s.m.bin(c, Bin::And, ab, frac);
        let ma = self.s.m.bin(c, Bin::Or, ma, hidden);
        let e = self.s.m.bin(c, Bin::LShr, ab, k23);
        let e = self.s.m.bin(c, Bin::And, e, k255);
        let e1 = self.s.m.bin(c, Bin::Sub, e, one);
        let top = k(self, RCP_EXP_MAX - 1);
        let normal = self.s.m.cmp(c, pred::IULE, e1, top);
        let mr = self.s.m.bin(c, Bin::And, r0, frac);
        let mr = self.s.m.bin(c, Bin::Or, mr, hidden);
        let d = self.s.m.bin(c, Bin::Mul, ma, mr);
        // `1 / ma` = |r| * 2^(e - 127) * 2^-23; `a`'s exponent bits as a float are 2^(e - 127)
        let (abs, exp) = (k(self, 0x7FFF_FFFF), k(self, 0x7F80_0000));
        let inv = self.s.m.bin(c, Bin::And, r0, abs);
        let inv = self.as_float(inv);
        let scale = self.s.m.bin(c, Bin::And, ab, exp);
        let scale = self.as_float(scale);
        let inv = self.s.m.bin(c, Bin::Mul, inv, scale);
        let ulp = self.s.m.f32(0x3400_0000);
        let inv = self.s.m.bin(c, Bin::Mul, inv, ulp);
        let df = self.s.m.cast(c, Cast::SiToFp, d, self.s.t.f32);
        let off = self.s.m.bin(c, Bin::Mul, df, inv);
        let off = self.unary(26, off);
        let off = self.s.m.cast(c, Cast::FpToSi, off, self.s.t.i32);
        let rb = self.s.m.bin(c, Bin::Sub, r0, off);
        let mr = self.s.m.bin(c, Bin::And, rb, frac);
        let mr = self.s.m.bin(c, Bin::Or, mr, hidden);
        let d = self.s.m.bin(c, Bin::Mul, ma, mr);
        let d2 = self.s.m.bin(c, Bin::Shl, d, one);
        let nma = self.s.m.bin(c, Bin::Sub, zero, ma);
        let high = self.s.m.cmp(c, pred::SGT, d2, ma);
        let down = self.s.m.select(c, high, one, zero);
        let rb = self.s.m.bin(c, Bin::Sub, rb, down);
        let low = self.s.m.cmp(c, pred::SLT, d2, nma);
        let up = self.s.m.select(c, low, one, zero);
        let rb = self.s.m.bin(c, Bin::Add, rb, up);
        let rb = self.s.m.select(c, normal, rb, r0);
        self.as_float(rb)
    }
}

/// The largest exponent field [`Lower::rcp_rounded`] corrects: above it the reciprocal is
/// near or below the smallest normal, where a host that flushes denormals may return zero.
const RCP_EXP_MAX: u32 = 251;

/// Roundings to a whole number: a reciprocal they read soon after is corrected
/// ([`Lower::rcp_quantized`]).
const RCP_QUANTIZERS: &[&str] = &[
    "v_ceil_f32",
    "v_floor_f32",
    "v_trunc_f32",
    "v_rndne_f32",
    "v_fract_f32",
    "v_cvt_u32_f32",
    "v_cvt_i32_f32",
    "v_cvt_flr_i32_f32",
    "v_cvt_rpi_i32_f32",
];

/// The most [`RCP_CARRIERS`] a reciprocal may pass through to a rounding and be corrected.
const RCP_QUANT_DEPTH: u32 = 1;

/// Float operations a reciprocal's error carries through on its way to a rounding.
const RCP_CARRIERS: &[&str] = &[
    "v_mul_f32",
    "v_mul_legacy_f32",
    "v_mac_f32",
    "v_mac_legacy_f32",
    "v_fmac_f32",
    "v_fmac_legacy_f32",
    "v_mad_f32",
    "v_madak_f32",
    "v_madmk_f32",
    "v_mad_legacy_f32",
    "v_fma_f32",
    "v_fmaak_f32",
    "v_fmamk_f32",
    "v_fma_legacy_f32",
    "v_add_f32",
    "v_sub_f32",
    "v_subrev_f32",
    "v_min_f32",
    "v_max_f32",
];

/// [`Lower::f16_bits_rne`]: `n * STEP + bits(s)` is `bits(s) - n * 2^23 + n * 2^10`.
pub(super) const F16_RNE_STEP: u32 = 1024u32.wrapping_sub(1 << 23);

/// [`Lower::f16_bits_rne`]: `bits(C) - (n - 113) * 2^10 - n * (2^23 - 2^10)`.
pub(super) const F16_RNE_K: u32 = (13 << 23) + (113 << 10);

/// [`Lower::f16_bits_rne`] on the CPU, op for op; `ftz` flushes the `fadd`'s denormals.
#[cfg(test)]
pub(crate) fn f16_bits_rne_model(x: u32, ftz: bool) -> u32 {
    let flush = |v: u32| if ftz && v & 0x7F80_0000 == 0 { v & 0x8000_0000 } else { v };
    let a = x & 0x7FFF_FFFF;
    let ac = a.min(0x477F_F000);
    let n = (ac >> 23).max(113);
    let cb = (n << 23).wrapping_add(13 << 23);
    let s = flush((f32::from_bits(flush(ac)) + f32::from_bits(cb)).to_bits());
    let h = n.wrapping_mul(F16_RNE_STEP).wrapping_add(s);
    let nan = ((a >> 13) | 0x200).wrapping_add(F16_RNE_K.wrapping_sub(0x38000));
    let h = if a > 0x7F80_0000 { nan } else { h };
    h.wrapping_add(((x >> 16) & 0x8000).wrapping_add(F16_RNE_K.wrapping_neg()))
}

#[cfg(test)]
mod rne_tests {
    use super::f16_bits_rne_model;

    /// The bit path of `Lower::f16_bits` to nearest even, op for op.
    fn bit_path(x: u32) -> u32 {
        let sign = (x >> 16) & 0x8000;
        let a = x & 0x7FFF_FFFF;
        let rebased = a.wrapping_sub(0x3800_0000);
        let lsb = (rebased >> 13) & 1;
        let normal = rebased.wrapping_add(0xFFF).wrapping_add(lsb) >> 13;
        let normal = if normal >= 0x7C00 { 0x7C00 } else { normal };
        let normal = if a == 0x7F80_0000 { 0x7C00 } else { normal };
        let e = a >> 23;
        let s = 126u32.wrapping_sub(e).min(31);
        let mant = if e == 0 { 0 } else { (a & 0x7F_FFFF) | 0x80_0000 };
        let q = mant >> s;
        let s1 = s.wrapping_sub(1) & 31;
        let half = (mant >> s1) & 1;
        let rest = u32::from(mant & ((1u32 << s1).wrapping_sub(1)) != 0);
        let den = q.wrapping_add(half & (rest | (q & 1)));
        let r = if a < 0x3880_0000 { den } else { normal };
        let r = if a > 0x7F80_0000 { ((a >> 13) & 0x3FF) | 0x7E00 } else { r };
        r | sign
    }

    #[test]
    fn rounding_in_the_binade_of_c_gives_the_bit_paths_halves() {
        // Every sign, exponent and top 7 mantissa bits, with the low 16 bits at each
        // multiple of 0x1000 and its neighbours: every f16 tie and its two sides in the
        // normal range (bit 12), all ties of the denormal range (bits 13 and up), the
        // overflow edge 0x477FF000, infinity and NaN payloads. (All 2^32 inputs were checked
        // the same way outside the test, with and without FTZ, and on an RTX 5070 Ti.)
        let mut checked = 0u64;
        for hi in 0u32..1 << 16 {
            for m in 0u32..16 {
                for d in [-1i32, 0, 1] {
                    let x = (hi << 16).wrapping_add((m << 12).wrapping_add_signed(d) & 0xFFFF);
                    let want = bit_path(x);
                    for ftz in [false, true] {
                        let got = f16_bits_rne_model(x, ftz);
                        assert_eq!(got, want, "{x:#010x} (ftz {ftz}): {got:#06x}, want {want:#06x}");
                    }
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 3 << 20);
    }
}

/// Whether the console's immediate sampler with words 0 and 2 (`SQ_IMG_SAMP_WORD0-3`) takes a
/// point sample by rounding its scaled coordinate, from one level: its truncation bit (word 0,
/// bit 27) clear, point magnification and minification (word 2, bits 20-23), and a point mip
/// filter or none (word 2, bits 26-27): a linear one blends two levels, and the move is sized
/// for one.
pub(super) fn point_rounds(word0: u32, word2: u32) -> bool {
    word0 & (1 << 27) == 0 && word2 >> 20 & 0xF == 0 && word2 >> 26 & 3 <= 1
}

/// [`Lower::rcp_rounded`] on bits: `r` (near `1 / a`) moved to the rounded reciprocal.
#[cfg(test)]
fn rcp_rounded_bits(a: u32, r: u32) -> u32 {
    let e = a >> 23 & 0xFF;
    if !(1..=RCP_EXP_MAX).contains(&e) {
        return r;
    }
    let ma = a & 0x7F_FFFF | 0x80_0000;
    let d = ma.wrapping_mul(r & 0x7F_FFFF | 0x80_0000) as i32;
    let inv = f32::from_bits(r & 0x7FFF_FFFF)
        * f32::from_bits(a & 0x7F80_0000)
        * f32::from_bits(0x3400_0000);
    let off = (d as f32 * inv).round_ties_even() as i32;
    let rb = r.wrapping_sub(off as u32);
    let d2 = (ma.wrapping_mul(rb & 0x7F_FFFF | 0x80_0000) << 1) as i32;
    let t = ma as i32;
    rb.wrapping_sub(u32::from(d2 > t)).wrapping_add(u32::from(d2 < -t))
}

#[cfg(test)]
mod rcp_tests {
    use super::rcp_rounded_bits;

    /// The rounded reciprocal, through f64: rounding twice is exact here (53 bits are more
    /// than twice 24 and two).
    fn rounded(a: f32) -> u32 {
        ((1.0 / f64::from(a)) as f32).to_bits()
    }

    #[test]
    fn a_quotient_a_few_ulps_off_is_moved_to_the_rounded_reciprocal() {
        // The widths that went wrong (984: a 1968 wide render) and their neighbours, powers
        // of two and their neighbours (where the reciprocal's ULP changes), the ends of the
        // range, and a spread of others.
        let mut values = vec![984.0f32, 992.0, 1000.0, 1.0, 2.0, 0.5, 3.0, 0.1, -7.3];
        values.extend([1.0f32.next_up(), 2.0f32.next_down(), 2.0f32.next_up()]);
        values.extend([f32::MIN_POSITIVE, f32::MIN_POSITIVE * 1.5, 2.0f32.powi(124) * 1.7]);
        let mut x = 0x1234_5678u32;
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let e = 1 + x % 251;
            values.push(f32::from_bits(x & 0x807F_FFFF | e << 23));
        }
        for a in values {
            let want = rounded(a);
            // Every normal quotient within 2.5 ULP of `1 / a`, the ULP taken at `1 / a`
            // (below a power of two that is half the one above, so up to 5 bit steps).
            let exact = 1.0 / f64::from(a);
            let ulp = f64::from_bits(exact.abs().to_bits() >> 52 << 52) / f64::from(1 << 23);
            for off in -6i32..=6 {
                let r = want.wrapping_add_signed(off);
                let err = (f64::from(f32::from_bits(r)) - exact).abs();
                if r & 0x7F80_0000 != 0 && err <= 2.5 * ulp {
                    assert_eq!(rcp_rounded_bits(a.to_bits(), r), want, "1/{a:e}, {off} off");
                }
            }
        }
        assert_eq!(rcp_rounded_bits(984.0f32.to_bits(), 0x3A85_3409), 0x3A85_3408);
        assert_eq!(rcp_rounded_bits(2.0f32.to_bits(), 0x3EFF_FFFB), 0x3F00_0000);
    }

    #[test]
    fn zero_denormals_infinities_and_nans_keep_the_quotient() {
        for a in [0.0f32, -0.0, 1e-40, f32::INFINITY, f32::NAN, 2.0f32.powi(125), f32::MAX] {
            let r = (1.0 / a).to_bits();
            assert_eq!(rcp_rounded_bits(a.to_bits(), r), r, "1/{a:e}");
        }
        // Just past the gate a quotient a step off stays off (its reciprocal is inexact).
        let a = 1.5 * 2.0f32.powi(125);
        let r = rounded(a) + 1;
        assert_eq!(rcp_rounded_bits(a.to_bits(), r), r, "1/{a:e}, one off");
    }
}

#[cfg(test)]
mod color_output_tests {
    use super::*;
    use crate::emit::lower::*;

    fn routes(rows: &[u32], cb_shader_mask: u32, slots: &[u8]) -> [Option<usize>; 8] {
        let stage = StageIo::Ps {
            inputs: vec![],
            input_addr: 0,
            db_shader_control: 0,
            cb_shader_mask,
            patches: vec![],
        };
        // Put a non-color element first so an element ID cannot be mistaken for a row.
        let output = |kind, row: Option<u32>| SigElement {
            name: String::new(), index: row.unwrap_or(0), kind, comp: 9, interp: 0,
            row, col: 0, cols: 4, usage: 0, half: false,
        };
        let outputs: Vec<_> = std::iter::once(output(17, None))
            .chain(rows.iter().map(|&row| output(16, Some(row))))
            .collect();
        let exports: Vec<_> = slots.iter().copied().map(Target::Color)
            .chain([Target::Depth, Target::Null])
            .map(|target| Export {
                site: (0, 0), target, values: [None; 4], compressed: false, done: false,
            })
            .collect();
        color_outputs(&stage, &outputs, &exports)
    }

    #[test]
    fn compact_and_direct_exports_for_every_target_mask() {
        for mask in 0u16..256 {
            // Deliberately reverse the signature and instruction order. Only the
            // hardware slot number and the logical target's row determine routing.
            let rows: Vec<u32> = (0..8).rev().filter(|r| mask & (1 << r) != 0).collect();
            let channels = rows.iter().fold(0, |m, r| m | (0x5 << (4 * r)));
            let count = rows.len();
            let dense: Vec<_> = (0..count as u8).rev().collect();
            let direct: Vec<_> = rows.iter().map(|&row| row as u8).collect();
            let compact_routes = routes(&rows, channels, &dense);
            let direct_routes = routes(&rows, channels, &direct);
            for (n, &row) in rows.iter().rev().enumerate() {
                assert_eq!(compact_routes[n], Some(count - n), "compact {mask:#x}");
                assert_eq!(direct_routes[row as usize], Some(count - n), "direct {mask:#x}");
            }
        }
    }

    #[test]
    fn ambiguous_exports_keep_direct_rows() {
        let rows = [0, 2, 4];
        for (mask, slots) in [(0xf0f0f, &[0, 2][..]), (0xf000f0f, &[0, 1, 2])] {
            let map = routes(&rows, mask, slots);
            assert_eq!(map, [Some(1), None, Some(2), None, Some(3), None, None, None]);
        }
        // A dual-source PS exposes two output semantics for one blended attachment.
        assert_eq!(&routes(&[0, 1], 0xf, &[0, 1])[..2], &[Some(1), Some(2)]);
    }

    #[test]
    fn repeated_exports_and_declared_but_disabled_rows() {
        let map = routes(&[0, 1, 2, 3, 4], 0xf0f0f, &[2, 0, 1, 2]);
        assert_eq!(&map[..3], &[Some(1), Some(3), Some(5)]);
    }
}

#[cfg(test)]
mod phi_retry_tests {
    use super::*;
    use crate::emit::lower::*;
    use crate::{io, ir, native::ComputeIo, resource, structure};
    use crate::emit::lower::io_layout::live_zeroed_retries;

    fn check_batch(lane_first: bool) {
        // A skip from block 0 over block 1 to 2. Supply two live joins at
        // the fill boundary so neither failure can hide the other.
        let words = [
            0x7C00_0000u32 | 0xC2 << 17 | 128, // v_cmp_eq_u32 vcc_lo, 0, v0
            0xBE94_3C6A, // s_and_saveexec_b32 s20, vcc_lo
            0xBF88_0001, // s_cbranch_execz join
            0xBE81_0380, // s_mov_b32 s1, 0
            0xBF81_0000, // join: s_endpgm
        ];
        let native = NativeProgram {
            stage: HwStage::Cs, wave64: false, vgprs: 4, layout: vec![], used: vec![],
            io: StageIo::Cs(ComputeIo { rsrc2: 0, threads: [32, 1, 1] }),
            code: words.into_iter().flat_map(u32::to_le_bytes).collect(),
        };
        let mut p = ir::build(&native.code, false, native.vgprs).unwrap();
        let mut st = structure::structure(&p).unwrap();
        let res = resource::track(&p, &[], native.stage, Some(&st)).unwrap();
        let io = io::raise(&p, &native).unwrap();
        assert_eq!(p.blocks[2].preds, [0, 1]);
        let mask = Value(100);
        st.scc_some.insert(mask, Bool::TRUE);
        let data = ir::Phi { reg: Reg::S(1), value: Value(101), args: vec![Value(102), Value(103)] };
        let lane = ir::Phi { reg: Reg::Scc, value: Value(104), args: vec![mask, Value(105)] };
        p.blocks[2].phis = if lane_first { vec![lane, data] } else { vec![data, lane] };
        let parts = Parts {
            native: &native, p: &p, st: &st, io: &io, res: &res,
            inputs: vec![], outputs: vec![], prims: vec![], mesh_stride: 0,
        };
        let fixed = Fixed::new(&parts);
        let bad = HashMap::new();
        let empty = HashSet::new();
        let mut l = Lower::new(&parts, &fixed, &fixed.ieee, &bad, &empty, &empty, &empty);
        l.vals.insert(Value(102), Val::Missing("missing data"));
        for tail in &mut l.tail {
            *tail = Some(l.s.m.new_block());
        }
        for (i, phi) in p.blocks[2].phis.iter().enumerate() {
            let ty = if phi.reg == Reg::Scc { l.s.t.i1 } else { l.s.t.i32 };
            let v = l.s.m.phi(l.tail[2].unwrap(), ty);
            l.data_phis.push((v, 2, i));
            l.read_phis.insert(phi.value);
        }
        take_needs();
        let result = l.fill_phis();
        let needs = take_needs();
        let Err(Stop::Retry(batch)) = result else { panic!("expected retry") };
        assert_eq!(needs, [1]);
        let mut expected = [(Value(101), "missing data"), (Value(104), LANE_MASK)];
        if lane_first {
            expected.reverse();
        }
        assert_eq!(batch, expected);
    }

    #[test]
    fn late_liveness_batches_retries_once_per_phi_and_keeps_first_live_reason() {
        let first = Value(200);
        let second = Value(201);
        let dead = Value(202);
        let zeroed = [
            (first, 0, "first live edge"),
            (first, 1, "second live edge"),
            (second, 0, "dead edge"),
            (second, 1, "first live edge for second phi"),
            (dead, 0, "not live"),
        ];
        let live = HashSet::from([(first, 0), (first, 1), (second, 1)]);
        assert_eq!(
            live_zeroed_retries(&zeroed, &live),
            vec![
                (first, "first live edge"),
                (second, "first live edge for second phi"),
            ],
        );
    }

    #[test]
    fn lane_after_data_still_names_the_other_predecessor() {
        check_batch(false);
    }

    #[test]
    fn lane_before_data_does_not_end_the_batch() {
        check_batch(true);
    }
}
