/*
Copyright (C) 2025 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Blank nodes used as classes that the translator cannot parse as typed
//! `owl:Class`/`owl:Restriction` nodes
//! ([#837](https://github.com/daghovland/rdf-datalog/issues/837)).
//!
//! These used to become `owl:Thing`. In subclass position that asserts the
//! superclass for every individual. Now an untyped node whose own triples
//! identify the construct is parsed as that construct. Anything else used
//! as a class is rejected with
//! [`TranslatorError::MalformedClassExpression`].

use dag_rdf::{Datastore, IriReference};
use owl_ontology::{
    Axiom, ClassAxiom, ClassExpression, FullIri, Individual, ObjectPropertyExpression,
};
use rdf_owl_translator::{TranslatorError, rdf2owl};
use turtle::parse_turtle;

const PREFIXES: &str = "\
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
@prefix : <http://example.org/> .
";

fn translate(ttl: &str) -> Result<Vec<Axiom>, TranslatorError> {
    let mut ds = Datastore::new(1_000);
    let doc = format!("{PREFIXES}{ttl}");
    parse_turtle(&mut ds, doc.as_bytes()).expect("Turtle parse failed");
    rdf2owl(&mut ds).map(|d| d.ontology.axioms)
}

fn named(local: &str) -> FullIri {
    FullIri(IriReference(format!("http://example.org/{local}")))
}

fn class(local: &str) -> ClassExpression {
    ClassExpression::ClassName(named(local))
}

/// The subclass sides of every `SubClassOf(_, :B)` axiom.
fn subclasses_of_b(axioms: &[Axiom]) -> Vec<&ClassExpression> {
    axioms
        .iter()
        .filter_map(|ax| match ax {
            Axiom::AxiomClassAxiom(ClassAxiom::SubClassOf(_, sub, sup)) if *sup == class("B") => {
                Some(sub)
            }
            _ => None,
        })
        .collect()
}

fn assert_malformed(result: Result<Vec<Axiom>, TranslatorError>, what: &str) {
    match result {
        Err(TranslatorError::MalformedClassExpression(_)) => {}
        Err(other) => panic!("{what}: expected MalformedClassExpression, got {other:?}"),
        Ok(axioms) => panic!(
            "{what}: expected MalformedClassExpression, got Ok with subclasses of :B {:?}",
            subclasses_of_b(&axioms)
        ),
    }
}

// ── Inferred from the node's own triples ───────────────────────────────────

/// #426's literal one-line reproduction. The node has no `rdf:type`, and
/// its only `owl:oneOf` member is a literal. Read as an `ObjectOneOf` it has
/// no valid members (the #835 error); read as a data range it is not a class.
/// Either way it is invalid as a class, so the translation is rejected.
#[test]
#[ignore = "#837 red phase"]
fn untyped_one_of_literal_in_subclass_position_is_rejected() {
    assert_malformed(
        translate(r#"[ owl:oneOf ( "not an individual" ) ] rdfs:subClassOf :B ."#),
        "untyped owl:oneOf with only a literal member",
    );
}

#[test]
#[ignore = "#837 red phase"]
fn untyped_one_of_individuals_is_inferred_as_object_one_of() {
    let axioms = translate("[ owl:oneOf ( :a :b ) ] rdfs:subClassOf :B .").unwrap();
    assert_eq!(
        subclasses_of_b(&axioms),
        vec![&ClassExpression::ObjectOneOf(vec![
            Individual::NamedIndividual(named("a")),
            Individual::NamedIndividual(named("b")),
        ])]
    );
}

#[test]
#[ignore = "#837 red phase"]
fn untyped_intersection_of_is_inferred() {
    let axioms = translate("[ owl:intersectionOf ( :C :D ) ] rdfs:subClassOf :B .").unwrap();
    assert_eq!(
        subclasses_of_b(&axioms),
        vec![&ClassExpression::ObjectIntersectionOf(vec![
            class("C"),
            class("D"),
        ])]
    );
}

#[test]
#[ignore = "#837 red phase"]
fn untyped_complement_of_is_inferred() {
    let axioms = translate("[ owl:complementOf :C ] rdfs:subClassOf :B .").unwrap();
    assert_eq!(
        subclasses_of_b(&axioms),
        vec![&ClassExpression::ObjectComplementOf(Box::new(class("C")))]
    );
}

#[test]
#[ignore = "#837 red phase"]
fn untyped_some_values_from_restriction_is_inferred() {
    let axioms = translate(
        ":p a owl:ObjectProperty .
         [ owl:onProperty :p ; owl:someValuesFrom :C ] rdfs:subClassOf :B .",
    )
    .unwrap();
    assert_eq!(
        subclasses_of_b(&axioms),
        vec![&ClassExpression::ObjectSomeValuesFrom(
            ObjectPropertyExpression::NamedObjectProperty(named("p")),
            Box::new(class("C")),
        )]
    );
}

/// An untyped node nested inside a typed one resolves too: the outer
/// intersection's member is the untyped restriction, not `owl:Thing`.
#[test]
#[ignore = "#837 red phase"]
fn untyped_restriction_nested_in_typed_intersection_is_inferred() {
    let axioms = translate(
        ":p a owl:ObjectProperty .
         [ a owl:Class ;
           owl:intersectionOf ( :C [ owl:onProperty :p ; owl:someValuesFrom :D ] ) ]
             rdfs:subClassOf :B .",
    )
    .unwrap();
    assert_eq!(
        subclasses_of_b(&axioms),
        vec![&ClassExpression::ObjectIntersectionOf(vec![
            class("C"),
            ClassExpression::ObjectSomeValuesFrom(
                ObjectPropertyExpression::NamedObjectProperty(named("p")),
                Box::new(class("D")),
            ),
        ])]
    );
}

/// An untyped `owl:oneOf` of literals is a data-range shape (Table 12 of the
/// OWL 2 RDF mapping). Used only as a data range, it must not abort the
/// translation just because it would be an invalid `ObjectOneOf`.
#[test]
#[ignore = "#837 red phase"]
fn untyped_one_of_literals_used_as_data_range_is_accepted() {
    translate(r#":p a owl:DatatypeProperty ; rdfs:range [ owl:oneOf ( "a" "b" ) ] ."#)
        .expect("a data-range-shaped node used only as a data range must not be rejected");
}

// ── Rejected ────────────────────────────────────────────────────────────────

#[test]
#[ignore = "#837 red phase"]
fn restriction_without_restriction_predicate_is_rejected() {
    assert_malformed(
        translate(
            ":p a owl:ObjectProperty .
             [ a owl:Restriction ; owl:onProperty :p ] rdfs:subClassOf :B .",
        ),
        "owl:Restriction with owl:onProperty but no restriction predicate",
    );
}

#[test]
#[ignore = "#837 red phase"]
fn untyped_restriction_without_restriction_predicate_is_rejected() {
    assert_malformed(
        translate(
            ":p a owl:ObjectProperty .
             [ owl:onProperty :p ] rdfs:subClassOf :B .",
        ),
        "untyped node with owl:onProperty but no restriction predicate",
    );
}

#[test]
#[ignore = "#837 red phase"]
fn class_without_defining_triple_is_rejected() {
    assert_malformed(
        translate("[ a owl:Class ] rdfs:subClassOf :B ."),
        "owl:Class blank node without a defining triple",
    );
}

#[test]
#[ignore = "#837 red phase"]
fn blank_node_without_any_owl_construct_is_rejected() {
    assert_malformed(
        translate(r#"[ rdfs:label "x" ] rdfs:subClassOf :B ."#),
        "blank node without any OWL construct",
    );
}

#[test]
#[ignore = "#837 red phase"]
fn untyped_node_with_class_and_restriction_predicates_is_rejected() {
    assert_malformed(
        translate(
            ":p a owl:ObjectProperty .
             [ owl:oneOf ( :a ) ; owl:onProperty :p ; owl:someValuesFrom :C ]
                 rdfs:subClassOf :B .",
        ),
        "untyped node with both owl:oneOf and owl:onProperty",
    );
}

#[test]
#[ignore = "#837 red phase"]
fn untyped_node_with_two_class_constructors_is_rejected() {
    assert_malformed(
        translate("[ owl:unionOf ( :C :D ) ; owl:complementOf :E ] rdfs:subClassOf :B ."),
        "untyped node with both owl:unionOf and owl:complementOf",
    );
}

/// A rejected node nested in a typed expression rejects the whole
/// translation instead of becoming an `owl:Thing` member.
#[test]
#[ignore = "#837 red phase"]
fn unrecognised_blank_node_nested_in_typed_union_is_rejected() {
    assert_malformed(
        translate(
            r#"[ a owl:Class ; owl:unionOf ( :C [ rdfs:label "x" ] ) ] rdfs:subClassOf :B ."#,
        ),
        "unrecognised blank node as a member of a typed owl:unionOf",
    );
}

#[test]
#[ignore = "#837 red phase"]
fn literal_in_class_position_is_rejected() {
    assert_malformed(
        translate(r#":A rdfs:subClassOf "not a class" ."#),
        "literal used as a class",
    );
}

/// The unrecognised node is only an error when used as a class. The same
/// node as the object of an annotation-like triple is ignored as before.
#[test]
#[ignore = "#837 red phase"]
fn unrecognised_blank_node_not_used_as_class_is_accepted() {
    translate(r#":A a owl:Class ; :note [ rdfs:label "x" ] ."#)
        .expect("a blank node never used as a class must not be rejected");
}

// ── Scope boundary: unchanged behaviour ────────────────────────────────────

/// Anonymous data ranges (`rdf:type rdfs:Datatype`) used as a class keep the
/// existing data-range-as-class handling (`owl:Thing` with a warning). That
/// branch is tracked separately; this test only pins that #837 does not
/// change it.
#[test]
fn typed_anonymous_datatype_used_as_class_is_unchanged() {
    translate(":p rdfs:range [ a rdfs:Datatype ; owl:oneOf ( \"a\" \"b\" ) ] .")
        .expect("anonymous rdfs:Datatype handling is out of scope for #837");
}
