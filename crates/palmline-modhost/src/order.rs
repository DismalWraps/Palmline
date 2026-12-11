// SPDX-License-Identifier: GPL-3.0-or-later
//! The load order of SDK mods (design §2.4):
//!
//! 1. Mods in a cycle of `after`/`before` are reported and left out, every
//!    mod of the cycle.
//! 2. The rest in a topological order of `after`/`before`. `order.toml`
//!    (written by the launcher) wins where it agrees with those rules; an
//!    entry that does not is reported and ignored. Ties go by id.
//! 3. A mod whose `requires` names a mod that does not load (not there, in
//!    a cycle, in conflict, or itself missing one) is left out; `requires`
//!    also orders, as `after` does.
//! 4. A `conflicts` pair: the mod later in the order is left out.
//!
//! `after`/`before` name ids only for ordering: an id that is not there is
//! no error. `requires` is the one that must be there.

use std::collections::{BTreeMap, BTreeSet};

/// One mod's load rules.
#[derive(Debug, Clone)]
pub struct Rules<'a> {
    pub id: &'a str,
    pub after: &'a [String],
    pub before: &'a [String],
    pub requires: &'a [String],
    pub conflicts: &'a [String],
}

/// What became of one mod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Loaded at this position (0 first).
    Position(usize),
    /// In a load cycle with these mods (the whole cycle, sorted).
    Cycle(Vec<String>),
    /// Left out: it conflicts with this mod, which is loaded.
    Conflict(String),
    /// Left out: it requires this mod, which does not load.
    Missing(String),
}

/// The order and what became of each mod.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Order {
    /// Loaded mods, in order.
    pub loaded: Vec<String>,
    pub outcome: BTreeMap<String, Outcome>,
    /// `order.toml` entries that the mods' own rules overrule: the mod and
    /// the one `order.toml` puts before it.
    pub overruled: Vec<(String, String)>,
    /// `order.toml` ids that are no loadable mod.
    pub unknown: Vec<String>,
}

/// Strongly connected components (Tarjan), as lists of node indices.
fn components(edges: &[BTreeSet<usize>]) -> Vec<Vec<usize>> {
    struct T<'e> {
        edges: &'e [BTreeSet<usize>],
        index: Vec<Option<usize>>,
        low: Vec<usize>,
        on_stack: Vec<bool>,
        stack: Vec<usize>,
        next: usize,
        out: Vec<Vec<usize>>,
    }
    fn visit(t: &mut T<'_>, v: usize) {
        t.index[v] = Some(t.next);
        t.low[v] = t.next;
        t.next += 1;
        t.stack.push(v);
        t.on_stack[v] = true;
        for &w in t.edges[v].iter() {
            match t.index[w] {
                None => {
                    visit(t, w);
                    t.low[v] = t.low[v].min(t.low[w]);
                }
                Some(iw) if t.on_stack[w] => t.low[v] = t.low[v].min(iw),
                Some(_) => {}
            }
        }
        if Some(t.low[v]) == t.index[v] {
            let mut component = Vec::new();
            while let Some(w) = t.stack.pop() {
                t.on_stack[w] = false;
                component.push(w);
                if w == v {
                    break;
                }
            }
            t.out.push(component);
        }
    }
    let n = edges.len();
    let mut t = T { edges, index: vec![None; n], low: vec![0; n], on_stack: vec![false; n], stack: Vec::new(), next: 0, out: Vec::new() };
    for v in 0..n {
        if t.index[v].is_none() {
            visit(&mut t, v);
        }
    }
    t.out
}

/// Whether `to` can be reached from `from` along `edges`.
fn reaches(edges: &[BTreeSet<usize>], from: usize, to: usize) -> bool {
    let mut seen = vec![false; edges.len()];
    let mut todo = vec![from];
    while let Some(v) = todo.pop() {
        if v == to {
            return true;
        }
        if !std::mem::replace(&mut seen[v], true) {
            todo.extend(edges[v].iter().copied());
        }
    }
    false
}

/// Orders `mods` (each id once) by their rules and the player's `user`
/// order (`order.toml`).
pub fn order(mods: &[Rules<'_>], user: &[String]) -> Order {
    let mut ids: Vec<&str> = mods.iter().map(|m| m.id).collect();
    ids.sort_unstable();
    ids.dedup();
    let index: BTreeMap<&str, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let n = ids.len();
    let mut edges = vec![BTreeSet::new(); n];
    for m in mods {
        let me = index[m.id];
        for other in m.after.iter().chain(m.requires).filter_map(|a| index.get(a.as_str())) {
            if *other != me {
                edges[*other].insert(me);
            }
        }
        for other in m.before.iter().filter_map(|b| index.get(b.as_str())) {
            if *other != me {
                edges[me].insert(*other);
            }
        }
    }

    let mut result = Order::default();
    let mut out = vec![false; n];
    for component in components(&edges) {
        if component.len() > 1 {
            let mut names: Vec<String> = component.iter().map(|&v| ids[v].to_owned()).collect();
            names.sort();
            for &v in &component {
                out[v] = true;
                result.outcome.insert(ids[v].to_owned(), Outcome::Cycle(names.clone()));
            }
        }
    }
    // Edges between the mods that stay.
    for (v, targets) in edges.iter_mut().enumerate() {
        if out[v] {
            targets.clear();
        } else {
            targets.retain(|w| !out[*w]);
        }
    }

    // The player's order, where the rules allow it.
    let mut rank = vec![usize::MAX; n];
    let mut previous: Option<usize> = None;
    for (position, id) in user.iter().enumerate() {
        let Some(&v) = index.get(id.as_str()).filter(|&&v| !out[v]) else {
            if !index.contains_key(id.as_str()) {
                result.unknown.push(id.clone());
            }
            continue;
        };
        if rank[v] != usize::MAX {
            continue;
        }
        rank[v] = position;
        if let Some(u) = previous {
            if reaches(&edges, v, u) {
                result.overruled.push((ids[v].to_owned(), ids[u].to_owned()));
            } else {
                edges[u].insert(v);
            }
        }
        previous = Some(v);
    }

    // Kahn: of the mods whose predecessors are placed, the one the player
    // ranked first, else by id.
    let mut waiting = vec![0usize; n];
    for (v, targets) in edges.iter().enumerate() {
        if !out[v] {
            for &w in targets {
                waiting[w] += 1;
            }
        }
    }
    let mut ready: BTreeSet<(usize, usize)> = (0..n).filter(|&v| !out[v] && waiting[v] == 0).map(|v| (rank[v], v)).collect();
    let mut sorted = Vec::new();
    while let Some(first) = ready.pop_first() {
        let v = first.1;
        sorted.push(v);
        for &w in &edges[v] {
            waiting[w] -= 1;
            if waiting[w] == 0 {
                ready.insert((rank[w], w));
            }
        }
    }

    // Requirements, then conflicts: the later of a pair is left out. A
    // required mod is placed before the mod that needs it, so one pass sees
    // whether it loads.
    let conflicts: BTreeMap<&str, &[String]> = mods.iter().map(|m| (m.id, m.conflicts)).collect();
    let requires: BTreeMap<&str, &[String]> = mods.iter().map(|m| (m.id, m.requires)).collect();
    for v in sorted {
        let id = ids[v];
        if let Some(missing) = requires[id].iter().find(|r| r.as_str() != id && !result.loaded.contains(r)) {
            result.outcome.insert(id.to_owned(), Outcome::Missing(missing.clone()));
            continue;
        }
        let clash = result.loaded.iter().find(|loaded| {
            conflicts[id].iter().any(|c| c == *loaded) || conflicts[loaded.as_str()].iter().any(|c| c == id)
        });
        if let Some(other) = clash {
            result.outcome.insert(id.to_owned(), Outcome::Conflict(other.clone()));
        } else {
            result.outcome.insert(id.to_owned(), Outcome::Position(result.loaded.len()));
            result.loaded.push(id.to_owned());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    struct M {
        id: &'static str,
        after: Vec<String>,
        before: Vec<String>,
        requires: Vec<String>,
        conflicts: Vec<String>,
    }

    fn m(id: &'static str) -> M {
        M { id, after: vec![], before: vec![], requires: vec![], conflicts: vec![] }
    }

    impl M {
        fn after(mut self, ids: &[&str]) -> M {
            self.after = ids.iter().map(|s| s.to_string()).collect();
            self
        }
        fn before(mut self, ids: &[&str]) -> M {
            self.before = ids.iter().map(|s| s.to_string()).collect();
            self
        }
        fn requires(mut self, ids: &[&str]) -> M {
            self.requires = ids.iter().map(|s| s.to_string()).collect();
            self
        }
        fn conflicts(mut self, ids: &[&str]) -> M {
            self.conflicts = ids.iter().map(|s| s.to_string()).collect();
            self
        }
    }

    fn run(mods: &[M], user: &[&str]) -> Order {
        let rules: Vec<Rules<'_>> =
            mods.iter().map(|m| Rules { id: m.id, after: &m.after, before: &m.before, requires: &m.requires, conflicts: &m.conflicts }).collect();
        let user: Vec<String> = user.iter().map(|s| s.to_string()).collect();
        order(&rules, &user)
    }

    #[test]
    fn without_rules_mods_load_by_id() {
        let o = run(&[m("zeta"), m("alpha"), m("mid")], &[]);
        assert_eq!(o.loaded, ["alpha", "mid", "zeta"]);
        assert_eq!(o.outcome["zeta"], Outcome::Position(2));
    }

    #[test]
    fn after_and_before_are_followed() {
        let o = run(&[m("alpha").after(&["zeta"]), m("zeta"), m("mid").before(&["zeta"])], &[]);
        assert_eq!(o.loaded, ["mid", "zeta", "alpha"]);
    }

    #[test]
    fn ids_that_are_not_there_are_ignored() {
        let o = run(&[m("a").after(&["missing"]).before(&["gone"])], &[]);
        assert_eq!(o.loaded, ["a"]);
    }

    #[test]
    fn a_cycle_leaves_every_mod_of_it_out_and_the_rest_loads() {
        let o = run(&[m("a").after(&["c"]), m("b").after(&["a"]), m("c").after(&["b"]), m("d").after(&["a"])], &[]);
        let cycle = Outcome::Cycle(vec!["a".into(), "b".into(), "c".into()]);
        assert_eq!(o.outcome["a"], cycle);
        assert_eq!(o.outcome["b"], cycle);
        assert_eq!(o.outcome["c"], cycle);
        assert_eq!(o.loaded, ["d"]);
    }

    #[test]
    fn a_pair_naming_each_other_is_a_cycle() {
        let o = run(&[m("a").after(&["b"]), m("b").after(&["a"])], &[]);
        assert!(o.loaded.is_empty());
        assert!(matches!(o.outcome["a"], Outcome::Cycle(_)));
    }

    #[test]
    fn a_mod_naming_itself_is_no_cycle() {
        let o = run(&[m("a").after(&["a"])], &[]);
        assert_eq!(o.loaded, ["a"]);
    }

    #[test]
    fn the_players_order_wins_where_the_rules_allow() {
        let o = run(&[m("a"), m("b"), m("c")], &["c", "a"]);
        assert_eq!(o.loaded, ["c", "a", "b"]);
        assert!(o.overruled.is_empty());
    }

    #[test]
    fn the_players_order_is_overruled_by_the_rules_and_said_so() {
        // b must load after a; order.toml says b, a.
        let o = run(&[m("a"), m("b").after(&["a"])], &["b", "a"]);
        assert_eq!(o.loaded, ["a", "b"]);
        assert_eq!(o.overruled, [("a".to_owned(), "b".to_owned())]);
    }

    #[test]
    fn unknown_ids_in_the_players_order_are_reported() {
        let o = run(&[m("a")], &["ghost", "a"]);
        assert_eq!(o.unknown, ["ghost"]);
        assert_eq!(o.loaded, ["a"]);
    }

    #[test]
    fn the_later_mod_of_a_conflict_is_left_out() {
        let o = run(&[m("a").conflicts(&["b"]), m("b"), m("c")], &[]);
        assert_eq!(o.loaded, ["a", "c"]);
        assert_eq!(o.outcome["b"], Outcome::Conflict("a".into()));
        // Declared on the other side, or reversed by the player: the same rule.
        let o = run(&[m("a"), m("b").conflicts(&["a"])], &["b", "a"]);
        assert_eq!(o.loaded, ["b"]);
        assert_eq!(o.outcome["a"], Outcome::Conflict("b".into()));
    }

    #[test]
    fn a_required_mod_loads_first() {
        let o = run(&[m("alpha").requires(&["zeta"]), m("zeta")], &[]);
        assert_eq!(o.loaded, ["zeta", "alpha"]);
    }

    #[test]
    fn a_mod_missing_what_it_requires_is_left_out_and_so_are_its_dependants() {
        let o = run(&[m("a").requires(&["gone"]), m("b").requires(&["a"]), m("c")], &[]);
        assert_eq!(o.outcome["a"], Outcome::Missing("gone".into()));
        assert_eq!(o.outcome["b"], Outcome::Missing("a".into()));
        assert_eq!(o.loaded, ["c"]);
    }

    #[test]
    fn requiring_a_mod_of_a_cycle_or_a_conflict_leaves_the_mod_out() {
        let o = run(&[m("x").after(&["y"]), m("y").after(&["x"]), m("needs-x").requires(&["x"])], &[]);
        assert_eq!(o.outcome["needs-x"], Outcome::Missing("x".into()));
        let o = run(&[m("a").conflicts(&["b"]), m("b"), m("needs-b").requires(&["b"])], &[]);
        assert_eq!(o.outcome["b"], Outcome::Conflict("a".into()));
        assert_eq!(o.outcome["needs-b"], Outcome::Missing("b".into()));
        assert_eq!(o.loaded, ["a"]);
    }

    #[test]
    fn requirements_in_a_ring_are_a_cycle() {
        let o = run(&[m("a").requires(&["b"]), m("b").requires(&["a"])], &[]);
        assert!(matches!(o.outcome["a"], Outcome::Cycle(_)));
        assert!(o.loaded.is_empty());
    }

    #[test]
    fn requires_overrules_the_players_order() {
        let o = run(&[m("a").requires(&["b"]), m("b")], &["a", "b"]);
        assert_eq!(o.loaded, ["b", "a"]);
        assert_eq!(o.overruled, [("b".to_owned(), "a".to_owned())]);
    }
}
