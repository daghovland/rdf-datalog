/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! One test per rule of the OWL 2 RL/RDF rule set
//! (<https://www.w3.org/TR/owl2-profiles/#Reasoning_in_OWL_2_RL_and_RDF_Graphs_using_Rules>),
//! named after the W3C rule it covers. Each checks that the conclusion is
//! derived, and that a near miss derives nothing.
//!
//! So far this covers the property axioms of
//! [#942](https://github.com/daghovland/rdf-datalog/issues/942).

use dag_rdf::{DEFAULT_GRAPH_ELEMENT_ID, Datastore, GraphElement, IriReference, Quad, RdfResource};
use datalog::{IncrementalReasoner, ReasoningError, evaluate_rules};
use owl2rl2datalog::{assert_abox, owl2datalog};
use rdf_owl_translator::rdf2owl;
use turtle::parse_turtle;

const PREFIXES: &str = "
@prefix : <http://ex/> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
:p a owl:ObjectProperty . :q a owl:ObjectProperty . :r a owl:ObjectProperty .
:d a owl:DatatypeProperty . :e a owl:DatatypeProperty . :f a owl:DatatypeProperty .
";

/// Parses `ttl` as both ontology and data, and compiles its axioms to rules.
fn compile(ttl: &str) -> (Datastore, Vec<datalog::Rule>) {
    let mut ds = Datastore::new(1_000);
    parse_turtle(&mut ds, format!("{PREFIXES}{ttl}").as_bytes()).expect("valid Turtle");
    let ontology = rdf2owl(&mut ds).expect("valid ontology").ontology;
    let rules = owl2datalog(&mut ds.resources, &ontology);
    (ds, rules)
}

fn reason(ttl: &str) -> Result<Datastore, ReasoningError> {
    let (mut ds, rules) = compile(ttl);
    evaluate_rules(rules, &mut ds)?;
    Ok(ds)
}

/// The same for OWL functional syntax, which can express axioms over more than
/// two properties and over inverse properties directly.
fn reason_functional(axioms: &str) -> Result<Datastore, ReasoningError> {
    let ontology = owl_functional_parser::parse(&format!(
        "Prefix(:=<http://ex/>)\nOntology(<http://ex/o>\n{axioms}\n)"
    ))
    .expect("valid functional syntax");
    let mut ds = Datastore::new(1_000);
    let report = assert_abox(&mut ds, &ontology);
    assert!(report.skipped.is_empty(), "{report:?}");
    let rules = owl2datalog(&mut ds.resources, &ontology);
    evaluate_rules(rules, &mut ds)?;
    Ok(ds)
}

fn iri(ds: &mut Datastore, name: &str) -> u32 {
    ds.resources
        .add_node_resource(RdfResource::Iri(IriReference(format!("http://ex/{name}"))))
}

fn quad(ds: &mut Datastore, s: &str, p: &str, o: &str) -> Quad {
    Quad {
        triple_id: DEFAULT_GRAPH_ELEMENT_ID,
        subject: iri(ds, s),
        predicate: iri(ds, p),
        obj: iri(ds, o),
    }
}

/// `:s :p :o` is in the store.
fn holds(ds: &mut Datastore, s: &str, p: &str, o: &str) -> bool {
    let q = quad(ds, s, p, o);
    ds.named_graphs.contains(&q)
}

/// Every string value of `:s :p ?v`.
fn strings(ds: &mut Datastore, s: &str, p: &str) -> Vec<String> {
    let (s, p) = (iri(ds, s), iri(ds, p));
    ds.named_graphs
        .get_all_quads()
        .filter(|q| q.subject == s && q.predicate == p)
        .map(|q| match ds.resources.get_graph_element(q.obj) {
            GraphElement::GraphLiteral(l) => l.to_string(),
            other => panic!("expected a literal, got {other:?}"),
        })
        .collect()
}

#[track_caller]
fn assert_inconsistent(ttl: &str) {
    let result = reason(ttl).map(|_| ());
    assert!(
        matches!(result, Err(ReasoningError::Contradiction(_))),
        "expected a contradiction, got {result:?}"
    );
}

#[track_caller]
fn assert_consistent(ttl: &str) {
    if let Err(e) = reason(ttl) {
        panic!("expected no contradiction, got {e}");
    }
}

// ── prp-eqp1, prp-eqp2: owl:equivalentProperty ───────────────────────────────

#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/942"]
fn prp_eqp_equivalent_object_properties_derive_each_other() {
    let mut ds =
        reason(":p owl:equivalentProperty :q . :a :p :b . :c :q :d1 . :x :r :y .").unwrap();
    assert!(holds(&mut ds, "a", "q", "b"), "prp-eqp1");
    assert!(holds(&mut ds, "c", "p", "d1"), "prp-eqp2");
    assert!(!holds(&mut ds, "b", "q", "a"), "the direction is kept");
    assert!(!holds(&mut ds, "x", "p", "y"), "unrelated property");
}

#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/942"]
fn prp_eqp_equivalent_data_properties_derive_each_other() {
    let mut ds = reason(":d owl:equivalentProperty :e . :a :d \"1\" . :b :e \"2\" .").unwrap();
    assert_eq!(strings(&mut ds, "a", "e").len(), 1, "prp-eqp1");
    assert_eq!(strings(&mut ds, "b", "d").len(), 1, "prp-eqp2");
    assert_eq!(strings(&mut ds, "b", "e").len(), 1, "no value moves to b");
}

#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/942"]
fn prp_eqp_more_than_two_equivalent_properties() {
    let mut ds =
        reason_functional("EquivalentObjectProperties(:p :q :r) ObjectPropertyAssertion(:r :a :b)")
            .unwrap();
    assert!(holds(&mut ds, "a", "p", "b"));
    assert!(holds(&mut ds, "a", "q", "b"));
}

#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/942"]
fn prp_eqp_property_equivalent_to_an_inverse() {
    let mut ds = reason_functional(
        "EquivalentObjectProperties(:q ObjectInverseOf(:p))
         ObjectPropertyAssertion(:p :a :b) ObjectPropertyAssertion(:q :c :e1)",
    )
    .unwrap();
    assert!(holds(&mut ds, "b", "q", "a"));
    assert!(holds(&mut ds, "e1", "p", "c"));
    assert!(!holds(&mut ds, "a", "q", "b"));
}

/// The two rules support each other in a cycle, so deleting the only base fact
/// must remove both derived facts.
#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/942"]
fn prp_eqp_consequences_go_when_the_base_fact_is_deleted() {
    let (mut ds, rules) = compile(":p owl:equivalentProperty :q . :q owl:equivalentProperty :r .");
    let base = quad(&mut ds, "a", "p", "b");
    ds.named_graphs.add_quad(base);
    let mut reasoner = IncrementalReasoner::new(rules, &mut ds).unwrap();
    assert!(holds(&mut ds, "a", "r", "b"));

    reasoner.apply_deletions(&mut ds, &[base]).unwrap();

    for p in ["p", "q", "r"] {
        assert!(!holds(&mut ds, "a", p, "b"), "a {p} b must be gone");
    }
}

// ── prp-inv1, prp-inv2: owl:inverseOf ────────────────────────────────────────

#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/942"]
fn prp_inv_inverse_properties_derive_each_other_reversed() {
    let mut ds = reason(":p owl:inverseOf :q . :a :p :b . :c :q :e1 .").unwrap();
    assert!(holds(&mut ds, "b", "q", "a"), "prp-inv1");
    assert!(holds(&mut ds, "e1", "p", "c"), "prp-inv2");
    assert!(!holds(&mut ds, "a", "q", "b"), "must be reversed");
}

/// `[ owl:inverseOf :p ]` names the inverse of `:p`; it says nothing by itself.
/// Passes already; guards against rules that derive a fact from itself.
#[test]
fn prp_inv_an_inverse_expression_alone_gives_no_rule() {
    let (_, without) = compile("");
    let (_, with) = compile("[] owl:inverseOf :p .");
    assert_eq!(with.len(), without.len());
}

// ── prp-pdw, prp-adp: disjoint properties ────────────────────────────────────

#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/942"]
fn prp_pdw_disjoint_object_properties() {
    let axiom = ":p owl:propertyDisjointWith :q . ";
    assert_consistent(&format!("{axiom} :a :p :b . :b :q :a . :a :q :c ."));
    assert_inconsistent(&format!("{axiom} :a :p :b ; :q :b ."));
}

#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/942"]
fn prp_pdw_disjoint_data_properties() {
    let axiom = ":d owl:propertyDisjointWith :e . ";
    assert_consistent(&format!("{axiom} :a :d \"1\" ; :e \"2\" ."));
    assert_inconsistent(&format!("{axiom} :a :d \"1\" ; :e \"1\" ."));
}

#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/942"]
fn prp_adp_all_disjoint_object_properties_are_disjoint_pairwise() {
    let axiom = "[] a owl:AllDisjointProperties ; owl:members (:p :q :r) . ";
    assert_consistent(&format!("{axiom} :a :p :b ; :q :c ; :r :e1 ."));
    for (x, y) in [("p", "q"), ("p", "r"), ("q", "r")] {
        assert_inconsistent(&format!("{axiom} :a :{x} :b ; :{y} :b ."));
    }
}

#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/942"]
fn prp_adp_all_disjoint_data_properties_are_disjoint_pairwise() {
    let axiom = "[] a owl:AllDisjointProperties ; owl:members (:d :e :f) . ";
    assert_consistent(&format!("{axiom} :a :d \"1\" ; :e \"2\" ; :f \"3\" ."));
    for (x, y) in [("d", "e"), ("d", "f"), ("e", "f")] {
        assert_inconsistent(&format!("{axiom} :a :{x} \"1\" ; :{y} \"1\" ."));
    }
}

// ── prp-irp, prp-asyp ────────────────────────────────────────────────────────

#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/942"]
fn prp_irp_irreflexive_property() {
    let axiom = ":p a owl:IrreflexiveProperty . ";
    assert_consistent(&format!("{axiom} :a :p :b . :b :p :a . :a :q :a ."));
    assert_inconsistent(&format!("{axiom} :a :p :a ."));
}

#[test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/942"]
fn prp_asyp_asymmetric_property() {
    let axiom = ":p a owl:AsymmetricProperty . ";
    assert_consistent(&format!("{axiom} :a :p :b . :b :p :c . :b :q :a ."));
    assert_inconsistent(&format!("{axiom} :a :p :b . :b :p :a ."));
    assert_inconsistent(&format!("{axiom} :a :p :a ."));
}
