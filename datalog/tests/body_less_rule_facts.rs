/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! A fact from a body-less rule (`a p b.`) is a derived fact: it goes when its
//! rule is retracted, unless the same quad is also a base fact. See
//! [#913](https://github.com/daghovland/rdf-datalog/issues/913) and decision 34
//! (`backlog/decisions/decision-34.ttl`).

use dag_rdf::{
    DEFAULT_GRAPH_ELEMENT_ID, Datastore, IriReference, Quad, QuadPattern, RdfResource, Term,
};
use datalog::{IncrementalReasoner, Rule, RuleAtom, RuleHead, evaluate_rules};

fn id(ds: &mut Datastore, name: &str) -> u32 {
    ds.resources
        .add_node_resource(RdfResource::Iri(IriReference(format!(
            "http://example.org/{name}"
        ))))
}

fn quad(ds: &mut Datastore, s: &str, p: &str, o: &str) -> Quad {
    Quad {
        triple_id: DEFAULT_GRAPH_ELEMENT_ID,
        subject: id(ds, s),
        predicate: id(ds, p),
        obj: id(ds, o),
    }
}

/// The body-less rule `s p o.`
fn fact_rule(q: Quad) -> Rule {
    Rule {
        head: RuleHead::NormalHead(QuadPattern {
            graph: Term::Resource(q.triple_id),
            subject: Term::Resource(q.subject),
            predicate: Term::Resource(q.predicate),
            object: Term::Resource(q.obj),
        }),
        body: vec![],
    }
}

fn edge(predicate: u32) -> QuadPattern {
    QuadPattern {
        graph: Term::Resource(DEFAULT_GRAPH_ELEMENT_ID),
        subject: Term::Variable("x".to_string()),
        predicate: Term::Resource(predicate),
        object: Term::Variable("y".to_string()),
    }
}

/// `?x to ?y :- ?x from ?y.`
fn copy_rule(ds: &mut Datastore, from: &str, to: &str) -> Rule {
    Rule {
        head: RuleHead::NormalHead(edge(id(ds, to))),
        body: vec![RuleAtom::PositivePattern(edge(id(ds, from)))],
    }
}

/// `None` if `q` is absent, `Some(true)` if it is a base fact, `Some(false)` if
/// it is derived.
fn status(ds: &Datastore, q: &Quad) -> Option<bool> {
    ds.named_graphs
        .contains(q)
        .then(|| ds.named_graphs.is_extensional(q))
}

const BASE: Option<bool> = Some(true);
const DERIVED: Option<bool> = Some(false);

/// Adds `n` base facts that `copy_rule(pad, padded)` turns into derived facts,
/// so that retracting one fact stays below the reasoner's threshold for a full
/// re-materialisation.
fn add_padding(ds: &mut Datastore, n: usize) -> Rule {
    for i in 0..n {
        let q = quad(ds, &format!("s{i}"), "pad", &format!("o{i}"));
        ds.named_graphs.add_quad(q);
    }
    copy_rule(ds, "pad", "padded")
}

#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/913"]
fn one_shot_evaluation_marks_a_rule_fact_as_derived() {
    let mut ds = Datastore::new(100);
    let fact = quad(&mut ds, "a", "p", "b");
    evaluate_rules(vec![fact_rule(fact)], &mut ds).unwrap();
    assert_eq!(status(&ds, &fact), DERIVED);
}

#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/913"]
fn incremental_reasoner_marks_a_rule_fact_as_derived() {
    let mut ds = Datastore::new(100);
    let fact = quad(&mut ds, "a", "p", "b");
    IncrementalReasoner::new(vec![fact_rule(fact)], &mut ds).unwrap();
    assert_eq!(status(&ds, &fact), DERIVED);
}

/// A rule fact stays derived when a later insertion or a rebuild seeds it again.
#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/913"]
fn a_rule_fact_stays_derived_after_insertion_and_rebuild() {
    let mut ds = Datastore::new(100);
    let fact = quad(&mut ds, "a", "p", "b");
    let copy = copy_rule(&mut ds, "p", "q");
    let mut reasoner = IncrementalReasoner::new(vec![fact_rule(fact), copy], &mut ds).unwrap();

    let inserted = quad(&mut ds, "c", "p", "d");
    reasoner.apply_insertions(&mut ds, &[inserted]).unwrap();
    assert_eq!(status(&ds, &fact), DERIVED, "after an insertion");

    reasoner.rebuild_from_base(&mut ds).unwrap();
    assert_eq!(status(&ds, &fact), DERIVED, "after a rebuild");
    assert_eq!(status(&ds, &inserted), BASE);
}

/// Retracting the rule takes the fact and everything derived from it, on the
/// incremental path.
#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/913"]
fn retracting_the_rule_removes_its_fact_and_consequences_incrementally() {
    let mut ds = Datastore::new(100);
    let fact = quad(&mut ds, "a", "p", "b");
    let consequence = quad(&mut ds, "a", "q", "b");
    let copy = copy_rule(&mut ds, "p", "q");
    let padding = add_padding(&mut ds, 20);
    let mut reasoner =
        IncrementalReasoner::new(vec![fact_rule(fact), copy, padding], &mut ds).unwrap();
    assert_eq!(status(&ds, &consequence), DERIVED);

    reasoner
        .apply_rule_deletions(&mut ds, &[fact_rule(fact)])
        .unwrap();

    assert_eq!(
        reasoner.fallback_count(),
        0,
        "must use the incremental path"
    );
    assert_eq!(status(&ds, &fact), None);
    assert_eq!(status(&ds, &consequence), None);
}

/// The same, on the full re-materialisation path (no padding, so the retraction
/// affects most of the derived facts).
#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/913"]
fn retracting_the_rule_removes_its_fact_and_consequences_on_full_rebuild() {
    let mut ds = Datastore::new(100);
    let fact = quad(&mut ds, "a", "p", "b");
    let consequence = quad(&mut ds, "a", "q", "b");
    let copy = copy_rule(&mut ds, "p", "q");
    let mut reasoner = IncrementalReasoner::new(vec![fact_rule(fact), copy], &mut ds).unwrap();

    reasoner
        .apply_rule_deletions(&mut ds, &[fact_rule(fact)])
        .unwrap();

    assert_eq!(reasoner.fallback_count(), 1, "must use the full rebuild");
    assert_eq!(status(&ds, &fact), None);
    assert_eq!(status(&ds, &consequence), None);
}

/// Another rule still derives the quad, so it stays, as a derived fact.
#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/913"]
fn a_rule_fact_with_another_derivation_survives_as_derived() {
    let mut ds = Datastore::new(100);
    let fact = quad(&mut ds, "a", "p", "b");
    let source = quad(&mut ds, "a", "r", "b");
    ds.named_graphs.add_quad(source);
    let copy = copy_rule(&mut ds, "r", "p");
    let mut reasoner = IncrementalReasoner::new(vec![fact_rule(fact), copy], &mut ds).unwrap();

    reasoner
        .apply_rule_deletions(&mut ds, &[fact_rule(fact)])
        .unwrap();

    assert_eq!(status(&ds, &fact), DERIVED);
}

/// A rule added to a running reasoner gives a derived fact, and can be
/// retracted again.
#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/913"]
fn a_fact_rule_can_be_added_and_retracted_at_runtime() {
    let mut ds = Datastore::new(100);
    let fact = quad(&mut ds, "a", "p", "b");
    let padding = add_padding(&mut ds, 20);
    let mut reasoner = IncrementalReasoner::new(vec![padding], &mut ds).unwrap();

    reasoner
        .apply_rule_insertions(&mut ds, &[fact_rule(fact)])
        .unwrap();
    assert_eq!(status(&ds, &fact), DERIVED);

    reasoner
        .apply_rule_deletions(&mut ds, &[fact_rule(fact)])
        .unwrap();
    assert_eq!(status(&ds, &fact), None);
}

/// Deleting the base fact leaves the quad, now only as the rule's derived fact.
#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/913"]
fn deleting_the_base_fact_leaves_the_rule_fact_as_derived() {
    let mut ds = Datastore::new(100);
    let fact = quad(&mut ds, "a", "p", "b");
    ds.named_graphs.add_quad(fact);
    let padding = add_padding(&mut ds, 20);
    let mut reasoner = IncrementalReasoner::new(vec![fact_rule(fact), padding], &mut ds).unwrap();

    reasoner.apply_deletions(&mut ds, &[fact]).unwrap();

    assert_eq!(status(&ds, &fact), DERIVED);
}

/// Decision 34's exception. Passes already; guards against the fix turning base
/// facts into derived ones.
#[test]
fn a_rule_fact_that_is_also_a_base_fact_survives_retraction() {
    let mut ds = Datastore::new(100);
    let fact = quad(&mut ds, "a", "p", "b");
    ds.named_graphs.add_quad(fact);
    let padding = add_padding(&mut ds, 20);
    let mut reasoner = IncrementalReasoner::new(vec![fact_rule(fact), padding], &mut ds).unwrap();
    assert_eq!(status(&ds, &fact), BASE, "before the retraction");

    reasoner
        .apply_rule_deletions(&mut ds, &[fact_rule(fact)])
        .unwrap();

    assert_eq!(status(&ds, &fact), BASE, "after the retraction");
}
