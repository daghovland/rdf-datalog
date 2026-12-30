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
//!
//! Typed or not, a node whose triples define more than one construct (two
//! class constructors, two restriction predicates, a constructor and a
//! restriction) is rejected the same way
//! ([#909](https://github.com/daghovland/rdf-datalog/issues/909)).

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
fn untyped_one_of_literal_in_subclass_position_is_rejected() {
    assert_malformed(
        translate(r#"[ owl:oneOf ( "not an individual" ) ] rdfs:subClassOf :B ."#),
        "untyped owl:oneOf with only a literal member",
    );
}

#[test]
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
fn untyped_complement_of_is_inferred() {
    let axioms = translate("[ owl:complementOf :C ] rdfs:subClassOf :B .").unwrap();
    assert_eq!(
        subclasses_of_b(&axioms),
        vec![&ClassExpression::ObjectComplementOf(Box::new(class("C")))]
    );
}

#[test]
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
fn untyped_one_of_literals_used_as_data_range_is_accepted() {
    translate(r#":p a owl:DatatypeProperty ; rdfs:range [ owl:oneOf ( "a" "b" ) ] ."#)
        .expect("a data-range-shaped node used only as a data range must not be rejected");
}

// ── Rejected ────────────────────────────────────────────────────────────────

#[test]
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
fn class_without_defining_triple_is_rejected() {
    assert_malformed(
        translate("[ a owl:Class ] rdfs:subClassOf :B ."),
        "owl:Class blank node without a defining triple",
    );
}

#[test]
fn blank_node_without_any_owl_construct_is_rejected() {
    assert_malformed(
        translate(r#"[ rdfs:label "x" ] rdfs:subClassOf :B ."#),
        "blank node without any OWL construct",
    );
}

#[test]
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
fn untyped_node_with_two_class_constructors_is_rejected() {
    assert_malformed(
        translate("[ owl:unionOf ( :C :D ) ; owl:complementOf :E ] rdfs:subClassOf :B ."),
        "untyped node with both owl:unionOf and owl:complementOf",
    );
}

#[test]
fn untyped_node_with_two_union_of_lists_is_rejected() {
    assert_malformed(
        translate("[ owl:unionOf ( :C :D ) , ( :E :F ) ] rdfs:subClassOf :B ."),
        "untyped node with two owl:unionOf lists",
    );
}

// ── Typed nodes with several defining triples (#909) ───────────────────────
//
// OWL 2 Mapping to RDF Graphs §3.2.5 requires every triple to be consumed.
// A typed node with two defining triples used to be translated from
// whichever came first in index order, and the other was dropped.

#[test]
fn typed_class_with_two_class_constructors_is_rejected() {
    assert_malformed(
        translate(
            "[ a owl:Class ; owl:unionOf ( :C :D ) ; owl:complementOf :E ]
                 rdfs:subClassOf :B .",
        ),
        "owl:Class with both owl:unionOf and owl:complementOf",
    );
}

#[test]
fn typed_class_with_two_union_of_lists_is_rejected() {
    assert_malformed(
        translate("[ a owl:Class ; owl:unionOf ( :C :D ) , ( :E :F ) ] rdfs:subClassOf :B ."),
        "owl:Class with two owl:unionOf lists",
    );
}

#[test]
fn typed_class_with_intersection_of_and_one_of_is_rejected() {
    assert_malformed(
        translate(
            "[ a owl:Class ; owl:intersectionOf ( :C :D ) ; owl:oneOf ( :a ) ]
                 rdfs:subClassOf :B .",
        ),
        "owl:Class with both owl:intersectionOf and owl:oneOf",
    );
}

/// The error surfaces through any axiom that uses the node, not only
/// `rdfs:subClassOf`.
#[test]
fn typed_class_with_two_class_constructors_in_equivalent_class_is_rejected() {
    assert_malformed(
        translate(
            ":A owl:equivalentClass
                 [ a owl:Class ; owl:unionOf ( :C :D ) ; owl:complementOf :E ] .",
        ),
        "owl:Class with two constructors as an owl:equivalentClass object",
    );
}

/// Nested in a well-formed expression, the malformed node rejects the whole
/// translation instead of becoming one of the outer expression's members.
#[test]
fn typed_class_with_two_class_constructors_nested_in_union_is_rejected() {
    assert_malformed(
        translate(
            "[ a owl:Class ;
               owl:unionOf ( :C [ a owl:Class ; owl:unionOf ( :D :E ) ; owl:complementOf :F ] ) ]
                 rdfs:subClassOf :B .",
        ),
        "owl:Class with two constructors nested in a typed owl:unionOf",
    );
}

#[test]
fn typed_class_with_two_class_constructors_in_disjoint_with_is_rejected() {
    assert_malformed(
        translate(
            ":A owl:disjointWith
                 [ a owl:Class ; owl:unionOf ( :C :D ) ; owl:complementOf :E ] .",
        ),
        "owl:Class with two constructors as an owl:disjointWith object",
    );
}

#[test]
fn typed_class_with_two_class_constructors_as_domain_is_rejected() {
    assert_malformed(
        translate(
            ":p a owl:ObjectProperty ;
                rdfs:domain [ a owl:Class ; owl:unionOf ( :C :D ) ; owl:complementOf :E ] .",
        ),
        "owl:Class with two constructors as an rdfs:domain",
    );
}

#[test]
fn typed_class_with_class_constructor_and_restriction_is_rejected() {
    assert_malformed(
        translate(
            ":p a owl:ObjectProperty .
             [ a owl:Class ; owl:unionOf ( :C :D ) ; owl:onProperty :p ; owl:someValuesFrom :E ]
                 rdfs:subClassOf :B .",
        ),
        "owl:Class with both owl:unionOf and owl:onProperty",
    );
}

#[test]
fn restriction_with_class_constructor_is_rejected() {
    assert_malformed(
        translate(
            ":p a owl:ObjectProperty .
             [ a owl:Restriction ; owl:onProperty :p ; owl:someValuesFrom :E ;
               owl:unionOf ( :C :D ) ] rdfs:subClassOf :B .",
        ),
        "owl:Restriction with an owl:unionOf",
    );
}

/// A restriction node that is also typed `owl:Class` (as after RDFS
/// materialisation, `owl:Restriction rdfs:subClassOf owl:Class`) but has no
/// class constructor is still a plain restriction.
#[test]
fn restriction_also_typed_class_is_accepted() {
    let axioms = translate(
        ":p a owl:ObjectProperty .
         [ a owl:Restriction , owl:Class ; owl:onProperty :p ; owl:someValuesFrom :C ]
             rdfs:subClassOf :B .",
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

/// As for untyped nodes (#837), the error is raised only when the node is
/// used as a class.
#[test]
fn typed_class_with_two_class_constructors_not_used_as_class_is_accepted() {
    translate(
        ":A a owl:Class ;
            :note [ a owl:Class ; owl:unionOf ( :C :D ) ; owl:complementOf :E ] .",
    )
    .expect("a malformed owl:Class node never used as a class must not be rejected");
}

#[test]
fn restriction_with_some_and_all_values_from_is_rejected() {
    assert_malformed(
        translate(
            ":p a owl:ObjectProperty .
             [ a owl:Restriction ; owl:onProperty :p ;
               owl:someValuesFrom :C ; owl:allValuesFrom :D ] rdfs:subClassOf :B .",
        ),
        "owl:Restriction with both owl:someValuesFrom and owl:allValuesFrom",
    );
}

#[test]
fn restriction_with_two_some_values_from_objects_is_rejected() {
    assert_malformed(
        translate(
            ":p a owl:ObjectProperty .
             [ a owl:Restriction ; owl:onProperty :p ; owl:someValuesFrom :C , :D ]
                 rdfs:subClassOf :B .",
        ),
        "owl:Restriction with two owl:someValuesFrom objects",
    );
}

#[test]
fn restriction_with_two_on_property_objects_is_rejected() {
    assert_malformed(
        translate(
            ":p a owl:ObjectProperty . :q a owl:ObjectProperty .
             [ a owl:Restriction ; owl:onProperty :p , :q ; owl:someValuesFrom :C ]
                 rdfs:subClassOf :B .",
        ),
        "owl:Restriction with two owl:onProperty objects",
    );
}

#[test]
fn restriction_with_on_property_and_on_properties_is_rejected() {
    assert_malformed(
        translate(
            ":p a owl:DatatypeProperty . :q a owl:DatatypeProperty .
             [ a owl:Restriction ; owl:onProperty :p ; owl:onProperties ( :q ) ;
               owl:someValuesFrom xsd:string ] rdfs:subClassOf :B .",
        ),
        "owl:Restriction with both owl:onProperty and owl:onProperties",
    );
}

#[test]
fn restriction_with_cardinality_and_min_cardinality_is_rejected() {
    assert_malformed(
        translate(
            ":p a owl:ObjectProperty .
             [ a owl:Restriction ; owl:onProperty :p ;
               owl:cardinality \"1\"^^xsd:nonNegativeInteger ;
               owl:minCardinality \"1\"^^xsd:nonNegativeInteger ] rdfs:subClassOf :B .",
        ),
        "owl:Restriction with both owl:cardinality and owl:minCardinality",
    );
}

/// `owl:onClass` belongs only with a qualified cardinality. With
/// `owl:someValuesFrom` it used to be dropped silently.
#[test]
fn restriction_with_on_class_and_some_values_from_is_rejected() {
    assert_malformed(
        translate(
            ":p a owl:ObjectProperty .
             [ a owl:Restriction ; owl:onProperty :p ;
               owl:someValuesFrom :C ; owl:onClass :D ] rdfs:subClassOf :B .",
        ),
        "owl:Restriction with both owl:someValuesFrom and owl:onClass",
    );
}

#[test]
fn untyped_restriction_with_some_and_all_values_from_is_rejected() {
    assert_malformed(
        translate(
            ":p a owl:ObjectProperty .
             [ owl:onProperty :p ; owl:someValuesFrom :C ; owl:allValuesFrom :D ]
                 rdfs:subClassOf :B .",
        ),
        "untyped restriction with both owl:someValuesFrom and owl:allValuesFrom",
    );
}

/// The shape check must not reject a well-formed qualified cardinality
/// restriction, which legitimately has three restriction triples.
#[test]
fn qualified_cardinality_restriction_is_accepted() {
    let axioms = translate(
        ":p a owl:ObjectProperty .
         [ a owl:Restriction ; owl:onProperty :p ; owl:onClass :C ;
           owl:minQualifiedCardinality \"2\"^^xsd:nonNegativeInteger ] rdfs:subClassOf :B .",
    )
    .unwrap();
    assert_eq!(
        subclasses_of_b(&axioms),
        vec![&ClassExpression::ObjectMinQualifiedCardinality(
            2u32.into(),
            ObjectPropertyExpression::NamedObjectProperty(named("p")),
            Box::new(class("C")),
        )]
    );
}

/// A rejected node nested in a typed expression rejects the whole
/// translation instead of becoming an `owl:Thing` member.
#[test]
fn unrecognised_blank_node_nested_in_typed_union_is_rejected() {
    assert_malformed(
        translate(
            r#"[ a owl:Class ; owl:unionOf ( :C [ rdfs:label "x" ] ) ] rdfs:subClassOf :B ."#,
        ),
        "unrecognised blank node as a member of a typed owl:unionOf",
    );
}

#[test]
fn literal_in_class_position_is_rejected() {
    assert_malformed(
        translate(r#":A rdfs:subClassOf "not a class" ."#),
        "literal used as a class",
    );
}

/// The unrecognised node is only an error when used as a class. The same
/// node as the object of an annotation-like triple is ignored as before.
#[test]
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
