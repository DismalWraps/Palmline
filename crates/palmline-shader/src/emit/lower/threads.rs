//! Threads, mesh prologues, quads and reads of other lanes.


use crate::emit::bitcode::{Attr, Bin, Cast, V, pred};
use crate::emit::shader::flags;
use crate::gfx10::{Fields, Operand};
use crate::ir::{EXEC, Inst, Reg, Value};
use crate::native::StageIo;

use super::{Lower, Val, Why};
use super::lane_analysis::{KILLS_GO_ON, LIVE_QUADS, all_lane_blocks, quad_blocks};
use super::switches::LANE_PAIRS;
use crate::emit::bitcode::Term;
use super::MeshAllocPlan;
use super::MeshBoolNode;
use super::MeshCone;
use super::MeshExprNode;

impl<'a> Lower<'a> {
    /// Component `c` of the thread id in the group. With console lanes, the
    /// thread is relabelled so that its host lane is its console lane: the
    /// flat id is the wave's first lane's, rounded down to the wave size,
    /// plus the lane index. (A bijection while each host wave holds a
    /// wave-aligned run of flat ids, as the console's waves do.)
    pub(super) fn thread_id(&mut self, c: u8) -> Val {
        if !self.console_lanes && !self.s.flat_group() {
            return self.compute_id("threadIdInGroup.i32", 95, c);
        }
        let [x, y, _] = self.s.threads.expect("compute");
        let e = self.s.entry;
        let i32t = self.s.t.i32;
        if !self.console_lanes {
            // The group is declared as one row (`Shader::host_threads`): the
            // thread's place in the console's group is its flat index's.
            let f = self.s.op(e, "flattenedThreadIdInGroup.i32", Attr::ReadNone, i32t, 96, &[]);
            let (xk, yk, xy) = (self.s.m.i32(x), self.s.m.i32(y), self.s.m.i32(x * y));
            return Val::I32(match c {
                0 => self.s.m.bin(e, Bin::URem, f, xk),
                1 => {
                    let t = self.s.m.bin(e, Bin::UDiv, f, xk);
                    self.s.m.bin(e, Bin::URem, t, yk)
                }
                _ => self.s.m.bin(e, Bin::UDiv, f, xy),
            });
        }
        if self.halves.is_some() {
            let f = self.console_thread();
            self.s.flags |= flags::WAVE_OPS;
            let (xk, yk, xy) = (self.s.m.i32(x), self.s.m.i32(y), self.s.m.i32(x * y));
            return Val::I32(match c {
                0 => self.s.m.bin(e, Bin::URem, f, xk),
                1 => {
                    let t = self.s.m.bin(e, Bin::UDiv, f, xk);
                    self.s.m.bin(e, Bin::URem, t, yk)
                }
                _ => self.s.m.bin(e, Bin::UDiv, f, xy),
            });
        }
        let flat = self.s.op(
            e,
            "flattenedThreadIdInGroup.i32",
            Attr::ReadNone,
            i32t,
            96,
            &[],
        );
        let first = self.s.op(
            e,
            "waveReadLaneFirst.i32",
            Attr::NoUnwind,
            i32t,
            118,
            &[flat],
        );
        let wave = self.s.wave_size.expect("set with console lanes");
        let mask = self.s.m.i32(!(wave - 1));
        let base = self.s.m.bin(e, Bin::And, first, mask);
        let lane = self.lane_index();
        let f = self.s.m.bin(e, Bin::Add, base, lane);
        self.s.flags |= flags::WAVE_OPS;
        let (xk, yk, xy) = (self.s.m.i32(x), self.s.m.i32(y), self.s.m.i32(x * y));
        Val::I32(match c {
            0 => self.s.m.bin(e, Bin::URem, f, xk),
            1 => {
                let t = self.s.m.bin(e, Bin::UDiv, f, xk);
                self.s.m.bin(e, Bin::URem, t, yk)
            }
            _ => self.s.m.bin(e, Bin::UDiv, f, xy),
        })
    }

    /// Validates and clamps declared mesh shader limits (topology, threads,
    /// 32 KiB D3D12 mesh output cap), updating `self.s.mesh` if clamped.
    pub(super) fn mesh_validate_and_clamp(
        &mut self,
        mut mesh: crate::emit::shader::Mesh,
    ) -> Result<crate::emit::shader::Mesh, Why> {
        let threads = self.s.threads.expect("mesh")[0];
        if mesh.topology != 2 {
            return Err("a mesh shader not drawing triangles");
        }
        if threads > 128 || mesh.max_vertices > 256 || mesh.max_primitives > 256 {
            return Err("a mesh shader beyond the host's limits");
        }
        // D3D12 caps the outputs of the declared maxima at 32 KiB. Lane n
        // writes only vertex n and primitive n, so maxima past the lanes are
        // never reached: they come down to the lane count when the outputs
        // do not fit.
        use crate::emit::container::{MESH_OUTPUT_LIMIT, mesh_output_bytes};
        let (outputs, prims) = (&self.s.outputs, &self.s.prims);
        let fits = |m: crate::emit::shader::Mesh| {
            mesh_output_bytes(outputs, prims, m.max_vertices, m.max_primitives) <= MESH_OUTPUT_LIMIT
        };
        if !fits(mesh) {
            mesh.max_vertices = mesh.max_vertices.min(threads);
            mesh.max_primitives = mesh.max_primitives.min(threads);
            // Outputs past the cap even at the lane count are still
            // emitted with the lower maxima and the whole interface; the
            // host links such a program to the pixel program it is drawn
            // with (`crate::emit::mesh_link`, `PALMLINE_MESH_LINK`).
            self.s.mesh = Some(mesh);
        }
        Ok(mesh)
    }

    /// Mesh fallback prologue: used when a mesh shader does not pass all M1
    /// structural verification checks for deferred dynamic `setMeshOutputCounts`
    /// ([`find_mesh_alloc`]). The counts are the declared maxima (clamped by
    /// [`Self::mesh_validate_and_clamp`]) and each lane first culls its primitive (all
    /// indices 0, zero area), so primitives past the program's count are culled and
    /// vertices past it unused. With [`crate::emit::mesh_counts`] the counts and the culled
    /// primitives follow the barrier after the request instead ([`Self::mesh_counts_now`]).
    pub(super) fn mesh_prologue(&mut self, mesh: crate::emit::shader::Mesh) {
        if self.count_request.is_some() {
            return;
        }
        let threads = self.s.threads.expect("mesh")[0];
        let e = self.s.entry;
        let void = self.s.t.void;
        let (v, p) = (
            self.s.m.i32(mesh.max_vertices),
            self.s.m.i32(mesh.max_primitives),
        );
        self.s
            .op(e, "setMeshOutputCounts", Attr::NoUnwind, void, 168, &[v, p]);
        let flat = self.mesh_thread();
        let z = self.s.m.i32(0);
        // Every primitive of the declared count starts culled, also those
        // past the lanes (a count of 256 with 128 lanes): lane n culls
        // primitives n, n + lanes, ... The host draws all it was promised,
        // and one never written has whatever indices its memory held: long
        // triangles over the whole target, each pixel of them shaded.
        let passes = mesh.max_primitives.div_ceil(threads.max(1));
        for pass in 0..passes {
            let index = if pass == 0 {
                flat
            } else {
                let past = self.s.m.i32(pass * threads);
                self.s.m.bin(self.cur, Bin::Add, flat, past)
            };
            let guard = ((pass + 1) * threads > mesh.max_primitives)
                .then(|| self.s.m.cmp(self.cur, pred::IULT, index, p));
            let at = self.begin_guarded(guard);
            self.s.op(
                self.cur,
                "emitIndices",
                Attr::NoUnwind,
                void,
                169,
                &[index, z, z, z],
            );
            self.end_guarded(at, &[]);
        }
    }

    pub(super) fn eval_mesh_expr(
        &mut self,
        cone: &MeshCone,
        id: usize,
        e_vals: &mut [Option<V>],
        b_vals: &mut [Option<V>],
    ) -> Result<V, Why> {
        if let Some(v) = e_vals[id] {
            return Ok(v);
        }
        let c = self.cur;
        let v = match cone.exprs[id] {
            MeshExprNode::Const(k) => self.s.m.i32(k),
            MeshExprNode::Leaf(val) => self.i32_of(val)?,
            MeshExprNode::Packed { inner, shift } => {
                let raw = self.eval_mesh_expr(cone, inner, e_vals, b_vals)?;
                let shifted = if shift == 0 {
                    raw
                } else {
                    let s = self.s.m.i32(shift);
                    self.s.m.bin(c, Bin::LShr, raw, s)
                };
                let mask = self.s.m.i32(0x7FF);
                self.s.m.bin(c, Bin::And, shifted, mask)
            }
            MeshExprNode::Bin(op, a, b) => {
                let va = self.eval_mesh_expr(cone, a, e_vals, b_vals)?;
                let vb = self.eval_mesh_expr(cone, b, e_vals, b_vals)?;
                self.s.m.bin(c, op, va, vb)
            }
            MeshExprNode::Shift(op, a, b) => {
                let va = self.eval_mesh_expr(cone, a, e_vals, b_vals)?;
                let vb = self.eval_mesh_expr(cone, b, e_vals, b_vals)?;
                let k31 = self.s.m.i32(31);
                let sh = self.s.m.bin(c, Bin::And, vb, k31);
                self.s.m.bin(c, op, va, sh)
            }
            MeshExprNode::MinU32(a, b) => {
                let va = self.eval_mesh_expr(cone, a, e_vals, b_vals)?;
                let vb = self.eval_mesh_expr(cone, b, e_vals, b_vals)?;
                let lt = self.s.m.cmp(c, pred::IULT, va, vb);
                self.s.m.select(c, lt, va, vb)
            }
            MeshExprNode::MaxU32(a, b) => {
                let va = self.eval_mesh_expr(cone, a, e_vals, b_vals)?;
                let vb = self.eval_mesh_expr(cone, b, e_vals, b_vals)?;
                let gt = self.s.m.cmp(c, pred::IUGT, va, vb);
                self.s.m.select(c, gt, va, vb)
            }
            MeshExprNode::SBfeU32(a, b) => {
                let va = self.eval_mesh_expr(cone, a, e_vals, b_vals)?;
                let vb = self.eval_mesh_expr(cone, b, e_vals, b_vals)?;
                let (k16, k127) = (self.s.m.i32(16), self.s.m.i32(0x7F));
                let w = self.s.m.bin(c, Bin::LShr, vb, k16);
                let w = self.s.m.bin(c, Bin::And, w, k127);
                self.bfe(va, vb, w, false)
            }
            MeshExprNode::Select(cond, a, b) => {
                let vc = self.eval_mesh_bool(cone, cond, e_vals, b_vals)?;
                let va = self.eval_mesh_expr(cone, a, e_vals, b_vals)?;
                let vb = self.eval_mesh_expr(cone, b, e_vals, b_vals)?;
                self.s.m.select(c, vc, va, vb)
            }
            MeshExprNode::ReadFirstLane(inner) => {
                let vi = self.eval_mesh_expr(cone, inner, e_vals, b_vals)?;
                self.s.flags |= flags::WAVE_OPS;
                self.s
                    .op(c, "waveReadLaneFirst.i32", Attr::NoUnwind, self.s.t.i32, 118, &[vi])
            }
        };
        e_vals[id] = Some(v);
        Ok(v)
    }

    pub(super) fn eval_mesh_bool(
        &mut self,
        cone: &MeshCone,
        id: usize,
        e_vals: &mut [Option<V>],
        b_vals: &mut [Option<V>],
    ) -> Result<V, Why> {
        if let Some(v) = b_vals[id] {
            return Ok(v);
        }
        let c = self.cur;
        let v = match cone.bools[id] {
            MeshBoolNode::Const(k) => self.s.m.bool(k),
            MeshBoolNode::AtomLeaf(atom) => self.atom(atom, c)?,
            MeshBoolNode::BoolLeaf(b) => self.boolean(b, c)?,
            MeshBoolNode::Cmp(p, a, b) => {
                let va = self.eval_mesh_expr(cone, a, e_vals, b_vals)?;
                let vb = self.eval_mesh_expr(cone, b, e_vals, b_vals)?;
                self.s.m.cmp(c, p, va, vb)
            }
            MeshBoolNode::Ite(cond, lo, hi) => {
                let a = self.eval_mesh_bool(cone, cond, e_vals, b_vals)?;
                match (cone.bools[lo], cone.bools[hi]) {
                    (MeshBoolNode::Const(false), MeshBoolNode::Const(true)) => a,
                    (MeshBoolNode::Const(true), MeshBoolNode::Const(false)) => {
                        let t = self.s.m.bool(true);
                        self.s.m.bin(c, Bin::Xor, a, t)
                    }
                    (MeshBoolNode::Const(false), _) => {
                        let h = self.eval_mesh_bool(cone, hi, e_vals, b_vals)?;
                        self.s.m.bin(c, Bin::And, a, h)
                    }
                    (_, MeshBoolNode::Const(true)) => {
                        let l = self.eval_mesh_bool(cone, lo, e_vals, b_vals)?;
                        self.s.m.bin(c, Bin::Or, a, l)
                    }
                    (_, MeshBoolNode::Const(false)) => {
                        let l = self.eval_mesh_bool(cone, lo, e_vals, b_vals)?;
                        let t = self.s.m.bool(true);
                        let na = self.s.m.bin(c, Bin::Xor, a, t);
                        self.s.m.bin(c, Bin::And, na, l)
                    }
                    (MeshBoolNode::Const(true), _) => {
                        let h = self.eval_mesh_bool(cone, hi, e_vals, b_vals)?;
                        let t = self.s.m.bool(true);
                        let na = self.s.m.bin(c, Bin::Xor, a, t);
                        self.s.m.bin(c, Bin::Or, na, h)
                    }
                    _ => {
                        let l = self.eval_mesh_bool(cone, lo, e_vals, b_vals)?;
                        let h = self.eval_mesh_bool(cone, hi, e_vals, b_vals)?;
                        self.s.m.select(c, a, h, l)
                    }
                }
            }
        };
        b_vals[id] = Some(v);
        Ok(v)
    }

    /// M1 + P4-1: emits hoisted deferred dynamic `setMeshOutputCounts(out_v, out_p)`
    /// from the verified pure count cone at the earliest legal `all_lanes` site,
    /// broadcasting thread 0's counts through 8 bytes of LDS if needed, optionally
    /// early-returning empty meshlets (`if (out_v == 0) return;`) when no external
    /// side effects exist, followed by guarded Phase-A `emitIndices` initialization
    /// (`index < out_p`) unless Phase-B coverage was statically proven.
    pub(super) fn emit_mesh_alloc(&mut self, plan: &MeshAllocPlan) -> Result<(), Why> {
        let mesh = self.s.mesh.expect("mesh");
        let threads = self.s.threads.expect("mesh")[0];
        let mut e_vals = vec![None; plan.cone.exprs.len()];
        let mut b_vals = vec![None; plan.cone.bools.len()];
        let actual_v = self.eval_mesh_expr(&plan.cone, plan.cone.verts, &mut e_vals, &mut b_vals)?;
        let actual_p = self.eval_mesh_expr(&plan.cone, plan.cone.prims, &mut e_vals, &mut b_vals)?;
        let c = self.cur;
        let i32t = self.s.t.i32;
        let void = self.s.t.void;
        let zero = self.s.m.i32(0);
        let max_v = self.s.m.i32(mesh.max_vertices);
        let max_p = self.s.m.i32(mesh.max_primitives);
        // Normalize empty / OOB meshlets so `(0, p > 0)` / `(v > 0, 0)` is never emitted.
        let v_zero = self.s.m.cmp(c, pred::EQ, actual_v, zero);
        let p_zero = self.s.m.cmp(c, pred::EQ, actual_p, zero);
        let mut empty = self.s.m.bin(c, Bin::Or, v_zero, p_zero);
        if let Some(oob_id) = plan.cone.oob {
            let oob_v = self.eval_mesh_bool(&plan.cone, oob_id, &mut e_vals, &mut b_vals)?;
            empty = self.s.m.bin(c, Bin::Or, empty, oob_v);
        }
        let clamped_v = self
            .s
            .op(c, "binary.i32", Attr::ReadNone, i32t, 40, &[actual_v, max_v]);
        let clamped_p = self
            .s
            .op(c, "binary.i32", Attr::ReadNone, i32t, 40, &[actual_p, max_p]);
        let out_v = self.s.m.select(c, empty, zero, clamped_v);
        let out_p = self.s.m.select(c, empty, zero, clamped_p);
        let (out_v, out_p) = if let Some(slot) = plan.lds_slot {
            let flat = self.mesh_thread();
            let is0 = self.s.m.cmp(self.cur, pred::EQ, flat, zero);
            let lds = self.s.lds();
            let k0 = self.s.m.i32(slot);
            let k1 = self.s.m.i32(slot + 1);
            let at = self.begin_guarded(Some(is0));
            let p0 = self.s.m.element(self.cur, lds, k0);
            self.s.m.store(self.cur, p0, out_v);
            let p1 = self.s.m.element(self.cur, lds, k1);
            self.s.m.store(self.cur, p1, out_p);
            self.end_guarded(at, &[]);
            let c2 = self.cur;
            self.group_sync(c2);
            let p0 = self.s.m.element(c2, lds, k0);
            let lv = self.s.m.load(c2, p0);
            let p1 = self.s.m.element(c2, lds, k1);
            let lp = self.s.m.load(c2, p1);
            (lv, lp)
        } else {
            (out_v, out_p)
        };
        let c_emit = self.cur;
        self.s
            .op(c_emit, "setMeshOutputCounts", Attr::NoUnwind, void, 168, &[out_v, out_p]);
        self.mesh_counts = Some((out_v, out_p));
        if plan.early_return_empty {
            // `out_v` is threadgroup-uniform (either uniform across group or broadcast
            // post-barrier via `lds_slot`), so all threads take `ret void` together.
            let is_empty = self.s.m.cmp(c_emit, pred::EQ, out_v, zero);
            let empty_ret = self.s.m.new_block();
            let cont = self.s.m.new_block();
            self.s.m.terminate(c_emit, Term::CondBr(is_empty, empty_ret, cont));
            self.s.m.terminate(empty_ret, Term::Ret);
            self.cur = cont;
        }
        if !plan.skip_prim_init {
            // Phase A (100% safe against conditional / wave-skipped `exp prim`):
            // initialize only the dynamically allocated primitives `0..out_p`.
            let flat = self.mesh_thread();
            let passes = mesh.max_primitives.div_ceil(threads.max(1));
            for pass in 0..passes {
                let index = if pass == 0 {
                    flat
                } else {
                    let past = self.s.m.i32(pass * threads);
                    self.s.m.bin(self.cur, Bin::Add, flat, past)
                };
                let in_bounds = self.s.m.cmp(self.cur, pred::IULT, index, out_p);
                let at = self.begin_guarded(Some(in_bounds));
                self.s.op(
                    self.cur,
                    "emitIndices",
                    Attr::NoUnwind,
                    void,
                    169,
                    &[index, zero, zero, zero],
                );
                self.end_guarded(at, &[]);
            }
        }
        Ok(())
    }

    /// Mesh with [`crate::emit::mesh_counts`]: the requesting thread keeps its request (m0:
    /// vertices in bits 0-11, primitives from bit 12) in shared memory and, as yet, no export
    /// of its own path.
    pub(super) fn mesh_request(&mut self, inst: &Inst) -> Result<(), Why> {
        let Some((_, base)) = self.count_request else {
            return Ok(());
        };
        let m0 = self.i32_of(inst.read(Reg::S(crate::ir::M0)).ok_or("M0")?)?;
        let lds = self.s.lds();
        let c = self.cur;
        let (at, flag, z) = (self.s.m.i32(base), self.s.m.i32(base + 1), self.s.m.i32(0));
        let at = self.s.m.element(c, lds, at);
        self.s.m.store(c, at, m0);
        let flag = self.s.m.element(c, lds, flag);
        self.s.m.store(c, flag, z);
        Ok(())
    }

    /// Mesh with [`crate::emit::mesh_counts`], after the group barrier past the request: the
    /// requested counts (within the declared maxima), and where the request's own path exported
    /// a primitive, every primitive of them culled first (that path's culled primitive, left out
    /// there). From Darner b7e8f43; GPL-3.0.
    pub(super) fn mesh_counts_now(&mut self) {
        let (Some((_, base)), Some(mesh)) = (self.count_request, self.s.mesh) else {
            return;
        };
        let threads = self.s.threads.expect("mesh")[0];
        let lds = self.s.lds();
        let c = self.cur;
        let at = self.s.m.i32(base);
        let at = self.s.m.element(c, lds, at);
        let word = self.s.m.load(c, at);
        let (mask, twelve) = (self.s.m.i32(0xFFF), self.s.m.i32(12));
        let v = self.s.m.bin(c, Bin::And, word, mask);
        let p = self.s.m.bin(c, Bin::LShr, word, twelve);
        let p = self.s.m.bin(c, Bin::And, p, mask);
        let mut within = |x: V, max: u32| {
            let max = self.s.m.i32(max);
            let below = self.s.m.cmp(c, pred::IULT, x, max);
            self.s.m.select(c, below, x, max)
        };
        let (v, p) = (within(v, mesh.max_vertices), within(p, mesh.max_primitives));
        let void = self.s.t.void;
        self.s.op(c, "setMeshOutputCounts", Attr::NoUnwind, void, 168, &[v, p]);
        #[cfg(test)]
        super::TEST_MESH_COUNTS_SET.set(super::TEST_MESH_COUNTS_SET.get() + 1);
        let flag = self.s.m.i32(base + 1);
        let flag = self.s.m.element(c, lds, flag);
        let flag = self.s.m.load(c, flag);
        let z = self.s.m.i32(0);
        let exported = self.s.m.cmp(c, pred::NE, flag, z);
        let flat = self.mesh_thread();
        for pass in 0..mesh.max_primitives.div_ceil(threads.max(1)) {
            let c = self.cur;
            let index = if pass == 0 {
                flat
            } else {
                let past = self.s.m.i32(pass * threads);
                self.s.m.bin(c, Bin::Add, flat, past)
            };
            let inside = self.s.m.cmp(c, pred::IULT, index, p);
            let guard = self.s.m.bin(c, Bin::And, exported, inside);
            let at = self.begin_guarded(Some(guard));
            self.s.op(self.cur, "emitIndices", Attr::NoUnwind, void, 169, &[index, z, z, z]);
            self.end_guarded(at, &[]);
        }
    }

    /// Mesh: the thread's index in the group, which is its vertex and
    /// primitive index.
    pub(super) fn mesh_thread(&mut self) -> V {
        if let Some(f) = self.flat {
            return f;
        }
        let e = self.s.entry;
        let f = self.s.op(
            e,
            "flattenedThreadIdInGroup.i32",
            Attr::ReadNone,
            self.s.t.i32,
            96,
            &[],
        );
        self.flat = Some(f);
        f
    }

    /// The console wave size.
    pub(super) fn wave(&self) -> u32 {
        if self.x.native.wave64 { 64 } else { 32 }
    }

    pub(super) fn lane_index(&mut self) -> V {
        if self.s.mesh.is_some() {
            // The console's lane: mesh code reads no other lanes, so host
            // waves need not match the console's.
            let f = self.mesh_thread();
            let m = self.s.m.i32(self.wave() - 1);
            return self.s.m.bin(self.s.entry, Bin::And, f, m);
        }
        self.s.op(
            self.cur,
            "waveGetLaneIndex",
            Attr::ReadOnly,
            self.s.t.i32,
            111,
            &[],
        )
    }

    /// `x` of lane `src` (in this lane's quad) through quad reads, whose
    /// lane must be a constant.
    pub(super) fn quad_pick(&mut self, x: V, src: V) -> V {
        self.s.flags |= flags::WAVE_OPS;
        let c = self.cur;
        let three = self.s.m.i32(3);
        let q = self.s.m.bin(c, Bin::And, src, three);
        let mut r = x;
        for n in 0..4 {
            let kn = self.s.m.i32(n);
            let read = self.s.op(
                c,
                "quadReadLaneAt.i32",
                Attr::NoUnwind,
                self.s.t.i32,
                122,
                &[x, kn],
            );
            let is = self.s.m.cmp(c, pred::EQ, q, kn);
            r = self.s.m.select(c, is, read, r);
        }
        r
    }

    /// A pixel program's read of `x` across its quad: the lane at quad position `p` takes `x`
    /// of quad position `pick[p]`, the same pattern in every quad. On the console a cross-lane
    /// read takes its source lane's value whether or not that lane is a helper lane; the
    /// host's quad operations read helper lanes as any other, where a wave read of a helper
    /// lane (`WaveReadLaneAt`) has no defined value. A pattern that is one lane for the
    /// whole quad is a quad read of that lane; one that is a fixed exchange (across x,
    /// across y, the diagonal) is that quad operation; any other takes, by this lane's
    /// position, its own value or that of one such exchange.
    pub(super) fn quad_read(&mut self, x: V, pick: [u32; 4]) -> V {
        self.s.flags |= flags::WAVE_OPS;
        let c = self.cur;
        let i32t = self.s.t.i32;
        if pick.iter().all(|&q| q == pick[0]) {
            let k = self.s.m.i32(pick[0]);
            return self.s.op(c, "quadReadLaneAt.i32", Attr::NoUnwind, i32t, 122, &[x, k]);
        }
        // the exchange each position reads through: 0 its own lane, 1 across x, 2 across y,
        // 3 the diagonal
        let by: [u32; 4] = std::array::from_fn(|p| pick[p] ^ p as u32);
        let mut across = [None; 4];
        across[0] = Some(x);
        for &d in &by {
            if across[d as usize].is_none() {
                let op = self.s.m.i8(d as u8 - 1);
                across[d as usize] = Some(self.s.op(c, "quadOp.i32", Attr::NoUnwind, i32t, 123, &[x, op]));
            }
        }
        let read = |d: u32| across[d as usize].expect("made above");
        if by.iter().all(|&d| d == by[0]) {
            return read(by[0]);
        }
        let pos = self.quad_position();
        let mut r = read(by[0]);
        for p in 1..4u32 {
            if by[p as usize] != by[0] {
                let kp = self.s.m.i32(p);
                let is = self.s.m.cmp(c, pred::EQ, pos, kp);
                r = self.s.m.select(c, is, read(by[p as usize]), r);
            }
        }
        r
    }

    /// `x`, the value of the VGPR value `v`, in lanes 0, 1 and 2 of this lane's quad (lanes
    /// 4k..4k+3: a program with such samples keeps the console's lanes, [`implicit_derivatives`]),
    /// for a compute program's sample with derivatives.
    ///
    /// The console's sampler takes them from the registers of the quad's lanes, those outside
    /// EXEC there included, which hold what they last wrote; a host lane that is not at the
    /// read has no value to give. So the lanes are read where every lane of the host wave is:
    /// here if every lane runs this block, else where `v` was made if every lane runs that
    /// block (a lane outside EXEC here holds `v` from there, as on the console, unless what it
    /// ran since wrote that register).
    /// shortcut: where neither holds they are read here, a lane that is not here as the host
    /// gives it.
    pub(super) fn quad_lanes(&mut self, v: Value, x: V) -> [V; 3] {
        self.s.flags |= flags::WAVE_OPS;
        let every = self.quad_every.get_or_insert_with(|| all_lane_blocks(self.x.st)).clone();
        let runs = |b: usize| every.as_ref().is_some_and(|e| e.get(b).copied().unwrap_or(false));
        let mut at = if runs(self.cur_ir) {
            self.cur
        } else {
            match self.def_block.get(&v) {
                // (a program input: there on entry)
                None => self.s.entry,
                Some(&d) if runs(d) => self.tail[d].unwrap_or(self.cur),
                Some(_) => self.cur,
            }
        };
        let i32t = self.s.t.i32;
        // read earlier: the value as made there (`x` may be made here of it)
        let x = if at == self.cur {
            x
        } else {
            match self.vals.get(&v) {
                Some(&Val::I32(y)) => y,
                Some(&Val::Bit(b)) => self.s.m.cast(at, Cast::ZExt, b, i32t),
                _ => {
                    at = self.cur;
                    x
                }
            }
        };
        let lane = self.s.op(at, "waveGetLaneIndex", Attr::ReadOnly, i32t, 111, &[]);
        let not3 = self.s.m.i32(!3);
        let first = self.s.m.bin(at, Bin::And, lane, not3);
        let mut r = [x; 3];
        for (k, slot) in r.iter_mut().enumerate() {
            let src = if k == 0 {
                first
            } else {
                let kk = self.s.m.i32(k as u32);
                self.s.m.bin(at, Bin::Or, first, kk)
            };
            *slot = self.s.op(at, "waveReadLaneAt.i32", Attr::NoUnwind, i32t, 117, &[x, src]);
        }
        r
    }

    /// This pixel lane's position in its quad (0 top left, 1 top right, 2 bottom left, 3
    /// bottom right): the quad lane whose lane index is this lane's, asked at the program's
    /// entry, where every lane of the quad is.
    fn quad_position(&mut self) -> V {
        if let Some(p) = self.quad_pos {
            return p;
        }
        let e = self.s.entry;
        let i32t = self.s.t.i32;
        let lane = self.s.op(e, "waveGetLaneIndex", Attr::ReadOnly, i32t, 111, &[]);
        let mut pos = self.s.m.i32(0);
        for n in 1..4 {
            let kn = self.s.m.i32(n);
            let theirs = self.s.op(e, "quadReadLaneAt.i32", Attr::NoUnwind, i32t, 122, &[lane, kn]);
            let is = self.s.m.cmp(e, pred::EQ, theirs, lane);
            pos = self.s.m.select(e, is, kn, pos);
        }
        self.quad_pos = Some(pos);
        pos
    }

    /// [`Atom::QuadLive`] of the live mask `v`: whether some lane of this lane's quad is
    /// live, the lane's condition for going on past the kill that wrote `v`.
    ///
    /// Taken at the kill's branch, in the block that writes `v`, where the lanes of a quad
    /// are there together ([`quad_blocks`]): this lane's live bit, asked of the four lanes
    /// of the quad. A host helper lane counts as not live (the console's live mask starts
    /// as EXEC before whole-quad mode, without its helpers). The lanes of a quad with a
    /// live lane go on, as in the console's whole-quad mode; those of the other quads leave
    /// there, as they are out of the console's EXEC from there on.
    ///
    /// Everywhere else it is true: a lane past the kill's branch has gone on there, so it
    /// holds, and other lanes do not ask (it stands in what the lanes past it know). Where
    /// a quad's lanes may be apart at the kill (in a per-lane branch), a lane cannot ask
    /// the others: there every lane goes on, the killed ones until the export, which
    /// discards them (approximate: the lanes of a quad without a live lane run on where the
    /// console's are out of EXEC).
    pub(super) fn quad_live(&mut self, v: Value) -> Result<V, Why> {
        if let Some(&q) = self.quad_live.get(&v) {
            return Ok(q);
        }
        let t = self.s.m.bool(true);
        let at = self.def_block.get(&v).copied();
        if !self.s.pixel || at != Some(self.cur_ir) {
            return Ok(t);
        }
        if KILLS_GO_ON.get() {
            // ([`super::with_kills_going_on`]: no lane asks its quad)
            if self.quad_live_on.insert(v) {
                LIVE_QUADS.with(|n| n.set([n.get()[0], n.get()[1] + 1]));
            }
            return Ok(t);
        }
        let whole = self.quad_whole.get_or_insert_with(|| quad_blocks(self.x.st));
        let live = self.x.st.masks.get(&v).copied();
        let (true, Some(live)) = (whole.as_ref().is_some_and(|w| w[self.cur_ir]), live) else {
            if self.quad_live_on.insert(v) {
                LIVE_QUADS.with(|n| n.set([n.get()[0], n.get()[1] + 1]));
            }
            return Ok(t);
        };
        let c = self.cur;
        let own = self.boolean(live, c)?;
        self.s.flags |= flags::WAVE_OPS;
        let helper = self.s.op(c, "isHelperLane.i1", Attr::ReadOnly, self.s.t.i1, 221, &[]);
        let not_helper = self.s.m.bin(c, Bin::Xor, helper, t);
        let own = self.s.m.bin(c, Bin::And, own, not_helper);
        let own = self.s.m.cast(c, Cast::ZExt, own, self.s.t.i32);
        let op_x = self.s.m.i8(0);
        let rx = self.s.op(c, "quadOp.i32", Attr::NoUnwind, self.s.t.i32, 123, &[own, op_x]);
        let xy = self.s.m.bin(c, Bin::Or, own, rx);
        let op_y = self.s.m.i8(1);
        let ry = self.s.op(c, "quadOp.i32", Attr::NoUnwind, self.s.t.i32, 123, &[xy, op_y]);
        let any = self.s.m.bin(c, Bin::Or, xy, ry);
        let z = self.s.m.i32(0);
        let q = self.s.m.cmp(c, pred::NE, any, z);
        LIVE_QUADS.with(|n| n.set([n.get()[0] + 1, n.get()[1]]));
        self.quad_live.insert(v, q);
        Ok(q)
    }

    /// [from palmline/main 9d5ce7a8] `v_readfirstlane_b32`'s result `first` of `own` in a pixel
    /// shader: a helper lane takes its own value instead.
    ///
    /// On the console, whole-quad mode puts helper lanes in EXEC, so a waterfall loop (read the
    /// first lane's value, run the lanes with that value, take them out of EXEC) serves helper
    /// lanes too. On the host, wave operations leave helper lanes out: once only helper lanes
    /// are left in such a loop, `WaveReadLaneFirst` reads no lane, no lane matches, and the loop
    /// runs to [`LOOP_LIMIT`] in every such lane: draws of 0.3 to 1.3 s each, then DEVICE_HUNG.
    /// With its own value a helper lane matches in the first pass and leaves; what a helper lane
    /// computes only feeds derivatives, and its stores are dropped.
    pub(super) fn helper_reads_own(&mut self, own: V, first: V) -> V {
        if !self.s.pixel {
            return first;
        }
        let c = self.cur;
        let helper = self.s.op(c, "isHelperLane.i1", Attr::ReadOnly, self.s.t.i1, 221, &[]);
        self.s.m.select(c, helper, own, first)
    }

    /// `x` in the first lane of this host wave where `guard` holds, whether it has such a
    /// lane, and (when `guard` is `Some`) the low 32-bit ballot dword of `guard` in this
    /// host wave: the console reads the first lane of EXEC, and a lane that got here with
    /// EXEC clear (a guard, not a branch) is not one. With none, `x` of the wave's first
    /// lane here.
    pub(super) fn first_lane(&mut self, x: V, guard: Option<V>) -> (V, V, Option<V>) {
        let c = self.cur;
        let i32t = self.s.t.i32;
        self.s.flags |= flags::WAVE_OPS;
        let first = self.s.op(c, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[x]);
        let Some(g) = guard else {
            return (first, self.s.m.bool(true), None);
        };
        let four = self.s.m.named_struct("dx.types.fouri32", vec![i32t; 4]);
        let r = self.s.op(c, "waveActiveBallot", Attr::NoUnwind, four, 116, &[g]);
        let (lo, hi) = (self.s.m.extract(c, r, 0), self.s.m.extract(c, r, 1));
        let (z, k32) = (self.s.m.i32(0), self.s.m.i32(32));
        // FirstbitLo (dx.op 32): the lowest set bit
        let flo = self.s.op(c, "unaryBits.i32", Attr::ReadNone, i32t, 32, &[lo]);
        let fhi = self.s.op(c, "unaryBits.i32", Attr::ReadNone, i32t, 32, &[hi]);
        let fhi = self.s.m.bin(c, Bin::Add, fhi, k32);
        let in_lo = self.s.m.cmp(c, pred::NE, lo, z);
        let in_hi = self.s.m.cmp(c, pred::NE, hi, z);
        let any = self.s.m.bin(c, Bin::Or, in_lo, in_hi);
        let lane = self.s.m.select(c, in_lo, flo, fhi);
        // no lane in EXEC: read this lane (one that is here); the read is not used
        // (lane pairs: lane 0, which is here as every lane is, so that the lane read is one
        // value for the wave)
        let me = if LANE_PAIRS.get() { z } else { self.s.op(c, "waveGetLaneIndex", Attr::ReadOnly, i32t, 111, &[]) };
        let lane = self.s.m.select(c, any, lane, me);
        let at = self.read_lane(x, lane);
        (self.s.m.select(c, any, at, first), any, Some(lo))
    }

    /// `first_lane` for a 32-lane host wave when this half's 32-bit ballot dword is
    /// already cached in `self.wave64_ballots` (skips emitting another `waveActiveBallot`).
    pub(super) fn first_lane_from_half_ballot(&mut self, x: V, half_ballot: V) -> V {
        let c = self.cur;
        let i32t = self.s.t.i32;
        self.s.flags |= flags::WAVE_OPS;
        let first = self.s.op(c, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[x]);
        let z = self.s.m.i32(0);
        let flo = self.s.op(c, "unaryBits.i32", Attr::ReadNone, i32t, 32, &[half_ballot]);
        let any = self.s.m.cmp(c, pred::NE, half_ballot, z);
        let me = if LANE_PAIRS.get() {
            z
        } else {
            self.s.op(c, "waveGetLaneIndex", Attr::ReadOnly, i32t, 111, &[])
        };
        let lane = self.s.m.select(c, any, flo, me);
        let at = self.read_lane(x, lane);
        self.s.m.select(c, any, at, first)
    }

    pub(super) fn read_lane(&mut self, x: V, lane: V) -> V {
        self.s.op(
            self.cur,
            "waveReadLaneAt.i32",
            Attr::NoUnwind,
            self.s.t.i32,
            117,
            &[x, lane],
        )
    }

    /// `by_hash::BATCHED_LANE_READS`: the lane read `inst` (`x` of console lane `lane`) of a console
    /// wave run as two host waves, in a block every lane runs. As one read alone: the lane
    /// that holds the value stores it to LDS, the group meets, every lane loads it, and the
    /// group meets again before the dword is written anew. The reads that follow it in the
    /// block, of the same lane and of values that already stand (SSA: the same then as where
    /// the read is), are fetched with it, each through a dword of its own, between the same
    /// two barriers; they take their value from here when their turn comes.
    pub(in crate::emit) fn lane_reads(&mut self, inst: &Inst, x: V, lane: V) -> V {
        let b = self.cur_ir;
        if let Some(&r) = self.lane_batch.get(&(b, inst.machine.offset)) {
            return r;
        }
        let (first, per) = self.batch_slots.expect("checked by the caller");
        let insts = &self.x.p.blocks[b].insts;
        let at = insts.iter().position(|q| std::ptr::eq(q, inst)).unwrap_or(insts.len());
        let mut batch: Vec<(usize, V)> = vec![(inst.machine.offset, x)];
        let src0 = self.src0.take();
        for (j, q) in insts.iter().enumerate().skip(at + 1) {
            if batch.len() as u32 == per {
                break;
            }
            let in_section = self.sections.get(&b).is_some_and(|m| m.iter().any(|(&s, sec)| j >= s && j <= sec.end));
            if q.name() != "v_readlane_b32" || in_section {
                continue;
            }
            // (a value written between here and the read does not stand yet)
            if let (Ok(xq), Ok(lq)) = (self.src(q, 0), self.src(q, 1))
                && lq == lane
            {
                batch.push((q.machine.offset, xq));
            }
        }
        self.src0 = src0;
        // this console wave's dwords
        let e = self.s.entry;
        let thread = self.console_thread();
        let six = self.s.m.i32(6);
        let wave = self.s.m.bin(e, Bin::LShr, thread, six);
        let n = self.s.m.i32(per);
        let skip = self.s.m.bin(e, Bin::Mul, wave, n);
        let k0 = self.s.m.i32(first);
        let base = self.s.m.bin(e, Bin::Add, k0, skip);
        let cl = self.console_lane();
        let is = self.s.m.cmp(self.cur, pred::EQ, cl, lane);
        let lds = self.s.lds();
        let guarded = self.begin_guarded(Some(is));
        for (k, &(_, v)) in batch.iter().enumerate() {
            let kk = self.s.m.i32(k as u32);
            let index = self.s.m.bin(self.cur, Bin::Add, base, kk);
            let ptr = self.s.m.element(self.cur, lds, index);
            self.s.m.store(self.cur, ptr, v);
        }
        self.end_guarded(guarded, &[]);
        let c = self.cur;
        self.group_sync(c);
        let mut mine = x;
        for (k, &(offset, _)) in batch.iter().enumerate() {
            let kk = self.s.m.i32(k as u32);
            let index = self.s.m.bin(c, Bin::Add, base, kk);
            let ptr = self.s.m.element(c, lds, index);
            let r = self.s.m.load(c, ptr);
            self.lane_batch.insert((b, offset), r);
            if k == 0 {
                mine = r;
            }
        }
        // the dwords are written again only after every thread read them
        self.group_sync(c);
        mine
    }

    /// The float value of a register value.
    pub(super) fn float_of(&mut self, v: Value) -> Result<V, Why> {
        if let Some(&f) = self.floats.get(&v) {
            return Ok(f);
        }
        let x = self.i32_of(v)?;
        Ok(self.as_float(x))
    }

    /// The values of VGPRs `reg..reg + n` as `inst` reads them.
    pub(super) fn vgprs(&mut self, inst: &Inst, op: &Operand, n: u8) -> Result<Vec<V>, Why> {
        let Operand::Vector { reg, .. } = *op else {
            return Err("a vector operand");
        };
        (0..n)
            .map(|k| {
                let v = inst.read(Reg::V(reg + k)).ok_or("an unread operand")?;
                self.i32_of(v)
            })
            .collect()
    }

    /// Port of Darner `first_thread_init` (`water_shading:CS_TransmissionVolumetrics_Tiled`,
    /// Issue #24): ensures thread (0,0) of a compute group always initializes constant LDS
    /// setup writes even when its own pixel left early (e.g. next to boat hulls / horizon),
    /// preventing uninitialized PC shared memory from creating dark mosaic slabs on water.
    pub(super) fn first_thread_init(
        &mut self,
        b: usize,
        i: usize,
        addr: Option<&Operand>,
        data: &[Operand],
        elements: &[(u32, u32)],
    ) -> Option<(V, Vec<(u32, u32)>)> {
        let StageIo::Cs(cs) = self.x.native.io else { return None };
        let p = self.x.p;
        let insts = &p.blocks[b].insts;
        let j = (0..i).rev().find(|&j| insts[j].write(Reg::S(EXEC)).is_some())?;
        let Fields::Valu(cmp) = &insts[j].fields else { return None };
        if insts[j].name() != "v_cmpx_eq_u32" {
            return None;
        }
        let place = match cmp.src.as_slice() {
            [Operand::Const(128), Operand::Vector { reg, .. }] | [Operand::Vector { reg, .. }, Operand::Const(128)] => {
                insts[j].read(Reg::V(*reg))?
            }
            _ => return None,
        };
        let input = |v: Value| {
            p.inputs.iter().find(|i| i.1 == v).and_then(|i| match i.0 {
                Reg::V(c @ 0..=2) => u8::try_from(c).ok(),
                _ => None,
            })
        };
        let mut parts: Vec<u8> = Vec::new();
        let mut open = vec![place];
        while let Some(v) = open.pop() {
            if let Some(c) = input(v) {
                parts.push(c);
                continue;
            }
            let made = p.blocks.iter().flat_map(|blk| &blk.insts).find(|k| k.writes.iter().any(|w| w.1 == v))?;
            let Fields::Valu(or) = &made.fields else { return None };
            if made.name() != "v_or_b32" || or.sdwa.is_some() || or.dpp.is_some() {
                return None;
            }
            for op in &or.src {
                let Operand::Vector { reg, .. } = op else { return None };
                open.push(made.read(Reg::V(*reg))?);
            }
            if parts.len() + open.len() > 3 {
                return None;
            }
        }
        if (0..3u8).any(|c| cs.threads[usize::from(c)] > 1 && !parts.contains(&c)) {
            return None;
        }
        let constant = |op: &Operand| -> Option<u32> {
            let Operand::Vector { reg, .. } = *op else { return None };
            let k = (j + 1..i).rev().find(|&k| insts[k].write(Reg::V(reg)).is_some())?;
            let Fields::Valu(mov) = &insts[k].fields else { return None };
            if insts[k].name() != "v_mov_b32" || mov.sdwa.is_some() || mov.dpp.is_some() {
                return None;
            }
            match mov.src.as_slice() {
                [Operand::Const(c)] => crate::resource::inline(*c),
                [Operand::Literal(x)] => Some(*x),
                _ => None,
            }
        };
        let at = constant(addr?)?;
        let mut out = Vec::new();
        for (e, &(off, w)) in elements.iter().enumerate() {
            if w != 1 {
                return None;
            }
            let bytes = at.checked_add(off)?;
            if bytes % 4 != 0 || bytes / 4 >= cs.lds_bytes() / 4 {
                return None;
            }
            out.push((bytes, constant(data.get(e)?)?));
        }
        let flat = if self.console_lanes {
            self.s.flags |= flags::WAVE_OPS;
            self.console_thread()
        } else {
            let (e, i32t) = (self.s.entry, self.s.t.i32);
            self.s.op(e, "flattenedThreadIdInGroup.i32", Attr::ReadNone, i32t, 96, &[])
        };
        let (c, zero) = (self.cur, self.s.m.i32(0));
        Some((self.s.m.cmp(c, pred::EQ, flat, zero), out))
    }
}
