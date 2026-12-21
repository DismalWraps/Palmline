//! One instruction: dispatching it to its kind, and what dead or uniform code needs.


use crate::emit::bitcode::{Attr, V};
use crate::gfx10::{Fields, NULL, Operand};
use crate::ir::{EXEC, Inst, Reg, Value};

use super::{GS_ALLOC_REQ, Lower, Stop, Val, Why};
use super::io_layout::unsupported;
use super::lane_analysis::MaskData;
use super::waves::MEETING_MODE;
use super::switches::bvh_fences_enabled;

impl<'a> Lower<'a> {
    pub(super) fn inst(&mut self, b: usize, i: usize, run: usize) -> Result<(), Stop> {
        let inst: &'a Inst = &self.x.p.blocks[b].insts[i];
        let offset = inst.machine.offset;
        self.cur_inst = i;
        let name = inst.name();
        self.cur_site = (b, i);
        self.local_ok = name.starts_with("s_bcnt1_i32_")
            || name.starts_with("s_ff1_i32_")
            || name.starts_with("v_mbcnt_");
        self.mask_ok = match self.mask_data {
            MaskData::Console => true,
            MaskData::Host => {
                name.starts_with("s_bcnt1_i32_")
                    || name.starts_with("s_ff1_i32_")
                    || name.starts_with("v_mbcnt_")
                    || matches!(
                        name,
                        "s_cmp_eq_u32" | "s_cmp_lg_u32" | "s_cmp_eq_u64" | "s_cmp_lg_u64"
                    )
            }
            // Mesh: only "do all lanes hold the first lane's value?" (`uniform_test`), which
            // each host wave answers for itself.
            MaskData::None => self.uniform_test(inst),
        };
        let effect = matches!(inst.fields, Fields::Exp { .. })
            || matches!(inst.fields, Fields::Flat { .. }) && !name.starts_with("global_load_")
            || name.contains("store")
            || name.contains("atomic")
            || name == "s_barrier"
            || matches!(inst.fields, Fields::Ds { .. })
                && !(name.starts_with("ds_read")
                    || name.starts_with("ds_swizzle")
                    || name.contains("permute"));
        // Memory loads behind a branch a stripped form left out: skipped by a wave with no
        // lane left (`gone`), runs of them together. Stores and atomics are held off by
        // their guard; lane shuffles through the LDS instructions touch no memory.
        let load = !self.left.is_empty()
            && !effect
            && match &inst.fields {
                Fields::Smem { .. } | Fields::Buffer { .. } | Fields::Image { .. } => true,
                Fields::Flat { .. } => name.starts_with("global_load_"),
                Fields::Ds { .. } => name.starts_with("ds_read"),
                _ => false,
            };
        let live = if load {
            self.gone(b).map_err(|why| unsupported(offset, why))?.filter(|g| !g.ended).map(|g| g.live)
        } else {
            None
        };
        let mut lds_barrier = self.split_lds
            && matches!(inst.fields, Fields::Ds { .. })
            && !(name.starts_with("ds_swizzle") || name.contains("permute"))
            && self.lds_meet.as_ref().is_none_or(|(all, _)| all[b]);
        if lds_barrier {
            // (not before a read where no write lies since they met, `lds_left_out`)
            let left = self.lds_left.reads.contains(&(b, i));
            self.lds_counts[usize::from(left)] += 1;
            lds_barrier = !left;
        }
        // (`PALMLINE_LDS_WAVE_FENCE=coalesced`: a fence before this read, after this write)
        let fence_before = !lds_barrier && self.lds_fences.before_read.contains(&(b, i));
        let fence_after = self.lds_fences.after_write.contains(&(b, i));
        // `PALMLINE_LDS_WAVE_FENCE` (`crate::emit::lds_wave_fence_for`): a console wave keeps
        // its lanes' LDS accesses in order; a shared-memory fence before each keeps them so
        // on the host (Intel's compiler reorders them otherwise). Not where the program's rule
        // says its LDS needs none (`by_hash::Rule::NoLdsFence`).
        let lds_wave_fence = !self.split_lds
            && self.s.threads.is_some()
            && matches!(inst.fields, Fields::Ds { .. })
            && !(name.starts_with("ds_swizzle") || name.contains("permute"))
            && crate::emit::lds_wave_fence_for(crate::emit::by_hash::current_hash())
            && !crate::emit::by_hash::current_no_lds_fence();
        if live.is_none() || lds_barrier || fence_before || lds_wave_fence {
            self.close_span();
        }
        if lds_barrier {
            // the two host waves of a console wave meet before each LDS access: what the other
            // half wrote is visible, and what it still reads is not overwritten
            self.meets.push(b);
            let mode = self.s.m.i32(MEETING_MODE);
            let void = self.s.t.void;
            self.s.op(self.cur, "barrier", Attr::NoDuplicate, void, 80, &[mode]);
        } else if lds_wave_fence || fence_before {
            let (fence, void) = (self.s.m.i32(8), self.s.t.void);
            self.s.op(self.cur, "barrier", Attr::NoDuplicate, void, 80, &[fence]);
            self.lds_fence_count += 1;
        }
        if let Some(live) = live {
            // AMD BVH structure builder atomic ordering (VIctory-Belobug-AMD 72e748ea /
        // Darner builder_fences): ensures leaf/node writes before an atomic are visible
        // across threadgroups on AMD GPUs. Off by default on NVIDIA.
        if (name.starts_with("buffer_atomic") || name.starts_with("global_atomic"))
            && crate::spill::is_spilled(self.x.native)
            && bvh_fences_enabled()
        {
            self.memory_fence();
        }
        let r = match &inst.fields {
                Fields::Image { .. } if name.starts_with("image_bvh") => {
                    self.spanned(inst, live, |l| l.bvh(inst, b, i)).map_err(|why| unsupported(offset, why))?;
                    return Ok(());
                }
                Fields::Smem { .. } => self.spanned(inst, live, |l| l.smem(inst, (b, i))),
                Fields::Image { .. } => self.spanned(inst, live, |l| l.image(inst, b, i)),
                Fields::Buffer { .. } => self.spanned(inst, live, |l| l.buffer(inst, b, i)),
                Fields::Ds { .. } => {
                    let r = self.spanned(inst, live, |l| l.ds(inst, b, i));
                    if r.is_ok() && fence_after {
                        self.close_span();
                        let (fence, void) = (self.s.m.i32(8), self.s.t.void);
                        self.s.op(self.cur, "barrier", Attr::NoDuplicate, void, 80, &[fence]);
                    }
                    r
                }
                _ => self.spanned(inst, live, |l| l.flat(inst, b, i)),
            };
            if let Err(why) = r {
                for &(_, v) in &inst.writes {
                    self.vals.insert(v, Val::Missing(why));
                    self.floats.remove(&v);
                }
            }
            return Ok(());
        }
        if let Some(s) = crate::emit::sites::Synthetic::of(&inst.machine) {
            return self.synthetic(inst, b, i, s).map_err(|why| unsupported(offset, why));
        }
        // (`PALMLINE_MESH_COUNTS`: the output counts follow the block's first barrier)
        let counts_here = name == "s_barrier"
            && matches!(self.count_request, Some((at, _)) if at == b)
            && self.x.p.blocks[b].insts.iter().position(|i| i.name() == "s_barrier") == Some(i);
        // AMD BVH structure builder atomic ordering (VIctory-Belobug-AMD 72e748ea /
        // Darner builder_fences): ensures leaf/node writes before an atomic are visible
        // across threadgroups on AMD GPUs. Off by default on NVIDIA.
        if (name.starts_with("buffer_atomic") || name.starts_with("global_atomic"))
            && crate::spill::is_spilled(self.x.native)
            && bvh_fences_enabled()
        {
            self.memory_fence();
        }
        let r = match &inst.fields {
            _ if self.made_of.evals.contains(&(b, i)) => self.make(inst, b, i),
            Fields::Sop { .. } => self.sop(inst),
            Fields::Sopp { imm } if name == "s_sendmsg" && *imm & 0xF == GS_ALLOC_REQ => self.mesh_request(inst),
            Fields::Sopp { .. } if name == "s_barrier" && self.no_barrier.contains(&b) => Ok(()),
            Fields::Sopp { .. } if name == "s_barrier" => {
                // Thread-group sync with a shared-memory fence, and a UAV
                // fence when earlier accesses may alias UAVs (the waits before an
                // s_barrier make those writes visible on the console).
                // Every one waits for the group (bit 0). A wait that some
                // thread of the group never reaches is undefined on the
                // host, and NVIDIA's waits for every thread; the console's
                // barrier is the wave's, and a wave that ended is not
                // waited for. With `PALMLINE_GROUP_SYNC=1` one some thread may
                // not reach keeps its fences only (`fence_only_barriers`).
                // (`PALMLINE_INTEL_BARRIER_GROUP`: the group's UAV fence, mode 4, where no UAV
                // write can come before the barrier and nothing passes between groups)
                let group_only = self.writes_uavs
                    && crate::emit::intel_barrier_group()
                    && !self.x.p.blocks.iter().flat_map(|b| &b.insts).any(between_groups)
                    && !uav_written_before(self.x.p, b, i);
                let uav = if group_only { 4 } else { 2 };
                // (none before the first access that may alias a UAV, `uav_regions`)
                let fence_uavs = self.writes_uavs && self.fixed.uav_regions.as_ref().is_none_or(|first| i >= first[b]);
                let mut mode = if fence_uavs { 1 | uav | 8 } else { 1 | 8 };
                // (a barrier without the wait is no meeting of the group)
                if self.fence_only.contains(&b) {
                    mode &= !1;
                } else {
                    self.meets.push(b);
                }
                let mode = self.s.m.i32(mode);
                let void = self.s.t.void;
                self.s
                    .op(self.cur, "barrier", Attr::NoDuplicate, void, 80, &[mode]);
                Ok(())
            }
            Fields::Sopp { .. } => Ok(()),
            Fields::Smem { .. } => self.smem(inst, (b, i)),
            Fields::Valu(_) if name.starts_with("v_interp_") => self.interp(inst, (b, i)),
            Fields::Valu(_) => self.valu(inst, b, i),
            Fields::Vintrp { .. } => self.interp(inst, (b, i)),
            // The ray and node test. A failure is a refusal at once: an
            // instruction without a side effect otherwise only stops the
            // program where its results are needed, and two trace programs
            // came out without their test that way.
            Fields::Image { .. } if name.starts_with("image_bvh") => {
                return self
                    .bvh(inst, b, i)
                    .map_err(|why| unsupported(offset, why));
            }
            Fields::Image { .. } => self.image(inst, b, i),
            Fields::Buffer { .. } => self.buffer(inst, b, i),
            Fields::Exp { .. } => self.export(b, i),
            Fields::Ds { .. } => {
                let r = self.ds(inst, b, i);
                if r.is_ok() && fence_after {
                    let (fence, void) = (self.s.m.i32(8), self.s.t.void);
                    self.s.op(self.cur, "barrier", Attr::NoDuplicate, void, 80, &[fence]);
                    self.lds_fence_count += 1;
                }
                r
            }
            Fields::Flat { .. } if run > 1 => self.float_atomic_batch(b, i, run),
            Fields::Flat { .. } if name.starts_with("global_") => self.flat(inst, b, i),
            Fields::Flat { .. } => Err("flat memory"),
        };
        if counts_here && r.is_ok() {
            // a group barrier of its own, whatever became of the title's (left out, or one of
            // the barriers above): the request in shared memory is seen by every thread
            let (mode, void) = (self.s.m.i32(1 | 8), self.s.t.void);
            self.s.op(self.cur, "barrier", Attr::NoDuplicate, void, 80, &[mode]);
            self.mesh_counts_now();
        }
        match r {
            Ok(()) => Ok(()),
            Err(why) if effect => Err(unsupported(offset, why)),
            Err(why) => {
                for &(_, v) in &inst.writes {
                    self.vals.insert(v, Val::Missing(why));
                    self.floats.remove(&v);
                }
                Ok(())
            }
        }
    }

    /// An instruction that makes a value of scalars ([`scalar_made`]): evaluated in every
    /// lane, whatever EXEC, on the numbers its VGPR operands were made as. The result is the
    /// same in every lane of the console wave (`made`); the register takes it in the lanes in
    /// EXEC, which hold exactly those operands, and keeps its value in the others.
    fn make(&mut self, inst: &'a Inst, b: usize, i: usize) -> Result<(), Why> {
        let guard = self.guard(b, i)?;
        let operands: Vec<u8> = match &inst.fields {
            Fields::Valu(v) => v
                .src
                .iter()
                .filter_map(|op| match *op {
                    Operand::Vector { reg, .. } => Some(reg),
                    _ => None,
                })
                .collect(),
            Fields::Buffer { addr: Operand::Vector { reg, dwords }, offen, idxen, .. } if *offen || *idxen => {
                (*reg..*reg + *dwords).collect()
            }
            Fields::Image { addr, .. } => addr
                .iter()
                .flat_map(|op| match *op {
                    Operand::Vector { reg, dwords } => reg..reg + dwords,
                    _ => 0..0,
                })
                .collect(),
            _ => Vec::new(),
        };
        let mut own = Vec::new();
        for reg in operands {
            if let Some(y) = inst.read(Reg::V(reg))
                && let Some(&m) = self.made.get(&y)
                && !own.iter().any(|o: &(Value, Option<Val>, Option<V>)| o.0 == y)
            {
                own.push((y, self.vals.insert(y, Val::I32(m)), self.floats.remove(&y)));
            }
        }
        self.unguarded = true;
        let r = match &inst.fields {
            Fields::Valu(_) => self.valu(inst, b, i),
            Fields::Image { .. } => self.image(inst, b, i),
            _ => self.buffer(inst, b, i),
        };
        self.unguarded = false;
        for (y, val, float) in own {
            match val {
                Some(val) => self.vals.insert(y, val),
                None => self.vals.remove(&y),
            };
            match float {
                Some(float) => self.floats.insert(y, float),
                None => self.floats.remove(&y),
            };
        }
        r?;
        for &(reg, w) in &inst.writes {
            let Some(&Val::I32(x)) = self.vals.get(&w) else {
                return Err("a value made of scalars without a number");
            };
            self.made.insert(w, x);
            if let Some(g) = guard {
                let o = inst.read(reg);
                let read = o.is_some_and(|o| self.read_phis.contains(&o));
                let old = match o.map(|o| self.i32_of(o)) {
                    Some(Ok(o)) => o,
                    _ => self.s.m.i32(0),
                };
                // (keeping a join does not make it read, as in `write_placed`)
                if let Some(o) = o.filter(|_| !read) {
                    self.read_phis.remove(&o);
                }
                let v = self.s.m.select(self.cur, g, x, old);
                self.vals.insert(w, Val::I32(v));
                self.floats.remove(&w);
            }
        }
        Ok(())
    }

    /// The two host waves of a console wave meet (a group barrier with a shared-memory
    /// fence): LDS writes before are seen by reads after.
    pub(super) fn lds_meeting(&mut self) {
        self.meets.push(self.cur_ir);
        let mode = self.s.m.i32(MEETING_MODE);
        let void = self.s.t.void;
        self.s.op(self.cur, "barrier", Attr::NoDuplicate, void, 80, &[mode]);
    }

    /// UAV device memory fence (`dx.op.barrier` mode `2`): makes prior buffer
    /// writes visible across all thread groups before subsequent accesses.
    fn memory_fence(&mut self) {
        let mode = self.s.m.i32(2);
        let void = self.s.t.void;
        self.s.op(self.cur, "barrier", Attr::NoDuplicate, void, 80, &[mode]);
    }

    /// Whether `v` is a register no program reads as a number: a descriptor dword without
    /// a host value ([`Self::stale`]), a lane mask's dword (outside compute, where a ballot
    /// gives the mask as data), or a join of only such values. Compiled code joins numbers
    /// with numbers: where one of these meets numbers at a join, the register is dead on
    /// that path (a variable set in one arm of a branch, its use behind a flag kept in a
    /// VGPR).
    pub(super) fn dead(&self, v: Value, seen: &mut Vec<Value>) -> bool {
        if self.stale.contains(&v) {
            return true;
        }
        let st = self.x.st;
        if self.mask_data != MaskData::Console
            && (st.masks.contains_key(&v) || st.highs.contains_key(&v))
        {
            return true;
        }
        let Some(&(b, i)) = self.phi_at.get(&v) else {
            return false;
        };
        if seen.contains(&v) {
            return true;
        }
        seen.push(v);
        self.x.p.blocks[b].phis[i]
            .args
            .iter()
            .all(|&a| self.dead(a, seen))
    }

    /// `s_bcnt1_i32_b*` of the lanes that differ from the first lane's value:
    /// `v_readfirstlane_b32 s, v`, `v_cmp_eq_u32 m, s, v`, `s_xor_b* d, m, exec`. The
    /// compiler tests a value for being the same in the whole wave this way, to take a
    /// scalar path; both paths give each lane the same result, so the lanes of a host
    /// wave may ask it of their own first lane, whatever the wave's size.
    fn uniform_test(&self, inst: &Inst) -> bool {
        let p = self.x.p;
        let writer = |v: Value| -> Option<&'a Inst> {
            let b = *self.def_block.get(&v)?;
            p.blocks[b]
                .insts
                .iter()
                .find(|i| i.writes.iter().any(|w| w.1 == v))
        };
        let scalar = |i: &Inst, op: &Operand| match *op {
            Operand::Scalar { code, .. } if code != NULL && code != EXEC => i.read(Reg::S(code)),
            _ => None,
        };
        if !inst.name().starts_with("s_bcnt1_i32_") {
            return false;
        }
        let Fields::Sop { src, .. } = &inst.fields else {
            return false;
        };
        let Some(xor) = src.first().and_then(|o| scalar(inst, o)).and_then(writer) else {
            return false;
        };
        let Fields::Sop { src, .. } = &xor.fields else {
            return false;
        };
        if !matches!(xor.name(), "s_xor_b64" | "s_xor_b32")
            || !src
                .iter()
                .any(|o| matches!(o, Operand::Scalar { code: EXEC, .. }))
        {
            return false;
        }
        let Some(cmp) = src.iter().find_map(|o| scalar(xor, o)).and_then(writer) else {
            return false;
        };
        let Fields::Valu(f) = &cmp.fields else {
            return false;
        };
        if !matches!(cmp.name(), "v_cmp_eq_u32" | "v_cmp_eq_i32") || f.sdwa.is_some() || f.dpp.is_some() {
            return false;
        }
        let lanes = f.src.iter().find_map(|o| match *o {
            Operand::Vector { reg, .. } => cmp.read(Reg::V(reg)),
            _ => None,
        });
        let first = f.src.iter().find_map(|o| scalar(cmp, o)).and_then(writer);
        lanes.is_some()
            && first.is_some_and(|fl| {
                fl.name() == "v_readfirstlane_b32"
                    && matches!(&fl.fields, Fields::Valu(g)
                        if matches!(g.src.first(), Some(&Operand::Vector { reg, .. })
                            if fl.read(Reg::V(reg)) == lanes))
            })
    }

    pub(super) fn is_mask(&self, v: Option<Value>) -> bool {
        v.is_some_and(|v| self.x.st.masks.contains_key(&v))
    }
}

/// Whether `i` writes a UAV (buffer, texture or global memory; atomics too), for
/// `PALMLINE_INTEL_BARRIER_GROUP` ([`uav_written_before`]). From TrustNo1's Darner rel14b; GPL-3.0.
fn writes_uav(i: &Inst) -> bool {
    match i.fields {
        Fields::Image { .. } | Fields::Buffer { .. } => i.name().contains("store") || i.name().contains("atomic"),
        Fields::Flat { .. } => i.name().starts_with("global_") && !i.name().starts_with("global_load_"),
        _ => false,
    }
}

/// Whether `i` is one by which groups of one dispatch can hand each other data: an atomic on a
/// buffer, texture or global memory, or an invalidation or write-back of a cache. A program with
/// one keeps the device's fence at every barrier (`PALMLINE_INTEL_BARRIER_GROUP`).
fn between_groups(i: &Inst) -> bool {
    let name = i.name();
    let atomic = matches!(i.fields, Fields::Image { .. } | Fields::Buffer { .. } | Fields::Flat { .. }) && name.contains("atomic");
    atomic || name.contains("_inv") || name.contains("wbinv") || name.starts_with("s_dcache") || name.contains("_wb")
}

/// Whether a write to a UAV can come before instruction `i` of IR block `b` of `p`: earlier in
/// `b`, or anywhere in a block `b` can be reached from (`b` itself when it is in a loop).
fn uav_written_before(p: &crate::ir::Program, b: usize, i: usize) -> bool {
    if p.blocks[b].insts[..i].iter().any(writes_uav) {
        return true;
    }
    let mut seen = vec![false; p.blocks.len()];
    let mut stack: Vec<usize> = p.blocks[b].preds.clone();
    while let Some(q) = stack.pop() {
        if std::mem::replace(&mut seen[q], true) {
            continue;
        }
        if p.blocks[q].insts.iter().any(writes_uav) {
            return true;
        }
        stack.extend(p.blocks[q].preds.iter().copied());
    }
    false
}
