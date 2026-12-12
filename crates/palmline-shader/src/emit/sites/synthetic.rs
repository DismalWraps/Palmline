//! The synthetic instructions a site's walk is replaced by ([`Synthetic`],
//! [`Kind`]): how they are marked, decoded, and what they read and write.

use crate::gfx10::{Encoding, Instruction};
use crate::ir::{EXEC, Inst, Reg};

use super::{FIELD_REGS, SPARES, dedup};
use super::listed::site;

/// What a synthetic instruction does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The query, at E: writes the outputs (lanes in EXEC).
    Query,
    /// At the program's start (a site with a candidate body): the spare registers 0 in
    /// every lane.
    Init,
    /// A site with a candidate body, at E: allocates the query and traces the ray in the
    /// lanes in EXEC whose ray is valid; writes nothing.
    Trace,
    /// At the loop head P: the proceed flag ([`PROCEED`]) 1 where the query has a
    /// candidate (only in lanes that traced), else 0, in every lane.
    Proceed,
    /// At P', the edge into the body: the candidate registers and the candidate's field
    /// registers ([`CANDIDATE_FIELDS`]).
    Candidate,
    /// At J: `CommitNonOpaqueTriangleHit` where the decision register holds the commit
    /// value, under J's guard.
    Commit,
    /// At X', the edge out of the loop to X: the committed outputs and the committed
    /// field registers (from [`Synthetic::fields`]).
    Committed,
}

/// The `v_nop` word and the mark after it: an instruction of ours, never decoded from code.
const VNOP: u32 = 0x7E00_0000;

const MARK: u32 = 0x5254_4851;

/// A site with a candidate body, among its spare registers: the proceed flag, then the
/// candidate's field registers, then the committed hit's ([`Field::slot`] order).
pub(crate) const PROCEED: u8 = 0;

pub(crate) const CANDIDATE_FIELDS: u8 = 1;

pub(crate) const COMMITTED_FIELDS: u8 = CANDIDATE_FIELDS + FIELD_REGS;

/// A synthetic instruction ([`Kind`]) of site `site` (ordinal), with the first of its spare
/// registers ([`Synthetic::spares`]) and the first of the committed field registers it
/// writes (its own, or for the second site of a pair the first site's).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Synthetic {
    pub kind: Kind,
    pub site: u32,
    pub spare: u8,
    pub fields: u8,
}

const KINDS: [Kind; 7] = [
    Kind::Query,
    Kind::Init,
    Kind::Trace,
    Kind::Proceed,
    Kind::Candidate,
    Kind::Commit,
    Kind::Committed,
];

impl Synthetic {
    /// The synthetic instruction `inst` is, if it is one.
    pub(crate) fn of(inst: &Instruction) -> Option<Synthetic> {
        let w = &inst.words;
        if w.len() != 6 || w[0] != VNOP || w[1] != MARK {
            return None;
        }
        let kind = *KINDS.get(w[2] as usize)?;
        Some(Synthetic { kind, site: w[3], spare: w[4] as u8, fields: w[5] as u8 })
    }

    pub(super) fn machine(self, offset: usize) -> Instruction {
        let kind = KINDS.iter().position(|&k| k == self.kind).expect("listed") as u32;
        Instruction {
            offset,
            encoding: Encoding::Vop1,
            opcode: 0,
            words: crate::gfx10::Words::from([VNOP, MARK, kind, self.site, u32::from(self.spare), u32::from(self.fields)]),
        }
    }

    /// The proceed flag of a site with a candidate body.
    pub(crate) fn proceed(self) -> Reg {
        Reg::V(self.spare + PROCEED)
    }

    /// The candidate's field registers.
    pub(crate) fn candidate_fields(self) -> Vec<Reg> {
        (0..FIELD_REGS).map(|k| Reg::V(self.spare + CANDIDATE_FIELDS + k)).collect()
    }

    /// The committed hit's field registers.
    pub(crate) fn committed_fields(self) -> Vec<Reg> {
        (0..FIELD_REGS).map(|k| Reg::V(self.fields + k)).collect()
    }

    /// The spare registers ([`SPARES`] from [`Self::spare`]): the proceed flag and the
    /// candidate's fields ([`PROCEED`], [`CANDIDATE_FIELDS`]), then the committed hit's.
    fn spares(self) -> Vec<Reg> {
        (0..SPARES).map(|k| Reg::V(self.spare + k)).collect()
    }

    /// Registers read and written (the IR's effects; a VGPR written is read too, for the
    /// lanes that keep it).
    pub(crate) fn effects(self, lanes: u8) -> (Vec<Reg>, Vec<Reg>) {
        let Some(site) = site(self.site) else { return (Vec::new(), Vec::new()) };
        let outputs: Vec<Reg> = site.outputs.iter().map(|o| Reg::V(o.0)).collect();
        let spares = self.spares();
        let candidates: Vec<Reg> = site
            .body
            .iter()
            .flat_map(|b| b.candidates.iter().map(|c| Reg::V(c.0)))
            .chain(self.candidate_fields())
            .collect();
        let committed: Vec<Reg> = outputs.iter().copied().chain(self.committed_fields()).collect();
        let reads_and = |w: &[Reg]| -> Vec<Reg> { self.operand_reads(lanes).into_iter().chain(w.iter().copied()).collect() };
        let (reads, writes) = match self.kind {
            Kind::Query => (self.operand_reads(lanes).into_iter().chain(outputs.clone()).collect(), outputs),
            // (at the program's start, in every lane: nothing to keep)
            Kind::Init => (Vec::new(), spares),
            Kind::Trace | Kind::Commit => (self.operand_reads(lanes), Vec::new()),
            Kind::Proceed => (reads_and(&[self.proceed()]), vec![self.proceed()]),
            Kind::Candidate => (reads_and(&candidates), candidates),
            Kind::Committed => (reads_and(&committed), committed),
        };
        (dedup(reads), writes)
    }

    /// [`crate::ir::operand_reads`]: its reads without the old value of a register it
    /// only writes.
    pub(crate) fn operand_reads(self, lanes: u8) -> Vec<Reg> {
        let Some(site) = site(self.site) else { return Vec::new() };
        let exec = (0..lanes).map(|i| Reg::S(EXEC + i));
        match self.kind {
            Kind::Query => dedup(site.inputs().into_iter().chain(exec).collect()),
            Kind::Init => Vec::new(),
            Kind::Trace => dedup(site.ray_inputs().into_iter().chain(exec).collect()),
            Kind::Proceed | Kind::Candidate => exec.collect(),
            Kind::Commit => {
                let decision = site.body.as_ref().map(|b| Reg::V(b.decision));
                dedup(decision.into_iter().chain(exec).collect())
            }
            Kind::Committed => dedup(site.entry_outputs().into_iter().chain(exec).collect()),
        }
    }

    pub(super) fn inst(self, offset: usize, wave64: bool) -> Inst {
        let machine = self.machine(offset);
        let fields = machine.fields(wave64);
        let (reads, writes) = self.effects(1 + u8::from(wave64));
        Inst {
            machine,
            fields,
            reads: reads.into_iter().map(|r| (r, crate::ir::NONE)).collect(),
            writes: writes.into_iter().map(|r| (r, crate::ir::NONE)).collect(),
        }
    }
}
