//! The loop budget's part of the module (`emit::loop_budget` says what the budget is and
//! why): its counter, a mutable private global; what the lane pairs (`super::pairs`) carry
//! of it; whether a group barrier follows the back edges that spend from it; and, for tests,
//! one invocation of a written module run by an interpreter.

use super::{Module, Op, TypeDef, V, successors};

impl Module {
    /// The invocation's loop budget: an internal `i32` global named `loop_budget`, initialised
    /// with `zero`, that the code writes (each invocation has its own, as HLSL's `static`).
    pub(crate) fn loop_budget_global(&mut self, zero: V) -> V {
        let g = self.constant_global("loop_budget", zero);
        if let V::Global(n) = g {
            self.globals[n as usize].loop_budget = true;
        }
        g
    }

    /// Whether instruction `i` stores to the loop budget.
    pub(super) fn loop_budget_store(&self, i: u32) -> bool {
        matches!(&self.insts[i as usize].op, Op::Store(V::Global(g), _) if self.globals[*g as usize].loop_budget)
    }

    /// Lane pairs: whether the module's loop budgets are what the pairing can carry, none or
    /// one `i32` with an initialiser in address space 0.
    pub(super) fn loop_budget_pairs(&self) -> bool {
        let mut budgets = self.globals.iter().filter(|g| g.loop_budget);
        match (budgets.next(), budgets.next()) {
            (None, _) => true,
            (Some(g), None) => {
                g.space == 0 && g.init.is_some() && self.types[g.ty.0 as usize] == TypeDef::Int(32)
            }
            _ => false,
        }
    }

    /// Lane pairs: for a store to the loop budget, whether the pairing carries it (`Some`);
    /// `None` for any other instruction. A host thread then carries two console lanes that
    /// share one counter, sound only where both take the store with one value: outside every
    /// per-lane region (`in_region` false: the whole console wave takes the back edge
    /// together) and of a value that does not differ between the lanes (`var`). The thread
    /// then stores it once (`Pairing::inst`), so each lane gets the budget as configured.
    pub(super) fn paired_budget_store(&self, i: u32, in_region: bool, var: &[bool]) -> Option<bool> {
        let Op::Store(V::Global(g), value) = self.insts[i as usize].op else {
            return None;
        };
        if !self.globals[g as usize].loop_budget {
            return None;
        }
        let varies = matches!(value, V::Inst(x) if var[x as usize]);
        Some(!in_region && !varies)
    }

    /// Whether a block reachable from one of `from` (those included) holds a group barrier.
    pub(crate) fn barrier_after(&self, from: &[usize]) -> bool {
        let mut seen = vec![false; self.blocks.len()];
        let mut stack: Vec<usize> = from.to_vec();
        while let Some(b) = stack.pop() {
            if std::mem::replace(&mut seen[b], true) {
                continue;
            }
            let barrier = self.blocks[b].body.iter().any(|&i| {
                matches!(&self.insts[i as usize].op, Op::Call(f, _) if self.funcs[*f as usize].name == "dx.op.barrier")
            });
            if barrier {
                return true;
            }
            stack.extend(successors(self.blocks[b].term).iter().copied());
        }
        false
    }
}

/// What a test sees of a module as it is written (`Shader::finish` calls [`inspect`]).
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seen {
    /// Globals that are a loop budget.
    pub budgets: usize,
    /// Stores to them in the module.
    pub budget_stores: usize,
    /// One invocation run by the interpreter (every input zero).
    pub run: Run,
}

/// One invocation of a module ([`run`]).
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Run {
    /// It reached a `ret` within the steps allowed.
    pub ended: bool,
    pub steps: u64,
    /// Stores to the loop budget it ran: one per pass of a counted back edge.
    pub budget_passes: u64,
}

#[cfg(test)]
thread_local! {
    /// The steps [`inspect`] runs a module for, and what it saw, while [`watch`] runs.
    static WATCH: std::cell::RefCell<Option<(u64, Vec<Seen>)>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f`, and returns with its result what [`inspect`] saw of each module written meanwhile
/// on this thread, each run for at most `max_steps` instructions.
#[cfg(test)]
pub(crate) fn watch<R>(max_steps: u64, f: impl FnOnce() -> R) -> (R, Vec<Seen>) {
    let was = WATCH.replace(Some((max_steps, Vec::new())));
    let r = f();
    let seen = WATCH.replace(was).map(|(_, seen)| seen).unwrap_or_default();
    (r, seen)
}

/// A module about to be written, while [`watch`] runs.
#[cfg(test)]
pub(crate) fn inspect(m: &Module) {
    let Some(max_steps) = WATCH.with_borrow(|w| w.as_ref().map(|w| w.0)) else {
        return;
    };
    let seen = Seen {
        budgets: m.globals.iter().filter(|g| g.loop_budget).count(),
        budget_stores: m
            .blocks
            .iter()
            .flat_map(|b| &b.body)
            .filter(|&&i| m.loop_budget_store(i))
            .count(),
        run: run(m, max_steps),
    };
    WATCH.with_borrow_mut(|w| {
        if let Some((_, all)) = w {
            all.push(seen);
        }
    });
}

/// A value of the interpreter.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
enum Val {
    I(u64),
    F(f64),
    Agg(Vec<Val>),
    /// A global and an element of it.
    Ptr(u32, u64),
}

/// One invocation of `m` from block 0, every input (call, memory) zero, for at most
/// `max_steps` instructions. Wave operations are those of a wave of one lane.
#[cfg(test)]
pub(crate) fn run(m: &Module, max_steps: u64) -> Run {
    use super::{Bin, Cast, Const, Ty, pred};
    use std::collections::HashMap;

    let width = |ty: Ty| match m.types[ty.0 as usize] {
        TypeDef::Int(w) => w,
        _ => 32,
    };
    let mask = |w: u32, v: u64| if w >= 64 { v } else { v & ((1u64 << w) - 1) };
    let signed = |w: u32, v: u64| -> i64 {
        if w >= 64 {
            v as i64
        } else {
            let s = 64 - w;
            ((v << s) as i64) >> s
        }
    };
    fn zero(m: &Module, ty: Ty) -> Val {
        match &m.types[ty.0 as usize] {
            TypeDef::Float | TypeDef::Double => Val::F(0.0),
            TypeDef::Struct(_, fields) => Val::Agg(fields.iter().map(|&t| zero(m, t)).collect()),
            TypeDef::Array(n, t) if *n <= 64 => Val::Agg((0..*n).map(|_| zero(m, *t)).collect()),
            TypeDef::Ptr(..) => Val::Ptr(u32::MAX, 0),
            _ => Val::I(0),
        }
    }
    fn constant(m: &Module, c: u32) -> Val {
        let (ty, k) = &m.consts[c as usize];
        match k {
            Const::Int(v) => match m.types[ty.0 as usize] {
                TypeDef::Int(w) if w < 64 => Val::I(*v as u64 & ((1u64 << w) - 1)),
                _ => Val::I(*v as u64),
            },
            Const::Float(bits) => Val::F(f64::from(f32::from_bits(*bits))),
            Const::Half(bits) => Val::F(f64::from(super::opt::f16_to_f32(*bits))),
            Const::Undef => zero(m, *ty),
            Const::Aggregate(ids) => Val::Agg(ids.iter().map(|&i| constant(m, i)).collect()),
        }
    }
    let int = |v: &Val| match v {
        Val::I(x) => *x,
        Val::F(f) => f.to_bits(),
        _ => 0,
    };
    let float = |v: &Val| match v {
        Val::F(f) => *f,
        Val::I(x) => f64::from(f32::from_bits(*x as u32)),
        _ => 0.0,
    };

    let mut vals: HashMap<u32, Val> = HashMap::new();
    let mut memory: HashMap<(u32, u64), Val> = HashMap::new();
    let value = |vals: &HashMap<u32, Val>, v: V| -> Val {
        match v {
            V::Inst(i) => vals.get(&i).cloned().unwrap_or_else(|| zero(m, m.insts[i as usize].ty)),
            V::Const(c) => constant(m, c),
            V::Global(g) => Val::Ptr(g, 0),
            V::Func(_) => Val::I(0),
        }
    };
    let read = |memory: &HashMap<(u32, u64), Val>, p: &Val, ty: Ty| -> Val {
        let Val::Ptr(g, k) = *p else { return zero(m, ty) };
        if let Some(v) = memory.get(&(g, k)) {
            return v.clone();
        }
        match m.globals.get(g as usize).and_then(|g| g.init) {
            Some(c) => match constant(m, c) {
                Val::Agg(all) => all.get(k as usize).cloned().unwrap_or_else(|| zero(m, ty)),
                v => v,
            },
            None => zero(m, ty),
        }
    };

    let (mut b, mut from, mut steps, mut budget_passes) = (0usize, None::<usize>, 0u64, 0u64);
    loop {
        // the block's joins, all from the edge taken
        if let Some(p) = from {
            let joined: Vec<(u32, Val)> = m.blocks[b]
                .phis
                .iter()
                .map(|&i| {
                    let Op::Phi(incoming) = &m.insts[i as usize].op else { unreachable!() };
                    let v = incoming
                        .iter()
                        .find(|e| e.1 == p)
                        .map_or_else(|| zero(m, m.insts[i as usize].ty), |e| value(&vals, e.0));
                    (i, v)
                })
                .collect();
            vals.extend(joined);
        }
        for &i in &m.blocks[b].body {
            steps += 1;
            if steps > max_steps {
                return Run { ended: false, steps, budget_passes };
            }
            let inst = &m.insts[i as usize];
            let ty = inst.ty;
            let out = match &inst.op {
                Op::Bin(op, a, c) => {
                    let (a, c) = (value(&vals, *a), value(&vals, *c));
                    match m.types[ty.0 as usize] {
                        TypeDef::Float | TypeDef::Double => {
                            let (x, y) = (float(&a), float(&c));
                            Val::F(match op {
                                Bin::Add => x + y,
                                Bin::Sub => x - y,
                                Bin::Mul => x * y,
                                Bin::UDiv | Bin::SDiv => x / y,
                                _ => 0.0,
                            })
                        }
                        _ => {
                            let w = width(ty);
                            let (x, y) = (mask(w, int(&a)), mask(w, int(&c)));
                            let k = y % u64::from(w.max(1));
                            Val::I(mask(
                                w,
                                match op {
                                    Bin::Add => x.wrapping_add(y),
                                    Bin::Sub => x.wrapping_sub(y),
                                    Bin::Mul => x.wrapping_mul(y),
                                    Bin::UDiv => x.checked_div(y).unwrap_or(0),
                                    Bin::SDiv => signed(w, x).checked_div(signed(w, y)).unwrap_or(0) as u64,
                                    Bin::URem => x.checked_rem(y).unwrap_or(0),
                                    Bin::Shl => x << k,
                                    Bin::LShr => x >> k,
                                    Bin::AShr => (signed(w, x) >> k) as u64,
                                    Bin::And => x & y,
                                    Bin::Or => x | y,
                                    Bin::Xor => x ^ y,
                                },
                            ))
                        }
                    }
                }
                Op::Cast(op, a) => {
                    let from_ty = m.type_of(*a);
                    let a = value(&vals, *a);
                    match op {
                        Cast::Trunc => Val::I(mask(width(ty), int(&a))),
                        Cast::ZExt => Val::I(mask(width(from_ty), int(&a))),
                        Cast::SExt => Val::I(mask(width(ty), signed(width(from_ty), int(&a)) as u64)),
                        Cast::FpToUi => Val::I(mask(width(ty), float(&a) as u64)),
                        Cast::FpToSi => Val::I(mask(width(ty), float(&a) as i64 as u64)),
                        Cast::UiToFp => Val::F(int(&a) as f64),
                        // (a half's range and steps do not change a loop's pass count here)
                        Cast::FpTrunc | Cast::FpExt => Val::F(float(&a)),
                        Cast::SiToFp => Val::F(signed(width(from_ty), int(&a)) as f64),
                        Cast::Bitcast => match m.types[ty.0 as usize] {
                            TypeDef::Float => Val::F(f64::from(f32::from_bits(int(&a) as u32))),
                            _ => match a {
                                Val::F(f) => Val::I(u64::from((f as f32).to_bits())),
                                other => other,
                            },
                        },
                    }
                }
                Op::Cmp(p, a, c) => {
                    let w = width(m.type_of(*a));
                    let (a, c) = (value(&vals, *a), value(&vals, *c));
                    let holds = if *p >= pred::EQ {
                        let (x, y) = (mask(w, int(&a)), mask(w, int(&c)));
                        let (sx, sy) = (signed(w, x), signed(w, y));
                        match *p {
                            pred::EQ => x == y,
                            pred::NE => x != y,
                            pred::IUGT => x > y,
                            pred::IUGE => x >= y,
                            pred::IULT => x < y,
                            pred::IULE => x <= y,
                            pred::SGT => sx > sy,
                            pred::SGE => sx >= sy,
                            pred::SLT => sx < sy,
                            _ => sx <= sy,
                        }
                    } else {
                        let (x, y) = (float(&a), float(&c));
                        let unordered = x.is_nan() || y.is_nan();
                        match *p {
                            pred::OEQ => x == y,
                            pred::OGT => x > y,
                            pred::OGE => x >= y,
                            pred::OLT => x < y,
                            pred::OLE => x <= y,
                            pred::ORD => !unordered,
                            pred::UNO => unordered,
                            pred::UEQ => unordered || x == y,
                            pred::UGT => unordered || x > y,
                            pred::UGE => unordered || x >= y,
                            pred::ULT => unordered || x < y,
                            pred::ULE => unordered || x <= y,
                            pred::UNE => unordered || x != y,
                            _ => false,
                        }
                    };
                    Val::I(u64::from(holds))
                }
                Op::Select(c, t, f) => {
                    if int(&value(&vals, *c)) & 1 != 0 {
                        value(&vals, *t)
                    } else {
                        value(&vals, *f)
                    }
                }
                Op::Extract(a, n) => match value(&vals, *a) {
                    Val::Agg(all) => all.get(*n as usize).cloned().unwrap_or_else(|| zero(m, ty)),
                    _ => zero(m, ty),
                },
                Op::Call(f, args) => {
                    let name = m.funcs[*f as usize].name.as_str();
                    let arg = |k: usize| args.get(k).map_or(Val::I(0), |&a| value(&vals, a));
                    let code = args.first().and_then(|&a| m.int_value(a));
                    match (name.starts_with("dx.op."), code) {
                        // a wave of one lane: any, all, a lane's value, the first lane's, a reduction, its bits
                        (true, Some(113 | 114 | 117 | 118 | 119 | 120)) => arg(1),
                        // its lane count
                        (true, Some(112)) => Val::I(32),
                        // its ballot
                        (true, Some(116)) => Val::Agg(vec![Val::I(int(&arg(1)) & 1), Val::I(0), Val::I(0), Val::I(0)]),
                        _ => zero(m, ty),
                    }
                }
                Op::Phi(_) => continue,
                Op::Gep(_, p, idx) => match value(&vals, *p) {
                    Val::Ptr(g, k) => Val::Ptr(g, k + idx.last().map_or(0, |&x| int(&value(&vals, x)))),
                    other => other,
                },
                Op::Load(p) => read(&memory, &value(&vals, *p), ty),
                Op::Store(p, v) => {
                    let (p, v) = (value(&vals, *p), value(&vals, *v));
                    if let Val::Ptr(g, k) = p {
                        if m.globals.get(g as usize).is_some_and(|g| g.loop_budget) {
                            budget_passes += 1;
                        }
                        memory.insert((g, k), v);
                    }
                    continue;
                }
                Op::AtomicRmw(op, p, v) => {
                    let p = value(&vals, *p);
                    let old = read(&memory, &p, ty);
                    let (x, y) = (int(&old), int(&value(&vals, *v)));
                    use super::Rmw;
                    let new = match op {
                        Rmw::Xchg => y,
                        Rmw::Add => x.wrapping_add(y),
                        Rmw::Sub => x.wrapping_sub(y),
                        Rmw::And => x & y,
                        Rmw::Or => x | y,
                        Rmw::Xor => x ^ y,
                        Rmw::Max | Rmw::UMax => x.max(y),
                        Rmw::Min | Rmw::UMin => x.min(y),
                    };
                    if let Val::Ptr(g, k) = p {
                        memory.insert((g, k), Val::I(mask(width(ty), new)));
                    }
                    old
                }
                Op::CmpXchg(p, e, n) => {
                    let p = value(&vals, *p);
                    let old = read(&memory, &p, m.type_of(*n));
                    let swap = int(&old) == int(&value(&vals, *e));
                    if swap && let Val::Ptr(g, k) = p {
                        memory.insert((g, k), value(&vals, *n));
                    }
                    Val::Agg(vec![old, Val::I(u64::from(swap))])
                }
            };
            vals.insert(i, out);
        }
        match m.blocks[b].term {
            Some(super::Term::Br(t)) => (from, b) = (Some(b), t),
            Some(super::Term::CondBr(c, t, f)) => {
                let taken = int(&value(&vals, c)) & 1 != 0;
                (from, b) = (Some(b), if taken { t } else { f });
            }
            _ => return Run { ended: true, steps, budget_passes },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Attr, Module, Op, Term, V, pred};

    /// A module whose function's entry block (0) is made by `body`, which returns the block
    /// that ends it with `ret`.
    fn module(body: impl FnOnce(&mut Module, usize) -> usize) -> Module {
        let mut m = Module::default();
        let void = m.void();
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let entry = m.new_block();
        let last = body(&mut m, entry);
        m.terminate(last, Term::Ret);
        m
    }

    /// `dx.op.waveGetLaneIndex` in `block`: a value that differs between lanes.
    fn lane(m: &mut Module, block: usize) -> V {
        let i32t = m.int(32);
        let fty = m.func_ty(i32t, vec![i32t]);
        m.ptr(fty);
        let f = m.function("dx.op.waveGetLaneIndex", fty, Some(Attr::ReadOnly), false);
        let code = m.i32(111);
        m.call(block, f, vec![code])
    }

    fn budget_stores(m: &Module) -> usize {
        m.blocks.iter().flat_map(|b| &b.body).filter(|&&i| m.loop_budget_store(i)).count()
    }

    const MEMORY: &str = "lane pairs: thread-group memory";

    /// A pass of the budget as the lowering spends it (load, add, store): the pairing carries
    /// it, and the thread stores it once, not once per console lane.
    #[test]
    fn the_pairing_carries_the_loop_budget_with_one_store() {
        let mut m = module(|m, b| {
            let zero = m.i32(0);
            let one = m.i32(1);
            let g = m.loop_budget_global(zero);
            let was = m.load(b, g);
            let now = m.bin(b, super::super::Bin::Add, was, one);
            m.store(b, g, now);
            b
        });
        assert_eq!(m.pair_lanes(None), Ok(()));
        assert_eq!(budget_stores(&m), 1, "one store per host thread");
    }

    /// The two console lanes of a thread would store different values to their one counter.
    #[test]
    fn a_loop_budget_of_a_lane_value_refuses_the_pairing() {
        let mut m = module(|m, b| {
            let zero = m.i32(0);
            let g = m.loop_budget_global(zero);
            let v = lane(m, b);
            m.store(b, g, v);
            b
        });
        assert_eq!(m.pair_lanes(None), Err(MEMORY));
    }

    /// A store to the budget inside a branch each console lane takes for itself: the pairing
    /// would run it once per lane.
    #[test]
    fn a_loop_budget_store_in_a_per_lane_branch_refuses_the_pairing() {
        let mut m = module(|m, b| {
            let zero = m.i32(0);
            let one = m.i32(1);
            let g = m.loop_budget_global(zero);
            let v = lane(m, b);
            let first = m.cmp(b, pred::EQ, v, zero);
            let (region, join) = (m.new_block(), m.new_block());
            m.terminate(b, Term::CondBr(first, region, join));
            m.store(region, g, one);
            m.terminate(region, Term::Br(join));
            join
        });
        assert_eq!(m.pair_lanes(None), Err(MEMORY));
    }

    #[test]
    fn two_loop_budgets_refuse_the_pairing() {
        let mut m = module(|m, b| {
            let zero = m.i32(0);
            let one = m.i32(1);
            let g = m.loop_budget_global(zero);
            m.loop_budget_global(zero);
            m.store(b, g, one);
            b
        });
        assert_eq!(m.pair_lanes(None), Err(MEMORY));
    }

    /// Any other store, to a private global too, is still refused as before (a store to memory
    /// other than the thread group's, with its own reason).
    #[test]
    fn other_private_state_still_refuses_the_pairing() {
        let mut m = module(|m, b| {
            let zero = m.i32(0);
            let one = m.i32(1);
            let g = m.constant_global("other", zero);
            m.store(b, g, one);
            b
        });
        assert_eq!(m.pair_lanes(None), Err("lane pairs: a write to memory other than the thread group's"));
    }

    /// A barrier is found only in the blocks a lane can reach from the given ones.
    #[test]
    fn barrier_after_looks_only_at_reachable_blocks() {
        let mut blocks = (0, 0, 0);
        let m = module(|m, entry| {
            let void = m.void();
            let i32t = m.int(32);
            let fty = m.func_ty(void, vec![i32t, i32t]);
            m.ptr(fty);
            let barrier = m.function("dx.op.barrier", fty, Some(Attr::NoDuplicate), false);
            let (code, mode) = (m.i32(80), m.i32(9));
            // entry: barrier, then a loop (head <-> latch), then out
            m.call(entry, barrier, vec![code, mode]);
            let (head, latch, out) = (m.new_block(), m.new_block(), m.new_block());
            m.terminate(entry, Term::Br(head));
            m.terminate(head, Term::Br(latch));
            let t = m.bool(true);
            m.terminate(latch, Term::CondBr(t, head, out));
            blocks = (head, latch, out);
            out
        });
        let (head, latch, out) = blocks;
        assert!(!m.barrier_after(&[latch]), "the barrier is before the loop");
        assert!(!m.barrier_after(&[head, out]));
        assert!(m.barrier_after(&[0]));
        assert!(matches!(m.insts[m.blocks[0].body[0] as usize].op, Op::Call(..)));
    }

    /// The interpreter runs a counted loop as written.
    #[test]
    fn the_interpreter_runs_a_counted_loop() {
        let m = module(|m, entry| {
            let i32t = m.int(32);
            let (zero, one, ten) = (m.i32(0), m.i32(1), m.i32(10));
            let g = m.loop_budget_global(zero);
            let (head, out) = (m.new_block(), m.new_block());
            m.terminate(entry, Term::Br(head));
            let n = m.phi(head, i32t);
            let next = m.bin(head, super::super::Bin::Add, n, one);
            let was = m.load(head, g);
            let now = m.bin(head, super::super::Bin::Add, was, one);
            m.store(head, g, now);
            let more = m.cmp(head, pred::IULT, next, ten);
            m.set_phi(n, vec![(zero, entry), (next, head)]);
            m.terminate(head, Term::CondBr(more, head, out));
            out
        });
        let run = super::run(&m, 1_000);
        assert!(run.ended);
        assert_eq!(run.budget_passes, 10);
        assert!(!super::run(&m, 20).ended);
    }
}
