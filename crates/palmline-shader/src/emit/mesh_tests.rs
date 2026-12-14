//! Mesh programs' output counts with [`super::mesh_counts`] on and off (`PALMLINE_MESH_COUNTS`;
//! Darner b7e8f43's test, GPL-3.0): synthetic console programs translated, and validated where
//! the DXIL validator is found.

use super::container::{self, SigElement};
use super::{HostShader, emit, lower};
use crate::dxbc::Container;
use crate::native::{HwStage, MeshIo, NativeProgram, StageIo, Usage, VsOutput};
use crate::{io, resource, structure};

/// An output signature element of four float channels at `row`.
fn element(name: &str, kind: u8, row: u32, usage: u8) -> SigElement {
    SigElement { name: name.into(), index: 0, kind, comp: 9, interp: 0, row: Some(row), col: 0, cols: 4, usage, half: false }
}

/// A container of one part, `fourcc` holding `data`, as the console's are laid out.
fn container_of(fourcc: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let (header, offset) = (0x20u32, 0x24u32);
    let total = offset + 8 + data.len() as u32;
    let mut bytes = b"DXBC".to_vec();
    bytes.extend_from_slice(&[0; 16]);
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&total.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    assert_eq!(bytes.len() as u32, header);
    bytes.extend_from_slice(&offset.to_le_bytes());
    bytes.extend_from_slice(fourcc);
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(data);
    bytes
}

/// A wave64 mesh program of two console waves (128 threads) with one generic output and
/// `words` as its code, translated with [`super::mesh_counts`] on and off: each translation,
/// validated, with how many times the requested counts were declared.
fn wave64_mesh_counts(words: &[u32]) -> [(HostShader, u32); 2] {
    let native = NativeProgram {
        stage: HwStage::Ms,
        wave64: true,
        vgprs: 10,
        layout: vec![],
        used: vec![],
        io: StageIo::Ms(MeshIo {
            outputs: vec![VsOutput { usage: Usage::Generic, row: 0, param: 0, fp16: false, pack2: false }],
            clip_cntl: 0,
            threads: 128,
            max_vertices: 128,
            max_primitives: 128,
            topology: 2,
            lds_bytes: 0,
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let osg1 = container::signature(&[element("TEXCOORD", 0, 0, 1), element("SV_Position", 3, 1, 0xF)], false);
    let bytes = container_of(b"OSG1", &osg1);
    let c = Container::parse(&bytes).expect("the container parses");
    let p = crate::spill::build(&native).expect("the program builds");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, &native).expect("io::raise");
    [true, false].map(|on| {
        let was = super::MESH_COUNTS_TEST.replace(Some(on));
        lower::TEST_MESH_COUNTS_SET.set(0);
        // The deferred counts of `find_mesh_alloc` take such a program first; left out
        // here, so that the switch's own path is what is tested.
        let deferred = lower::TEST_NO_MESH_ALLOC.replace(true);
        let ms = emit(&c, &native, &p, &st, &io, &res).expect("the mesh program translates");
        lower::TEST_NO_MESH_ALLOC.set(deferred);
        super::MESH_COUNTS_TEST.set(was);
        #[cfg(windows)]
        if let Ok(mut v) = super::validator::Validator::load(super::validator::Validator::default_path().as_deref()) {
            v.validate(&mut ms.dxil.clone()).expect("DXIL validation");
        }
        (ms, lower::TEST_MESH_COUNTS_SET.get())
    })
}

/// The end of [`wave64_mesh_counts`]'s programs: a primitive (0, 1, 2) of every lane, `v8`
/// as its vertex's generic output, a position.
const MESH_EXPORTS: [u32; 13] = [
    0x7E08_02F2, // v_mov_b32 v4, 1.0
    0x7E0A_02F2, // v_mov_b32 v5, 1.0
    0x7E0C_02F0, // v_mov_b32 v6, 0.5
    0x7E0E_02F2, // v_mov_b32 v7, 1.0
    0x7E12_02FF, // v_mov_b32 v9, prim
    1 << 10 | 2 << 20, // triangle (0, 1, 2)
    0xF800_0941, // exp prim v9, off, off, off done
    0x0000_0009,
    0xF800_0201, // exp param0 v8, off, off, off
    0x0000_0008,
    0xF800_08CF, // exp pos0 v4, v5, v6, v7 done
    0x0706_0504,
    0xBF81_0000, // s_endpgm
];

/// The console compiler's request for a mesh group's outputs: thread 0 sends the counts (here
/// 3 vertices, 1 primitive) and, on that path, exports one culled primitive; then a barrier
/// every thread passes, and the exports. With [`super::mesh_counts`] the requested counts are
/// declared after that barrier; without it, the declared maxima at the start. Both translate.
/// A program without a request keeps the maxima either way.
#[test]
fn a_mesh_request_gives_its_counts_with_the_switch() {
    let mut words = vec![
        0xBE80_047E, // s_mov_b64 s[0:1], exec
        0x7DA4_0080, // v_cmpx_eq_u32 exec, 0, v0
        0xBF88_0007, // s_cbranch_execz past the request's path
        0xBEFC_03FF, // s_mov_b32 m0, 3 | 1 << 12
        3 | 1 << 12,
        0xBF90_0009, // s_sendmsg sendmsg(MSG_GS_ALLOC_REQ)
        0xBF8C_0000, // s_waitcnt 0
        0x7E12_7081, // v_bfrev_b32 v9, 1 (a culled primitive)
        0xF800_0941, // exp prim v9, off, off, off done
        0x0000_0009,
        0xBF8C_FF0F, // s_waitcnt expcnt(0)
        0xBEFE_0400, // s_mov_b64 exec, s[0:1]
        0xBF8A_0000, // s_barrier
    ];
    words.extend(MESH_EXPORTS);
    let [(exact, set), (maxima, unset)] = wave64_mesh_counts(&words);
    assert_eq!(set, 1, "with the switch, the counts follow the barrier");
    assert_eq!(unset, 0, "without it, the declared maxima at the start");
    assert_ne!(exact.dxil, maxima.dxil);
    let [(_, plain), _] = wave64_mesh_counts(&MESH_EXPORTS);
    assert_eq!(plain, 0);
}

/// `PALMLINE_MESH_COUNTS`'s values.
#[test]
fn the_mesh_counts_values_read() {
    for (v, on) in [("exact", Some(true)), ("EXACT", Some(true)), ("1", Some(true)), ("maxima", Some(false)), ("0", Some(false)), ("yes", None), ("", None)] {
        assert_eq!(super::mesh_counts_value(v), on, "{v:?}");
    }
}
