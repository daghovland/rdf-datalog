/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Incremental maintenance across negation strata, see
//! [#869](https://github.com/daghovland/rdf-datalog/issues/869).
//!
//! Two kinds of tests live here:
//!
//! - **Scenario tests** for specific shapes: the #869 report itself (with and
//!   without a `false :-` constraint), the insertion-side mirror image,
//!   chains of three strata, rule retraction, and asserted facts that are
//!   also derived.
//! - A **differential test**: apply a sequence of insertions and deletions
//!   incrementally and, after every step, compare the store against a fresh
//!   [`IncrementalReasoner::new`] over the same base facts. It runs over
//!   several small programs with negation across two or three strata and
//!   recursion inside a stratum, both on hand-written sequences and on
//!   deterministic pseudo-random ones. This guards against the whole class
//!   of bug, not just the shapes someone thought of.
//!
//! Most tests set `fallback_threshold` to infinity. With tiny programs the
//! possibly-deleted set is usually more than 25% of the closure, so
//! deletions would otherwise go through `full_rematerialise`, which is
//! correct by construction, and the incremental path would never run.

use super::*;
use crate::types::{RuleAtom, RuleHead};
use dag_rdf::{DEFAULT_GRAPH_ELEMENT_ID, IriReference, QuadPattern, RdfResource, Term};

// ── Mini DSL ─────────────────────────────────────────────────────────────────

/// A datastore holding the interned vocabulary for one test, plus helpers
/// to build patterns and facts by local name (`http://example.org/<name>`).
#[derive(Clone)]
struct World {
    ds: Datastore,
    g: u32,
    ty: u32,
}

impl World {
    fn new() -> Self {
        let mut ds = Datastore::new(64);
        let ty = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://www.w3.org/1999/02/22-rdf-syntax-ns#type".to_string(),
            )));
        World {
            ds,
            g: DEFAULT_GRAPH_ELEMENT_ID,
            ty,
        }
    }

    fn id(&mut self, name: &str) -> u32 {
        self.ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(format!(
                "http://example.org/{name}"
            ))))
    }

    /// `?v` is a variable, anything else is a constant `ex:name`.
    fn term(&mut self, t: &str) -> Term {
        match t.strip_prefix('?') {
            Some(v) => Term::Variable(v.to_string()),
            None => Term::Resource(self.id(t)),
        }
    }

    /// `<s> a ex:<class>`
    fn cls(&mut self, class: &str, s: &str) -> QuadPattern {
        QuadPattern {
            graph: Term::Resource(self.g),
            subject: self.term(s),
            predicate: Term::Resource(self.ty),
            object: Term::Resource(self.id(class)),
        }
    }

    /// `<s> ex:<p> <o>`
    fn rel(&mut self, s: &str, p: &str, o: &str) -> QuadPattern {
        QuadPattern {
            graph: Term::Resource(self.g),
            subject: self.term(s),
            predicate: Term::Resource(self.id(p)),
            object: self.term(o),
        }
    }

    fn fact_cls(&mut self, class: &str, s: &str) -> Quad {
        Quad {
            triple_id: self.g,
            subject: self.id(s),
            predicate: self.ty,
            obj: self.id(class),
        }
    }

    fn fact_rel(&mut self, s: &str, p: &str, o: &str) -> Quad {
        Quad {
            triple_id: self.g,
            subject: self.id(s),
            predicate: self.id(p),
            obj: self.id(o),
        }
    }
}

fn rule(head: QuadPattern, body: Vec<RuleAtom>) -> Rule {
    Rule {
        head: RuleHead::NormalHead(head),
        body,
    }
}

fn constraint(body: Vec<RuleAtom>) -> Rule {
    Rule {
        head: RuleHead::Contradiction,
        body,
    }
}

fn pos(p: QuadPattern) -> RuleAtom {
    RuleAtom::PositivePattern(p)
}

fn neg(p: QuadPattern) -> RuleAtom {
    RuleAtom::NotPattern(p)
}

/// Every quad in the store, and the extensional (asserted) subset.
type Snapshot = (HashSet<Quad>, HashSet<Quad>);

fn snapshot(ds: &Datastore) -> Snapshot {
    (
        ds.named_graphs.quad_list.iter().copied().collect(),
        ds.named_graphs.extensional_quads().collect(),
    )
}

/// Fresh materialisation over exactly `edb`, with `template`'s interned
/// resources.
fn fresh(
    rules: &[Rule],
    template: &Datastore,
    edb: &HashSet<Quad>,
) -> Result<Snapshot, ReasoningError> {
    let mut ds = template.clone();
    ds.named_graphs = QuadTable::new(16);
    for q in edb {
        ds.named_graphs.add_quad(*q);
    }
    IncrementalReasoner::new(rules.to_vec(), &mut ds)?;
    Ok(snapshot(&ds))
}

fn incremental_only(mut r: IncrementalReasoner) -> IncrementalReasoner {
    r.fallback_threshold = f64::INFINITY;
    r
}

// ── Scenario: the exact #869 report ──────────────────────────────────────────

/// `A(x) :- Seed(x), NOT Flag(x)` and `B(x) :- Seed(x), NOT A(x)`, plus an
/// optional `false :- A(x), B(x)`.
fn rules_869(w: &mut World, with_constraint: bool) -> Vec<Rule> {
    let mut rules = vec![
        rule(
            w.cls("A", "?x"),
            vec![pos(w.cls("Seed", "?x")), neg(w.cls("Flag", "?x"))],
        ),
        rule(
            w.cls("B", "?x"),
            vec![pos(w.cls("Seed", "?x")), neg(w.cls("A", "?x"))],
        ),
    ];
    if with_constraint {
        rules.push(constraint(vec![
            pos(w.cls("A", "?x")),
            pos(w.cls("B", "?x")),
        ]));
    }
    rules
}

fn check_869(with_constraint: bool) {
    let mut w = World::new();
    let rules = rules_869(&mut w, with_constraint);
    let seed = w.fact_cls("Seed", "x");
    let flag = w.fact_cls("Flag", "x");
    let a = w.fact_cls("A", "x");
    let b = w.fact_cls("B", "x");

    let mut ds = w.ds.clone();
    let mut r = IncrementalReasoner::new(rules.clone(), &mut ds).unwrap();
    r.apply_insertions(&mut ds, &[seed, flag]).unwrap();
    assert!(!ds.named_graphs.contains(&a), "Flag(x) blocks A(x)");
    assert!(
        ds.named_graphs.contains(&b),
        "B(x) holds while A(x) is absent"
    );

    r.apply_deletions(&mut ds, &[flag])
        .expect("deleting Flag(x) leaves a consistent state; fresh materialisation succeeds");
    assert!(ds.named_graphs.contains(&seed));
    assert!(ds.named_graphs.contains(&a), "A(x) now holds");
    assert!(
        !ds.named_graphs.contains(&b),
        "B(x) depended on NOT A(x) and must be retracted"
    );
    let expected = fresh(&rules, &w.ds, &[seed].into_iter().collect()).unwrap();
    assert_eq!(snapshot(&ds), expected);
}

/// The plain two-rule version from the issue: stale `B(x)` must go.
#[test]
fn test_869_delete_flag_retracts_stale_b() {
    check_869(false);
}

/// The issue's second rule set: with `false :- A, B` the delete must not
/// report a contradiction (it was HTTP 500 at the endpoint).
#[test]
fn test_869_delete_flag_with_constraint_succeeds() {
    check_869(true);
}

// ── Scenario: the insertion-side mirror image ────────────────────────────────

/// `B(x) :- Seed(x), NOT A(x)` and `false :- A(x), B(x)`, with `A` only ever
/// asserted. Inserting `A(x)` falsifies `B(x)`'s `NOT`. A fresh
/// materialisation is consistent, so the insert must not report the
/// contradiction that the stale `B(x)` would cause.
#[test]
fn test_insert_falsifying_not_with_constraint_no_spurious_contradiction() {
    let mut w = World::new();
    let rules = vec![
        rule(
            w.cls("B", "?x"),
            vec![pos(w.cls("Seed", "?x")), neg(w.cls("A", "?x"))],
        ),
        constraint(vec![pos(w.cls("A", "?x")), pos(w.cls("B", "?x"))]),
    ];
    let seed = w.fact_cls("Seed", "x");
    let a = w.fact_cls("A", "x");
    let b = w.fact_cls("B", "x");

    let mut ds = w.ds.clone();
    ds.named_graphs.add_quad(seed);
    let mut r = IncrementalReasoner::new(rules.clone(), &mut ds).unwrap();
    assert!(ds.named_graphs.contains(&b));

    r.apply_insertions(&mut ds, &[a])
        .expect("inserting A(x) only retracts B(x); no contradiction");
    assert!(!ds.named_graphs.contains(&b));
    let expected = fresh(&rules, &w.ds, &[seed, a].into_iter().collect()).unwrap();
    assert_eq!(snapshot(&ds), expected);
}

/// Same as above, but `A` is derived in a lower stratum from an inserted
/// base fact, so the constraint and the stale fact sit in a higher stratum.
#[test]
fn test_insert_deriving_falsifier_in_lower_stratum_no_spurious_contradiction() {
    let mut w = World::new();
    let rules = vec![
        rule(w.cls("A", "?x"), vec![pos(w.cls("Trigger", "?x"))]),
        rule(
            w.cls("B", "?x"),
            vec![pos(w.cls("Seed", "?x")), neg(w.cls("A", "?x"))],
        ),
        constraint(vec![pos(w.cls("A", "?x")), pos(w.cls("B", "?x"))]),
    ];
    let seed = w.fact_cls("Seed", "x");
    let trigger = w.fact_cls("Trigger", "x");
    let b = w.fact_cls("B", "x");

    let mut ds = w.ds.clone();
    ds.named_graphs.add_quad(seed);
    let mut r = IncrementalReasoner::new(rules.clone(), &mut ds).unwrap();
    assert!(ds.named_graphs.contains(&b));

    r.apply_insertions(&mut ds, &[trigger])
        .expect("deriving A(x) only retracts B(x); no contradiction");
    assert!(!ds.named_graphs.contains(&b));
    let expected = fresh(&rules, &w.ds, &[seed, trigger].into_iter().collect()).unwrap();
    assert_eq!(snapshot(&ds), expected);
}

// ── Scenario: three strata ───────────────────────────────────────────────────

/// `A :- S, NOT F`, `B :- S, NOT A`, `C :- S, NOT B`, `D :- C`. Each change
/// flips polarity at every stratum boundary: deleting `F` adds `A`, which
/// removes `B`, which adds `C` and then `D`. Inserting `F` again reverses it.
#[test]
fn test_three_strata_chain_delete_then_insert() {
    let mut w = World::new();
    let rules = vec![
        rule(
            w.cls("A", "?x"),
            vec![pos(w.cls("S", "?x")), neg(w.cls("F", "?x"))],
        ),
        rule(
            w.cls("B", "?x"),
            vec![pos(w.cls("S", "?x")), neg(w.cls("A", "?x"))],
        ),
        rule(
            w.cls("C", "?x"),
            vec![pos(w.cls("S", "?x")), neg(w.cls("B", "?x"))],
        ),
        rule(w.cls("D", "?x"), vec![pos(w.cls("C", "?x"))]),
    ];
    let s = w.fact_cls("S", "x");
    let f = w.fact_cls("F", "x");

    let mut ds = w.ds.clone();
    ds.named_graphs.add_quad(s);
    ds.named_graphs.add_quad(f);
    let mut r = incremental_only(IncrementalReasoner::new(rules.clone(), &mut ds).unwrap());
    // F: no A, so B, so no C, no D.
    assert_eq!(
        snapshot(&ds),
        fresh(&rules, &w.ds, &[s, f].into_iter().collect()).unwrap()
    );

    r.apply_deletions(&mut ds, &[f]).unwrap();
    assert_eq!(
        snapshot(&ds),
        fresh(&rules, &w.ds, &[s].into_iter().collect()).unwrap(),
        "after deleting F: A, no B, C, D"
    );

    r.apply_insertions(&mut ds, &[f]).unwrap();
    assert_eq!(
        snapshot(&ds),
        fresh(&rules, &w.ds, &[s, f].into_iter().collect()).unwrap(),
        "after re-inserting F: no A, B, no C, no D"
    );
}

// ── Scenario: rule retraction ────────────────────────────────────────────────

/// Retracting `G :- H` removes `G`, which makes `A :- S, NOT G` fire, which
/// must in turn retract `B :- S, NOT A`.
#[test]
fn test_rule_deletion_flipping_negation_retracts_higher_stratum() {
    let mut w = World::new();
    let g_rule = rule(w.cls("G", "?x"), vec![pos(w.cls("H", "?x"))]);
    let rules = vec![
        g_rule.clone(),
        rule(
            w.cls("A", "?x"),
            vec![pos(w.cls("S", "?x")), neg(w.cls("G", "?x"))],
        ),
        rule(
            w.cls("B", "?x"),
            vec![pos(w.cls("S", "?x")), neg(w.cls("A", "?x"))],
        ),
    ];
    let s = w.fact_cls("S", "x");
    let h = w.fact_cls("H", "x");

    let mut ds = w.ds.clone();
    ds.named_graphs.add_quad(s);
    ds.named_graphs.add_quad(h);
    let mut r = incremental_only(IncrementalReasoner::new(rules.clone(), &mut ds).unwrap());

    r.apply_rule_deletions(&mut ds, std::slice::from_ref(&g_rule))
        .unwrap();
    let remaining: Vec<Rule> = rules.into_iter().filter(|r| *r != g_rule).collect();
    assert_eq!(
        snapshot(&ds),
        fresh(&remaining, &w.ds, &[s, h].into_iter().collect()).unwrap()
    );
}

// ── Scenario: asserted facts that are also derived ───────────────────────────

/// `A(x)` is both asserted and derived from `Seed(x)`. Deleting `Seed(x)`
/// must keep the asserted `A(x)`.
#[test]
fn test_delete_support_keeps_fact_that_is_also_asserted() {
    let mut w = World::new();
    let rules = vec![rule(w.cls("A", "?x"), vec![pos(w.cls("Seed", "?x"))])];
    let seed = w.fact_cls("Seed", "x");
    let a = w.fact_cls("A", "x");

    let mut ds = w.ds.clone();
    ds.named_graphs.add_quad(seed);
    ds.named_graphs.add_quad(a);
    let mut r = incremental_only(IncrementalReasoner::new(rules.clone(), &mut ds).unwrap());

    r.apply_deletions(&mut ds, &[seed]).unwrap();
    assert!(ds.named_graphs.contains(&a), "asserted A(x) must survive");
    assert_eq!(
        snapshot(&ds),
        fresh(&rules, &w.ds, &[a].into_iter().collect()).unwrap()
    );
}

/// `A(x)` is first derived, then also asserted. Deleting `Seed(x)` must keep
/// it, because it is now a base fact. Fails even through the fallback,
/// because the insert leaves the quad marked as derived.
#[test]
fn test_insert_of_already_derived_fact_makes_it_a_base_fact() {
    let mut w = World::new();
    let rules = vec![rule(w.cls("A", "?x"), vec![pos(w.cls("Seed", "?x"))])];
    let seed = w.fact_cls("Seed", "x");
    let a = w.fact_cls("A", "x");

    let mut ds = w.ds.clone();
    ds.named_graphs.add_quad(seed);
    let mut r = IncrementalReasoner::new(rules.clone(), &mut ds).unwrap();
    assert!(!ds.named_graphs.is_extensional(&a));

    r.apply_insertions(&mut ds, &[a]).unwrap();
    assert!(
        ds.named_graphs.is_extensional(&a),
        "an inserted fact is a base fact even if it was already derived"
    );

    r.apply_deletions(&mut ds, &[seed]).unwrap();
    assert!(ds.named_graphs.contains(&a), "asserted A(x) must survive");
    assert_eq!(
        snapshot(&ds),
        fresh(&rules, &w.ds, &[a].into_iter().collect()).unwrap()
    );
}

// ── Scenario: negation tracking survives a rebuild ───────────────────────────

/// `rebuild_from_base` (and the deletion fallback) used to reset each
/// program's `DerivedFromIndex` with `Default::default()`, which forgot the
/// set of rules with a `NOT` atom. Negation invalidation then found nothing
/// from that point on, so an insert falsifying a `NOT` left stale facts.
#[test]
fn test_negation_invalidation_still_works_after_rebuild_from_base() {
    let mut w = World::new();
    let rules = rules_869(&mut w, false);
    let seed = w.fact_cls("Seed", "x");
    let flag = w.fact_cls("Flag", "x");

    let mut ds = w.ds.clone();
    ds.named_graphs.add_quad(seed);
    let mut r = IncrementalReasoner::new(rules.clone(), &mut ds).unwrap();
    r.rebuild_from_base(&mut ds).unwrap();

    r.apply_insertions(&mut ds, &[flag]).unwrap();
    assert_eq!(
        snapshot(&ds),
        fresh(&rules, &w.ds, &[seed, flag].into_iter().collect()).unwrap(),
        "Flag(x) removes A(x), which brings back B(x)"
    );
}

// ── Differential test ────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
enum Op {
    Insert(Vec<Quad>),
    Delete(Vec<Quad>),
}

/// How a differential run drives the reasoner.
#[derive(Clone, Copy, Debug)]
struct Mode {
    /// Disable the full-rematerialisation fallback, so every deletion takes
    /// the incremental path.
    incremental_only: bool,
    /// Change the store before calling the reasoner, the way
    /// `sparql_endpoint`'s `flush_pending_delta` does.
    caller_applies_delta: bool,
}

const MODES: [Mode; 4] = [
    Mode {
        incremental_only: true,
        caller_applies_delta: false,
    },
    Mode {
        incremental_only: true,
        caller_applies_delta: true,
    },
    Mode {
        incremental_only: false,
        caller_applies_delta: false,
    },
    Mode {
        incremental_only: false,
        caller_applies_delta: true,
    },
];

/// Apply `ops` one at a time and compare against a fresh materialisation
/// after each step. On a contradiction, require that the fresh
/// materialisation is contradictory too, then recover the way
/// `sparql_endpoint::reasoner_delta::apply_reasoner_delta` does (undo the
/// delta, `rebuild_from_base`) and carry on.
fn run_differential(
    name: &str,
    rules: &[Rule],
    world: &World,
    initial: &[Quad],
    ops: &[Op],
    mode: Mode,
) {
    let mut ds = world.ds.clone();
    let mut edb: HashSet<Quad> = initial.iter().copied().collect();
    for q in &edb {
        ds.named_graphs.add_quad(*q);
    }
    let mut r = IncrementalReasoner::new(rules.to_vec(), &mut ds)
        .unwrap_or_else(|e| panic!("{name}: initial facts must be consistent: {e}"));
    if mode.incremental_only {
        r.fallback_threshold = f64::INFINITY;
    }

    for (step, op) in ops.iter().enumerate() {
        let ctx = format!("{name} ({mode:?}) step {step} {op:?}");
        let mut next_edb = edb.clone();
        // Net delta, as the endpoint computes it: only deletes that are
        // present, only inserts that are new.
        let (net_inserts, net_deletes): (Vec<Quad>, Vec<Quad>) = match op {
            Op::Insert(qs) => {
                let ins: Vec<Quad> = qs.iter().copied().filter(|q| !edb.contains(q)).collect();
                next_edb.extend(ins.iter().copied());
                (ins, vec![])
            }
            Op::Delete(qs) => {
                let del: Vec<Quad> = qs
                    .iter()
                    .copied()
                    .filter(|q| ds.named_graphs.contains(q))
                    .collect();
                for q in qs {
                    next_edb.remove(q);
                }
                (vec![], del)
            }
        };
        if mode.caller_applies_delta {
            for q in &net_deletes {
                ds.named_graphs.remove_quad(*q);
            }
            for q in &net_inserts {
                ds.named_graphs.add_quad(*q);
            }
        }
        let before_call = snapshot(&ds);

        let result = if !net_deletes.is_empty() {
            r.apply_deletions(&mut ds, &net_deletes).map(|_| ())
        } else if !net_inserts.is_empty() {
            r.apply_insertions(&mut ds, &net_inserts)
        } else {
            Ok(())
        };
        let expected = fresh(rules, &world.ds, &next_edb);

        match (result, expected) {
            (Ok(()), Ok(expected)) => {
                assert_eq!(
                    snapshot(&ds),
                    expected,
                    "{ctx}: incremental store differs from fresh materialisation"
                );
                edb = next_edb;
            }
            (Err(e), Err(_)) => {
                if mode.incremental_only {
                    assert_eq!(
                        snapshot(&ds),
                        before_call,
                        "{ctx}: a rejected update ({e}) must leave the store as it was"
                    );
                }
                for q in &net_inserts {
                    ds.named_graphs.remove_quad(*q);
                }
                for q in &net_deletes {
                    ds.named_graphs.add_quad(*q);
                }
                r.rebuild_from_base(&mut ds)
                    .unwrap_or_else(|e| panic!("{ctx}: rebuild after rollback failed: {e}"));
                assert_eq!(
                    snapshot(&ds),
                    fresh(rules, &world.ds, &edb).unwrap(),
                    "{ctx}: state after rollback differs from fresh materialisation"
                );
            }
            (Ok(()), Err(e)) => {
                panic!(
                    "{ctx}: incremental accepted the update, but fresh materialisation finds {e}"
                )
            }
            (Err(e), Ok(_)) => panic!(
                "{ctx}: spurious contradiction ({e}); fresh materialisation of the same base \
                 facts is consistent"
            ),
        }
    }
}

/// Small deterministic generator (64-bit LCG), so the differential test
/// needs no extra crates and every failure is reproducible from its seed.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Random insert/delete sequence over `universe`: each step inserts or
/// deletes one or two facts.
fn random_ops(seed: u64, universe: &[Quad], len: usize) -> Vec<Op> {
    let mut rng = Lcg(seed);
    (0..len)
        .map(|_| {
            let n = 1 + rng.below(2);
            let facts: Vec<Quad> = (0..n)
                .map(|_| universe[rng.below(universe.len())])
                .collect();
            if rng.below(2) == 0 {
                Op::Insert(facts)
            } else {
                Op::Delete(facts)
            }
        })
        .collect()
}

/// One program for the differential test: rules, a universe of candidate
/// base facts (including some that rules also derive), and hand-written
/// sequences.
struct Case {
    name: &'static str,
    world: World,
    rules: Vec<Rule>,
    universe: Vec<Quad>,
    sequences: Vec<(Vec<Quad>, Vec<Op>)>,
}

/// The #869 program, with or without the constraint.
fn case_869(with_constraint: bool) -> Case {
    let mut w = World::new();
    let rules = rules_869(&mut w, with_constraint);
    let (sx, fx, ax, bx) = (
        w.fact_cls("Seed", "x"),
        w.fact_cls("Flag", "x"),
        w.fact_cls("A", "x"),
        w.fact_cls("B", "x"),
    );
    let (sy, fy, by) = (
        w.fact_cls("Seed", "y"),
        w.fact_cls("Flag", "y"),
        w.fact_cls("B", "y"),
    );
    Case {
        name: if with_constraint {
            "869+constraint"
        } else {
            "869"
        },
        world: w,
        rules,
        universe: vec![sx, fx, ax, bx, sy, fy, by],
        sequences: vec![
            (
                vec![],
                vec![
                    Op::Insert(vec![sx, fx]),
                    Op::Delete(vec![fx]),
                    Op::Insert(vec![fx]),
                    Op::Delete(vec![sx]),
                ],
            ),
            (
                vec![sx, sy, fy],
                vec![
                    Op::Delete(vec![fy]),
                    Op::Insert(vec![fx, fy]),
                    Op::Delete(vec![fx]),
                ],
            ),
            // Deleting a derived-only fact is a no-op on the base facts.
            (vec![sx], vec![Op::Delete(vec![ax]), Op::Insert(vec![fx])]),
        ],
    }
}

/// Three strata, a positive consumer on top, and a constraint that only
/// fires if stale facts survive (or if `B`/`C` are asserted together).
fn case_chain3() -> Case {
    let mut w = World::new();
    let rules = vec![
        rule(
            w.cls("A", "?x"),
            vec![pos(w.cls("S", "?x")), neg(w.cls("F", "?x"))],
        ),
        rule(
            w.cls("B", "?x"),
            vec![pos(w.cls("S", "?x")), neg(w.cls("A", "?x"))],
        ),
        rule(
            w.cls("C", "?x"),
            vec![pos(w.cls("S", "?x")), neg(w.cls("B", "?x"))],
        ),
        rule(w.cls("D", "?x"), vec![pos(w.cls("C", "?x"))]),
        constraint(vec![pos(w.cls("B", "?x")), pos(w.cls("C", "?x"))]),
    ];
    let (sx, fx, sy, fy) = (
        w.fact_cls("S", "x"),
        w.fact_cls("F", "x"),
        w.fact_cls("S", "y"),
        w.fact_cls("F", "y"),
    );
    let (ay, dx) = (w.fact_cls("A", "y"), w.fact_cls("D", "x"));
    Case {
        name: "chain3",
        world: w,
        rules,
        universe: vec![sx, fx, sy, fy, ay, dx],
        sequences: vec![(
            vec![sx, fx, sy],
            vec![
                Op::Delete(vec![fx]),
                Op::Insert(vec![fx]),
                Op::Insert(vec![fy]),
                Op::Insert(vec![ay]),
                Op::Delete(vec![fy, sx]),
            ],
        )],
    }
}

/// Recursion inside two strata, three strata in total:
///
/// - stratum 0: `Blocked(y) :- Bad(y)`, `Node(y) :- e(x, y)`
/// - stratum 1: `ok(x, y) :- e(x, y), NOT Blocked(y)` and its transitive
///   closure `okr`
/// - stratum 2: `Iso(y) :- Node(y), NOT okr(a, y)`
fn case_recursive() -> Case {
    let mut w = World::new();
    let rules = vec![
        rule(w.cls("Blocked", "?y"), vec![pos(w.cls("Bad", "?y"))]),
        rule(w.cls("Node", "?y"), vec![pos(w.rel("?x", "e", "?y"))]),
        rule(
            w.rel("?x", "ok", "?y"),
            vec![pos(w.rel("?x", "e", "?y")), neg(w.cls("Blocked", "?y"))],
        ),
        rule(w.rel("?x", "okr", "?y"), vec![pos(w.rel("?x", "ok", "?y"))]),
        rule(
            w.rel("?x", "okr", "?z"),
            vec![pos(w.rel("?x", "okr", "?y")), pos(w.rel("?y", "ok", "?z"))],
        ),
        rule(
            w.cls("Iso", "?y"),
            vec![pos(w.cls("Node", "?y")), neg(w.rel("a", "okr", "?y"))],
        ),
    ];
    let (eab, ebc, eca, eac) = (
        w.fact_rel("a", "e", "b"),
        w.fact_rel("b", "e", "c"),
        w.fact_rel("c", "e", "a"),
        w.fact_rel("a", "e", "c"),
    );
    let (bad_b, bad_c, blocked_c) = (
        w.fact_cls("Bad", "b"),
        w.fact_cls("Bad", "c"),
        w.fact_cls("Blocked", "c"),
    );
    let okr_ab = w.fact_rel("a", "okr", "b");
    Case {
        name: "recursive",
        world: w,
        rules,
        universe: vec![eab, ebc, eca, eac, bad_b, bad_c, blocked_c, okr_ab],
        sequences: vec![(
            vec![eab, ebc, eca],
            vec![
                Op::Insert(vec![bad_b]),
                Op::Insert(vec![eac]),
                Op::Delete(vec![bad_b]),
                Op::Insert(vec![blocked_c]),
                Op::Delete(vec![eab]),
                Op::Delete(vec![blocked_c]),
            ],
        )],
    }
}

/// The same head produced in two strata: `A :- Seed` (stratum 0) and
/// `A :- T, NOT G` (stratum 1, since `G :- U` is derived), consumed
/// negatively by `B :- Seed2, NOT A` (stratum 2).
fn case_multi_producer() -> Case {
    let mut w = World::new();
    let rules = vec![
        rule(w.cls("G", "?x"), vec![pos(w.cls("U", "?x"))]),
        rule(w.cls("A", "?x"), vec![pos(w.cls("Seed", "?x"))]),
        rule(
            w.cls("A", "?x"),
            vec![pos(w.cls("T", "?x")), neg(w.cls("G", "?x"))],
        ),
        rule(
            w.cls("B", "?x"),
            vec![pos(w.cls("Seed2", "?x")), neg(w.cls("A", "?x"))],
        ),
    ];
    let (u, seed, t, seed2, a) = (
        w.fact_cls("U", "x"),
        w.fact_cls("Seed", "x"),
        w.fact_cls("T", "x"),
        w.fact_cls("Seed2", "x"),
        w.fact_cls("A", "x"),
    );
    Case {
        name: "multi_producer",
        world: w,
        rules,
        universe: vec![u, seed, t, seed2, a],
        sequences: vec![(
            vec![seed2, t, u],
            vec![
                Op::Delete(vec![u]),
                Op::Insert(vec![seed]),
                Op::Insert(vec![u]),
                Op::Delete(vec![seed]),
                Op::Insert(vec![a]),
                Op::Delete(vec![t]),
                Op::Delete(vec![a]),
            ],
        )],
    }
}

/// Body-less rules below, and on both sides of, a `NOT`:
/// `Seed(x).`, `A(y).`, `D(x).`, `A :- Seed, NOT Flag`, `B :- Seed, NOT A`,
/// `D :- B` and `false :- A, B`. The universe holds the rule facts too, so they
/// are also inserted and deleted as base facts. See
/// [#913](https://github.com/daghovland/rdf-datalog/issues/913).
fn case_body_less_rules() -> Case {
    let mut w = World::new();
    let mut rules = rules_869(&mut w, true);
    rules.extend([
        rule(w.cls("Seed", "x"), vec![]),
        rule(w.cls("A", "y"), vec![]),
        rule(w.cls("D", "x"), vec![]),
        rule(w.cls("D", "?x"), vec![pos(w.cls("B", "?x"))]),
    ]);
    let (seed_x, a_y, d_x) = (
        w.fact_cls("Seed", "x"),
        w.fact_cls("A", "y"),
        w.fact_cls("D", "x"),
    );
    let (flag_x, seed_y, flag_y) = (
        w.fact_cls("Flag", "x"),
        w.fact_cls("Seed", "y"),
        w.fact_cls("Flag", "y"),
    );
    Case {
        name: "body_less_rules",
        world: w,
        rules,
        universe: vec![seed_x, a_y, d_x, flag_x, seed_y, flag_y],
        sequences: vec![(
            vec![seed_x, a_y],
            vec![
                Op::Delete(vec![seed_x]),
                Op::Insert(vec![flag_x]),
                Op::Insert(vec![d_x]),
                Op::Delete(vec![flag_x]),
                Op::Delete(vec![d_x, a_y]),
                Op::Insert(vec![seed_y, flag_y]),
            ],
        )],
    }
}

fn all_cases() -> Vec<Case> {
    vec![
        case_869(false),
        case_869(true),
        case_chain3(),
        case_recursive(),
        case_multi_producer(),
        case_body_less_rules(),
    ]
}

/// Hand-written sequences: incremental maintenance must agree with fresh
/// materialisation after every step.
#[test]
fn differential_hand_written_sequences_match_fresh_materialisation() {
    for case in all_cases() {
        for (i, (initial, ops)) in case.sequences.iter().enumerate() {
            for mode in MODES {
                run_differential(
                    &format!("{} seq {i}", case.name),
                    &case.rules,
                    &case.world,
                    initial,
                    ops,
                    mode,
                );
            }
        }
    }
}

/// Pseudo-random sequences over each program's universe of base facts.
#[test]
fn differential_random_sequences_match_fresh_materialisation() {
    for case in all_cases() {
        for seed in 0..40u64 {
            let ops = random_ops(seed, &case.universe, 12);
            for mode in MODES {
                run_differential(
                    &format!("{} seed {seed}", case.name),
                    &case.rules,
                    &case.world,
                    &[],
                    &ops,
                    mode,
                );
            }
        }
    }
}
