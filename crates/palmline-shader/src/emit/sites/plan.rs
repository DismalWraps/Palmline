//! What [`plan`] verified of a program ([`Plan`], [`Planned`]) and the run
//! of all its checks.

use crate::ir::Program;

use super::{Entry, RTAS_VIEWS, SPARES, Site, TABLE, counted};
use super::checks::{
    block_at, check_body, check_site, exec_kept, highest_vgpr, meanings_check, vcc_keeper,
};
use super::lanes::{Lanes, TOO_LARGE, lane_checks};
use super::listed::{first_ordinal, program_views};
use super::synthetic::{COMMITTED_FIELDS, Kind, Synthetic};

/// One site as [`plan`] verified it.
#[derive(Debug)]
pub(super) struct Planned {
    ordinal: u32,
    pub(super) site: &'static Site,
    /// The first of its spare registers.
    pub(super) spare: u8,
    /// The first committed field register it writes: its own, or for the second site of a
    /// pair the first site's.
    pub(super) fields: u8,
    /// Its E and X blocks and its body, in the program as decoded.
    pub(super) e: usize,
    pub(super) x: usize,
    pub(super) body: Option<Range>,
    /// The scalar register that keeps VCC from E to X' ([`vcc_keeper`]).
    pub(super) vcc: Option<u8>,
}

impl Planned {
    pub(super) fn synthetic(&self, kind: Kind) -> Synthetic {
        Synthetic { kind, site: self.ordinal, spare: self.spare, fields: self.fields }
    }
}

/// What [`plan`] verified: the sites to substitute.
#[derive(Debug)]
pub(crate) struct Plan {
    pub(super) sites: Vec<Planned>,
}

impl Plan {
    /// Sites substituted.
    pub(crate) fn len(&self) -> usize {
        self.sites.len()
    }

    /// How the sites are substituted, for the log line.
    pub(super) fn mode(&self) -> &'static str {
        if counted() && self.sites.iter().any(|s| s.site.body.is_some()) {
            "in place of the walks (with candidate bodies; counted)"
        } else {
            "in place of the walks"
        }
    }
}

/// The sites of the program with this hash, checked against `p` (the program as decoded,
/// without substitution, whose resources `native` describes): `None` when the program is not
/// listed; otherwise the plan, or the name of the first check that failed.
pub(crate) fn plan(hash: u64, native: &crate::NativeProgram, p: &Program) -> Option<Result<Plan, String>> {
    let entry = TABLE.iter().find(|e| e.hash == hash)?;
    Some(check_all(entry, native, p))
}

/// A body's instructions in the program as built: from C (block, index) up to J, which is
/// not one of them.
#[derive(Debug, Clone)]
pub(super) struct Range {
    pub(super) c: (usize, usize),
    pub(super) j: (usize, usize),
    /// The blocks holding body instructions (C's and J's among them).
    pub(super) blocks: Vec<bool>,
}

impl Range {
    pub(super) fn contains(&self, b: usize, i: usize) -> bool {
        self.blocks[b] && (b != self.c.0 || i >= self.c.1) && (b != self.j.0 || i < self.j.1)
    }

    /// Whether the phis of block `b` are the body's: C's block is entered from the walk.
    pub(super) fn phis(&self, b: usize) -> bool {
        self.blocks[b] && b != self.c.0
    }
}

/// A site in the program as built: its E and X blocks, and its body's instructions.
pub(super) struct End<'a> {
    pub(super) e: usize,
    pub(super) x: usize,
    pub(super) site: &'a Site,
    pub(super) body: Option<Range>,
    /// The substitution keeps VCC around the loop ([`vcc_keeper`]).
    pub(super) vcc_kept: bool,
}

fn check_all(entry: &Entry, native: &crate::NativeProgram, p: &Program) -> Result<Plan, String> {
    if p.wave64 {
        return Err("a wave64 program (the sites are read for wave32)".into());
    }
    let first = first_ordinal(entry.hash);
    // Spare VGPRs: above every register the program names.
    let mut spare = p.vgprs.max(highest_vgpr(p).map_or(0, |v| u16::from(v) + 1));
    let st = crate::structure::structure(p).map_err(|e| format!("structurisation: {e}"))?;
    // The resources as the program translates with its walks (its per-lane loops proven
    // there are lowered as one pass). Untracked, none is taken as proven.
    let res = crate::resource::track(p, &native.layout, native.stage, Some(&st)).ok();
    let mut sites: Vec<Planned> = Vec::new();
    let mut walks: Vec<Vec<bool>> = Vec::new();
    let mut ranges: Vec<Option<Range>> = Vec::new();
    for (k, site) in entry.sites.iter().enumerate() {
        let at = |why: String| format!("site {k} (E {:#x}): {why}", site.entry);
        let w = check_site(site, p).map_err(at)?;
        meanings_check(site).map_err(at)?;
        if let Some(m) = site.pair
            && (m == k || entry.sites.get(m).is_none_or(|o| o.pair != Some(k)))
        {
            return Err(at("pair: the other site does not name this one".into()));
        }
        let range = match &site.body {
            Some(body) => Some(check_body(site, body, p, &w).map_err(at)?),
            None => None,
        };
        let vcc = match &range {
            Some(r) => vcc_keeper(p, &w, r).map_err(at)?,
            None => None,
        };
        walks.push(w);
        ranges.push(range.clone());
        if site.body.is_some() && spare + u16::from(SPARES) > 256 {
            return Err("no spare VGPR for the queries".into());
        }
        let fields = match site.pair {
            Some(m) if m < k => sites[m].fields,
            _ => spare as u8 + COMMITTED_FIELDS,
        };
        let (e, x) = (block_at(p, site.entry).unwrap_or(0), block_at(p, site.exit).unwrap_or(0));
        sites.push(Planned {
            ordinal: first + k as u32,
            site,
            spare: spare as u8,
            fields,
            e,
            x,
            body: range,
            vcc,
        });
        spare += u16::from(SPARES);
    }
    // Two sites must not share blocks.
    for a in 0..walks.len() {
        for b in a + 1..walks.len() {
            if walks[a].iter().zip(&walks[b]).any(|(x, y)| *x && *y) {
                return Err(format!("sites {a} and {b}: the walks overlap"));
            }
        }
    }
    let ends: Vec<End> = entry
        .sites
        .iter()
        .zip(&ranges)
        .zip(&sites)
        .map(|((site, body), planned)| End {
            e: block_at(p, site.entry).unwrap_or(0),
            x: block_at(p, site.exit).unwrap_or(0),
            site,
            body: body.clone(),
            vcc_kept: planned.vcc.is_some(),
        })
        .collect();
    // EXEC at X as the query leaves it.
    for (k, (w, end)) in walks.iter().zip(&ends).enumerate() {
        if !exec_kept(p, w, end.e, end.x) {
            return Err(format!(
                "site {k} (E {:#x}): EXEC at X: X does not set it and the walk may leave it other than at E",
                end.site.entry
            ));
        }
    }
    if program_views(entry.sites).len() > usize::from(RTAS_VIEWS) {
        return Err(format!("more structure views than the {RTAS_VIEWS} structure slots"));
    }
    let mut lanes = Lanes::new(p, &st, res.as_ref())?;
    lanes.set_walks(&walks);
    let checked = lane_checks(entry, p, &mut lanes, &walks, &ends, &ranges);
    // (a condition built after the table of nodes filled up is wrong, and may have let a
    // check pass or fail)
    if lanes.b.overflowed() {
        return Err(TOO_LARGE.into());
    }
    checked?;
    Ok(Plan { sites })
}
