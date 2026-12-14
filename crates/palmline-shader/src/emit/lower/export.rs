//! Exports of a stage's outputs, and the indices of a mesh shader's primitives.


use crate::emit::bitcode::{Attr, Bin, V, pred};
use crate::emit::container::SigElement;
use crate::io::{Export, Target};
use crate::native::{StageIo, Usage};

use super::{Lower, Why};
use super::io_layout::packed_half;

impl<'a> Lower<'a> {
    pub(super) fn export(&mut self, b: usize, i: usize) -> Result<(), Why> {
        let e = *self
            .exports
            .get(&(b, i))
            .ok_or("an export I/O raising did not see")?;
        if e.compressed {
            return Err("a compressed export");
        }
        if self.alloc_region.contains(&b) {
            // `PALMLINE_MESH_COUNTS`: the request's own path, ahead of the counts; its primitive
            // is culled with the rest after them (`mesh_counts_now`)
            if e.target == Target::Primitive
                && let Some((_, base)) = self.count_request
            {
                let lds = self.s.lds();
                let (c, one, flag) = (self.cur, self.s.m.i32(1), self.s.m.i32(base + 1));
                let flag = self.s.m.element(c, lds, flag);
                self.s.m.store(c, flag, one);
            }
            return Ok(());
        }
        let guard = self.guard(b, i)?;
        let mesh = self.s.mesh.is_some();
        let c = self.cur;
        if let Some(g) = guard
            && !mesh
        {
            // Also a pixel's export before its last one under the EXEC of the last one: the
            // lanes outside that EXEC are discarded, which the last one does as well (killed
            // lanes that went on with their quad, [`crate::structure::live_quad_sources`],
            // get to them).
            let before_done = || {
                (i + 1..self.x.p.blocks[b].insts.len()).any(|k| {
                    self.exports.get(&(b, k)).is_some_and(|d| d.done)
                        && self.x.st.guards[b][k] == self.x.st.guards[b][i]
                })
            };
            if !(self.s.pixel && (e.done || before_done())) {
                return Err("a conditional export");
            }
            let t = self.s.m.bool(true);
            let kill = self.s.m.bin(c, Bin::Xor, g, t);
            self.s
                .op(c, "discard", Attr::NoUnwind, self.s.t.void, 82, &[kill]);
        }
        if mesh && e.target == Target::Primitive {
            return self.emit_indices(e, guard);
        }
        let param_row = |usage: Usage, row: u8| match usage {
            // The 2020 compiler leaves a mesh program's first entry zeroed
            // (usage "position"): its row is the one no other entry names.
            Usage::Other(0) if mesh => self.unnamed_row(),
            _ => Some(row),
        };
        // (output element, channel) per exported channel; per-primitive
        // outputs are elements of `prims`.
        let mut stores = Vec::new();
        let primitive = matches!(e.target, Target::PrimitiveParam { .. });
        let outputs = if primitive {
            &self.s.prims
        } else {
            &self.s.outputs
        };
        let by_kind = |kind: u8| outputs.iter().position(|o| o.kind == kind);
        // 16-bit vertex outputs: the halves each dword carries, as (output
        // element, channel, high half) per channel.
        let halves = match e.target {
            Target::Param { usage, row } => {
                param_row(usage, row).and_then(|r| self.half_outputs.get(&r).map(|&h| (r, h)))
            }
            _ => None,
        };
        if let Some((row, (pack2, _))) = halves {
            let packs: Vec<(u8, Option<u8>)> = self
                .half_outputs
                .iter()
                .filter(|(_, h)| h.0)
                .map(|(&r, h)| (r, h.1))
                .collect();
            for ch in 0..4u8 {
                let Some(value) = e.values[usize::from(ch)] else {
                    continue;
                };
                for high in [false, true] {
                    let h = 2 * ch + u8::from(high);
                    let src = if pack2 {
                        packed_half(outputs, &packs, row, h)
                    } else {
                        (!high).then_some((row, ch))
                    };
                    let found = src.and_then(|(r, c)| {
                        outputs.iter().position(|o| {
                            o.row == Some(u32::from(r)) && c >= o.col && c < o.col + o.cols
                        })
                    });
                    if let Some(id) = found {
                        let col = src.expect("found").1 - outputs[id].col;
                        stores.push((id, col, value, Some(high)));
                    }
                }
            }
        }
        for ch in 0..4u8 {
            let Some(value) = e.values[usize::from(ch)] else {
                continue;
            };
            if halves.is_some() {
                break;
            }
            let found = match e.target {
                Target::Color(n) => self.color_outputs.get(usize::from(n))
                    .and_then(|&id| id.map(|id| (id, ch))),
                Target::Position(0) => by_kind(3).map(|id| (id, ch)),
                Target::Depth => match ch {
                    0 => by_kind(17)
                        .or(by_kind(18))
                        .or(by_kind(19))
                        .map(|id| (id, 0)),
                    1 => by_kind(20).map(|id| (id, 0)),
                    2 => by_kind(14).map(|id| (id, 0)),
                    _ => None,
                },
                Target::Param { usage, row } | Target::PrimitiveParam { usage, row } => {
                    let row = param_row(usage, row);
                    outputs
                        .iter()
                        .position(|o| {
                            row.is_some_and(|r| o.row == Some(u32::from(r)))
                                && ch >= o.col
                                && ch < o.col + o.cols
                        })
                        .map(|id| (id, ch - outputs[id].col))
                }
                Target::Null | Target::Unread => None,
                Target::Position(n @ 1..=2) => {
                    // shortcut: without the misc vector (point size, render
                    // target or viewport index) pos1 and pos2 carry the clip
                    // then cull distances, in semantic order.
                    if outputs.iter().any(|o| matches!(o.kind, 4 | 5)) {
                        return Err("render-target or viewport index exports");
                    }
                    let mut dists: Vec<usize> = (0..outputs.len())
                        .filter(|&i| matches!(outputs[i].kind, 6 | 7))
                        .collect();
                    dists.sort_by_key(|&i| (outputs[i].kind, outputs[i].index));
                    let flat: Vec<(usize, u8)> = dists
                        .iter()
                        .flat_map(|&i| (0..outputs[i].cols).map(move |c| (i, c)))
                        .collect();
                    // Channels past the distances the signature declares are
                    // ones the clipper does not enable (`PA_CL_VS_OUT_CNTL`).
                    let k = usize::from(n - 1) * 4 + usize::from(ch);
                    flat.get(k).copied()
                }
                Target::Position(_) => return Err("clip, cull or point-size exports"),
                Target::Primitive => return Err("a primitive export"),
            };
            if let Some((id, col)) = found {
                stores.push((id, col, value, None));
            }
        }
        fn elements<'l>(l: &'l mut Lower, primitive: bool) -> &'l mut Vec<SigElement> {
            if primitive {
                &mut l.s.prims
            } else {
                &mut l.s.outputs
            }
        }
        if stores
            .iter()
            .any(|s| s.3.is_none() && elements(self, primitive)[s.0].half)
        {
            return Err("a 16-bit output the stage data does not mark");
        }
        // A mesh lane writes its own vertex or primitive, where it exports.
        let at = if mesh {
            let flat = self.mesh_thread();
            let mesh_guard = if let Some((out_v, out_p)) = self.mesh_counts {
                let lim = if primitive { out_p } else { out_v };
                let in_bounds = self.s.m.cmp(self.cur, pred::IULT, flat, lim);
                match guard {
                    Some(g) => Some(self.s.m.bin(self.cur, Bin::And, g, in_bounds)),
                    None => Some(in_bounds),
                }
            } else {
                let limit = if let Some(m) = self.s.mesh {
                    if primitive {
                        m.max_primitives
                    } else {
                        m.max_vertices
                    }
                } else {
                    0
                };
                let threads = self.s.threads.map(|t| t[0]).unwrap_or(u32::MAX);
                if limit > 0 && threads > limit {
                    let lim = self.s.m.i32(limit);
                    let in_bounds = self.s.m.cmp(self.cur, pred::IULT, flat, lim);
                    match guard {
                        Some(g) => Some(self.s.m.bin(self.cur, Bin::And, g, in_bounds)),
                        None => Some(in_bounds),
                    }
                } else {
                    guard
                }
            };
            self.begin_guarded(mesh_guard)
        } else {
            None
        };
        let (name, opcode) = match (mesh, primitive) {
            (false, _) => ("storeOutput", 5),
            (true, false) => ("storeVertexOutput", 171),
            (true, true) => ("storePrimitiveOutput", 172),
        };
        // A colour a pixel program writes: `PALMLINE_NAN_SCRUB`, `PALMLINE_HDR_CLAMP`
        // (`colour_out`).
        let colour = !mesh && matches!(e.target, Target::Color(_));
        for (id, col, value, half) in stores {
            let mut x = self.i32_of(value)?;
            if let Some(high) = half {
                // An f16 half, declared a 32-bit float on the host.
                let c = self.cur;
                if high {
                    let k16 = self.s.m.i32(16);
                    x = self.s.m.bin(c, Bin::LShr, x, k16);
                }
                let f32t = self.s.t.f32;
                let f = self
                    .s
                    .op(c, "legacyF16ToF32", Attr::ReadNone, f32t, 131, &[x]);
                x = self.as_int(f);
            }
            let el = &mut elements(self, primitive)[id];
            el.usage |= 1 << col;
            let (suffix, x) = match el.comp {
                9 if half.is_some() => {
                    let f = self.as_float(x);
                    (".f32", if colour { self.colour_out(f) } else { f })
                }
                9 => {
                    let f = match self.floats.get(&value) {
                        Some(&f) => f,
                        None => self.as_float(x),
                    };
                    (".f32", if colour { self.colour_out(f) } else { f })
                }
                _ => (".i32", x),
            };
            let mut args = vec![
                self.s.m.i32(id as u32),
                self.s.m.i32(0),
                self.s.m.i8(col),
                x,
            ];
            if mesh {
                args.push(self.mesh_thread());
            }
            let void = self.s.t.void;
            self.s.op(
                self.cur,
                &format!("{name}{suffix}"),
                Attr::NoUnwind,
                void,
                opcode,
                &args,
            );
        }
        self.end_guarded(at, &[]);
        Ok(())
    }

    /// Mesh: `exp prim` as the lane's primitive. Bit 31 culls it (all
    /// indices 0: no area).
    fn emit_indices(&mut self, e: &Export, guard: Option<V>) -> Result<(), Why> {
        let v = e.values[0].ok_or("a primitive export without its indices")?;
        let x = self.i32_of(v)?;
        let flat = self.mesh_thread();
        let guard = if let Some((_, out_p)) = self.mesh_counts {
            let in_bounds = self.s.m.cmp(self.cur, pred::IULT, flat, out_p);
            match guard {
                Some(g) => Some(self.s.m.bin(self.cur, Bin::And, g, in_bounds)),
                None => Some(in_bounds),
            }
        } else if let Some(mesh) = self.s.mesh {
            let threads = self.s.threads.map(|t| t[0]).unwrap_or(u32::MAX);
            if threads > mesh.max_primitives {
                let p = self.s.m.i32(mesh.max_primitives);
                let in_bounds = self.s.m.cmp(self.cur, pred::IULT, flat, p);
                match guard {
                    Some(g) => Some(self.s.m.bin(self.cur, Bin::And, g, in_bounds)),
                    None => Some(in_bounds),
                }
            } else {
                guard
            }
        } else {
            guard
        };
        let at = self.begin_guarded(guard);
        let c = self.cur;
        let z = self.s.m.i32(0);
        let mut culled = self.s.m.cmp(c, pred::SLT, x, z);
        // A primitive that names a vertex past the output count (dynamic or
        // declared), or one no lane writes (lane n writes vertex n alone), is
        // culled too: the host would read a vertex nothing set, at any position.
        let written = if let Some((out_v, _)) = self.mesh_counts {
            let threads = self.s.threads.map_or(u32::MAX, |t| t[0]);
            if self.s.mesh.is_some_and(|m| m.max_vertices > threads) {
                let t = self.s.m.i32(threads);
                Some(self.s.op(c, "binary.i32", Attr::ReadNone, self.s.t.i32, 40, &[out_v, t]))
            } else {
                Some(out_v)
            }
        } else {
            self.s.mesh.map(|m| {
                self.s
                    .m
                    .i32(m.max_vertices.min(self.s.threads.map_or(u32::MAX, |t| t[0])))
            })
        };
        let mut indices = [z; 3];
        for (k, slot) in indices.iter_mut().enumerate() {
            let (shift, mask) = (self.s.m.i32(10 * k as u32), self.s.m.i32(crate::emit::corner_index_mask()));
            let i = self.s.m.bin(c, Bin::LShr, x, shift);
            let i = self.s.m.bin(c, Bin::And, i, mask);
            if let Some(n) = written {
                let past = self.s.m.cmp(c, pred::IUGE, i, n);
                culled = self.s.m.bin(c, Bin::Or, culled, past);
            }
            *slot = i;
        }
        let mut args = vec![flat];
        for i in indices {
            args.push(self.s.m.select(c, culled, z, i));
        }
        let void = self.s.t.void;
        self.s
            .op(c, "emitIndices", Attr::NoUnwind, void, 169, &args);
        self.end_guarded(at, &[]);
        Ok(())
    }

    /// The per-vertex arbitrary row no mesh output entry names but one
    /// (the 2020 compiler's zeroed entry).
    fn unnamed_row(&self) -> Option<u8> {
        let StageIo::Ms(ms) = &self.x.native.io else {
            return None;
        };
        let named = |r: u32| {
            ms.outputs
                .iter()
                .any(|o| o.param & 0x80 == 0 && o.usage != Usage::Other(0) && u32::from(o.row) == r)
        };
        let free: std::collections::BTreeSet<u32> = self
            .s
            .outputs
            .iter()
            .filter(|o| o.kind == 0)
            .filter_map(|o| o.row)
            .filter(|&r| !named(r))
            .collect();
        match free.into_iter().collect::<Vec<_>>()[..] {
            [r] => u8::try_from(r).ok(),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::emit::container::SigElement;
    use crate::emit::lower::{Parts, lower};
    use crate::emit::{validator, with_colour_out};
    use crate::native::{HwStage, NativeProgram, RootParam, RootType, StageIo};
    use crate::{io, ir, resource, structure};
    /// A pixel program that writes its root constant (`s0`) to every channel of target 0:
    /// `v_mov_b32 v0, s0`, `exp mrt0 v0, v0, v0, v0 done vm`, `s_endpgm`. A value the
    /// translation cannot know, so no clean-up pass folds the scrub or clamp away.
    fn colour_of_a_constant() -> Vec<u8> {
        let words = [0x7E00_0200u32, 0xF800_180F, 0, 0xBF81_0000];
        let native = NativeProgram {
            stage: HwStage::Ps,
            wave64: false,
            vgprs: 4,
            layout: vec![RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 0,
                slot: 0,
            }],
            used: Vec::new(),
            io: StageIo::Ps { inputs: Vec::new(), input_addr: 0, db_shader_control: 0, cb_shader_mask: 0xf, patches: Vec::new() },
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let target = SigElement {
            name: "SV_Target".into(),
            index: 0,
            kind: 16,
            comp: 9,
            interp: 0,
            row: Some(0),
            col: 0,
            cols: 4,
            usage: 0,
            half: false,
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
        let io = io::raise(&p, &native).expect("io::raise");
        let l = lower(&Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &io,
            res: &res,
            inputs: Vec::new(),
            outputs: vec![target],
            prims: Vec::new(),
            mesh_stride: 0,
        })
        .expect("lower");
        if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
            let mut copy = l.dxil.clone();
            v.validate(&mut copy).expect("DXIL validation failed");
        }
        l.dxil
    }

    /// `PALMLINE_NAN_SCRUB` and `PALMLINE_HDR_CLAMP` change a pixel program's colour output (and
    /// its translation is still valid DXIL where `dxil.dll` is); off, the translation is what it
    /// was. (VIctory-RT bb9a80f3's test of the same name.)
    #[test]
    fn the_colour_scrub_and_clamp_change_the_colour_output() {
        let as_it_was = with_colour_out(false, false, colour_of_a_constant);
        let scrubbed = with_colour_out(true, false, colour_of_a_constant);
        let both = with_colour_out(true, true, colour_of_a_constant);
        let clamped = with_colour_out(false, true, colour_of_a_constant);
        assert_ne!(as_it_was, scrubbed, "the scrub changes the output");
        assert_ne!(scrubbed, both, "the clamp after it too");
        assert_ne!(as_it_was, clamped, "the clamp alone too");
        assert_ne!(scrubbed, clamped);
        let again = with_colour_out(false, false, colour_of_a_constant);
        assert_eq!(as_it_was, again);
    }
}
