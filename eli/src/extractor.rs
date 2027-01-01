/*
Copyright (C) 2025 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Extraction and normalization of ELI axioms from OWL 2 class axioms.
//!
//! Normalization follows Section 4.2 of <https://arxiv.org/pdf/2008.02232> and
//! the structural transformation in <https://www.ijcai.org/Proceedings/09/Papers/336.pdf>.

use crate::axioms::{ComplexConcept, Formula, NormalizedConcept};
use ingress::IriReference;
use owl_ontology::{Class, ClassAxiom, ClassExpression, FullIri, ObjectPropertyExpression};
use sha2::{Digest, Sha256};

/// The class that represents `concept` in the normalised formulas (A_C in the paper).
///
/// A named class represents itself. Any other expression gets a helper class whose IRI
/// ends in the first 128 bits of the SHA-256 digest of the expression's derived `Debug`
/// form, so equal expressions share one helper class, also across axioms, and different
/// expressions get different ones ([#887](https://github.com/daghovland/rdf-datalog/issues/887)).
/// The derived `Debug` form quotes every IRI, so it is distinct for distinct expressions.
/// The IRI is the same on every run for the same input; expressions that contain
/// anonymous classes or individuals depend on their parse-order ids.
fn concept_representative(concept: &ClassExpression) -> Class {
    match concept {
        ClassExpression::ClassName(cls) => cls.clone(),
        _ => {
            let digest = Sha256::digest(format!("{concept:?}").as_bytes());
            let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
            FullIri(IriReference(format!(
                "https://github.org/daghovland/DagSemTools/ConceptRepresentative/{hex}"
            )))
        }
    }
}

/// True for `A₁ ⊓ … ⊓ Aₙ ⊑ Aᵢ` where every `Aⱼ` is a named class. Such a formula becomes
/// `(X rdf:type Aᵢ) :- (X rdf:type A₁), …, (X rdf:type Aₙ)`, one variable throughout, so
/// the head atom is identical to a body atom and the rule can only re-derive a fact that
/// already holds. Normalising an axiom that mentions a named class yields such formulas
/// (e.g. `Pet ⊑ Pet`), since a named class is its own representative.
///
/// This is not a filter on recursion. A recursive formula, whose head class reappears in
/// the body at a different variable (`∃partOf.Car ⊑ Car`, `Car ⊑ ∀hasPart.Car`), is a
/// different formula shape and is kept.
fn is_tautology(formula: &Formula) -> bool {
    matches!(
        formula,
        Formula::NormalizedConceptInclusion {
            subclass_conjunction,
            superclass: NormalizedConcept::AtomicNamedConcept(sup),
        } if subclass_conjunction.contains(sup)
    )
}

/// Try to extract a `ComplexConcept` from a class expression in sub-concept position.
fn eli_class_extractor(expr: &ClassExpression) -> Option<ComplexConcept> {
    match expr {
        ClassExpression::ClassName(cls) => Some(ComplexConcept::AtomicConcept(cls.clone())),
        ClassExpression::ObjectIntersectionOf(classes) => {
            let parts: Option<Vec<ComplexConcept>> =
                classes.iter().map(eli_class_extractor).collect();
            parts.map(ComplexConcept::Intersection)
        }
        ClassExpression::ObjectSomeValuesFrom(role, cls) => eli_class_extractor(cls)
            .map(|c| ComplexConcept::SomeValuesFrom(role.clone(), Box::new(c))),
        ClassExpression::ObjectMinQualifiedCardinality(card, role, cls) if *card == 1u32.into() => {
            eli_class_extractor(cls)
                .map(|c| ComplexConcept::SomeValuesFrom(role.clone(), Box::new(c)))
        }
        _ => None,
    }
}

/// Extract ELI sub-concepts from a union (may produce multiple items).
///
/// In addition to distributing a top-level union into separate inclusions, this
/// function also distributes a quantifier over a union nested inside it:
///
/// - `∃role.(C₁ ⊔ C₂)` → `∃role.C₁ ⊔ ∃role.C₂`
/// - `≥1 role.(C₁ ⊔ C₂)` → `∃role.C₁ ⊔ ∃role.C₂`
///
/// This is semantically valid because, in sub-class position, satisfying the LHS
/// for any disjunct is sufficient to trigger the rule for the super-class.
fn eli_sub_class_extractor(expr: &ClassExpression) -> Vec<Option<ComplexConcept>> {
    match expr {
        ClassExpression::ObjectUnionOf(exprs) => {
            exprs.iter().flat_map(eli_sub_class_extractor).collect()
        }
        ClassExpression::ObjectSomeValuesFrom(role, inner) => {
            match inner.as_ref() {
                ClassExpression::ObjectUnionOf(union_exprs) => {
                    // ∃role.(C₁ ⊔ C₂ ⊔ …) ≡ ∃role.C₁ ⊔ ∃role.C₂ ⊔ … in sub-concept position
                    union_exprs
                        .iter()
                        .flat_map(|e| {
                            eli_sub_class_extractor(&ClassExpression::ObjectSomeValuesFrom(
                                role.clone(),
                                Box::new(e.clone()),
                            ))
                        })
                        .collect()
                }
                _ => vec![eli_class_extractor(expr)],
            }
        }
        ClassExpression::ObjectMinQualifiedCardinality(card, role, inner)
            if *card == 1u32.into() =>
        {
            match inner.as_ref() {
                ClassExpression::ObjectUnionOf(union_exprs) => {
                    // ≥1 role.(C₁ ⊔ C₂ ⊔ …) ≡ ∃role.C₁ ⊔ ∃role.C₂ ⊔ … in sub-concept position
                    union_exprs
                        .iter()
                        .flat_map(|e| {
                            eli_sub_class_extractor(&ClassExpression::ObjectSomeValuesFrom(
                                role.clone(),
                                Box::new(e.clone()),
                            ))
                        })
                        .collect()
                }
                _ => vec![eli_class_extractor(expr)],
            }
        }
        e => vec![eli_class_extractor(e)],
    }
}

/// Try to extract atomic super-concepts from a class expression.
fn eli_super_class_extractor(expr: &ClassExpression) -> Option<Vec<Class>> {
    match expr {
        ClassExpression::ObjectIntersectionOf(exprs) => {
            let parts: Option<Vec<Vec<Class>>> =
                exprs.iter().map(eli_super_class_extractor).collect();
            parts.map(|v| v.into_iter().flatten().collect())
        }
        ClassExpression::ClassName(cls) => Some(vec![cls.clone()]),
        _ => None,
    }
}

fn flatten_option_list<T>(opts: Vec<Option<T>>) -> Option<Vec<T>> {
    opts.into_iter().collect()
}

// ── Normalization ─────────────────────────────────────────────────────────────

/// `∃R.C` in sub-concept position becomes `A_C ⊑ ∀R⁻.A_∃R.C`. The filler `C` occurs
/// negatively too (it is on the left of `⊑`), so it is normalised as a sub-concept,
/// giving `C ⊑ A_C`.
fn sub_concept_some_values_from(
    obj_prop: &ObjectPropertyExpression,
    cls: &ClassExpression,
    concept: &ClassExpression,
) -> (Vec<ClassExpression>, Vec<ClassExpression>, Vec<Formula>) {
    let repr = concept_representative(concept);
    (
        vec![],
        vec![cls.clone()],
        vec![Formula::NormalizedConceptInclusion {
            subclass_conjunction: vec![concept_representative(cls)],
            superclass: NormalizedConcept::AllValuesFrom(
                ObjectPropertyExpression::InverseObjectProperty(Box::new(obj_prop.clone())),
                repr,
            ),
        }],
    )
}

fn concept_positive_occurrence_normalization(concept: &ClassExpression) -> Vec<Formula> {
    let (pos, neg, mut formulas) = match concept {
        ClassExpression::ObjectComplementOf(inner) => (
            vec![],
            vec![inner.as_ref().clone()],
            vec![Formula::NormalizedConceptInclusion {
                subclass_conjunction: vec![
                    concept_representative(concept),
                    concept_representative(inner),
                ],
                superclass: NormalizedConcept::Bottom,
            }],
        ),
        ClassExpression::ObjectIntersectionOf(exprs) => (
            exprs.clone(),
            vec![],
            exprs
                .iter()
                .map(|e| Formula::NormalizedConceptInclusion {
                    subclass_conjunction: vec![concept_representative(concept)],
                    superclass: NormalizedConcept::AtomicNamedConcept(concept_representative(e)),
                })
                .collect(),
        ),
        ClassExpression::ObjectHasValue(prop, individual) => (
            vec![],
            vec![],
            vec![Formula::NormalizedConceptInclusion {
                subclass_conjunction: vec![concept_representative(concept)],
                superclass: NormalizedConcept::ObjectHasValue(prop.clone(), individual.clone()),
            }],
        ),
        _ => {
            let repr = concept_representative(concept);
            let (pos, neg, super_concepts): (
                Vec<ClassExpression>,
                Vec<ClassExpression>,
                Vec<NormalizedConcept>,
            ) = match concept {
                ClassExpression::ClassName(cls) => (
                    vec![],
                    vec![],
                    vec![NormalizedConcept::AtomicNamedConcept(cls.clone())],
                ),
                ClassExpression::AnonymousClass(_) => (
                    vec![],
                    vec![],
                    vec![NormalizedConcept::AtomicAnonymousConcept],
                ),
                ClassExpression::ObjectUnionOf(_) => {
                    log::warn!("Invalid OWL 2 RL: Union in superclass position not allowed");
                    (vec![], vec![], vec![])
                }
                ClassExpression::ObjectAllValuesFrom(prop, inner) => (
                    vec![],
                    vec![inner.as_ref().clone()],
                    vec![NormalizedConcept::AllValuesFrom(
                        prop.clone(),
                        concept_representative(inner),
                    )],
                ),
                ClassExpression::ObjectMaxCardinality(card, prop) if *card == 0u32.into() => (
                    vec![],
                    vec![],
                    vec![NormalizedConcept::AtMostZeroValueFrom(prop.clone())],
                ),
                ClassExpression::ObjectMaxCardinality(card, prop) if *card == 1u32.into() => (
                    vec![],
                    vec![],
                    vec![NormalizedConcept::AtMostOneValueFrom(prop.clone())],
                ),
                ClassExpression::ObjectMaxCardinality(_card, _) => {
                    log::warn!(
                        "Invalid OWL 2 RL: ObjectMaxCardinality on superConcept only allowed with cardinality 0 or 1"
                    );
                    (vec![], vec![], vec![])
                }
                _ => {
                    log::warn!("Unhandled super-concept expression: {:?}", concept);
                    (vec![], vec![], vec![])
                }
            };
            let formulas = super_concepts
                .into_iter()
                .map(|sc| Formula::NormalizedConceptInclusion {
                    subclass_conjunction: vec![repr.clone()],
                    superclass: sc,
                })
                .collect();
            (pos, neg, formulas)
        }
    };

    for p in &pos {
        formulas.extend(concept_positive_occurrence_normalization(p));
    }
    for n in &neg {
        formulas.extend(concept_negative_occurrence_normalization(n));
    }
    formulas
}

fn concept_negative_occurrence_normalization(concept: &ClassExpression) -> Vec<Formula> {
    let repr = concept_representative(concept);
    let main_repr = NormalizedConcept::AtomicNamedConcept(repr.clone());

    let (pos, neg, mut formulas) = match concept {
        ClassExpression::ObjectUnionOf(exprs) => (
            vec![],
            exprs.clone(),
            exprs
                .iter()
                .map(|e| Formula::NormalizedConceptInclusion {
                    subclass_conjunction: vec![concept_representative(e)],
                    superclass: main_repr.clone(),
                })
                .collect(),
        ),
        ClassExpression::ObjectSomeValuesFrom(prop, inner) => {
            sub_concept_some_values_from(prop, inner, concept)
        }
        ClassExpression::ObjectMinQualifiedCardinality(card, prop, inner)
            if *card == 1u32.into() =>
        {
            sub_concept_some_values_from(prop, inner, concept)
        }
        ClassExpression::ObjectMinQualifiedCardinality(_, _, _) => {
            log::warn!(
                "Invalid OWL 2 RL: ObjectMinQualifiedCardinality only allowed with cardinality 1"
            );
            (vec![], vec![], vec![])
        }
        ClassExpression::ObjectComplementOf(inner) => (
            vec![inner.as_ref().clone()],
            vec![],
            vec![Formula::NormalizedConceptInclusion {
                subclass_conjunction: vec![
                    concept_representative(concept),
                    concept_representative(inner),
                ],
                superclass: NormalizedConcept::Bottom,
            }],
        ),
        ClassExpression::ObjectHasValue(_, _) => {
            // https://github.com/daghovland/rdf-datalog/issues/917
            log::error!("objectHasValue in negative position not yet implemented (#917)");
            (vec![], vec![], vec![])
        }
        // `{a₁ … aₙ} ⊑ A_C` holds iff every `aᵢ` is an `A_C` (OWL 2 RL/RDF rule `cls-oo`).
        ClassExpression::ObjectOneOf(individuals) => (
            vec![],
            vec![],
            individuals
                .iter()
                .map(|individual| Formula::ConceptAssertion {
                    individual: individual.clone(),
                    class: repr.clone(),
                })
                .collect(),
        ),
        _ => {
            let (pos, neg, sub_conjunctions): (_, _, Vec<Vec<Class>>) = match concept {
                ClassExpression::ClassName(cls) => (vec![], vec![], vec![vec![cls.clone()]]),
                ClassExpression::AnonymousClass(_) => (vec![], vec![], vec![vec![repr.clone()]]),
                ClassExpression::ObjectIntersectionOf(exprs) => (
                    vec![],
                    exprs.clone(),
                    vec![exprs.iter().map(concept_representative).collect()],
                ),
                ClassExpression::ObjectAllValuesFrom(_, _) => {
                    log::warn!("ObjectAllValuesFrom not allowed on subconcept in OWL 2 RL");
                    (vec![], vec![], vec![])
                }
                _ => {
                    log::warn!("Unhandled sub-concept expression: {:?}", concept);
                    (vec![], vec![], vec![])
                }
            };
            let fmls = sub_conjunctions
                .into_iter()
                .map(|sub| Formula::NormalizedConceptInclusion {
                    subclass_conjunction: sub,
                    superclass: NormalizedConcept::AtomicNamedConcept(repr.clone()),
                })
                .collect();
            (pos, neg, fmls)
        }
    };

    for p in &pos {
        formulas.extend(concept_positive_occurrence_normalization(p));
    }
    for n in &neg {
        formulas.extend(concept_negative_occurrence_normalization(n));
    }
    formulas
}

fn sub_class_axiom_normalization(axiom: &ClassAxiom) -> Vec<Formula> {
    match axiom {
        ClassAxiom::SubClassOf(_, sub, sup) => {
            let mut result = vec![Formula::NormalizedConceptInclusion {
                subclass_conjunction: vec![concept_representative(sub)],
                superclass: NormalizedConcept::AtomicNamedConcept(concept_representative(sup)),
            }];
            result.extend(concept_positive_occurrence_normalization(sup));
            result.extend(concept_negative_occurrence_normalization(sub));
            result
        }
        ClassAxiom::DisjointClasses(_, classes) => {
            // DisjointClasses(C1 ... Cn) -> Ci ⊓ Cj ⊑ ⊥ for all i != j
            classes
                .iter()
                .enumerate()
                .flat_map(|(i, c1)| {
                    classes.iter().skip(i + 1).flat_map(move |c2| {
                        let axiom = ClassAxiom::SubClassOf(
                            vec![],
                            ClassExpression::ObjectIntersectionOf(vec![c1.clone(), c2.clone()]),
                            ClassExpression::ClassName(FullIri(IriReference(
                                "http://www.w3.org/2002/07/owl#Nothing".to_owned(),
                            ))),
                        );
                        sub_class_axiom_normalization(&axiom)
                    })
                })
                .collect()
        }
        ClassAxiom::EquivalentClasses(_, classes) => {
            // EquivalentClasses(C1 ... Cn) -> Ci ⊑ Cj for all i != j
            classes
                .iter()
                .flat_map(|a| {
                    classes.iter().filter(move |b| *b != a).flat_map(move |b| {
                        let axiom = ClassAxiom::SubClassOf(vec![], a.clone(), b.clone());
                        sub_class_axiom_normalization(&axiom)
                    })
                })
                .collect()
        }
        ClassAxiom::DisjointUnion(_, _, _) => {
            log::warn!("Invalid OWL 2 RL: DisjointUnion not allowed");
            vec![]
        }
    }
}

// ── Public entry point ────────────────────────────────────────────────────────

/// Extract ELI formulas from a `ClassAxiom`, or `None` if the axiom is not
/// an ELI-expressible class axiom.
pub fn eli_axiom_extractor(axiom: &ClassAxiom) -> Option<Vec<Formula>> {
    match axiom {
        ClassAxiom::SubClassOf(_, sub, sup) => {
            let sub_opts = eli_sub_class_extractor(sub);
            let sub_expr = flatten_option_list(sub_opts);
            let super_expr = eli_super_class_extractor(sup);
            match (sub_expr, super_expr) {
                (Some(sub_e), Some(sup_e)) => {
                    Some(vec![Formula::DirectlyTranslatableConceptInclusion {
                        subclass_disjunction: sub_e,
                        superclass_conjunction: sup_e,
                    }])
                }
                _ => {
                    let mut formulas = sub_class_axiom_normalization(axiom);
                    formulas.retain(|f| !is_tautology(f));
                    Some(formulas)
                }
            }
        }
        ClassAxiom::EquivalentClasses(_, classes) => {
            // A ≡ B ↔ A ⊑ B ∧ B ⊑ A
            let pairs: Vec<Formula> = classes
                .iter()
                .enumerate()
                .flat_map(|(i, a)| {
                    classes.iter().skip(i + 1).flat_map(move |b| {
                        let a1 = ClassAxiom::SubClassOf(vec![], a.clone(), b.clone());
                        let a2 = ClassAxiom::SubClassOf(vec![], b.clone(), a.clone());
                        [eli_axiom_extractor(&a1), eli_axiom_extractor(&a2)]
                            .into_iter()
                            .flatten()
                            .flatten()
                    })
                })
                .collect();
            if pairs.is_empty() { None } else { Some(pairs) }
        }
        ClassAxiom::DisjointClasses(_, classes) => {
            // DisjointClasses(C1 ... Cn) -> Ci ⊓ Cj ⊑ ⊥
            let disjoints: Vec<Formula> = classes
                .iter()
                .enumerate()
                .flat_map(|(i, c1)| {
                    classes.iter().skip(i + 1).flat_map(move |c2| {
                        let axiom = ClassAxiom::SubClassOf(
                            vec![],
                            ClassExpression::ObjectIntersectionOf(vec![c1.clone(), c2.clone()]),
                            ClassExpression::ClassName(FullIri(IriReference(
                                "http://www.w3.org/2002/07/owl#Nothing".to_owned(),
                            ))),
                        );
                        eli_axiom_extractor(&axiom).into_iter().flatten()
                    })
                })
                .collect();
            if disjoints.is_empty() {
                None
            } else {
                Some(disjoints)
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iri(s: &str) -> FullIri {
        FullIri(IriReference(format!("http://ex.org/{s}")))
    }

    fn named(s: &str) -> ClassExpression {
        ClassExpression::ClassName(iri(s))
    }

    fn some(prop: &str, filler: &str) -> ClassExpression {
        ClassExpression::ObjectSomeValuesFrom(
            ObjectPropertyExpression::NamedObjectProperty(iri(prop)),
            Box::new(named(filler)),
        )
    }

    #[test]
    fn different_expressions_of_equal_debug_length_get_different_representatives() {
        let a = some("eats", "Fish");
        let b = some("uses", "Fuel");
        assert_eq!(format!("{a:?}").len(), format!("{b:?}").len());
        assert_ne!(concept_representative(&a), concept_representative(&b));

        let cat = named("Cat");
        let car = named("Car");
        assert_ne!(concept_representative(&cat), concept_representative(&car));
    }

    #[test]
    fn equal_expressions_get_the_same_representative() {
        let a = ClassExpression::ObjectIntersectionOf(vec![named("Pet"), some("eats", "Fish")]);
        let b = ClassExpression::ObjectIntersectionOf(vec![named("Pet"), some("eats", "Fish")]);
        assert_eq!(concept_representative(&a), concept_representative(&b));
    }

    #[test]
    fn named_class_is_its_own_representative() {
        assert_eq!(concept_representative(&named("Cat")), iri("Cat"));
    }

    #[test]
    fn normalisation_drops_tautologies_from_named_class_representatives() {
        // `Cat ⊑ Pet ⊓ ∃eats.Fish` takes the normalised path. With named classes as their
        // own representatives, it would otherwise yield `Cat ⊑ Cat` and `Pet ⊑ Pet`.
        let sup = ClassExpression::ObjectIntersectionOf(vec![named("Pet"), some("eats", "Fish")]);
        let axiom = ClassAxiom::SubClassOf(vec![], named("Cat"), sup);
        let formulas = eli_axiom_extractor(&axiom).expect("an ELI axiom");
        assert!(!formulas.is_empty());
        assert!(
            !formulas.iter().any(is_tautology),
            "tautologies left in {formulas:?}"
        );
    }

    /// Materialises `axiom`'s rules over `edges` (subject, property, object local names)
    /// plus `c0 rdf:type Car`, and reports whether `c2 rdf:type Car` was derived.
    fn derives_c2_is_car(axiom: &ClassAxiom, edges: &[(&str, &str, &str)]) -> bool {
        use dag_rdf::ingress::Triple;
        use ingress::RdfResource;
        let mut ds = dag_rdf::Datastore::new(100);
        let rules = crate::owl2datalog(&mut ds.resources, axiom).expect("an ELI axiom");
        let id = |ds: &mut dag_rdf::Datastore, name: &str| {
            let full = if name.starts_with("http") {
                name.to_owned()
            } else {
                format!("http://ex.org/{name}")
            };
            ds.resources
                .add_node_resource(RdfResource::Iri(IriReference(full)))
        };
        let rdf_type = id(&mut ds, ingress::RDF_TYPE);
        let car = id(&mut ds, "Car");
        let c0 = id(&mut ds, "c0");
        ds.add_triple(Triple {
            subject: c0,
            predicate: rdf_type,
            obj: car,
        });
        for (s, p, o) in edges {
            let (s, p, o) = (id(&mut ds, s), id(&mut ds, p), id(&mut ds, o));
            ds.add_triple(Triple {
                subject: s,
                predicate: p,
                obj: o,
            });
        }
        datalog::reasoner::evaluate_rules(rules, &mut ds).expect("materialisation");
        let c2 = id(&mut ds, "c2");
        ds.contains_triple(&Triple {
            subject: c2,
            predicate: rdf_type,
            obj: car,
        })
    }

    #[test]
    fn recursive_existential_axiom_is_not_dropped_as_tautology() {
        // `∃partOf.Car ⊑ Car` becomes `Car(X) :- partOf(X, Y), Car(Y)`. The head class is in
        // the body, but at another variable: recursion, not a tautology. `c2` is a Car only
        // after two applications of the rule.
        let axiom = ClassAxiom::SubClassOf(vec![], some("partOf", "Car"), named("Car"));
        assert!(derives_c2_is_car(
            &axiom,
            &[("c1", "partOf", "c0"), ("c2", "partOf", "c1")]
        ));
    }

    #[test]
    fn recursive_universal_axiom_is_not_dropped_as_tautology() {
        // `Car ⊑ ∀hasPart.Car` takes the normalised path, where the tautology filter runs.
        // Its rules recurse through the representative of `∀hasPart.Car`; `c2` is a Car only
        // after two rounds.
        let sup = ClassExpression::ObjectAllValuesFrom(
            ObjectPropertyExpression::NamedObjectProperty(iri("hasPart")),
            Box::new(named("Car")),
        );
        let axiom = ClassAxiom::SubClassOf(vec![], named("Car"), sup);
        assert!(derives_c2_is_car(
            &axiom,
            &[("c0", "hasPart", "c1"), ("c1", "hasPart", "c2")]
        ));
    }

    // ── ObjectOneOf in sub-concept position (#907) ──────────────────────────

    fn individual(s: &str) -> owl_ontology::Individual {
        owl_ontology::Individual::NamedIndividual(iri(s))
    }

    fn one_of(members: &[&str]) -> ClassExpression {
        ClassExpression::ObjectOneOf(members.iter().map(|m| individual(m)).collect())
    }

    /// Materialises `axiom`'s rules over `facts` (subject, predicate, object local names;
    /// `type` stands for `rdf:type`) and returns, for each of `checks`, `None` if the
    /// triple is absent, `Some(true)` if it is a base fact and `Some(false)` if it was
    /// derived.
    fn materialise(
        axiom: &ClassAxiom,
        facts: &[(&str, &str, &str)],
        checks: &[(&str, &str, &str)],
    ) -> Vec<Option<bool>> {
        use dag_rdf::ingress::{Quad, Triple};
        use ingress::RdfResource;
        let mut ds = dag_rdf::Datastore::new(100);
        let rules = crate::owl2datalog(&mut ds.resources, axiom).expect("an ELI axiom");
        let id = |ds: &mut dag_rdf::Datastore, name: &str| {
            let full = if name == "type" {
                ingress::RDF_TYPE.to_owned()
            } else {
                format!("http://ex.org/{name}")
            };
            ds.resources
                .add_node_resource(RdfResource::Iri(IriReference(full)))
        };
        for (s, p, o) in facts {
            let (s, p, o) = (id(&mut ds, s), id(&mut ds, p), id(&mut ds, o));
            ds.add_triple(Triple {
                subject: s,
                predicate: p,
                obj: o,
            });
        }
        datalog::reasoner::evaluate_rules(rules, &mut ds).expect("materialisation");
        checks
            .iter()
            .map(|(s, p, o)| {
                let quad = Quad {
                    triple_id: dag_rdf::DEFAULT_GRAPH_ELEMENT_ID,
                    subject: id(&mut ds, s),
                    predicate: id(&mut ds, p),
                    obj: id(&mut ds, o),
                };
                ds.named_graphs
                    .contains(&quad)
                    .then(|| ds.named_graphs.is_extensional(&quad))
            })
            .collect()
    }

    #[test]
    fn one_of_in_subclass_position_asserts_each_member_into_its_representative() {
        let nominal = one_of(&["a", "b"]);
        let rep = concept_representative(&nominal);
        let axiom = ClassAxiom::SubClassOf(vec![], nominal, named("B"));
        let formulas = eli_axiom_extractor(&axiom).expect("an ELI axiom");
        for member in ["a", "b"] {
            assert!(
                formulas.contains(&Formula::ConceptAssertion {
                    individual: individual(member),
                    class: rep.clone(),
                }),
                "no assertion of {member} into the nominal's representative in {formulas:?}"
            );
        }
        assert!(
            formulas.contains(&Formula::NormalizedConceptInclusion {
                subclass_conjunction: vec![rep],
                superclass: NormalizedConcept::AtomicNamedConcept(iri("B")),
            }),
            "no inclusion of the representative in B in {formulas:?}"
        );
    }

    #[test]
    fn one_of_in_subclass_position_derives_its_members_as_instances() {
        let axiom = ClassAxiom::SubClassOf(vec![], one_of(&["a", "b"]), named("B"));
        let result = materialise(
            &axiom,
            &[("c", "type", "C")],
            &[("a", "type", "B"), ("b", "type", "B"), ("c", "type", "B")],
        );
        assert_eq!(
            result,
            vec![Some(false), Some(false), None],
            "a and b must be derived (not asserted) Bs, c must not be a B"
        );
    }

    #[test]
    fn equivalent_one_of_derives_its_members_as_instances() {
        let axiom = ClassAxiom::EquivalentClasses(vec![], vec![named("B"), one_of(&["a", "b"])]);
        let result = materialise(&axiom, &[], &[("a", "type", "B"), ("b", "type", "B")]);
        assert_eq!(result, vec![Some(false), Some(false)]);
    }

    #[test]
    fn one_of_inside_union_in_subclass_position_derives_its_members_as_instances() {
        let sub = ClassExpression::ObjectUnionOf(vec![one_of(&["a"]), named("D")]);
        let axiom = ClassAxiom::SubClassOf(vec![], sub, named("B"));
        let result = materialise(
            &axiom,
            &[("d", "type", "D")],
            &[("a", "type", "B"), ("d", "type", "B")],
        );
        assert_eq!(result, vec![Some(false), Some(false)]);
    }

    #[test]
    fn one_of_inside_intersection_in_subclass_position_requires_the_other_conjunct() {
        let sub = ClassExpression::ObjectIntersectionOf(vec![one_of(&["a", "b"]), named("D")]);
        let axiom = ClassAxiom::SubClassOf(vec![], sub, named("B"));
        let result = materialise(
            &axiom,
            &[("b", "type", "D"), ("d", "type", "D")],
            &[("a", "type", "B"), ("b", "type", "B"), ("d", "type", "B")],
        );
        assert_eq!(
            result,
            vec![None, Some(false), None],
            "only b is both in the nominal and a D"
        );
    }

    #[test]
    fn complex_existential_filler_in_subclass_position_is_normalised_as_a_sub_concept() {
        // `∃p.(A ⊓ B) ⊑ ∀q.C` takes the normalised path. The filler `A ⊓ B` occurs
        // negatively, so its instances must populate its representative.
        let sub = ClassExpression::ObjectSomeValuesFrom(
            ObjectPropertyExpression::NamedObjectProperty(iri("p")),
            Box::new(ClassExpression::ObjectIntersectionOf(vec![
                named("A"),
                named("B"),
            ])),
        );
        let sup = ClassExpression::ObjectAllValuesFrom(
            ObjectPropertyExpression::NamedObjectProperty(iri("q")),
            Box::new(named("C")),
        );
        let axiom = ClassAxiom::SubClassOf(vec![], sub, sup);
        let result = materialise(
            &axiom,
            &[
                ("x", "p", "y"),
                ("y", "type", "A"),
                ("y", "type", "B"),
                ("x", "q", "z"),
            ],
            &[("z", "type", "C")],
        );
        assert_eq!(result, vec![Some(false)]);
    }

    #[test]
    fn one_of_as_existential_filler_in_subclass_position_derives_instances() {
        // `∃p.{a} ⊑ B`: whatever has a p-edge to a is a B.
        let sub = ClassExpression::ObjectSomeValuesFrom(
            ObjectPropertyExpression::NamedObjectProperty(iri("p")),
            Box::new(one_of(&["a"])),
        );
        let axiom = ClassAxiom::SubClassOf(vec![], sub, named("B"));
        let result = materialise(
            &axiom,
            &[("x", "p", "a"), ("y", "p", "z")],
            &[("x", "type", "B"), ("y", "type", "B")],
        );
        assert_eq!(result, vec![Some(false), None]);
    }

    // ── ObjectHasValue in sub-concept position (#917) ───────────────────────

    fn has_value(prop: &str, value: &str) -> ClassExpression {
        ClassExpression::ObjectHasValue(
            ObjectPropertyExpression::NamedObjectProperty(iri(prop)),
            individual(value),
        )
    }

    #[test]
    #[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/917"]
    fn has_value_in_subclass_position_derives_instances() {
        // `p value i ⊑ B` (OWL 2 RL/RDF rule `cls-hv2`): only what has a p-edge to i.
        let axiom = ClassAxiom::SubClassOf(vec![], has_value("p", "i"), named("B"));
        let result = materialise(
            &axiom,
            &[("x", "p", "i"), ("y", "p", "j"), ("z", "q", "i")],
            &[
                ("x", "type", "B"),
                ("y", "type", "B"),
                ("z", "type", "B"),
                ("i", "type", "B"),
            ],
        );
        assert_eq!(result, vec![Some(false), None, None, None]);
    }

    #[test]
    #[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/917"]
    fn has_value_of_inverse_property_in_subclass_position_follows_the_edge_backwards() {
        // `(inverse p) value i ⊑ B`: whatever i has a p-edge to is a B.
        let sub = ClassExpression::ObjectHasValue(
            ObjectPropertyExpression::InverseObjectProperty(Box::new(
                ObjectPropertyExpression::NamedObjectProperty(iri("p")),
            )),
            individual("i"),
        );
        let axiom = ClassAxiom::SubClassOf(vec![], sub, named("B"));
        let result = materialise(
            &axiom,
            &[("i", "p", "x"), ("y", "p", "i")],
            &[("x", "type", "B"), ("y", "type", "B")],
        );
        assert_eq!(result, vec![Some(false), None]);
    }

    #[test]
    #[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/917"]
    fn equivalent_has_value_derives_in_both_directions() {
        let axiom = ClassAxiom::EquivalentClasses(vec![], vec![named("B"), has_value("p", "i")]);
        let result = materialise(
            &axiom,
            &[("x", "p", "i"), ("y", "type", "B")],
            &[("x", "type", "B"), ("y", "p", "i")],
        );
        assert_eq!(result, vec![Some(false), Some(false)]);
    }

    #[test]
    #[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/917"]
    fn has_value_inside_union_in_subclass_position_derives_instances() {
        let sub = ClassExpression::ObjectUnionOf(vec![has_value("p", "i"), named("D")]);
        let axiom = ClassAxiom::SubClassOf(vec![], sub, named("B"));
        let result = materialise(
            &axiom,
            &[("x", "p", "i"), ("d", "type", "D")],
            &[("x", "type", "B"), ("d", "type", "B")],
        );
        assert_eq!(result, vec![Some(false), Some(false)]);
    }

    #[test]
    #[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/917"]
    fn has_value_inside_intersection_in_subclass_position_requires_the_other_conjunct() {
        let sub = ClassExpression::ObjectIntersectionOf(vec![has_value("p", "i"), named("D")]);
        let axiom = ClassAxiom::SubClassOf(vec![], sub, named("B"));
        let result = materialise(
            &axiom,
            &[
                ("x", "p", "i"),
                ("x", "type", "D"),
                ("y", "p", "i"),
                ("z", "type", "D"),
            ],
            &[("x", "type", "B"), ("y", "type", "B"), ("z", "type", "B")],
        );
        assert_eq!(result, vec![Some(false), None, None]);
    }

    #[test]
    #[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/917"]
    fn has_value_as_existential_filler_in_subclass_position_derives_instances() {
        // `∃q.(p value i) ⊑ B`, the case #914 made reachable.
        let sub = ClassExpression::ObjectSomeValuesFrom(
            ObjectPropertyExpression::NamedObjectProperty(iri("q")),
            Box::new(has_value("p", "i")),
        );
        let axiom = ClassAxiom::SubClassOf(vec![], sub, named("B"));
        let result = materialise(
            &axiom,
            &[
                ("x", "q", "y"),
                ("y", "p", "i"),
                ("u", "q", "v"),
                ("v", "p", "j"),
            ],
            &[("x", "type", "B"), ("u", "type", "B"), ("y", "type", "B")],
        );
        assert_eq!(result, vec![Some(false), None, None]);
    }

    #[test]
    #[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/917"]
    fn has_value_on_both_sides_derives_the_superclass_edge() {
        // `p value i ⊑ q value j`
        let axiom = ClassAxiom::SubClassOf(vec![], has_value("p", "i"), has_value("q", "j"));
        let result = materialise(
            &axiom,
            &[("x", "p", "i"), ("y", "p", "k")],
            &[("x", "q", "j"), ("y", "q", "j")],
        );
        assert_eq!(result, vec![Some(false), None]);
    }
}
