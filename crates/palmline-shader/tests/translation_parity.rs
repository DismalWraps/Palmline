//! Translations of a fixed set of small programs, byte for byte: the DXIL
//! each one gives must not move when the decoder or the IR's construction
//! is made faster. The hashes were taken before such a change; a change of
//! output has to be meant, and then the table below is renewed with it.

use palmline_shader::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use palmline_shader::{Container, FourCC, Part, emit, io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;
const VCC_LO: u32 = 106;
const EXEC_LO: u32 = 126;

const fn s_mov_b32(sdst: u8, src0: u8) -> u32 {
    0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0 as u32
}

const fn s_add_i32(sdst: u8, src0: u8, src1: u8) -> u32 {
    0x8000_0000 | 0x02 << 23 | (sdst as u32) << 16 | (src1 as u32) << 8 | src0 as u32
}

const fn s_cmp_lt_i32(src0: u8, src1: u8) -> u32 {
    0xBF00_0000 | 0x04 << 16 | (src1 as u32) << 8 | src0 as u32
}

const fn s_cmp_eq_u32(src0: u8, src1: u8) -> u32 {
    0xBF00_0000 | 0x06 << 16 | (src1 as u32) << 8 | src0 as u32
}

const fn s_cbranch_scc0(rel: i16) -> u32 {
    0xBF80_0000 | 0x04 << 16 | (rel as u16) as u32
}

const fn s_cbranch_scc1(rel: i16) -> u32 {
    0xBF80_0000 | 0x05 << 16 | (rel as u16) as u32
}

const fn s_cbranch_execz(rel: i16) -> u32 {
    0xBF80_0000 | 0x08 << 16 | (rel as u16) as u32
}

const fn s_and_saveexec_vcc(sdst: u32) -> u32 {
    0xBE80_0000 | sdst << 16 | 0x3C << 8 | VCC_LO
}

const fn s_or_exec(s: u32) -> u32 {
    0x8000_0000 | 0x10 << 23 | EXEC_LO << 16 | s << 8 | EXEC_LO
}

const fn s_and_saveexec_vcc64(sdst: u32) -> u32 {
    0xBE80_0000 | sdst << 16 | 0x24 << 8 | VCC_LO
}

const fn s_or_exec64(s: u32) -> u32 {
    0x8000_0000 | 0x11 << 23 | EXEC_LO << 16 | s << 8 | EXEC_LO
}

const fn s_load_dwordx4(dst: u8, base: u8) -> [u32; 2] {
    [0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1), 125 << 25]
}

const fn vop1(op: u16, vdst: u8, src0: u16) -> u32 {
    0x7E00_0000 | (vdst as u32) << 17 | (op as u32) << 9 | (src0 as u32 & 0x1FF)
}

const fn vop2(op: u8, vdst: u8, vsrc1: u8, src0: u16) -> u32 {
    (op as u32) << 25 | (vdst as u32) << 17 | (vsrc1 as u32) << 9 | (src0 as u32 & 0x1FF)
}

const fn vop3(op: u16, vdst: u8, src0: u16, src1: u16, src2: u16) -> [u32; 2] {
    [
        0x35 << 26 | (op as u32 & 0x3FF) << 16 | vdst as u32,
        (src2 as u32 & 0x1FF) << 18 | (src1 as u32 & 0x1FF) << 9 | (src0 as u32 & 0x1FF),
    ]
}

const fn v_cmp_eq_v0(k: u32) -> u32 {
    0x7C00_0000 | 0xC2 << 17 | (128 + k)
}

const fn buffer_load_dword(vdata: u8, vaddr: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
    [
        0x38 << 26 | 0x0C << 18 | 1 << 12 | (byte_off as u32 & 0xFFF),
        0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8 | vaddr as u32,
    ]
}

const fn buffer_store_dword(vdata: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
    [
        0x38 << 26 | 0x1C << 18 | (byte_off as u32 & 0xFFF),
        0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8,
    ]
}

/// A compute program around `body`: a root constant block in s0..s3, a UAV
/// table in s4, v1..v4 set from v0..v3, v0 stored at the end.
fn compute(body: &[u32], threads: [u32; 3], wave64: bool) -> NativeProgram {
    let mut words = vec![s_mov_b32(5, 0x80)];
    words.extend_from_slice(&s_load_dwordx4(8, 4));
    for i in 0..4u8 {
        words.push(vop1(0x001, i + 1, u16::from(i)));
    }
    words.extend_from_slice(body);
    words.extend_from_slice(&buffer_store_dword(0, 8, 0));
    words.push(S_ENDPGM);
    NativeProgram {
        stage: HwStage::Cs,
        wave64,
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
            threads,
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// A pixel program writing its lane number, halved, to the first target;
/// with the output signature that names it.
fn pixel(wave64: bool) -> (NativeProgram, Vec<u8>) {
    let mut words = Vec::new();
    // v_mbcnt_lo_u32_b32 v4, -1, 0
    words.extend_from_slice(&vop3(0x365, 4, 193, 128, 128));
    if wave64 {
        // v_mbcnt_hi_u32_b32 v4, -1, v4
        words.extend_from_slice(&vop3(0x366, 4, 193, 256 + 4, 128));
    }
    // v_cvt_f32_u32 v4, v4; v_mul_f32 v4, v4, 0.5; exp mrt0 v4,v4,v4,v4 done vm
    words.push(vop1(0x006, 4, 256 + 4));
    words.push(vop2(0x08, 4, 4, 240));
    words.extend_from_slice(&[0xF800_180F, 0x0404_0404, S_ENDPGM]);
    let native = NativeProgram {
        stage: HwStage::Ps,
        wave64,
        vgprs: 8,
        layout: Vec::new(),
        used: Vec::new(),
        io: StageIo::Ps {
            inputs: Vec::new(),
            input_addr: 0,
            db_shader_control: 0,
            cb_shader_mask: 0xf,
            patches: Vec::new(),
        },
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let mut osg1 = Vec::new();
    // count, base, stream, name_at, index, kind (SV_Target), float, register, mask, min_prec
    for v in [1u32, 8, 0, 40, 0, 66, 3, 0, 0xF, 0] {
        osg1.extend_from_slice(&v.to_le_bytes());
    }
    osg1.extend_from_slice(b"SV_Target\0");
    (native, osg1)
}

fn translate(native: &NativeProgram, osg1: &[u8]) -> emit::HostShader {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, native).expect("io::raise");
    let parts = if osg1.is_empty() {
        Vec::new()
    } else {
        vec![Part {
            fourcc: FourCC::OSG1,
            offset: 0,
            data: osg1,
        }]
    };
    let c = Container {
        digest: [0; 16],
        version: (0, 0),
        size: 0,
        parts,
        raw: &[],
    };
    emit::emit(&c, native, &p, &st, &io, &res).expect("emit")
}

/// Name, the host's wave size, program, output signature.
fn fixtures() -> Vec<(&'static str, u32, NativeProgram, Vec<u8>)> {
    // A wave32 loop: branch, buffer load, cndmask, ALU.
    let mut w32_loop = vec![s_mov_b32(12, 128), vop1(0x001, 0, 128)];
    let start = w32_loop.len();
    w32_loop.extend_from_slice(&buffer_load_dword(5, 0, 8, 0));
    w32_loop.push(vop2(0x03, 0, 5, 256 + 1)); // v_add_f32 v0, v1, v5
    w32_loop.push(vop2(0x08, 0, 0, 256 + 2)); // v_mul_f32 v0, v2, v0
    w32_loop.push(v_cmp_eq_v0(0));
    w32_loop.push(vop2(0x01, 0, 3, 256)); // v_cndmask_b32 v0, v0, v3, vcc
    w32_loop.push(s_add_i32(12, 12, 129));
    w32_loop.push(s_cmp_lt_i32(12, 136));
    let rel = -((w32_loop.len() - start + 1) as i16);
    w32_loop.push(s_cbranch_scc1(rel));

    // Wave32: lanes skipped, a descriptor loaded in between, lanes joined.
    let mut w32_skip = vec![v_cmp_eq_v0(0), s_and_saveexec_vcc(20), s_cbranch_execz(2)];
    w32_skip.extend_from_slice(&s_load_dwordx4(8, 4));
    w32_skip.push(s_or_exec(20));
    w32_skip.push(vop2(0x03, 0, 2, 256 + 1));

    // The same in wave64, with the lane number.
    let mut w64_skip = vec![v_cmp_eq_v0(0), s_and_saveexec_vcc64(20), s_cbranch_execz(2)];
    w64_skip.extend_from_slice(&s_load_dwordx4(8, 4));
    w64_skip.push(s_or_exec64(20));
    w64_skip.extend_from_slice(&vop3(0x365, 5, 193, 128, 128));
    w64_skip.extend_from_slice(&vop3(0x366, 5, 193, 256 + 5, 128));
    w64_skip.push(vop2(0x25, 0, 5, 256 + 1)); // v_add_nc_u32

    // Wave64, leaving early to the closing s_endpgm.
    let mut w64_early = vec![v_cmp_eq_v0(0), s_and_saveexec_vcc64(20), s_cbranch_execz(8)];
    w64_early.extend_from_slice(&vop3(0x365, 5, 193, 128, 128));
    w64_early.extend_from_slice(&vop3(0x366, 5, 193, 256 + 5, 128));
    w64_early.push(vop2(0x03, 0, 5, 256 + 1));
    w64_early.push(s_or_exec64(20));

    // A long wave32 program with branches.
    let mut w32_large = vec![vop1(0x001, 0, 256 + 1)];
    for k in 0..150u8 {
        let r = (k % 8) + 4;
        w32_large.push(vop2(0x03, r, 1, 256 + u16::from((r + 1) % 8 + 4)));
        w32_large.push(vop2(0x08, r, 2, 256 + u16::from(r)));
        w32_large.push(vop2(0x1B, r, 3, 256 + u16::from(r)));
        if k % 15 == 0 {
            w32_large.push(s_cmp_eq_u32(0, 128));
            w32_large.push(s_cbranch_scc0(2));
            w32_large.extend_from_slice(&buffer_load_dword(0, r, 8, 0));
        }
    }

    // A long wave64 program with skipped lanes.
    let mut w64_large = vec![vop1(0x001, 0, 256 + 1)];
    for k in 0..120u8 {
        let r = (k % 8) + 4;
        w64_large.push(vop2(0x03, r, 1, 256 + u16::from((r + 1) % 8 + 4)));
        w64_large.push(vop2(0x08, r, 2, 256 + u16::from(r)));
        if k % 20 == 0 {
            w64_large.push(v_cmp_eq_v0(0));
            w64_large.push(s_and_saveexec_vcc64(20));
            w64_large.push(s_cbranch_execz(2));
            w64_large.extend_from_slice(&buffer_load_dword(0, r, 8, 0));
            w64_large.push(s_or_exec64(20));
        }
    }

    let (ps32, osg32) = pixel(false);
    let (ps64, osg64) = pixel(true);
    vec![
        ("cs_w32_loop", 32, compute(&w32_loop, [64, 1, 1], false), Vec::new()),
        ("cs_w32_skip_join", 32, compute(&w32_skip, [32, 1, 1], false), Vec::new()),
        ("cs_w64_skip_join_h32", 32, compute(&w64_skip, [64, 1, 1], true), Vec::new()),
        ("cs_w64_skip_join_h64", 64, compute(&w64_skip, [64, 1, 1], true), Vec::new()),
        ("cs_w64_early_out_h32", 32, compute(&w64_early, [64, 1, 1], true), Vec::new()),
        ("cs_w32_large", 32, compute(&w32_large, [64, 1, 1], false), Vec::new()),
        ("cs_w64_large_h32", 32, compute(&w64_large, [64, 1, 1], true), Vec::new()),
        ("ps_w32_lane", 32, ps32, osg32),
        ("ps_w64_lane", 32, ps64, osg64),
    ]
}

/// Name, length and BLAKE3 of each fixture's DXIL. The two split wave64 fixtures hold the
/// counter's clear by thread zero and the reservation on lane zero of waves of 32 (as
/// `perf_parity.rs`).
const EXPECTED: &[(&str, usize, &str)] = &[
    ("cs_w32_loop", 2608, "cbfe74d558dc327bd4741ee6f91d80d5b6c4ef48e1deb6c0661fbfc0a70f3786"),
    ("cs_w32_skip_join", 2892, "8265415e8fff082b685a277b176c26ea7b23fabfc84c8e6cf41644154941a396"),
    ("cs_w64_skip_join_h32", 2940, "d4d90809338ed9a33f432f1d7509907a36132f9dba59bf57718ccf9e89a48778"),
    ("cs_w64_skip_join_h64", 2876, "d3f8f85e94c7e2b4aec63c46eed49679fa1f35f08b922639bbf88cbf825a5ff6"),
    ("cs_w64_early_out_h32", 2916, "5371e91557a986fc3b396afe682c23b259a67e2f67c6b41fd1cf2d192b443ad1"),
    ("cs_w32_large", 5300, "3973e97b70d6e127919a0e5394c6a36e1c1beb3c434bfde56d6aeb6eb9145d47"),
    ("cs_w64_large_h32", 3920, "5c1bcfe406a4ea8b1c47a5e7deb6a321c10b7d2a35d77eac17fe79d249a9253d"),
    ("ps_w32_lane", 1490, "cf05ef3807229852d1c12e720467ebf4c373add6c2691b7430f4629733faf84d"),
    ("ps_w64_lane", 1498, "b150d01cc63218a0db163038fd252741129f49c991ec751ff7f482e2f9f6064b"),
];

#[test]
fn translations_keep_their_bytes() {
    let mut drift = Vec::new();
    for (i, (name, host_wave, native, osg1)) in fixtures().into_iter().enumerate() {
        emit::set_host_max_wave(host_wave);
        let shader = translate(&native, &osg1);
        let hex = blake3::hash(&shader.dxil).to_hex();
        println!("(\"{name}\", {}, \"{hex}\"),", shader.dxil.len());
        match EXPECTED.get(i) {
            Some(&(n, len, hash)) if n == name && len == shader.dxil.len() && hash == hex.as_str() => {}
            want => drift.push(format!("{name}: {} bytes, {hex}; expected {want:?}", shader.dxil.len())),
        }
    }
    assert!(drift.is_empty(), "translations moved:\n{}", drift.join("\n"));
}
