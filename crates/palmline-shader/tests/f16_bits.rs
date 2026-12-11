//! The translator's f32 -> f16 conversion (`emit::lower::operands` `f16_bits`, which every
//! f16 the translation packs goes through: `f16_narrow`, `v_cvt_pkrtz_f16_f32`, d16 buffer
//! and image stores) is integer-exact: here a step-for-step copy of the operations it emits,
//! on u32s with the same wrapping, compared with a reference that converts another way
//! (through f64, scaled to the half's unit and rounded with `round_ties_even` or truncated),
//! to nearest even and toward zero.
//!
//! Here, not in `src/`: every file the translator compiles is part of the key of every
//! kept translation (`palmline_shader::sources`).
//!
//! The quick test covers every exponent with every pattern of the 13 bits a rounding looks
//! at under a spread of upper mantissas; the whole of the 2^32 inputs is
//! `every_f32_converts_as_the_reference` (`cargo test --release -p palmline-shader --test
//! f16_bits -- --ignored`).

/// `f16_bits(x, rtz)` as `operands.rs` emits it, operation for operation (LLVM `lshr`,
/// `and`, `sub`, `add`, `shl`, `or` wrap on 32 bits; `icmp` unsigned; `select`; `zext`).
fn emitted(x: u32, rtz: bool) -> u32 {
    let t = x >> 16;
    let sign = t & 0x8000;
    let a = x & 0x7FFF_FFFF;
    // Normal halves: the exponent rebased, the mantissa rounded.
    let rebased = a.wrapping_sub(0x3800_0000);
    let normal = if rtz {
        rebased >> 13
    } else {
        let lsb = (rebased >> 13) & 1;
        let up = rebased.wrapping_add(0xFFF).wrapping_add(lsb);
        up >> 13
    };
    let (inf, big) = (0x7C00u32, if rtz { 0x7BFFu32 } else { 0x7C00 });
    let over = normal >= inf;
    let normal = if over { big } else { normal };
    let infinity = 0x7F80_0000u32;
    let is_inf = a == infinity;
    let normal = if is_inf { inf } else { normal };
    // Denormal halves: the mantissa shifted into units of 2^-24.
    let e = a >> 23;
    let s = 126u32.wrapping_sub(e);
    let far = s > 31;
    let s = if far { 31 } else { s };
    let mant = (a & 0x7F_FFFF) | 0x80_0000;
    let f32_denormal = e == 0;
    let mant = if f32_denormal { 0 } else { mant };
    let q = mant >> s;
    let den = if rtz {
        q
    } else {
        let s1 = s.wrapping_sub(1);
        // (`s1` wraps to all ones where `s` is 0, a normal half's lane whose denormal is
        // not selected: LLVM's shift is poison there, unused; here it wraps.)
        let half = mant.wrapping_shr(s1) & 1;
        let below = 1u32.wrapping_shl(s1).wrapping_sub(1);
        let rest = u32::from(mant & below != 0);
        let lsb = q & 1;
        let tie = rest | lsb;
        let up = half & tie;
        q.wrapping_add(up)
    };
    let small = a < 0x3880_0000;
    let r = if small { den } else { normal };
    let is_nan = a > infinity;
    let payload = (a >> 13) & 0x3FF;
    let nan = payload | 0x7E00;
    let r = if is_nan { nan } else { r };
    r | sign
}

/// The half nearest `f32::from_bits(x)` (ties to even), or toward zero with `rtz`; past the
/// largest half, infinity to nearest and the largest half toward zero; a NaN quiet, with
/// the top 10 bits of its payload (IEEE 754 leaves a NaN's payload to the implementation;
/// this is what RDNA2 writes).
fn reference(x: u32, rtz: bool) -> u32 {
    let sign = (x >> 16) & 0x8000;
    let f = f32::from_bits(x & 0x7FFF_FFFF);
    if f.is_nan() {
        return sign | 0x7E00 | ((x >> 13) & 0x3FF);
    }
    // Exact: an f32 is an f64.
    let v = f64::from(f);
    // The unit of the half's last place at v: 2^-24 under the smallest normal (2^-14),
    // else 2^(exponent - 10).
    let exp = if v < 2f64.powi(-14) { -14 } else { ((v.to_bits() >> 52) as i32) - 1023 };
    let unit = 2f64.powi(exp - 10);
    // Exact: v has 24 significant bits and the unit is a power of two.
    let n = v / unit;
    let n = if rtz { n.trunc() } else { n.round_ties_even() };
    // A half's bits are its value's place in order: the encoding of the binade's first
    // value, plus its units (a rounding up to the next binade carries into the exponent).
    let first = if exp == -14 { 0.0 } else { f64::from((exp + 15) << 10) - 1024.0 };
    let bits = first + n;
    let bits = if bits >= 31744.0 {
        // Past the largest finite half (0x7BFF, 65504): infinity is 0x7C00.
        if f.is_infinite() || !rtz { 0x7C00 } else { 0x7BFF }
    } else {
        bits as u32
    };
    sign | bits
}

fn check(x: u32, wrong: &mut Vec<String>) {
    for rtz in [false, true] {
        let (got, want) = (emitted(x, rtz), reference(x, rtz));
        if got != want && wrong.len() < 32 {
            wrong.push(format!("{x:#010x} ({}) rtz {rtz}: {got:#06x}, want {want:#06x}", f32::from_bits(x)));
        }
    }
}

#[test]
fn the_reference_rounds_known_values() {
    let cases: [(f32, u32, u32); 14] = [
        (0.0, 0x0000, 0x0000),
        (1.0, 0x3C00, 0x3C00),
        (-2.0, 0xC000, 0xC000),
        (65504.0, 0x7BFF, 0x7BFF),
        // Halfway between 65504 and the next step (65536): to even, infinity.
        (65520.0, 0x7C00, 0x7BFF),
        (65519.996, 0x7BFF, 0x7BFF),
        (f32::INFINITY, 0x7C00, 0x7C00),
        (f32::NEG_INFINITY, 0xFC00, 0xFC00),
        // The smallest denormal half, 2^-24, and half of it (a tie: to even, zero).
        (5.960_464_5e-8, 0x0001, 0x0001),
        (2.980_232_2e-8, 0x0000, 0x0000),
        // 1 + 2^-11 is a tie between 1 and 1 + 2^-10: to even, 1.
        (1.000_488_3, 0x3C00, 0x3C00),
        // 1 + 3 * 2^-11 is a tie between 1 + 2^-10 and 1 + 2^-9: to even, up.
        (1.001_464_8, 0x3C02, 0x3C01),
        (f32::MIN_POSITIVE, 0x0000, 0x0000),
        (6.103_515_6e-5, 0x0400, 0x0400),
    ];
    for (f, rne, rtz) in cases {
        assert_eq!(reference(f.to_bits(), false), rne, "{f} to nearest");
        assert_eq!(reference(f.to_bits(), true), rtz, "{f} toward zero");
    }
    assert_eq!(reference(0x7F80_0001, false), 0x7E00, "a signalling NaN with a low payload");
    assert_eq!(reference(0xFFC0_2000, false), 0xFE01, "a negative NaN's payload");
}

#[test]
fn every_exponent_and_rounding_pattern_converts_as_the_reference() {
    let mut wrong = Vec::new();
    // Mantissa bits 22:13 (what is kept, a spread) over bits 12:0 (what a rounding looks
    // at, all of them), every exponent and sign.
    let upper = [0u32, 1, 2, 3, 0x155, 0x2AA, 0x3FD, 0x3FE, 0x3FF];
    for sign in [0u32, 1] {
        for e in 0u32..=255 {
            for &u in &upper {
                for low in 0u32..1 << 13 {
                    check(sign << 31 | e << 23 | u << 13 | low, &mut wrong);
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
#[ignore = "all 2^32 inputs: run with --release"]
fn every_f32_converts_as_the_reference() {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()) as u64;
    let span = (1u64 << 32).div_ceil(threads);
    let wrong: Vec<String> = std::thread::scope(|s| {
        let parts: Vec<_> = (0..threads)
            .map(|t| {
                s.spawn(move || {
                    let mut wrong = Vec::new();
                    let end = ((t + 1) * span).min(1 << 32);
                    for x in t * span..end {
                        check(x as u32, &mut wrong);
                    }
                    wrong
                })
            })
            .collect();
        parts.into_iter().flat_map(|p| p.join().unwrap()).collect()
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
