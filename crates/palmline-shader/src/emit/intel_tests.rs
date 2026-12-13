//! The translator's Intel switches with each on and off (`PALMLINE_INTEL_LEGACY_MUL`,
//! `PALMLINE_INTEL_PAIRS`; [`super::intel_legacy_mul`], [`super::intel_pairs`]) and their
//! defaults by card maker: synthetic console programs translated, and validated where the DXIL
//! validator is found.

use super::{HostShader, SwitchFrom, by_hash, emit, lower, validator, vendor_state, with_intel_forms};
use crate::dxbc::Container;
use crate::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// SOP1 `s_mov_b32 sdst, src0`.
const fn s_mov_b32(sdst: u8, src0: u8) -> u32 {
    0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0 as u32
}

/// SMEM `s_load_dwordx4 s[dst:dst+3], s[base:base+1], 0`.
const fn s_load_dwordx4(dst: u8, base: u8) -> [u32; 2] {
    [0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1), 125 << 25]
}

/// VOP1 `op vdst, src0` (`src0`: 0..105 an SGPR, 128..255 an inline constant, 256.. a VGPR).
const fn vop1(op: u16, vdst: u8, src0: u16) -> u32 {
    0x7E00_0000 | (vdst as u32) << 17 | (op as u32) << 9 | (src0 as u32 & 0x1FF)
}

/// VOP2 `op vdst, src0, vsrc1`.
const fn vop2(op: u8, vdst: u8, src0: u16, vsrc1: u8) -> u32 {
    (op as u32) << 25 | (vdst as u32) << 17 | (vsrc1 as u32) << 9 | (src0 as u32 & 0x1FF)
}

/// MUBUF `buffer_store_dword vdata, off, s[srsrc:srsrc+3], 0`.
const fn buffer_store_dword(vdata: u8, srsrc: u8) -> [u32; 2] {
    [0x38 << 26 | 0x1C << 18, 0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8]
}

const fn vgpr(n: u8) -> u16 {
    256 + n as u16
}

/// `v_mul_legacy_f32` (VOP2).
const V_MUL_LEGACY_F32: u8 = 0x07;
/// `v_cvt_f32_u32` (VOP1).
const V_CVT_F32_U32: u16 = 0x006;
/// The inline constant 2.0.
const TWO: u16 = 244;

/// A console compute program of `threads` threads, of console waves of 64 with `wave64`: 4
/// dwords of root constants in `s0..s3`, copied to `v1..v4`; the descriptor of a raw buffer from
/// a table (user data `s4`) in `s[8:11]`; `body`; then `v0` stored to byte 0 of the buffer.
fn program(body: &[u32], threads: u32, wave64: bool) -> NativeProgram {
    let mut words = vec![s_mov_b32(5, 0x80)];
    words.extend_from_slice(&s_load_dwordx4(8, 4));
    for i in 0..4u8 {
        words.push(vop1(0x001, i + 1, u16::from(i)));
    }
    words.extend_from_slice(body);
    words.extend_from_slice(&buffer_store_dword(0, 8));
    words.push(S_ENDPGM);
    NativeProgram {
        stage: HwStage::Cs,
        wave64,
        vgprs: 8,
        layout: vec![
            RootParam { root: RootType::Constants, table_offset_dwords: 0, sgprs: 4, base_register: 0, user_data: 0, slot: 0 },
            RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 4, slot: 1 },
        ],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo { rsrc2: 5 << 1, threads: [threads, 1, 1] }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// `dxil` validated, where the validator is found.
fn validated(dxil: &[u8]) {
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        v.validate(&mut dxil.to_vec()).expect("DXIL validation");
    }
}

/// A one-thread program of `body` lowered with [`super::intel_legacy_mul`] as `on`: its DXIL and
/// the `dx.op` calls it emitted.
fn legacy_lowered(body: &[u32], on: bool) -> (Vec<u8>, Vec<String>) {
    let native = program(body, 1, false);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, &native).expect("io::raise");
    let parts = lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    };
    let (l, ops) = super::shader::recording(|| with_intel_forms(on, false, || lower::lower(&parts).expect("lower")));
    validated(&l.dxil);
    (l.dxil, ops)
}

fn count(ops: &[String], name: &str) -> usize {
    ops.iter().filter(|o| *o == name).count()
}

/// Off, a legacy product compares both factors with 0 (no `dx.op` call); on, of two factors
/// nothing is known of, it compares `min(|a|, |b|)` with 0 (two FAbs, one FMin).
#[test]
fn the_intel_legacy_multiply_tests_the_smaller_magnitude() {
    let body = [vop2(V_MUL_LEGACY_F32, 0, vgpr(1), 2)];
    let (off, off_ops) = legacy_lowered(&body, false);
    let (on, on_ops) = legacy_lowered(&body, true);
    assert_eq!(count(&on_ops, "unary.f32"), count(&off_ops, "unary.f32") + 2, "two FAbs: {on_ops:?}");
    assert_eq!(count(&on_ops, "binary.f32"), count(&off_ops, "binary.f32") + 1, "one FMin: {on_ops:?}");
    assert_ne!(on, off);
}

/// On, a factor that is a constant number other than 0, or a converted integer, needs no FMin:
/// the plain product, or one compare of the number alone. Off, the translation is the same as
/// for any factors.
#[test]
fn the_intel_legacy_multiply_leaves_out_what_known_factors_need_not() {
    // 2.0 * v2: the plain product.
    let constant = [vop2(V_MUL_LEGACY_F32, 0, TWO, 2)];
    // float(v1) * v2: v3 is a number, compared alone.
    let converted = [vop1(V_CVT_F32_U32, 3, vgpr(1)), vop2(V_MUL_LEGACY_F32, 0, vgpr(3), 2)];
    for body in [&constant[..], &converted[..]] {
        let (off, off_ops) = legacy_lowered(body, false);
        let (on, on_ops) = legacy_lowered(body, true);
        assert_eq!(count(&on_ops, "binary.f32"), count(&off_ops, "binary.f32"), "no FMin: {on_ops:?}");
        assert_eq!(count(&on_ops, "unary.f32"), count(&off_ops, "unary.f32"), "no FAbs: {on_ops:?}");
        assert_ne!(on, off, "fewer compares on");
    }
}

/// [`lower::legacy_test`]'s choices.
#[test]
fn the_short_legacy_test_by_what_is_known() {
    use lower::{Factor, LegacyTest};
    let unknown = Factor::default();
    let number = Factor { number: true, not_zero: false };
    let constant = Factor { number: true, not_zero: true };
    assert_eq!(lower::legacy_test(true, unknown, unknown), LegacyTest::Plain, "a value times itself");
    assert_eq!(lower::legacy_test(false, number, number), LegacyTest::Plain, "two numbers");
    assert_eq!(lower::legacy_test(false, constant, unknown), LegacyTest::Plain, "a constant other than 0");
    assert_eq!(lower::legacy_test(false, unknown, constant), LegacyTest::Plain);
    assert_eq!(lower::legacy_test(false, number, unknown), LegacyTest::A, "the number alone");
    assert_eq!(lower::legacy_test(false, unknown, number), LegacyTest::B);
    assert_eq!(lower::legacy_test(false, unknown, unknown), LegacyTest::Min);
}

/// A container of one part, `fourcc` holding `data`, as the console's are laid out.
fn container_of(fourcc: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let offset = 0x24u32;
    let total = offset + 8 + data.len() as u32;
    let mut bytes = b"DXBC".to_vec();
    bytes.extend_from_slice(&[0; 16]);
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&total.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&offset.to_le_bytes());
    bytes.extend_from_slice(fourcc);
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(data);
    bytes
}

/// A wave64 compute program of one console wave on a host of 32-lane waves, translated through
/// [`emit`] with [`super::intel_pairs`] as `on` and its hash listed or not
/// ([`by_hash::intel_pairs_of`]): the translation, and whether it took the lane-pairs form first.
fn paired(on: bool, listed: bool) -> (HostShader, bool) {
    // v_mbcnt_lo_u32_b32 v0, -1, 0: a lane count, which crosses the halves of a console wave
    let native = program(&[0xD765_0000, 193 | 128 << 9], 64, true);
    let bytes = container_of(b"XTST", &native.code);
    let c = Container::parse(&bytes).expect("the container parses");
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, &native).expect("io::raise");
    let was_wave = lower::TEST_HOST_WAVE32.replace(Some(true));
    let was_listed = by_hash::TEST_INTEL_PAIRS.replace(listed.then_some(c.digest));
    super::INTEL_PAIRS_TAKEN.set(0);
    let shader = with_intel_forms(false, on, || emit(&c, &native, &p, &st, &io, &res)).expect("the program translates");
    let taken = super::INTEL_PAIRS_TAKEN.get() == 1;
    by_hash::TEST_INTEL_PAIRS.set(was_listed);
    lower::TEST_HOST_WAVE32.set(was_wave);
    validated(&shader.dxil);
    (shader, taken)
}

/// On, a listed program is translated as lane pairs before any other form; off, or not
/// listed, as before.
#[test]
fn the_intel_pairs_take_a_listed_program_as_lane_pairs_first() {
    let (first, taken) = paired(true, true);
    assert!(taken, "on and listed: lane pairs first");
    let (off, not_taken) = paired(false, true);
    assert!(!not_taken, "off: the usual way");
    assert_ne!(first.dxil, off.dxil, "lane pairs are another translation");
    let (other, not_listed) = paired(true, false);
    assert!(!not_listed, "a program not listed: the usual way");
    assert_eq!(other.dxil, off.dxil);
}

/// The program Darner's source names (`CS_GenerateMaterialMasks`), by its container digest as
/// Darner keys it; the `more` list, the HBO pass and the light clustering are lists of their own.
#[test]
fn the_intel_pairs_list_names_darners_program() {
    let material_masks = [0xe0, 0x06, 0xfc, 0x6e, 0x5e, 0x9c, 0xd5, 0xed, 0x60, 0x11, 0x32, 0xd8, 0x1d, 0x76, 0xbf, 0xc2];
    assert!(by_hash::intel_pairs_of(&material_masks));
    let mut other = material_masks;
    other[15] ^= 1;
    assert!(!by_hash::intel_pairs_of(&other));
    assert!(!by_hash::intel_pairs_of(&by_hash::DEPTH_HBO));
    assert!(!by_hash::intel_pairs_more_of(&material_masks));
    assert!(by_hash::intel_pairs_more_of(&[
        0x07, 0x9d, 0xe4, 0xb2, 0x68, 0xf2, 0x89, 0x82, 0xa4, 0xe0, 0x8b, 0xda, 0x70, 0xb7, 0x21, 0x8c
    ]));
    assert_ne!(by_hash::DEPTH_HBO, by_hash::CLUSTER_LIGHTS);
}

/// The LDS fences' list names the shadow-mask programs by the hash the logs give them.
#[test]
fn the_lds_fence_list_names_programs_by_their_hash() {
    assert!(by_hash::lds_wave_fence_of(0x0a5e_cfee_6b79_e13b));
    assert!(by_hash::lds_wave_fence_of(0x4e81_6e1e_f600_ddcf));
    assert!(!by_hash::lds_wave_fence_of(0xe006_fc6e_5e9c_d5ed));
    // Unset, no program is fenced while the host adapter is not known (the tests).
    if std::env::var_os("PALMLINE_LDS_WAVE_FENCE").is_none() {
        assert!(!super::lds_wave_fence_for(0x0a5e_cfee_6b79_e13b));
        assert_eq!(super::lds_wave_fence_key(), None);
    }
    assert_eq!(super::lds_wave_fence_value("1"), Some(true));
    assert_eq!(super::lds_wave_fence_value(" 0 "), Some(false));
    assert_eq!(super::lds_wave_fence_value("yes"), None);
}

/// The B-series switches: unset, on only where the card is of the B-series; a variable decides
/// over that. And the light clustering's values.
#[test]
fn the_b_series_switches_default_by_card() {
    assert_eq!(super::arc_b_state(None, true), (true, SwitchFrom::Vendor));
    assert_eq!(super::arc_b_state(None, false), (false, SwitchFrom::Vendor));
    assert_eq!(super::arc_b_state(Some(false), true), (false, SwitchFrom::Variable));
    assert_eq!(super::arc_b_state(Some(true), false), (true, SwitchFrom::Variable));
    assert_eq!(super::cluster_lights_value("Paired"), Some(true));
    assert_eq!(super::cluster_lights_value("exact"), Some(false));
    assert_eq!(super::cluster_lights_value("approximate"), None);
    if ["PALMLINE_SIZE_UNIFORM", "PALMLINE_INTEL_BARRIER_GROUP"].iter().all(|n| std::env::var_os(n).is_none()) {
        assert_eq!(super::size_uniform_from(), (false, SwitchFrom::Vendor));
        assert_eq!(super::intel_barrier_group_from(), (false, SwitchFrom::Vendor));
    }
    // A test's choice holds on its thread for its call only.
    super::with_arc_b_forms(true, false, || assert!(super::size_uniform() && !super::intel_barrier_group()));
    super::with_arc_b_forms(false, true, || assert!(!super::size_uniform() && super::intel_barrier_group()));
}

/// Unset, the ray-query hit guard is on for Intel's and AMD's cards, off for NVIDIA's and
/// while the adapter is not known; a card reporting AMD's vendor id under DXVK is not AMD's
/// (`amd` false), and a variable decides over that.
#[test]
fn the_hit_guard_defaults_on_intel_and_amd() {
    use super::hit_guard_state;
    assert_eq!(hit_guard_state(None, 0x8086, false), (true, SwitchFrom::Vendor));
    assert_eq!(hit_guard_state(None, 0x1002, true), (true, SwitchFrom::Vendor));
    assert_eq!(hit_guard_state(None, 0x1002, false), (false, SwitchFrom::Vendor));
    assert_eq!(hit_guard_state(None, 0x10de, false), (false, SwitchFrom::Vendor));
    assert_eq!(hit_guard_state(None, 0, false), (false, SwitchFrom::Vendor));
    assert_eq!(hit_guard_state(Some(false), 0x1002, true), (false, SwitchFrom::Variable));
    assert_eq!(hit_guard_state(Some(true), 0x10de, false), (true, SwitchFrom::Variable));
}

/// Unset, both switches follow the card maker: on for Intel's (0x8086), off for NVIDIA's,
/// AMD's and while the adapter is not known; a variable decides over that.
#[test]
fn the_intel_switches_default_by_card_maker() {
    assert_eq!(vendor_state(None, 0x8086), (true, SwitchFrom::Vendor));
    for vendor in [0x10de, 0x1002, 0] {
        assert_eq!(vendor_state(None, vendor), (false, SwitchFrom::Vendor), "{vendor:#06x}");
    }
    assert_eq!(vendor_state(Some(false), 0x8086), (false, SwitchFrom::Variable));
    assert_eq!(vendor_state(Some(true), 0x10de), (true, SwitchFrom::Variable));
    // The tests run without the variables and with no host adapter: off.
    if std::env::var_os("PALMLINE_INTEL_LEGACY_MUL").is_none() {
        assert_eq!(super::intel_legacy_mul_from(), (false, SwitchFrom::Vendor));
    }
    if std::env::var_os("PALMLINE_INTEL_PAIRS").is_none() {
        assert_eq!(super::intel_pairs_from(), (false, SwitchFrom::Vendor));
    }
}
