//! Console wave64 compute programs on a host of 64-lane waves where not every lane runs the
//! code: the wave sum of 16-bit floats (`Lower::half_sum`) and a lane mask parked in VGPR
//! lanes that hold other scalars elsewhere (`ir::unspill`, `ir::site_pairs`). Both stopped the
//! translation of title programs before (b22a16a178976e1b and a26a38d61f256901, the sum;
//! CS_TransmissionVolumetrics 6871d6e4b3ac9a10 and 926c46bab3b86bd6, the mask), and their
//! dispatches were dropped. A permlane-only fixture pins the wave-size classification of
//! `v_permlane16_b32` / `v_permlanex16_b32` on hosts of 32-lane and 64-lane waves. These tests run on
//! any host: they translate the programs. On Windows the sum also runs, on a GPU whose waves
//! can have 64 lanes (`buffer_tests`' runner).

use super::{HostShader, lower};
use crate::dxbc::{Container, FourCC};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;
const VCC: u32 = 106;

/// SOP1 `s_mov_b32 sdst, src0`.
const fn s_mov_b32(sdst: u32, src0: u32) -> u32 {
    0xBE80_0000 | sdst << 16 | 0x03 << 8 | src0
}

/// SOP1 `s_not_b64 s[sdst:sdst+1], s[src:src+1]`.
const fn s_not_b64(sdst: u32, src: u32) -> u32 {
    0xBE80_0000 | sdst << 16 | 0x08 << 8 | src
}

/// SOP1 `s_and_saveexec_b64 s[sdst:sdst+1], vcc`.
const fn s_and_saveexec_vcc64(sdst: u32) -> u32 {
    0xBE80_0000 | sdst << 16 | 0x24 << 8 | VCC
}

/// SOP2 `s_or_b64 exec, exec, s[s:s+1]`.
const fn s_or_exec64(s: u32) -> u32 {
    0x8000_0000 | 0x11 << 23 | 126 << 16 | s << 8 | 126
}

/// SOPP `s_cbranch_execz`, `skip` dwords ahead of the next instruction.
const fn s_cbranch_execz(skip: u32) -> u32 {
    0xBF88_0000 | skip
}

/// SMEM `s_load_dwordx4 s[dst:dst+3], s[base:base+1], 0`.
const fn s_load_dwordx4(dst: u32, base: u32) -> [u32; 2] {
    [0x3D << 26 | 0x02 << 18 | dst << 6 | base >> 1, 125 << 25]
}

/// VOP1 `op vdst, src0` (`src0`: 0..105 an SGPR, 256.. a VGPR).
const fn vop1(op: u32, vdst: u32, src0: u32) -> u32 {
    0x7E00_0000 | vdst << 17 | op << 9 | src0
}

/// VOPC `op vcc (or exec, for v_cmpx), s<s0>, v<v1>`.
const fn vopc(op: u32, s0: u32, v1: u32) -> u32 {
    0x7C00_0000 | op << 17 | v1 << 9 | s0
}

/// VOP3 `op vdst, src0, src1, src2`.
const fn vop3(op: u32, vdst: u32, src0: u32, src1: u32, src2: u32) -> [u32; 2] {
    [0xD400_0000 | op << 16 | vdst, src0 | src1 << 9 | src2 << 18]
}

/// `v_writelane_b32 v<v>, s<s>, lane`.
const fn writelane(v: u32, s: u32, lane: u32) -> [u32; 2] {
    vop3(0x361, v, s, 128 + lane, 0)
}

/// `v_readlane_b32 s<s>, v<v>, lane`.
const fn readlane(s: u32, v: u32, lane: u32) -> [u32; 2] {
    vop3(0x360, s, 256 + v, 128 + lane, 0)
}

/// MUBUF `buffer_store_dword v<vdata>, off, s[srsrc:srsrc+3], 0`.
const fn buffer_store_dword(vdata: u32, srsrc: u32) -> [u32; 2] {
    [
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | (srsrc >> 2 & 0x1F) << 16 | vdata << 8,
    ]
}

/// `v_cmpx_gt_u32 s0, v0`: the lanes whose thread number is below the root constant `s0`
/// go on, the others are elsewhere (a dispatch's bound check).
const BOUND: u32 = vopc(0xD4, 0, 0);

/// The title's wave sum of 16-bit floats (b22a16a178976e1b at 0x19c-0x1e8): the term in
/// `v7`'s low half, +0 from every lane outside EXEC (`s_or_saveexec_b64 s[4:5], -1`,
/// `v_cndmask_b32 v1, 0, v7, s[4:5]`), four DPP additions, `v_permlanex16_b32`, the halves of
/// 32 lanes added through `v_readlane_b32` (lanes 32 and 0) into `s7`, and EXEC back from
/// `s[4:5]`.
const TITLE_HALF_SUM: [u32; 20] = [
    0xBE84_25C1,
    0xD501_0001,
    0x0012_0E80,
    0x6402_02E9,
    0xDE54_C101,
    0x6402_02E9,
    0x9360_1201,
    0x6402_02E9,
    0x0009_2401,
    0x6402_02FA,
    0xFF09_4001,
    0xD778_0002,
    0x0201_0101,
    0x6402_0302,
    0xD760_0007,
    0x0001_4101,
    0x6402_0207,
    0xD760_0007,
    0x0001_0101,
    0xBEFE_0404,
];

/// A console wave64 compute program in a group of 64 threads: root constants in `s0..s3`,
/// the table of a raw buffer in `s4` (its descriptor loaded to `s[8:11]`), then `body`, then
/// `v1` stored to the buffer (where the body ends with a wave sum: the sum in `s7`, as the
/// title reads it, moved to `v1`). Through [`super::emit`] (its retries included), as on a host of
/// 64-lane waves.
fn translated(body: &[u32]) -> Result<HostShader, ShaderError> {
    translated_on(body, false)
}

/// [`translated`], on a host whose waves are 32 lanes (NVIDIA) where `host_wave32`:
/// [`lower::TEST_HOST_WAVE32`] as the lowering reads it.
fn translated_on(body: &[u32], host_wave32: bool) -> Result<HostShader, ShaderError> {
    let mut words = vec![s_mov_b32(5, 0x80)];
    words.extend_from_slice(&s_load_dwordx4(8, 4));
    words.extend_from_slice(body);
    words.extend_from_slice(&buffer_store_dword(1, 8));
    words.push(S_ENDPGM);
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 16,
        layout: vec![
            RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 4,
                slot: 1,
            },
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
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1,
            threads: [64, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let was = lower::TEST_HOST_WAVE32.replace(Some(host_wave32));
    let r = (|| {
        let p = ir::build(&native.code, native.wave64, native.vgprs)?;
        let st = structure::structure(&p)?;
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))?;
        let io = io::raise(&p, &native)?;
        let c = crate::dxbc::Container {
            digest: [0; 16],
            version: (0, 0),
            size: 0,
            parts: Vec::new(),
            raw: &[],
        };
        super::emit(&c, &native, &p, &st, &io, &res)
    })();
    lower::TEST_HOST_WAVE32.set(was);
    r
}

/// The DXIL operations (`dx.op.*`) a translation calls.
fn ops(dxil: &[u8]) -> Vec<String> {
    let mut names: Vec<String> = lower::int_image_load_tests::dxil_names(dxil)
        .into_iter()
        .filter(|n| n.starts_with("dx.op."))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// A model of the console's tree (`wave::buddies`: lanes 2k and 2k+1, then pairs of those,
/// ... then the two halves) over 64 terms, the lanes outside `here` +0, and of the lowering:
/// each lane here adds, step by step, the partial sum of the first lane here of its
/// partner's run of 2^step lanes, +0 where that run has no lane here. `add` is commutative
/// and not associative, as `v_add_f16` is: the order of the additions shows.
#[test]
fn a_sum_read_from_the_first_lane_here_of_each_run_is_the_console_tree() {
    let add = |a: f32, b: f32| a + b;
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for round in 0..2000 {
        let here: u64 = match round {
            0 => u64::MAX,
            1 => 1,
            2 => 1 << 63,
            3 => 0xFFFF_FFFF_0000_0000,
            _ => next() & next() | 1 << (next() % 64),
        };
        let terms: Vec<f32> = (0..64)
            .map(|_| (next() % 2_000_001) as f32 / 977.0 - 1000.0)
            .collect();
        let term = |l: usize| if here >> l & 1 != 0 { terms[l] } else { 0.0 };
        // the console: the balanced tree over all 64 lanes
        let mut level: Vec<f32> = (0..64).map(term).collect();
        while level.len() > 1 {
            level = level.chunks(2).map(|p| add(p[0], p[1])).collect();
        }
        let console = level[0];
        // the lowering
        let mut sum: Vec<f32> = (0..64).map(term).collect();
        for step in 0..6 {
            let before = sum.clone();
            for lane in (0..64).filter(|&l| here >> l & 1 != 0) {
                let base = (lane ^ 1 << step) & !((1 << step) - 1);
                let run = here >> base & ((1u64 << (1 << step)) - 1);
                let theirs = if run == 0 {
                    0.0
                } else {
                    before[base + run.trailing_zeros() as usize]
                };
                sum[lane] = add(before[lane], theirs);
            }
        }
        for lane in (0..64).filter(|&l| here >> l & 1 != 0) {
            assert_eq!(
                sum[lane].to_bits(),
                console.to_bits(),
                "lanes {here:#x}, lane {lane}"
            );
        }
    }
}

/// The title's sum where every lane runs is the plain butterfly of lane reads; behind a bound
/// check (`v_cmpx_gt_u32`, lanes past the bound elsewhere) it translates too, the lanes here
/// taken from a ballot.
#[test]
fn a_16_bit_wave_sum_where_not_every_lane_runs_translates_on_a_64_lane_host() {
    let mut every = vec![vop1(0x01, 7, 256)]; // v_mov_b32 v7, v0
    every.extend_from_slice(&TITLE_HALF_SUM);
    every.push(vop1(0x01, 1, 7)); // v_mov_b32 v1, s7
    let every = translated(&every).expect("every lane runs");
    let every = ops(&every.dxil);
    assert!(
        every.iter().any(|o| o.starts_with("dx.op.waveReadLaneAt")),
        "{every:?}"
    );
    assert!(
        !every
            .iter()
            .any(|o| o.starts_with("dx.op.waveActiveBallot")),
        "{every:?}"
    );

    let mut bounded = vec![
        vop1(0x01, 7, 256),
        BOUND,
        s_cbranch_execz(TITLE_HALF_SUM.len() as u32 + 1),
    ];
    bounded.extend_from_slice(&TITLE_HALF_SUM);
    bounded.push(vop1(0x01, 1, 7)); // v_mov_b32 v1, s7
    let bounded = translated(&bounded).expect("behind the bound check");
    let bounded = ops(&bounded.dxil);
    assert!(
        bounded
            .iter()
            .any(|o| o.starts_with("dx.op.waveActiveBallot")),
        "{bounded:?}"
    );
    assert!(
        bounded
            .iter()
            .any(|o| o.starts_with("dx.op.waveReadLaneAt")),
        "{bounded:?}"
    );
    assert!(
        bounded.iter().any(|o| o.starts_with("dx.op.unaryBits")),
        "{bounded:?}"
    );
}

/// A lane mask with lanes outside EXEC where it is written (`s_not_b64` of the compare that
/// made the region) parked in lanes 4 and 5 of `v10`, lane 4 holding another scalar later,
/// restored and read as a mask (`v_cndmask_b32`). The pair moves as one 64-bit register on a
/// host of 64-lane waves too, so no half of it is read as a number.
#[test]
fn a_mask_parked_in_lanes_that_hold_other_scalars_translates_on_a_64_lane_host() {
    let mut region = vec![s_not_b64(24, VCC)];
    region.extend_from_slice(&writelane(10, 24, 4));
    region.extend_from_slice(&writelane(10, 25, 5));
    region.push(vop1(0x01, 2, 129)); // v_mov_b32 v2, 1
    region.extend_from_slice(&readlane(26, 10, 4));
    region.extend_from_slice(&readlane(27, 10, 5));
    region.extend_from_slice(&writelane(10, 30, 4));
    region.extend_from_slice(&readlane(31, 10, 4));
    region.extend_from_slice(&vop3(0x101, 1, 128, 129, 26)); // v_cndmask_b32 v1, 0, 1, s[26:27]
    let mut body = vec![
        vopc(0xC4, 0, 0),
        s_and_saveexec_vcc64(20),
        s_cbranch_execz(region.len() as u32),
    ];
    body.extend_from_slice(&region);
    body.push(s_or_exec64(20));
    translated(&body).expect("the parked mask");
}

/// The wave size range `PSV0` declares (its info block, offsets 20 and 24): the wave size the
/// shader requires of the host's waves, or 0 and the maximum where it requires none. Unlike the
/// debug assert in the cross-lane lowering, a release build keeps this.
fn wave_size_range(dxil: &[u8]) -> (u32, u32) {
    let psv = Container::parse(dxil)
        .expect("the translation emits a DXBC container")
        .part(FourCC::PSV0)
        .expect("the container declares its pipeline state")
        .data;
    (
        u32::from_le_bytes(psv[20..24].try_into().expect("PSV0 holds the minimum")),
        u32::from_le_bytes(psv[24..28].try_into().expect("PSV0 holds the maximum")),
    )
}

/// The permlane-only body: a move, the two permlane instructions, and the move of the result.
/// Nothing else in it touches lanes: no DPP row, no `v_readlane_b32`, no mask read as a number.
fn permlane_only() -> Vec<u32> {
    let mut body = vec![vop1(0x01, 6, 256)]; // v_mov_b32 v6, v0
    body.extend_from_slice(&vop3(0x377, 7, 256 + 6, 128, 128)); // v_permlane16_b32 v7, v6, 0, 0
    body.extend_from_slice(&vop3(0x378, 8, 256 + 7, 128, 128)); // v_permlanex16_b32 v8, v7, 0, 0
    body.push(vop1(0x01, 1, 256 + 8)); // v_mov_b32 v1, v8
    body
}

/// The two permlane instructions read lanes of their own 32-lane half, and nothing else in the
/// body touches lanes, so the classification of `v_permlane16_b32` / `v_permlanex16_b32` alone
/// decides the wave size: on a host of 32-lane waves the wave64 program runs as waves of 32,
/// each host wave one half of a console wave, reading the lane index. Without the classification
/// the cross-lane lowering stops at its debug assert, and this test fails; a release build,
/// where the assert is compiled out, fails on the wave size the container declares: the
/// program would declare no wave size and its lane reads would take the wrong lanes. The
/// lane-index read the test asserts is emitted either way; the assert and the declared wave
/// size are what the classification decides.
#[test]
fn a_permlane_only_wave64_program_translates_on_a_host_of_32_lane_waves() {
    let shader = translated_on(&permlane_only(), true).expect("the permlane-only program");
    let names = ops(&shader.dxil);
    assert!(
        names.iter().any(|o| o.starts_with("dx.op.waveGetLaneIndex")),
        "{names:?}"
    );
    assert_eq!(
        wave_size_range(&shader.dxil),
        (32, 32),
        "the wave size the container declares"
    );
}

/// The same program where the host's waves have 64 lanes: it runs as the console wrote it, and
/// the classification makes it declare the wave size of 64. Without the classification it
/// declares no wave size, and the lane reads take the wrong lanes.
#[test]
fn a_permlane_only_wave64_program_translates_on_a_host_of_64_lane_waves() {
    let shader = translated_on(&permlane_only(), false).expect("the permlane-only program");
    let names = ops(&shader.dxil);
    assert!(names.iter().any(|o| o.starts_with("dx.op.waveGetLaneIndex")), "{names:?}");
    assert_eq!(wave_size_range(&shader.dxil), (64, 64), "the wave size the container declares");
}
