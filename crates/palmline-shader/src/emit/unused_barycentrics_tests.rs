//! Pixel programs' `SV_Barycentrics` that no code reads, with
//! [`super::unused_barycentrics_dropped`] on (AMD under Windows) and off (every other card):
//! synthetic programs, and translated containers where a directory of them is given
//! (`PALMLINE_TEST_CONTAINERS`: `<hash>.container.bin` files; skipped without it). Validated
//! where the DXIL validator is found.

use super::bitcode::{Attr, Bin, Term};
use super::container::SigElement;
use super::shader::{Shader, flags};
use crate::dxbc::{Container, FourCC};

/// `SFI0`'s barycentrics feature bit.
const SFI0_BARYCENTRICS: u64 = 0x2_0000;

/// Runs `f` with [`super::unused_barycentrics_dropped`] saying `on` on this thread.
fn with_dropping<T>(on: Option<bool>, f: impl FnOnce() -> T) -> T {
    super::UNUSED_BARYCENTRICS_TEST.set(on);
    let out = f();
    super::UNUSED_BARYCENTRICS_TEST.set(None);
    out
}

fn position() -> SigElement {
    SigElement { name: "SV_Position".into(), index: 0, kind: 3, comp: 9, interp: 4, row: Some(0), col: 0, cols: 4, usage: 0b1, half: false }
}

/// An `SV_Barycentrics` as the lowering declares it (unpacked, linear).
fn barycentrics() -> SigElement {
    SigElement { name: "SV_Barycentrics".into(), index: 0, kind: 28, comp: 9, interp: 2, row: None, col: 0, cols: 3, usage: 0, half: false }
}

/// A pixel program with `SV_Position` and `SV_Barycentrics` inputs that writes x of the
/// position, plus the barycentrics' first weight where `read`.
fn pixel(read: bool) -> Vec<u8> {
    let mut s = Shader::new(true);
    s.outputs = vec![SigElement { name: "SV_Target".into(), index: 0, kind: 16, comp: 9, interp: 0, row: Some(0), col: 0, cols: 4, usage: 0b1111, half: false }];
    let mut bary = barycentrics();
    if read {
        bary.usage = 0b111;
    }
    s.inputs = vec![position(), bary];
    s.flags |= flags::BARYCENTRICS;
    let b = s.entry;
    let load = |s: &mut Shader, id: u32| {
        let args = [s.m.i32(id), s.m.i32(0), s.m.i8(0), s.m.undef(s.t.i32)];
        s.op(b, "loadInput.f32", Attr::ReadNone, s.t.f32, 4, &args)
    };
    let mut v = load(&mut s, 0);
    if read {
        let w = load(&mut s, 1);
        v = s.m.bin(b, Bin::Add, v, w);
    }
    for c in 0..4u8 {
        let args = [s.m.i32(0), s.m.i32(0), s.m.i8(c), v];
        s.op(b, "storeOutput.f32", Attr::NoUnwind, s.t.void, 5, &args);
    }
    s.m.terminate(b, Term::Ret);
    s.finish()
}

fn inputs(dxil: &[u8]) -> Vec<SigElement> {
    let c = Container::parse(dxil).expect("container");
    super::signature(c.part(FourCC::ISG1).expect("ISG1").data).expect("signature")
}

fn features(dxil: &[u8]) -> u64 {
    let c = Container::parse(dxil).expect("container");
    let data = c.part(FourCC::SFI0).expect("SFI0").data;
    u64::from_le_bytes(data[..8].try_into().expect("8 bytes"))
}

fn declares_barycentrics(dxil: &[u8]) -> bool {
    inputs(dxil).iter().any(|e| e.kind == 28)
}

/// Validates with `dxil.dll` where there is one (`PALMLINE_DXIL` names it: then it must load).
fn validate(dxil: &[u8]) {
    let path = super::validator::Validator::default_path();
    let loaded = super::validator::Validator::load(path.as_deref());
    if std::env::var_os("PALMLINE_DXIL").is_some() {
        assert!(loaded.is_ok(), "PALMLINE_DXIL names a validator that does not load");
    }
    if let Ok(mut v) = loaded {
        let mut copy = dxil.to_vec();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
}

#[test]
fn unread_barycentrics_leave_on_amd() {
    let dxil = with_dropping(Some(true), || pixel(false));
    assert!(!declares_barycentrics(&dxil), "{:?}", inputs(&dxil));
    assert_eq!(inputs(&dxil).len(), 1);
    assert_eq!(features(&dxil) & SFI0_BARYCENTRICS, 0);
    validate(&dxil);
}

#[test]
fn read_barycentrics_stay_on_amd() {
    let dxil = with_dropping(Some(true), || pixel(true));
    assert!(declares_barycentrics(&dxil));
    assert_ne!(features(&dxil) & SFI0_BARYCENTRICS, 0);
    validate(&dxil);
}

/// NVIDIA and Intel: the element and the feature stay, byte for byte as without the switch.
#[test]
fn other_cards_keep_unread_barycentrics() {
    let off = with_dropping(Some(false), || pixel(false));
    let unset = with_dropping(None, || pixel(false));
    assert_eq!(off, unset);
    assert!(declares_barycentrics(&off));
    assert_ne!(features(&off) & SFI0_BARYCENTRICS, 0);
    validate(&off);
    let read = with_dropping(Some(false), || pixel(true));
    assert_eq!(read, with_dropping(Some(true), || pixel(true)));
}

#[test]
fn on_for_amd_under_windows_only() {
    use super::unused_barycentrics_for as on;
    assert!(on(false, true, false));
    assert!(!on(true, true, false), "0 keeps them");
    assert!(!on(false, false, false), "NVIDIA and Intel");
    assert!(!on(false, true, true), "Wine");
    assert!(!on(false, false, true));
}

/// A translated container of the directory `PALMLINE_TEST_CONTAINERS` names, with the
/// clean-up passes of AMD's testers (1151) and the switch `on`; `None` without the directory
/// or the file.
fn translated(hash: &str, on: bool) -> Option<Vec<u8>> {
    let dir = std::env::var_os("PALMLINE_TEST_CONTAINERS")?;
    let path = std::path::Path::new(&dir).join(format!("{hash}.container.bin"));
    let Ok(container) = std::fs::read(&path) else {
        eprintln!("{} not there; skipped", path.display());
        return None;
    };
    super::TEST_SHADER_OPT.set(Some(1151));
    let out = with_dropping(Some(on), || super::translate(&container).expect("translates").dxil);
    super::TEST_SHADER_OPT.set(None);
    Some(out)
}

/// A pixel program that declared barycentrics nothing read (one of the draws an RX 7900 XT
/// stopped in): left out on AMD, kept elsewhere; both validate.
#[test]
fn container_with_unread_barycentrics() {
    let hash = "d42a2d8a9d2c954a";
    let (Some(amd), Some(other)) = (translated(hash, true), translated(hash, false)) else {
        eprintln!("PALMLINE_TEST_CONTAINERS: no {hash}; skipped");
        return;
    };
    assert!(declares_barycentrics(&other), "the translation declares them without the switch");
    assert!(!declares_barycentrics(&amd));
    assert_eq!(features(&amd) & SFI0_BARYCENTRICS, 0);
    validate(&amd);
    validate(&other);
}

/// A pixel program that reads its barycentrics: the same with the switch on and off.
#[test]
fn container_reading_barycentrics() {
    let hash = "003522c8c16b8a55";
    let (Some(amd), Some(other)) = (translated(hash, true), translated(hash, false)) else {
        eprintln!("PALMLINE_TEST_CONTAINERS: no {hash}; skipped");
        return;
    };
    assert!(declares_barycentrics(&amd));
    assert_ne!(features(&amd) & SFI0_BARYCENTRICS, 0);
    assert_eq!(amd, other);
    validate(&amd);
}
