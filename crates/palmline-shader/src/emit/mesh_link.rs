//! A mesh program whose outputs pass the D3D12 limit of 32 KiB even at one
//! vertex and one primitive per lane, translated once more for the pixel
//! program it is drawn with: the vertex fields that pixel program does not
//! read leave its output signature, and their stores leave its code. The
//! pixel program is translated again too, without the inputs it never reads.
//! Register packing, half conversion, live channels, system values and the
//! binding plans stay as the standalone translations have them; only the
//! signatures and the signature ids of the loads and stores change, after
//! lowering and the clean-up passes (`Shader::finish_stage`).
//!
//! Nothing here acts unless the host asks for it (`palmline-gpu`
//! `pipeline/host.rs`, `PALMLINE_MESH_LINK`): a standalone translation is
//! the same as without this module, byte for byte.

use super::container::{MESH_OUTPUT_LIMIT, SigElement, mesh_output_bytes};
use super::{Container, FourCC, HostShader, HwStage, ShaderError, shader::Shader};
use crate::dxbc::{u16_at, u32_at};
use std::cell::RefCell;

/// The most a mesh program's outputs may take, in bytes (D3D12).
pub const LIMIT: u64 = MESH_OUTPUT_LIMIT;

fn fields(c: &Container<'_>, part: FourCC) -> Result<Vec<SigElement>, ShaderError> {
    let bytes = c
        .part(part)
        .ok_or(ShaderError::Malformed("missing stage signature"))?
        .data;
    super::signature(bytes)
}

/// A translated mesh program's output bytes as the D3D12 limit counts them
/// ([`LIMIT`]): from its `PSV0` maxima (after the lowering brought them down
/// to the lane count) and its vertex and primitive signatures.
pub fn output_bytes(dxil: &[u8]) -> Result<u64, ShaderError> {
    let c = Container::parse(dxil)?;
    let p = c
        .part(FourCC::PSV0)
        .ok_or(ShaderError::Malformed("missing mesh PSV"))?
        .data;
    if u32_at(p, 0)? < 36 || p.get(28) != Some(&13) {
        return Err(ShaderError::Malformed("expected a mesh PSV"));
    }
    let vertices = u32::from(u16_at(p, 16)?);
    let primitives = u32::from(u16_at(p, 18)?);
    let outputs = fields(&c, FourCC::OSG1)?;
    let prims = fields(&c, FourCC::PSG1)?;
    Ok(mesh_output_bytes(&outputs, &prims, vertices, primitives))
}

/// Whether a translated mesh program's outputs pass [`LIMIT`].
pub fn needs_link(dxil: &[u8]) -> Result<bool, ShaderError> {
    Ok(output_bytes(dxil)? > LIMIT)
}

enum Link {
    Pixel,
    Mesh(Vec<SigElement>),
    Compute(super::mesh_compute::Capture),
}

thread_local! {
    static REQUEST: RefCell<Option<Link>> = const { RefCell::new(None) };
}

/// Every retry of the translation sees the same request. The one before is
/// set back on every way out, a translator that unwinds included.
fn scoped<T>(link: Link, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<Link>);
    impl Drop for Restore {
        fn drop(&mut self) {
            REQUEST.replace(self.0.take());
        }
    }
    let _guard = Restore(REQUEST.replace(Some(link)));
    run()
}

pub(super) fn with_compute<T>(capture: super::mesh_compute::Capture, run: impl FnOnce() -> T) -> T {
    scoped(Link::Compute(capture), run)
}

/// The pixel program of `source` translated without the generic inputs it
/// never reads (with `quad`, its quad mask variant).
pub fn pixel(source: &[u8], quad: bool) -> Result<HostShader, ShaderError> {
    scoped(Link::Pixel, || {
        if quad {
            super::translate_quad_masked(source)
        } else {
            super::translate(source)
        }
    })
}

/// The mesh program of `source` translated with only the generic outputs
/// `pixel` (a translated pixel program, [`pixel`]) reads; `None`: a draw
/// with no pixel program, which keeps only the system values. An error if
/// its outputs still pass [`LIMIT`].
pub fn mesh(source: &[u8], pixel: Option<&[u8]>) -> Result<HostShader, ShaderError> {
    let inputs = match pixel {
        None => Vec::new(),
        Some(dxil) => {
            let c = Container::parse(dxil)?;
            if c.part(FourCC::PSV0).and_then(|p| p.data.get(28)) != Some(&0) {
                return Err(ShaderError::Malformed("expected a pixel PSV"));
            }
            fields(&c, FourCC::ISG1)?
        }
    };
    let ms = scoped(Link::Mesh(inputs), || super::translate(source))?;
    if ms.stage != HwStage::Ms || needs_link(&ms.dxil)? {
        return Err(ShaderError::Unsupported {
            offset: 0,
            what: "a mesh interface past the output limit with its pixel program",
        });
    }
    Ok(ms)
}

fn generic(e: &SigElement) -> bool {
    e.kind == 0
        && e.row.is_some()
        && !e
            .name
            .get(..3)
            .is_some_and(|s| s.eq_ignore_ascii_case("SV_"))
}

fn matches(output: &SigElement, input: &SigElement) -> bool {
    output.index == input.index && output.name.eq_ignore_ascii_case(&input.name)
}

/// Which of the mesh program's `outputs` stay: the system values, and each
/// generic field one of the pixel program's `inputs` reads, which must be
/// the one of its semantic and lie as the input does.
fn mesh_fields(outputs: &[SigElement], inputs: &[SigElement]) -> Result<Vec<bool>, &'static str> {
    let mut keep: Vec<_> = outputs.iter().map(|o| !generic(o)).collect();
    for input in inputs.iter().filter(|e| generic(e)) {
        let mut producers = outputs
            .iter()
            .enumerate()
            .filter(|(_, o)| matches(o, input));
        let Some((id, output)) = producers.next() else {
            return Err("a pixel input no mesh output writes");
        };
        if producers.next().is_some()
            || keep[id]
            || output.comp != input.comp
            || output.row != input.row
            || output.col != input.col
            || output.cols != input.cols
        {
            return Err("an ambiguous or incompatible stage interface");
        }
        keep[id] = true;
    }
    Ok(keep)
}

/// What the request of this thread does to a finished stage (before its
/// metadata and signatures are written): nothing without one.
pub(super) fn apply(s: &mut Shader) -> Result<(), &'static str> {
    REQUEST.with_borrow(|request| {
        let (fields, keep) = match request {
            None => return Ok(()),
            Some(Link::Pixel) if s.pixel => {
                let keep = s
                    .inputs
                    .iter()
                    .map(|e| !generic(e) || e.usage != 0 || matches!(e.interp, 6 | 7))
                    .collect();
                (&mut s.inputs, keep)
            }
            Some(Link::Mesh(inputs)) if s.mesh.is_some() => {
                let keep = mesh_fields(&s.outputs, inputs)?;
                (&mut s.outputs, keep)
            }
            Some(Link::Compute(capture)) if s.mesh.is_some() => {
                return super::mesh_compute::convert(s, capture);
            }
            Some(_) => return Err("a stage the mesh link does not expect"),
        };
        let mut ids = Vec::with_capacity(fields.len());
        let mut next = 0;
        fields.retain(|_| {
            let live = keep[ids.len()];
            ids.push(live.then_some(next));
            next += u32::from(live);
            live
        });
        if fields.len() != ids.len() {
            s.m.remap_interface(&ids, s.pixel)?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(row: u32) -> SigElement {
        SigElement {
            name: "TEXCOORD".into(),
            index: row,
            kind: 0,
            comp: 9,
            interp: 2,
            row: Some(row),
            col: 0,
            cols: 4,
            usage: 15,
            half: false,
        }
    }

    #[test]
    fn only_the_consumers_whole_fields_plus_system_outputs_survive() {
        let mut fields: Vec<_> = (0..17).map(field).collect();
        fields[8].name = "SV_Position".into();
        fields[8].kind = 3;
        let mut reads = fields[..16].to_vec();
        reads.remove(8);
        reads[3].usage = 1;
        reads[3].name.make_ascii_lowercase();
        let mask = mesh_fields(&fields, &reads).unwrap();
        assert_eq!(mask, (0..17).map(|i| i < 16).collect::<Vec<_>>());
        assert_eq!(mesh_output_bytes(&fields[..16], &[], 128, 128), MESH_OUTPUT_LIMIT);
        assert!(mesh_output_bytes(&fields, &[], 128, 128) > MESH_OUTPUT_LIMIT);
        assert!(mesh_output_bytes(&fields[..16], &[field(0)], 128, 1) > MESH_OUTPUT_LIMIT);
        let depth = mesh_fields(&fields, &[]).unwrap();
        assert_eq!(depth.iter().filter(|&&k| k).count(), 1);
        assert!(depth[8]);
        for bad in [
            SigElement { cols: 3, ..field(2) },
            SigElement { row: Some(5), ..field(2) },
            SigElement { comp: 5, ..field(2) },
            field(18),
        ] {
            assert!(mesh_fields(&fields, &[bad]).is_err());
        }
        assert!(mesh_fields(&fields, &[field(1), field(1)]).is_err());
        assert!(mesh_fields(&[field(2), field(2)], &[field(2)]).is_err());
    }

    #[test]
    fn link_state_is_nested_and_thread_local() {
        scoped(Link::Pixel, || {
            std::thread::spawn(|| REQUEST.with_borrow(|r| assert!(r.is_none())))
                .join()
                .unwrap();
            let failed = scoped(Link::Mesh(vec![]), || apply(&mut Shader::new(true)));
            assert!(failed.is_err());
            let mut s = Shader::new(true);
            s.inputs = vec![
                SigElement { usage: 0, ..field(0) },
                SigElement { usage: 0, interp: 6, ..field(1) },
                field(2),
            ];
            apply(&mut s).unwrap();
            assert_eq!(s.inputs.iter().map(|e| e.index).collect::<Vec<_>>(), [1, 2]);
        });
        REQUEST.with_borrow(|r| assert!(r.is_none()));
    }

    #[test]
    fn without_a_request_a_stage_is_left_as_it_is() {
        let mut s = Shader::new(true);
        s.inputs = vec![SigElement { usage: 0, ..field(0) }, field(1)];
        let before = s.inputs.clone();
        apply(&mut s).unwrap();
        assert_eq!(s.inputs, before);
    }

    #[test]
    fn malformed_signatures_do_not_become_depth_only() {
        use super::super::container;
        for data in [&[][..], &[255; 8], &[1, 0, 0, 0, 8, 0, 0, 0]] {
            let b = container::build(&[(b"ISG1", data)]);
            let c = Container::parse(&b).unwrap();
            assert!(fields(&c, FourCC::ISG1).is_err());
            assert!(needs_link(&b).is_err());
        }
    }
}
