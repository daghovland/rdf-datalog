/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Round-trip tests for `owl_functional_parser::serialize` (issue
//! [#181](https://github.com/daghovland/rdf-datalog/issues/181)).
//!
//! Pattern, per `docs/plans/OWL_FUNCTIONAL_SYNTAX_PARSER_PLAN.md`'s
//! "Serialiser" section: parse a `.ofn` snippet, serialize the resulting
//! `Ontology`, re-parse the serialized text, and compare the *axiom set* (a
//! `HashSet<Axiom>`) of the original and the round-tripped `Ontology` — not
//! the exact text, since `owl_ontology::Axiom` doesn't guarantee any
//! particular literal formatting round-trips byte-for-byte (e.g. numeric
//! literal lexical forms). `Ontology` carries no `PartialEq`/`Eq` of its own,
//! so the comparison is built from `ontology.axioms` (the built-in
//! declarations from `all_axioms()` are deliberately excluded — they are not
//! serialized, and both sides would otherwise trivially agree on them
//! anyway).
//!
//! Unlike `manchester_parser`'s equivalent suite, axiom order (and therefore
//! anonymous-individual first-occurrence order) is preserved exactly by this
//! serializer (no entity-grouping pass — see the plan doc), so fixtures with
//! more than one anonymous individual are not avoided here.

use owl_ontology::Ontology;
use std::collections::HashSet;

/// The axioms as text, without blank node scopes: every parse has its own.
fn axioms(ontology: &Ontology) -> HashSet<String> {
    let without_scopes = |text: String| {
        let parts = text.split("scope: ");
        let parts = parts.map(|part| part.trim_start_matches(|c: char| c.is_ascii_digit()));
        parts.collect::<String>()
    };
    let axioms = ontology.axioms.iter();
    axioms.map(|a| without_scopes(format!("{a:?}"))).collect()
}

/// Parses `input`, serializes the result, re-parses the serialization, and
/// asserts the axiom sets of the original and round-tripped ontologies are
/// equal. Returns the serialized text so callers can add extra assertions.
fn assert_roundtrip(input: &str) -> String {
    let onto = owl_functional_parser::parse(input).unwrap_or_else(|e| panic!("parse failed: {e}"));
    let original = axioms(&onto);
    let text = owl_functional_parser::serialize(&onto);
    let reparsed = owl_functional_parser::parse(&text)
        .unwrap_or_else(|e| panic!("re-parse of serialized output failed: {e}\n---\n{text}"));
    let round_tripped = axioms(&reparsed);
    assert_eq!(
        original, round_tripped,
        "axiom sets differ after round-trip; serialized text was:\n{text}"
    );
    text
}

// ── Header ────────────────────────────────────────────────────────────────

#[test]
fn roundtrips_empty_unnamed_ontology() {
    assert_roundtrip("Ontology()");
}

#[test]
fn roundtrips_named_ontology_with_version_iri() {
    let text =
        assert_roundtrip("Ontology(<http://example.org/onto> <http://example.org/onto/1.0.0>)");
    assert!(text.contains("http://example.org/onto"));
}

#[test]
fn roundtrips_ontology_with_import() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             Import(<http://example.org/other>)\n\
         )",
    );
}

#[test]
fn roundtrips_ontology_level_annotation() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             Annotation(<http://www.w3.org/2000/01/rdf-schema#label> \"My Ontology\")\n\
         )",
    );
}

// ── Declarations ─────────────────────────────────────────────────────────

#[test]
fn roundtrips_all_six_declaration_kinds() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             Declaration(Class(<http://example.org/Pizza>))\n\
             Declaration(Datatype(<http://example.org/MyDatatype>))\n\
             Declaration(ObjectProperty(<http://example.org/hasTopping>))\n\
             Declaration(DataProperty(<http://example.org/hasAge>))\n\
             Declaration(AnnotationProperty(<http://example.org/comment>))\n\
             Declaration(NamedIndividual(<http://example.org/fido>))\n\
         )",
    );
}

#[test]
fn roundtrips_declaration_with_annotation() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             Declaration(Annotation(<http://www.w3.org/2000/01/rdf-schema#label> \"Pizza\") Class(<http://example.org/Pizza>))\n\
         )",
    );
}

// ── Class expressions (via SubClassOf) ──────────────────────────────────

#[test]
fn roundtrips_intersection_union_complement() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             SubClassOf(<http://example.org/Pizza> ObjectIntersectionOf(<http://example.org/Food> ObjectComplementOf(<http://example.org/Drink>)))\n\
             SubClassOf(<http://example.org/Pizza> ObjectUnionOf(<http://example.org/Food> <http://example.org/Drink>))\n\
         )",
    );
}

#[test]
fn roundtrips_object_one_of() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             SubClassOf(<http://example.org/Weekday> ObjectOneOf(<http://example.org/Mon> <http://example.org/Tue>))\n\
         )",
    );
}

#[test]
fn roundtrips_object_restrictions() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             SubClassOf(<http://example.org/Pizza> ObjectSomeValuesFrom(<http://example.org/hasTopping> <http://example.org/Topping>))\n\
             SubClassOf(<http://example.org/Pizza> ObjectAllValuesFrom(<http://example.org/hasTopping> <http://example.org/Topping>))\n\
             SubClassOf(<http://example.org/Pizza> ObjectHasValue(<http://example.org/hasTopping> <http://example.org/Mozzarella>))\n\
             SubClassOf(<http://example.org/Pizza> ObjectHasSelf(<http://example.org/likes>))\n\
         )",
    );
}

#[test]
fn roundtrips_object_cardinalities_qualified_and_unqualified() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             SubClassOf(<http://example.org/Pizza> ObjectMinCardinality(1 <http://example.org/hasTopping>))\n\
             SubClassOf(<http://example.org/Pizza> ObjectMaxCardinality(3 <http://example.org/hasTopping> <http://example.org/Topping>))\n\
             SubClassOf(<http://example.org/Pizza> ObjectExactCardinality(2 <http://example.org/hasTopping>))\n\
         )",
    );
}

#[test]
fn roundtrips_data_restrictions() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             SubClassOf(<http://example.org/Adult> DataSomeValuesFrom(<http://example.org/hasAge> <http://www.w3.org/2001/XMLSchema#integer>))\n\
             SubClassOf(<http://example.org/Adult> DataHasValue(<http://example.org/hasAge> \"42\"^^<http://www.w3.org/2001/XMLSchema#integer>))\n\
             SubClassOf(<http://example.org/Adult> DataMinCardinality(1 <http://example.org/hasAge>))\n\
             SubClassOf(<http://example.org/Adult> DataMaxCardinality(3 <http://example.org/hasAge> <http://www.w3.org/2001/XMLSchema#integer>))\n\
         )",
    );
}

#[test]
fn roundtrips_nested_class_expression() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             EquivalentClasses(<http://example.org/Pizza> ObjectIntersectionOf(<http://example.org/Food> ObjectSomeValuesFrom(<http://example.org/hasTopping> <http://example.org/Topping>)))\n\
         )",
    );
}

// ── Class axioms ─────────────────────────────────────────────────────────

#[test]
fn roundtrips_subclassof_with_annotation() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             SubClassOf(Annotation(<http://www.w3.org/2000/01/rdf-schema#label> \"why\") <http://example.org/Dog> <http://example.org/Animal>)\n\
         )",
    );
}

/// A meta-annotation (annotation on an annotation, issue #695): the
/// `SubClassOf` axiom's own `Annotation(...)` itself carries a nested
/// `Annotation(...)`. `assert_roundtrip`'s `HashSet<Axiom>` comparison
/// already fails if serialization or re-parsing silently drops the nested
/// payload (`Annotation` derives `PartialEq`/`Eq` recursively), but the
/// explicit length check below pins down exactly what's being compared.
#[test]
fn roundtrips_subclassof_with_meta_annotation() {
    let text = assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             SubClassOf(Annotation(Annotation(<http://www.w3.org/2000/01/rdf-schema#comment> \"src\") <http://www.w3.org/2000/01/rdf-schema#label> \"why\") <http://example.org/Dog> <http://example.org/Animal>)\n\
         )",
    );
    let reparsed = owl_functional_parser::parse(&text).unwrap();
    let anns = reparsed
        .axioms
        .iter()
        .find_map(|ax| match ax {
            owl_ontology::Axiom::AxiomClassAxiom(owl_ontology::ClassAxiom::SubClassOf(
                anns,
                _,
                _,
            )) => Some(anns),
            _ => None,
        })
        .expect("expected a SubClassOf axiom");
    assert_eq!(anns.len(), 1);
    assert_eq!(anns[0].annotations.len(), 1);
}

#[test]
fn roundtrips_equivalent_and_disjoint_classes_nary() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             EquivalentClasses(<http://example.org/Pizza> <http://example.org/Food> <http://example.org/Meal>)\n\
             DisjointClasses(<http://example.org/Pizza> <http://example.org/Drink> <http://example.org/Dessert>)\n\
         )",
    );
}

#[test]
fn roundtrips_disjoint_union() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             DisjointUnion(<http://example.org/Animal> <http://example.org/Dog> <http://example.org/Cat>)\n\
         )",
    );
}

// ── Object property axioms ──────────────────────────────────────────────

#[test]
fn roundtrips_object_property_domain_range() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             ObjectPropertyDomain(<http://example.org/hasTopping> <http://example.org/Pizza>)\n\
             ObjectPropertyRange(<http://example.org/hasTopping> <http://example.org/Topping>)\n\
         )",
    );
}

#[test]
fn roundtrips_object_property_characteristics() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             FunctionalObjectProperty(<http://example.org/hasTopping>)\n\
             InverseFunctionalObjectProperty(<http://example.org/hasTopping>)\n\
             ReflexiveObjectProperty(<http://example.org/hasTopping>)\n\
             IrreflexiveObjectProperty(<http://example.org/hasTopping>)\n\
             SymmetricObjectProperty(<http://example.org/hasTopping>)\n\
             AsymmetricObjectProperty(<http://example.org/hasTopping>)\n\
             TransitiveObjectProperty(<http://example.org/hasTopping>)\n\
         )",
    );
}

#[test]
fn roundtrips_sub_object_property_of() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             SubObjectPropertyOf(<http://example.org/hasDog> <http://example.org/hasPet>)\n\
         )",
    );
}

#[test]
fn roundtrips_sub_object_property_of_with_chain() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             SubObjectPropertyOf(ObjectPropertyChain(<http://example.org/hasParent> <http://example.org/hasParent>) <http://example.org/hasGrandparent>)\n\
         )",
    );
}

#[test]
fn roundtrips_equivalent_and_disjoint_object_properties() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             EquivalentObjectProperties(<http://example.org/hasTopping> <http://example.org/hasIngredient>)\n\
             DisjointObjectProperties(<http://example.org/hasTopping> <http://example.org/hasCrust>)\n\
         )",
    );
}

#[test]
fn roundtrips_inverse_object_properties_and_expression() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             InverseObjectProperties(<http://example.org/hasTopping> <http://example.org/isToppingOf>)\n\
             SubObjectPropertyOf(<http://example.org/isBaseOf> ObjectInverseOf(<http://example.org/hasBase>))\n\
         )",
    );
}

// ── Data property axioms + DatatypeDefinition ───────────────────────────

#[test]
fn roundtrips_data_property_axioms() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             SubDataPropertyOf(<http://example.org/hasBaseAge> <http://example.org/hasAge>)\n\
             EquivalentDataProperties(<http://example.org/hasAge> <http://example.org/hasYears>)\n\
             DisjointDataProperties(<http://example.org/hasAge> <http://example.org/hasName>)\n\
             DataPropertyDomain(<http://example.org/hasAge> <http://example.org/Person>)\n\
             DataPropertyRange(<http://example.org/hasAge> <http://www.w3.org/2001/XMLSchema#integer>)\n\
             FunctionalDataProperty(<http://example.org/hasAge>)\n\
         )",
    );
}

#[test]
fn roundtrips_datatype_definition() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             DatatypeDefinition(<http://example.org/AdultAge> <http://www.w3.org/2001/XMLSchema#integer>)\n\
         )",
    );
}

// ── Compound data ranges ─────────────────────────────────────────────────

#[test]
fn roundtrips_compound_data_ranges() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             DataPropertyRange(<http://example.org/hasAge> DataIntersectionOf(<http://www.w3.org/2001/XMLSchema#integer> DataComplementOf(<http://www.w3.org/2001/XMLSchema#negativeInteger>)))\n\
             DataPropertyRange(<http://example.org/hasGrade> DataOneOf(\"A\" \"B\" \"C\"))\n\
             DataPropertyRange(<http://example.org/hasScore> DatatypeRestriction(<http://www.w3.org/2001/XMLSchema#integer> <http://www.w3.org/2001/XMLSchema#minInclusive> \"0\" <http://www.w3.org/2001/XMLSchema#maxInclusive> \"100\"))\n\
         )",
    );
}

// ── HasKey ───────────────────────────────────────────────────────────────

#[test]
fn roundtrips_has_key() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             HasKey(<http://example.org/Person> (<http://example.org/hasSSN>) (<http://example.org/hasName>))\n\
         )",
    );
}

// ── Assertions ───────────────────────────────────────────────────────────

#[test]
fn roundtrips_all_assertion_kinds() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             ClassAssertion(<http://example.org/Dog> <http://example.org/fido>)\n\
             ObjectPropertyAssertion(<http://example.org/hasPet> <http://example.org/alice> <http://example.org/fido>)\n\
             NegativeObjectPropertyAssertion(<http://example.org/hasPet> <http://example.org/alice> <http://example.org/rex>)\n\
             DataPropertyAssertion(<http://example.org/hasAge> <http://example.org/alice> \"30\")\n\
             NegativeDataPropertyAssertion(<http://example.org/hasAge> <http://example.org/alice> \"5\")\n\
             SameIndividual(<http://example.org/alice> <http://example.org/alicia>)\n\
             DifferentIndividuals(<http://example.org/alice> <http://example.org/bob>)\n\
         )",
    );
}

#[test]
fn roundtrips_anonymous_individuals() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             ClassAssertion(<http://example.org/Person> _:x)\n\
             ClassAssertion(<http://example.org/Person> _:y)\n\
             ObjectPropertyAssertion(<http://example.org/knows> _:x _:y)\n\
         )",
    );
}

// ── Annotation axioms ────────────────────────────────────────────────────

#[test]
fn roundtrips_annotation_assertion_iri_and_literal_and_anon_subject() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             AnnotationAssertion(<http://www.w3.org/2000/01/rdf-schema#label> <http://example.org/Pizza> \"Pizza\")\n\
             AnnotationAssertion(<http://www.w3.org/2000/01/rdf-schema#seeAlso> <http://example.org/Pizza> <http://example.org/Food>)\n\
             AnnotationAssertion(<http://www.w3.org/2000/01/rdf-schema#label> _:x \"Anon\")\n\
         )",
    );
}

#[test]
fn roundtrips_sub_annotation_property_of_domain_and_range() {
    assert_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             SubAnnotationPropertyOf(<http://example.org/myAnnotation> <http://www.w3.org/2000/01/rdf-schema#label>)\n\
             AnnotationPropertyDomain(<http://example.org/myAnnotation> <http://example.org/Pizza>)\n\
             AnnotationPropertyRange(<http://example.org/myAnnotation> <http://example.org/Food>)\n\
         )",
    );
}

// ── Full-document integration ───────────────────────────────────────────

#[test]
fn roundtrips_pizza_style_multi_axiom_ontology() {
    assert_roundtrip(
        "Ontology(<http://example.org/pizza> <http://example.org/pizza/1.0>\n\
             Declaration(Class(<http://example.org/Pizza>))\n\
             Declaration(Class(<http://example.org/Food>))\n\
             Declaration(ObjectProperty(<http://example.org/hasTopping>))\n\
             SubClassOf(<http://example.org/Pizza> <http://example.org/Food>)\n\
             EquivalentClasses(<http://example.org/Pizza> ObjectIntersectionOf(<http://example.org/Food> ObjectSomeValuesFrom(<http://example.org/hasTopping> <http://example.org/Topping>)))\n\
             ObjectPropertyDomain(<http://example.org/hasTopping> <http://example.org/Pizza>)\n\
             ObjectPropertyRange(<http://example.org/hasTopping> <http://example.org/Topping>)\n\
             InverseFunctionalObjectProperty(<http://example.org/hasTopping>)\n\
             ClassAssertion(<http://example.org/Pizza> <http://example.org/Margherita>)\n\
             DataPropertyAssertion(<http://example.org/hasCalories> <http://example.org/Margherita> \"250\"^^<http://www.w3.org/2001/XMLSchema#integer>)\n\
         )",
    );
}

// ── SWRL DLSafeRule(...) (#625) ─────────────────────────────────────────

/// Like `assert_roundtrip`, but also compares `ontology.rules` (which
/// `assert_roundtrip`'s axiom-only comparison never touches, since rules
/// are not `Axiom`s).
#[track_caller]
fn assert_rules_roundtrip(input: &str) -> String {
    let onto = owl_functional_parser::parse(input).unwrap_or_else(|e| panic!("parse failed: {e}"));
    let original_rules: HashSet<owl_ontology::SwrlRule> = onto.rules.iter().cloned().collect();
    let text = owl_functional_parser::serialize(&onto);
    let reparsed = owl_functional_parser::parse(&text)
        .unwrap_or_else(|e| panic!("re-parse of serialized output failed: {e}\n---\n{text}"));
    let round_tripped_rules: HashSet<owl_ontology::SwrlRule> = reparsed.rules.into_iter().collect();
    assert_eq!(
        original_rules, round_tripped_rules,
        "rule sets differ after round-trip; serialized text was:\n{text}"
    );
    text
}

#[test]
fn roundtrips_class_atom_rule() {
    assert_rules_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             DLSafeRule(Body(ClassAtom(<http://example.org/Person> Variable(<http://example.org/x>))) \
                        Head(ClassAtom(<http://example.org/Human> Variable(<http://example.org/x>))))\n\
         )",
    );
}

#[test]
fn roundtrips_object_and_data_property_and_builtin_atoms() {
    assert_rules_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             DLSafeRule(\
                Body(ObjectPropertyAtom(<http://example.org/hasParent> Variable(<http://example.org/x>) Variable(<http://example.org/y>)) \
                     DataPropertyAtom(<http://example.org/hasAge> Variable(<http://example.org/y>) Variable(<http://example.org/a>))) \
                Head(BuiltInAtom(<http://www.w3.org/2003/11/swrlb#greaterThan> Variable(<http://example.org/a>) \"18\"^^<http://www.w3.org/2001/XMLSchema#integer>)))\n\
         )",
    );
}

#[test]
fn roundtrips_data_range_same_and_different_individuals_atoms() {
    assert_rules_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             DLSafeRule(\
                Body(DataRangeAtom(<http://www.w3.org/2001/XMLSchema#integer> Variable(<http://example.org/a>)) \
                     SameIndividualAtom(Variable(<http://example.org/x>) <http://example.org/alice>) \
                     DifferentIndividualsAtom(Variable(<http://example.org/x>) <http://example.org/bob>)) \
                Head(ClassAtom(<http://example.org/Person> Variable(<http://example.org/x>))))\n\
         )",
    );
}

#[test]
fn roundtrips_rule_with_annotation_and_multiple_rules() {
    assert_rules_roundtrip(
        "Ontology(<http://example.org/onto>\n\
             DLSafeRule(Annotation(<http://www.w3.org/2000/01/rdf-schema#label> \"r1\") \
                        Body() Head(ClassAtom(<http://example.org/Person> Variable(<http://example.org/x>))))\n\
             DLSafeRule(Body(ClassAtom(<http://example.org/Human> Variable(<http://example.org/x>))) \
                        Head(ClassAtom(<http://example.org/Mortal> Variable(<http://example.org/x>))))\n\
         )",
    );
}
