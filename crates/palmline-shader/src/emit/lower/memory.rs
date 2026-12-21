//! Reads and writes of memory by address (global, flat, scalar) and the masks of dwords.


use crate::emit::bitcode::{Attr, Bin, Cast, Term, V, pred};
use crate::emit::shader::flags;
use crate::gfx10::{Fields, NULL, Operand};
use crate::ir::{Inst, Reg, Value};
use crate::native::RootType;

use super::{Lower, Why};
use super::lane_analysis::{LANE_MASK, MASK_ELSEWHERE, need};
use crate::native::HwStage;
use crate::resource::MEMORY;
use super::switches::bvh_fences_enabled;

impl<'a> Lower<'a> {
    /// Title memory at the 40-bit address `lo`, `hi` (`shader.rs`
    /// `SLOT_MEMORY`): the handle of the raw view of the host copy holding
    /// it and the byte in that view. A page without a copy reads zeros
    /// (and drops writes) through the null view at the first slot, and its
    /// number is left for the host, for lanes that run (`guard`). Ends in a
    /// block of its own (`self.cur`), after the note.
    pub(super) fn memory(&mut self, lo: V, hi: V, guard: Option<V>) -> (V, V) {
        use crate::emit::shader::{MEMORY_FAULTS, MEMORY_PAGES, SLOT_FAULTS, SLOT_MEMORY, USER_MEMORY_BASE};
        let c = self.cur;
        let i32t = self.s.t.i32;
        let k = |l: &mut Self, v: u32| l.s.m.i32(v);
        let (k16, k8) = (k(self, 16), k(self, 0xFF));
        let low = self.s.m.bin(c, Bin::LShr, lo, k16);
        let high = self.s.m.bin(c, Bin::And, hi, k8);
        let high = self.s.m.bin(c, Bin::Shl, high, k16);
        let page = self.s.m.bin(c, Bin::Or, low, high);
        // Inside the directory whatever the address (lanes that do not run
        // compute one too); its last entry is never filled.
        let last = k(self, MEMORY_PAGES - 1);
        let page = self
            .s
            .op(c, "binary.i32", Attr::ReadNone, i32t, 40, &[page, last]);
        let k3 = k(self, 3);
        let at = self.s.m.bin(c, Bin::Shl, page, k3);
        let directory = self.s.root_srv_handle(SLOT_MEMORY);
        let entry = self.s.raw_buffer_load_i32(c, directory, at, 3, 4, false);
        let (copy, start) = (self.s.m.extract(c, entry, 0), self.s.m.extract(c, entry, 1));
        // A page without a copy: its number, at a place by the number, for
        // lanes that run. Only those store: the faults are in the PC's
        // memory, and a store by every access (to the sink, dword 0, which
        // the host never reads) was a write over the bus for each node a
        // walk read. What the host reads (dwords 1 on) is the same.
        let zero = k(self, 0);
        let mut missing = self.s.m.cmp(c, pred::EQ, copy, zero);
        if let Some(g) = guard {
            missing = self.s.m.bin(c, Bin::And, missing, g);
        }
        let at = self.begin_guarded(Some(missing));
        let fc = self.cur;
        let places = k(self, MEMORY_FAULTS - 1);
        let place = self.s.m.bin(fc, Bin::URem, page, places);
        let one = k(self, 1);
        let place = self.s.m.bin(fc, Bin::Add, place, one);
        let k2 = k(self, 2);
        let place = self.s.m.bin(fc, Bin::Shl, place, k2);
        let faults = self.s.root_uav_handle(SLOT_FAULTS);
        let void = self.s.t.void;
        let iu = self.s.m.undef(i32t);
        let mask = self.s.m.i8(1);
        let align = k(self, 4);
        self.s.op(
            fc,
            "rawBufferStore.i32",
            Attr::NoUnwind,
            void,
            140,
            &[faults, place, iu, page, iu, iu, iu, mask, align],
        );
        self.end_guarded(at, &[]);
        // Callers go on in the block after the store (`self.cur`).
        let c = self.cur;
        let base = self.host_word(RootType::Other(USER_MEMORY_BASE), 0, 0);
        let slot = self.s.m.bin(c, Bin::Add, base, copy);
        let h = self.s.heap_handle(c, slot, false, true, (11 | 0x1000, 0));
        let k64k = k(self, Self::MEMORY_PAGE_BYTES - 1);
        let within = self.s.m.bin(c, Bin::And, lo, k64k);
        let byte = self.s.m.bin(c, Bin::Add, start, within);
        (h, byte)
    }

    /// Accesses a group of one to four aligned dwords. DXIL needs a
    /// constant component mask, so give each possible split its own pair
    /// of RAW operations. Only the crossing path looks up a second page.
    fn memory_group(
        &mut self,
        lo: V,
        hi: V,
        guard: Option<V>,
        count: u8,
        mut access: impl FnMut(&mut Self, V, V, std::ops::Range<u8>) -> Vec<V>,
    ) -> Vec<V> {
        let (handle, byte) = self.memory(lo, hi, guard);
        if count == 1 || self.s.m.single_page(lo, count) {
            return access(self, handle, byte, 0..count);
        }

        let c = self.cur;
        let page_mask = self.s.m.i32(Self::MEMORY_PAGE_BYTES - 1);
        let within = self.s.m.bin(c, Bin::And, lo, page_mask);
        let fast = self.s.m.new_block();
        let split = self.s.m.new_block();
        let join = self.s.m.new_block();
        let last_start = self.s.m.i32(Self::MEMORY_PAGE_BYTES - 4 * u32::from(count));
        let fits = self.s.m.cmp(c, pred::IULE, within, last_start);
        self.s.m.terminate(c, Term::CondBr(fits, fast, split));

        self.cur = fast;
        let words = access(self, handle, byte, 0..count);
        let mut paths = vec![(self.cur, words)];
        self.s.m.terminate(self.cur, Term::Br(join));

        self.cur = split;
        // The last dword is on the second page. Keep the high word from
        // the full addition and clear the offset to address its start.
        let (last_lo, next_hi) = self.address_plus(lo, hi, 4 * i32::from(count - 1));
        let page_start = self.s.m.i32(!(Self::MEMORY_PAGE_BYTES - 1));
        let next_lo = self.s.m.bin(self.cur, Bin::And, last_lo, page_start);
        let (next_handle, next_byte) = self.memory(next_lo, next_hi, guard);

        for first in (1..count).rev() {
            let next_case = if first > 1 {
                let c = self.cur;
                let last_start = self.s.m.i32(Self::MEMORY_PAGE_BYTES - 4 * u32::from(first));
                let fits = self.s.m.cmp(c, pred::IULE, within, last_start);
                let here = self.s.m.new_block();
                let next_case = self.s.m.new_block();
                self.s.m.terminate(c, Term::CondBr(fits, here, next_case));
                self.cur = here;
                Some(next_case)
            } else {
                None
            };
            let mut words = access(self, handle, byte, 0..first);
            words.extend(access(self, next_handle, next_byte, first..count));
            paths.push((self.cur, words));
            self.s.m.terminate(self.cur, Term::Br(join));
            if let Some(next_case) = next_case {
                self.cur = next_case;
            }
        }

        self.cur = join;
        (0..paths[0].1.len())
            .map(|k| {
                let result = self.s.m.phi(join, self.s.t.i32);
                self.s.m.set_phi(
                    result,
                    paths.iter().map(|(block, words)| (words[k], *block)).collect(),
                );
                result
            })
            .collect()
    }

    fn memory_load(&mut self, lo: V, hi: V, guard: Option<V>, count: u8) -> Vec<V> {
        self.memory_group(lo, hi, guard, count, |l, handle, byte, words| {
            let count = words.end - words.start;
            let mask = (1u8 << count) - 1;
            let c = l.cur;
            let r = l.s.raw_buffer_load_i32(c, handle, byte, mask, 4, false);
            (0..count)
                .map(|k| l.s.m.extract(c, r, u32::from(k)))
                .collect()
        })
    }

    /// Small runs of independent, non-returning operations can share a
    /// directory lookup and CAS body. Never cross an instruction, EXEC
    /// change or a per-instruction fence. Bound the operand select chains.
    pub(super) fn float_atomic_run(&self, b: usize, i: usize) -> usize {
        let insts = &self.x.p.blocks[b].insts;
        if !matches!(insts[i].name(), "global_atomic_fmin" | "global_atomic_fmax")
            || self.x.native.stage != HwStage::Cs
            || (crate::spill::is_spilled(self.x.native) && bvh_fences_enabled())
        {
            return 1;
        }
        let mut n = 0;
        for inst in insts[i..].iter().take(6) {
            let Fields::Flat {
                dst: None,
                addr: Some(Operand::Vector { .. }),
                data: Some(Operand::Vector { .. }),
                saddr: None | Some(Operand::Scalar { code: NULL, .. }),
                lds: false,
                cache,
                ..
            } = &inst.fields else { break };
            let site = (b, i + n);
            if cache.glc || !inst.writes.is_empty()
                || !matches!(inst.name(), "global_atomic_fmin" | "global_atomic_fmax")
                || self.x.st.guards[b][i + n] != self.x.st.guards[b][i]
                || !self.scalar.get(&site).is_some_and(|a| a.param == MEMORY)
                || self.made_of.evals.contains(&site)
                || self.sections.get(&b).is_some_and(|s| s.contains_key(&(i + n)))
            {
                break;
            }
            n += 1;
        }
        if n >= 3 { n } else { 1 }
    }

    pub(super) fn float_atomic_batch(&mut self, b: usize, i: usize, n: usize) -> Result<(), Why> {
        let mut args = Vec::with_capacity(n);
        for inst in &self.x.p.blocks[b].insts[i..i + n] {
            let Fields::Flat { addr: Some(addr), data: Some(data), offset, .. } = &inst.fields else {
                unreachable!()
            };
            let base = self.vgprs(inst, addr, 2)?;
            let (lo, hi) = self.address_plus(base[0], base[1], i32::from(*offset));
            let value = self.vgprs(inst, data, 1)?[0];
            args.push([lo, hi, value, self.s.m.bool(inst.name() == "global_atomic_fmin")]);
        }
        let guard = self.guard(b, i)?;
        let at = self.begin_guarded(guard);
        let pre = self.cur;
        let head = self.s.m.new_block();
        self.s.m.terminate(pre, Term::Br(head));
        self.cur = head;
        let index = self.s.m.phi(head, self.s.t.i32);
        let mut selected = args[0];
        for (j, arg) in args.iter().enumerate().skip(1) {
            let slot = self.s.m.i32(j as u32);
            let take = self.s.m.cmp(head, pred::EQ, index, slot);
            for (dst, &src) in selected.iter_mut().zip(arg) {
                *dst = self.s.m.select(head, take, src, *dst);
            }
        }
        // Recompute the page and fault report on every iteration, even
        // when neighbouring addresses happen to share the same page.
        let [lo, hi, value, minimum] = selected;
        let (h, byte) = self.memory(lo, hi, None);
        self.float_atomic_cas(h, byte, value, minimum);
        let tail = self.cur;
        let zero = self.s.m.i32(0);
        let one = self.s.m.i32(1);
        let count = self.s.m.i32(n as u32);
        let next = self.s.m.bin(tail, Bin::Add, index, one);
        self.s.m.set_phi(index, vec![(zero, pre), (next, tail)]);
        let more = self.s.m.cmp(tail, pred::IULT, next, count);
        self.cur = self.s.m.new_block();
        self.s.m.terminate(tail, Term::CondBr(more, head, self.cur));
        self.end_guarded(at, &[]);
        Ok(())
    }

    pub(super) fn float_atomic_cas(&mut self, h: V, byte: V, v: V, minimum: V) -> V {
        // A float minimum or maximum has no atomic operation on
        // the host: the dword is exchanged for the smaller (larger)
        // of itself and the value until no other thread got in
        // between. Each failed pass means another one's succeeded;
        // the limit only keeps a broken card from hanging.
        let i32t = self.s.t.i32;
        let iu = self.s.m.undef(i32t);
        let head = self.cur;
        let first = self.s.raw_buffer_load_i32(head, h, byte, 1, 4, false);
        let first = self.s.m.extract(head, first, 0);
        let (pass, done) = (self.s.m.new_block(), self.s.m.new_block());
        self.s.m.terminate(head, Term::Br(pass));
        self.cur = pass;
        let seen = self.s.m.phi(pass, i32t);
        let n = self.s.m.phi(pass, i32t);
        let (f32t, fv) = (self.s.t.f32, self.as_float(v));
        let fseen = self.as_float(seen);
        // `dx.op.binary`: FMax 35, FMin 36.
        let fixed = self.s.m.int_value(minimum);
        let mut pick = |opcode| {
            let f = self.s.op(pass, "binary.f32", Attr::ReadNone, f32t, opcode, &[fseen, fv]);
            self.as_int(f)
        };
        let wanted = match fixed {
            Some(0) => pick(35),
            Some(_) => pick(36),
            None => {
                let min = pick(36);
                let max = pick(35);
                self.s.m.select(pass, minimum, min, max)
            }
        };
        let found = self.s.op(
            pass,
            "atomicCompareExchange.i32",
            Attr::NoUnwind,
            i32t,
            79,
            &[h, byte, iu, iu, seen, wanted],
        );
        let one = self.s.m.i32(1);
        let n1 = self.s.m.bin(pass, Bin::Add, n, one);
        let lost = self.s.m.cmp(pass, pred::NE, found, seen);
        let limit = self.s.m.i32(1 << 16);
        let more = self.s.m.cmp(pass, pred::IULT, n1, limit);
        let again = self.s.m.bin(pass, Bin::And, lost, more);
        self.s.m.terminate(pass, Term::CondBr(again, pass, done));
        let zero = self.s.m.i32(0);
        self.s.m.set_phi(seen, vec![(first, head), (found, pass)]);
        self.s.m.set_phi(n, vec![(zero, head), (n1, pass)]);
        self.cur = done;
        found
    }

    /// `global_load_*`, `global_store_*` and `global_atomic_*` on title
    /// memory by address (`resource::MEMORY`): the address is the VGPR
    /// pair, each lane its own.
    pub(super) fn memory_flat(&mut self, inst: &Inst, b: usize, i: usize) -> Result<(), Why> {
        let Fields::Flat {
            dst,
            addr,
            data,
            saddr,
            offset,
            lds,
            cache,
        } = &inst.fields
        else {
            unreachable!()
        };
        if *lds || !matches!(saddr, None | Some(Operand::Scalar { code: NULL, .. })) {
            return Err("a global address with a scalar base");
        }
        let Some(Operand::Vector { reg: areg, .. }) = *addr else {
            return Err("a global address not in VGPRs");
        };
        let word = |l: &mut Self, k: u8| -> Result<V, Why> {
            let v = inst.read(Reg::V(areg + k)).ok_or("a global address")?;
            l.i32_of(v)
        };
        let (lo, hi) = (word(self, 0)?, word(self, 1)?);
        let (lo, hi) = self.address_plus(lo, hi, i32::from(*offset));
        let guard = self.guard(b, i)?;
        let (i32t, void) = (self.s.t.i32, self.s.t.void);
        let iu = self.s.m.undef(i32t);
        let align = self.s.m.i32(4);
        let name = inst.name();
        let count = |rest: &str| match rest {
            "dword" => Ok(1u8),
            "dwordx2" => Ok(2),
            "dwordx3" => Ok(3),
            "dwordx4" => Ok(4),
            _ => Err(name),
        };
        if let Some(rest) = name.strip_prefix("global_load_") {
            let n = count(rest)?;
            let Some(Operand::Vector { reg, .. }) = *dst else {
                return Err("a global load result");
            };
            let words = self.memory_load(lo, hi, guard, n);
            for (k, x) in (0..n).zip(words) {
                self.write(inst, Reg::V(reg + k), x, guard);
            }
            return Ok(());
        }
        if let Some(rest) = name.strip_prefix("global_store_") {
            let n = count(rest)?;
            let d = data.as_ref().ok_or("global store data")?;
            let vals = self.vgprs(inst, d, n)?;
            let at = self.begin_guarded(guard);
            self.memory_group(lo, hi, None, n, |l, handle, byte, words| {
                let mask = l.s.m.i8((1u8 << (words.end - words.start)) - 1);
                let mut args = vec![handle, byte, iu];
                args.extend(&vals[usize::from(words.start)..usize::from(words.end)]);
                args.resize(3 + 4, iu);
                args.extend([mask, align]);
                l.s.op(l.cur, "rawBufferStore.i32", Attr::NoUnwind, void, 140, &args);
                Vec::new()
            });
            self.end_guarded(at, &[]);
            return Ok(());
        }
        let Some(op) = name.strip_prefix("global_atomic_") else {
            return Err(name);
        };
        let d = data.as_ref().ok_or("global atomic data")?;
        let v = self.vgprs(inst, d, 1)?[0];
        // With `glc` the value from before comes back, in the result
        // register the instruction names.
        let back = match (*dst, cache.glc) {
            (Some(Operand::Vector { reg, .. }), true) => Some(reg),
            _ => None,
        };
        let old = match back.and_then(|reg| inst.read(Reg::V(reg))) {
            Some(x) => self.i32_of(x)?,
            None => self.s.m.i32(0),
        };
        let (h, byte) = self.memory(lo, hi, guard);
        let c = self.cur;
        // DXIL's atomic operations: add 0, and 1, or 2, xor 3, signed
        // minimum 4 and maximum 5, unsigned 6 and 7, exchange 8.
        let simple = match op {
            "add" => Some((0, v)),
            "sub" => {
                let zero = self.s.m.i32(0);
                Some((0, self.s.m.bin(c, Bin::Sub, zero, v)))
            }
            "and" => Some((1, v)),
            "or" => Some((2, v)),
            "xor" => Some((3, v)),
            "smin" => Some((4, v)),
            "smax" => Some((5, v)),
            "umin" => Some((6, v)),
            "umax" => Some((7, v)),
            "swap" => Some((8, v)),
            "fmin" | "fmax" => None,
            _ => return Err(name),
        };
        let at = self.begin_guarded(guard);
        let was = match simple {
            Some((code, x)) => {
                let code = self.s.m.i32(code);
                self.s.op(
                    self.cur,
                    "atomicBinOp.i32",
                    Attr::NoUnwind,
                    i32t,
                    78,
                    &[h, code, byte, iu, iu, x],
                )
            }
            None => {
                let minimum = self.s.m.bool(op == "fmin");
                self.float_atomic_cas(h, byte, v, minimum)
            }
        };
        let was = self.end_guarded(at, &[(was, old)])[0];
        if let Some(reg) = back {
            self.write(inst, Reg::V(reg), was, None);
        }
        Ok(())
    }

    /// `s_load_dword*` from title memory by address (`resource::MEMORY`):
    /// the SGPR pair plus the instruction's offsets.
    pub(super) fn memory_smem(&mut self, inst: &Inst) -> Result<(), Why> {
        let Fields::Smem {
            data: Some(Operand::Scalar { code, .. }),
            base: Operand::Scalar { code: base, .. },
            offset,
            soffset,
            ..
        } = inst.fields
        else {
            return Err("a scalar load from memory");
        };
        let count = match inst.name().strip_prefix("s_load_dword") {
            Some("") => 1u8,
            Some("x2") => 2,
            Some("x4") => 4,
            Some("x8") => 8,
            Some("x16") => 16,
            _ => return Err("a scalar memory access by address"),
        };
        let word = |l: &mut Self, k: u8| -> Result<V, Why> {
            let v = inst.read(Reg::S(base + k)).ok_or("an address not in SGPRs")?;
            l.i32_of(v)
        };
        let (mut lo, mut hi) = (word(self, 0)?, word(self, 1)?);
        let c = self.cur;
        let i32t = self.s.t.i32;
        if !matches!(soffset, Operand::Scalar { code: NULL, .. }) {
            // An offset register counts up from the address.
            let so = self.operand(inst, &soffset)?;
            let sum = self.s.m.bin(c, Bin::Add, lo, so);
            let carry = self.s.m.cmp(c, pred::IULT, sum, lo);
            let carry = self.s.m.cast(c, Cast::ZExt, carry, i32t);
            hi = self.s.m.bin(c, Bin::Add, hi, carry);
            lo = sum;
        }
        // A naturally aligned power-of-two span divides a 64 KiB page.
        // Look up its directory entry once, including the guarded fault note.
        if count > 4 {
            let (start, high) = self.address_plus(lo, hi, offset);
            if self.s.m.single_page(start, count) {
                let (handle, byte) = self.memory(start, high, None);
                for first in (0..count).step_by(4) {
                    let c = self.cur;
                    let delta = self.s.m.i32(4 * u32::from(first));
                    let at = self.s.m.bin(c, Bin::Add, byte, delta);
                    let row = self.s.raw_buffer_load_i32(c, handle, at, 15, 4, false);
                    for j in 0..4 {
                        let x = self.s.m.extract(c, row, u32::from(j));
                        self.write(inst, Reg::S(code + first + j), x, None);
                    }
                }
                return Ok(());
            }
        }
        for first in (0..count).step_by(4) {
            let n = (count - first).min(4);
            let (lo, hi) = self.address_plus(lo, hi, offset + 4 * i32::from(first));
            let words = self.memory_load(lo, hi, None, n);
            for (k, x) in (0..n).zip(words) {
                self.write(inst, Reg::S(code + first + k), x, None);
            }
        }
        Ok(())
    }

    /// A dword of a lane mask as a number: the ballot of the lanes' bits,
    /// taken in the block that writes the mask (see [`MaskData`]).
    pub(super) fn mask_dword(&mut self, v: Value) -> Result<V, Why> {
        let (lo, high) = match self.x.st.highs.get(&v) {
            Some(&lo) => (lo, true),
            None => (v, false),
        };
        let &m = self.x.st.masks.get(&lo).ok_or(LANE_MASK)?;
        // A mask that holds lanes outside EXEC where it is written (the complement of one,
        // say) is the ballot of the lanes that are there: all of them, where two exchanging
        // host waves know every lane runs that block.
        let made = self.def_block.get(&lo).copied();
        let whole = self.exchange.is_some() && !self.local && made.is_none_or(|b| self.all_lanes(b));
        if !self.x.st.active.contains(&lo) && !whole {
            if self.exchange.is_some() && !self.local {
                need(made.unwrap_or(0));
            }
            return Err(MASK_ELSEWHERE);
        }
        let (x, y) = match self.ballots.get(&lo) {
            Some(&xy) => xy,
            None => {
                let at = match made {
                    // Program inputs (EXEC on entry).
                    None => self.s.entry,
                    Some(b) if b == self.cur_ir => self.cur,
                    Some(b) => self.tail[b].ok_or("a lane mask written after its use")?,
                };
                if !self.balloting.insert(lo) {
                    return Err("a lane mask whose lanes depend on its own value");
                }
                let xy = if self.exchange.as_ref().is_some_and(|e| !e.1) && !self.local {
                    if !made.is_none_or(|b| self.all_lanes(b)) {
                        self.balloting.remove(&lo);
                        need(made.unwrap_or(0));
                        return Err("a lane mask exchanged where not every lane runs");
                    }
                    let can_cache = made != Some(self.cur_ir)
                        || (self.span.is_none() && self.guard_depth == 0);
                    let res = self.wave64_ballot(made, at, m, false, can_cache);
                    self.balloting.remove(&lo);
                    res?
                } else {
                    let bit = self.boolean(m, at);
                    self.balloting.remove(&lo);
                    let bit = bit?;
                    let i32t = self.s.t.i32;
                    let four = self.s.m.named_struct("dx.types.fouri32", vec![i32t; 4]);
                    let r = self
                        .s
                        .op(at, "waveActiveBallot", Attr::NoUnwind, four, 116, &[bit]);
                    self.s.flags |= flags::WAVE_OPS;
                    let mut xy = (self.s.m.extract(at, r, 0), self.s.m.extract(at, r, 1));
                    if self.exchange.is_some() {
                        // a host wave's ballot is its half's 32 bits: the halves exchange them
                        if self.local && !self.local_ok && !self.local_any {
                            return Err("a lane mask read as data in a half-wave");
                        }
                        xy = self.exchange_halves(at, xy.0);
                    }
                    xy
                };
                self.ballots.insert(lo, xy);
                xy
            }
        };
        Ok(if high { y } else { x })
    }

    // ---- operands ----
}
