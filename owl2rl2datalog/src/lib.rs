/*
Copyright (C) 2025 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Translation of OWL 2 axioms to datalog rules, implementing Section 4.3 of
//! <https://www.w3.org/TR/owl2-profiles/#OWL_2_RL>.

pub mod abox;
pub mod equality;
pub mod owl_to_rdf;

pub use abox::assert_abox;
pub use owl_to_rdf::{RdfTranslationReport, owl2rdf};

use dag_rdf::query::get_default_graph_pattern;
use dag_rdf::{GraphElementId, GraphElementManager, QuadPattern, RdfResource, Term};
use datalog::types::{Rule, RuleAtom, RuleHead};
use ingress::{IriReference, RDF_TYPE};
use owl_ontology::{
    Axiom, ClassAxiom, ClassExpression, DataPropertyAxiom, FullIri, ObjectPropertyAxiom,
    ObjectPropertyExpression, Ontology, SubPropertyExpression,
};

// ── Resource helpers ──────────────────────────────────────────────────────────

fn rdf_type_id(resources: &mut GraphElementManager) -> GraphElementId {
    resources.add_node_resource(RdfResource::Iri(IriReference(RDF_TYPE.to_owned())))
}

fn type_pattern(
    resources: &mut GraphElementManager,
    var: &str,
    class_id: GraphElementId,
) -> QuadPattern {
    get_default_graph_pattern(
        Term::Variable(var.to_owned()),
        Term::Resource(rdf_type_id(resources)),
        Term::Resource(class_id),
    )
}

/// Build a pattern `?subject <role> ?object` in the default graph.
fn get_obj_prop_pattern(
    resources: &mut GraphElementManager,
    prop: &ObjectPropertyExpression,
    subject_var: &str,
    object_var: &str,
) -> Option<QuadPattern> {
    match prop {
        ObjectPropertyExpression::NamedObjectProperty(FullIri(iri)) => {
            let role_id = resources.add_node_resource(RdfResource::Iri(iri.clone()));
            Some(get_default_graph_pattern(
                Term::Variable(subject_var.to_owned()),
                Term::Resource(role_id),
                Term::Variable(object_var.to_owned()),
            ))
        }
        ObjectPropertyExpression::AnonymousObjectProperty(id) => {
            let role_id = resources.add_blank_node(*id);
            Some(get_default_graph_pattern(
                Term::Variable(subject_var.to_owned()),
                Term::Resource(role_id),
                Term::Variable(object_var.to_owned()),
            ))
        }
        ObjectPropertyExpression::InverseObjectProperty(inner) => {
            get_obj_prop_pattern(resources, inner, object_var, subject_var)
        }
        ObjectPropertyExpression::ObjectPropertyChain(_) => {
            log::warn!("Domain/range of property chain not supported");
            None
        }
    }
}

fn get_class_expression_ids(
    resources: &mut GraphElementManager,
    expr: &ClassExpression,
) -> Vec<GraphElementId> {
    match expr {
        ClassExpression::ClassName(FullIri(iri)) => {
            vec![resources.add_node_resource(RdfResource::Iri(iri.clone()))]
        }
        ClassExpression::AnonymousClass(id) => {
            vec![resources.add_blank_node(*id)]
        }
        ClassExpression::ObjectIntersectionOf(classes) => classes
            .iter()
            .flat_map(|c| get_class_expression_ids(resources, c))
            .collect(),
        ClassExpression::ObjectUnionOf(_) => {
            log::warn!("OWL 2 RL: Union in domain/range expression not supported");
            vec![]
        }
        _ => {
            log::warn!("Unhandled class expression in domain/range: {:?}", expr);
            vec![]
        }
    }
}

// ── ObjectProperty axiom translations ────────────────────────────────────────

fn object_property_domain(
    resources: &mut GraphElementManager,
    prop: &ObjectPropertyExpression,
    domain: &ClassExpression,
) -> Vec<Rule> {
    let Some(body_quad) = get_obj_prop_pattern(resources, prop, "x", "y") else {
        return vec![];
    };
    get_class_expression_ids(resources, domain)
        .into_iter()
        .map(|cls_id| Rule {
            head: RuleHead::NormalHead(type_pattern(resources, "x", cls_id)),
            body: vec![RuleAtom::PositivePattern(body_quad.clone())],
        })
        .collect()
}

fn object_property_range(
    resources: &mut GraphElementManager,
    prop: &ObjectPropertyExpression,
    range: &ClassExpression,
) -> Vec<Rule> {
    let Some(body_quad) = get_obj_prop_pattern(resources, prop, "x", "y") else {
        return vec![];
    };
    get_class_expression_ids(resources, range)
        .into_iter()
        .map(|cls_id| Rule {
            head: RuleHead::NormalHead(type_pattern(resources, "y", cls_id)),
            body: vec![RuleAtom::PositivePattern(body_quad.clone())],
        })
        .collect()
}

/// prp-symp: T(?p, rdf:type, owl:SymmetricProperty) T(?x, ?p, ?y) -> T(?y, ?p, ?x)
fn symmetric_object_property(
    resources: &mut GraphElementManager,
    prop: &ObjectPropertyExpression,
) -> Vec<Rule> {
    let Some(body_quad) = get_obj_prop_pattern(resources, prop, "x", "y") else {
        return vec![];
    };
    let Some(head_quad) = get_obj_prop_pattern(resources, prop, "y", "x") else {
        return vec![];
    };
    vec![Rule {
        head: RuleHead::NormalHead(head_quad),
        body: vec![RuleAtom::PositivePattern(body_quad)],
    }]
}

fn transitive_object_property(
    resources: &mut GraphElementManager,
    prop: &ObjectPropertyExpression,
) -> Vec<Rule> {
    let Some(xy) = get_obj_prop_pattern(resources, prop, "x", "y") else {
        return vec![];
    };
    let Some(yz) = get_obj_prop_pattern(resources, prop, "y", "z") else {
        return vec![];
    };
    let Some(xz) = get_obj_prop_pattern(resources, prop, "x", "z") else {
        return vec![];
    };
    vec![Rule {
        head: RuleHead::NormalHead(xz),
        body: vec![RuleAtom::PositivePattern(xy), RuleAtom::PositivePattern(yz)],
    }]
}

/// prp-spo1: T(?p1, rdfs:subPropertyOf, ?p2) T(?x, ?p1, ?y) -> T(?x, ?p2, ?y)
///
/// The simple case (`SubPropertyExpression::SubObjectPropertyExpression`, a
/// plain `P rdfs:subPropertyOf Q`) compiles to the single-atom-body rule
/// above. The `PropertyExpressionChain` variant is `prp-spo2` (property
/// chains, e.g. `hasParent ∘ hasParent ⊑ hasGrandparent`) and is delegated to
/// [`property_expression_chain_rule`]. See
/// [#456](https://github.com/daghovland/rdf-datalog/issues/456).
fn sub_object_property_of(
    resources: &mut GraphElementManager,
    sub_prop: &SubPropertyExpression,
    super_prop: &ObjectPropertyExpression,
) -> Vec<Rule> {
    match sub_prop {
        SubPropertyExpression::SubObjectPropertyExpression(prop) => {
            let Some(body_quad) = get_obj_prop_pattern(resources, prop, "x", "y") else {
                return vec![];
            };
            let Some(head_quad) = get_obj_prop_pattern(resources, super_prop, "x", "y") else {
                return vec![];
            };
            vec![Rule {
                head: RuleHead::NormalHead(head_quad),
                body: vec![RuleAtom::PositivePattern(body_quad)],
            }]
        }
        SubPropertyExpression::PropertyExpressionChain(chain) => {
            property_expression_chain_rule(resources, chain, super_prop)
        }
    }
}

/// prp-spo2: `T(?x0,P1,?x1) T(?x1,P2,?x2) ... T(?x(n-1),Pn,?xn) -> T(?x0,Q,?xn)`
/// for `SubPropertyExpression::PropertyExpressionChain(vec![P1, ..., Pn])`
/// with superproperty `Q`.
///
/// Builds one body atom per chain link (`Pi` between `x(i-1)` and `xi`, via
/// [`get_obj_prop_pattern`]) and a single head atom for `super_prop` spanning
/// the whole chain (`x0` to `xn`). This naturally generalizes the simple
/// `prp-spo1` case: a chain of length 1 degenerates to the same single-atom
/// rule shape. An empty chain has no corresponding entailment (there is no
/// `x0`/`xn` to relate) and yields no rule; a chain containing an
/// `ObjectPropertyExpression` variant `get_obj_prop_pattern` can't turn into a
/// pattern (currently only nested `ObjectPropertyChain`) causes the whole
/// rule to be skipped rather than emitted with a missing/partial body.
fn property_expression_chain_rule(
    resources: &mut GraphElementManager,
    chain: &[ObjectPropertyExpression],
    super_prop: &ObjectPropertyExpression,
) -> Vec<Rule> {
    if chain.is_empty() {
        return vec![];
    }
    let n = chain.len();
    let var = |i: usize| format!("x{i}");
    let mut body = Vec::with_capacity(n);
    for (i, prop) in chain.iter().enumerate() {
        let Some(atom) = get_obj_prop_pattern(resources, prop, &var(i), &var(i + 1)) else {
            return vec![];
        };
        body.push(RuleAtom::PositivePattern(atom));
    }
    let Some(head_quad) = get_obj_prop_pattern(resources, super_prop, &var(0), &var(n)) else {
        return vec![];
    };
    vec![Rule {
        head: RuleHead::NormalHead(head_quad),
        body,
    }]
}

/// `head :- body.`, or nothing if either property could not be expressed as a
/// pattern, or if the rule would only derive a fact from itself.
fn edge_rule(body: Option<QuadPattern>, head: Option<QuadPattern>) -> Option<Rule> {
    let (body, head) = (body?, head?);
    (body != head).then(|| Rule {
        head: RuleHead::NormalHead(head),
        body: vec![RuleAtom::PositivePattern(body)],
    })
}

/// `false :- a, b.`, or nothing if either property could not be expressed as a
/// pattern.
fn clash_rule(a: Option<QuadPattern>, b: Option<QuadPattern>) -> Option<Rule> {
    Some(Rule {
        head: RuleHead::Contradiction,
        body: vec![RuleAtom::PositivePattern(a?), RuleAtom::PositivePattern(b?)],
    })
}

/// Every pair of elements at different positions, in list order.
fn unordered_pairs<T>(items: &[T]) -> impl Iterator<Item = (&T, &T)> {
    items
        .iter()
        .enumerate()
        .flat_map(|(i, a)| items[i + 1..].iter().map(move |b| (a, b)))
}

/// prp-eqp1, prp-eqp2, for every pair: T(?x, ?p1, ?y) -> T(?x, ?p2, ?y) and back.
fn equivalent_properties<P>(
    props: &[P],
    mut pattern: impl FnMut(&P) -> Option<QuadPattern>,
) -> Vec<Rule> {
    unordered_pairs(props)
        .flat_map(|(p1, p2)| {
            let (e1, e2) = (pattern(p1), pattern(p2));
            [edge_rule(e1.clone(), e2.clone()), edge_rule(e2, e1)]
        })
        .flatten()
        .collect()
}

/// prp-pdw, prp-adp, for every pair: T(?x, ?p1, ?y) T(?x, ?p2, ?y) -> false
fn disjoint_properties<P>(
    props: &[P],
    mut pattern: impl FnMut(&P) -> Option<QuadPattern>,
) -> Vec<Rule> {
    unordered_pairs(props)
        .filter_map(|(p1, p2)| clash_rule(pattern(p1), pattern(p2)))
        .collect()
}

/// prp-inv1, prp-inv2: T(?x, ?p1, ?y) -> T(?y, ?p2, ?x) and back.
fn inverse_object_properties(
    resources: &mut GraphElementManager,
    p1: &ObjectPropertyExpression,
    p2: &ObjectPropertyExpression,
) -> Vec<Rule> {
    let e1 = get_obj_prop_pattern(resources, p1, "x", "y");
    let e2 = get_obj_prop_pattern(resources, p2, "y", "x");
    [edge_rule(e1.clone(), e2.clone()), edge_rule(e2, e1)]
        .into_iter()
        .flatten()
        .collect()
}

/// prp-irp: T(?x, ?p, ?x) -> false
fn irreflexive_object_property(
    resources: &mut GraphElementManager,
    prop: &ObjectPropertyExpression,
) -> Vec<Rule> {
    get_obj_prop_pattern(resources, prop, "x", "x")
        .map(|edge| Rule {
            head: RuleHead::Contradiction,
            body: vec![RuleAtom::PositivePattern(edge)],
        })
        .into_iter()
        .collect()
}

/// prp-asyp: T(?x, ?p, ?y) T(?y, ?p, ?x) -> false
fn asymmetric_object_property(
    resources: &mut GraphElementManager,
    prop: &ObjectPropertyExpression,
) -> Vec<Rule> {
    clash_rule(
        get_obj_prop_pattern(resources, prop, "x", "y"),
        get_obj_prop_pattern(resources, prop, "y", "x"),
    )
    .into_iter()
    .collect()
}

fn object_property_axiom2datalog(
    resources: &mut GraphElementManager,
    axiom: &ObjectPropertyAxiom,
) -> Vec<Rule> {
    match axiom {
        ObjectPropertyAxiom::ObjectPropertyDomain(_, prop, domain) => {
            object_property_domain(resources, prop, domain)
        }
        ObjectPropertyAxiom::ObjectPropertyRange(_, prop, range) => {
            object_property_range(resources, prop, range)
        }
        ObjectPropertyAxiom::SubObjectPropertyOf(_, sub_prop, super_prop) => {
            sub_object_property_of(resources, sub_prop, super_prop)
        }
        ObjectPropertyAxiom::SymmetricObjectProperty(_, prop) => {
            symmetric_object_property(resources, prop)
        }
        ObjectPropertyAxiom::TransitiveObjectProperty(_, prop) => {
            transitive_object_property(resources, prop)
        }
        ObjectPropertyAxiom::EquivalentObjectProperties(_, props) => {
            equivalent_properties(props, |p| get_obj_prop_pattern(resources, p, "x", "y"))
        }
        ObjectPropertyAxiom::DisjointObjectProperties(_, props) => {
            disjoint_properties(props, |p| get_obj_prop_pattern(resources, p, "x", "y"))
        }
        ObjectPropertyAxiom::InverseObjectProperties(_, p1, p2) => {
            inverse_object_properties(resources, p1, p2)
        }
        ObjectPropertyAxiom::IrreflexiveObjectProperty(_, prop) => {
            irreflexive_object_property(resources, prop)
        }
        ObjectPropertyAxiom::AsymmetricObjectProperty(_, prop) => {
            asymmetric_object_property(resources, prop)
        }
        ObjectPropertyAxiom::FunctionalObjectProperty(_, prop)
        | ObjectPropertyAxiom::InverseFunctionalObjectProperty(_, prop) => {
            // https://github.com/daghovland/rdf-datalog/issues/939
            log::warn!(
                "Functional and inverse functional properties not implemented yet (#939): {prop:?}"
            );
            vec![]
        }
        ObjectPropertyAxiom::ReflexiveObjectProperty(_, prop) => {
            log::warn!("Invalid OWL 2 RL: ReflexiveObjectProperty not allowed: {prop:?}");
            vec![]
        }
    }
}

// ── DataProperty axiom translations ──────────────────────────────────────────

/// Build a pattern `?x <prop> ?y` in the default graph.
fn data_prop_pattern(resources: &mut GraphElementManager, prop: &IriReference) -> QuadPattern {
    let prop_id = resources.add_node_resource(RdfResource::Iri(prop.clone()));
    get_default_graph_pattern(
        Term::Variable("x".to_owned()),
        Term::Resource(prop_id),
        Term::Variable("y".to_owned()),
    )
}

fn data_property_domain(
    resources: &mut GraphElementManager,
    prop_iri: &IriReference,
    domain: &ClassExpression,
) -> Vec<Rule> {
    let body_quad = data_prop_pattern(resources, prop_iri);
    get_class_expression_ids(resources, domain)
        .into_iter()
        .map(|cls_id| Rule {
            head: RuleHead::NormalHead(type_pattern(resources, "x", cls_id)),
            body: vec![RuleAtom::PositivePattern(body_quad.clone())],
        })
        .collect()
}

fn data_property_range(
    resources: &mut GraphElementManager,
    prop_iri: &IriReference,
    range: &owl_ontology::DataRange,
) -> Vec<Rule> {
    let body_quad = data_prop_pattern(resources, prop_iri);
    let range_id = match range {
        owl_ontology::DataRange::NamedDataRange(FullIri(dt_iri)) => {
            resources.add_node_resource(RdfResource::Iri(dt_iri.clone()))
        }
        _ => {
            log::warn!("Complex data ranges not yet supported");
            return vec![];
        }
    };
    vec![Rule {
        head: RuleHead::NormalHead(type_pattern(resources, "y", range_id)),
        body: vec![RuleAtom::PositivePattern(body_quad)],
    }]
}

/// prp-spo1 (data property variant): T(?p1, rdfs:subPropertyOf, ?p2)
/// T(?x, ?p1, ?y) -> T(?x, ?p2, ?y). Unlike the object-property case, data
/// properties have no `PropertyExpressionChain` counterpart in OWL 2, so this
/// is the whole rule — no prp-spo2-style follow-up needed.
fn sub_data_property_of(
    resources: &mut GraphElementManager,
    sub_prop: &IriReference,
    super_prop: &IriReference,
) -> Vec<Rule> {
    let body_quad = data_prop_pattern(resources, sub_prop);
    let head_quad = data_prop_pattern(resources, super_prop);
    vec![Rule {
        head: RuleHead::NormalHead(head_quad),
        body: vec![RuleAtom::PositivePattern(body_quad)],
    }]
}

fn data_property_axiom2datalog(
    resources: &mut GraphElementManager,
    axiom: &DataPropertyAxiom,
) -> Vec<Rule> {
    match axiom {
        DataPropertyAxiom::DataPropertyDomain(_, FullIri(iri), domain) => {
            data_property_domain(resources, iri, domain)
        }
        DataPropertyAxiom::DataPropertyRange(_, FullIri(iri), range) => {
            data_property_range(resources, iri, range)
        }
        DataPropertyAxiom::SubDataPropertyOf(_, FullIri(sub_iri), FullIri(super_iri)) => {
            sub_data_property_of(resources, sub_iri, super_iri)
        }
        DataPropertyAxiom::EquivalentDataProperties(_, props) => {
            equivalent_properties(props, |FullIri(p)| Some(data_prop_pattern(resources, p)))
        }
        DataPropertyAxiom::DisjointDataProperties(_, props) => {
            disjoint_properties(props, |FullIri(p)| Some(data_prop_pattern(resources, p)))
        }
        DataPropertyAxiom::FunctionalDataProperty(_, prop) => {
            // https://github.com/daghovland/rdf-datalog/issues/939
            log::warn!("Functional data property not implemented yet (#939): {prop:?}");
            vec![]
        }
    }
}

// ── Class axiom translations ──────────────────────────────────────────────────

fn class_axiom2datalog(resources: &mut GraphElementManager, axiom: &ClassAxiom) -> Vec<Rule> {
    eli::owl2datalog(resources, axiom).unwrap_or_default()
}

// ── Top-level ─────────────────────────────────────────────────────────────────

/// Translate a single OWL 2 axiom into the datalog rules it compiles to.
///
/// This is the per-axiom building block `owl2datalog` maps over the whole
/// ontology and deduplicates; used directly (not via `owl2datalog`) by TBox
/// retraction (see [#162](https://github.com/daghovland/rdf-datalog/issues/162))
/// to find which rules a *specific* removed axiom produced, without the
/// whole-ontology `sort_unstable()+dedup()` in `owl2datalog` reordering or
/// collapsing them against other axioms' output.
///
/// **`resources` must be the same [`GraphElementManager`] that compiled the
/// live rule set being retracted from.** A different (or freshly-created)
/// manager interns IRIs to different numeric IDs, so the `Rule`s returned
/// here would not equal any rule actually present in the reasoner — a caller
/// that gets this wrong will not see an error, just a silent no-op (nothing
/// matches, nothing is retracted).
///
/// Because `owl2datalog` deduplicates, **a `Rule` this returns for `axiom`
/// may also be produced by some other axiom still in the ontology** (e.g.
/// two structurally-different-but-compiling-to-the-same-rule subsumption
/// axioms). Retracting a still-justified rule is unsound — see the
/// precondition documented on
/// [`datalog::IncrementalReasoner::apply_rule_deletions`]. Callers must
/// compute the set difference against the *remaining* ontology's
/// `owl2datalog(...)` output before calling it.
pub fn axiom2datalog(resources: &mut GraphElementManager, axiom: &Axiom) -> Vec<Rule> {
    match axiom {
        Axiom::AxiomObjectPropertyAxiom(a) => object_property_axiom2datalog(resources, a),
        Axiom::AxiomClassAxiom(a) => class_axiom2datalog(resources, a),
        Axiom::AxiomDataPropertyAxiom(a) => data_property_axiom2datalog(resources, a),
        _ => vec![],
    }
}

/// Translate a full OWL 2 ontology into a set of datalog rules.
///
/// Duplicate rules (structurally identical after IRI interning) are removed
/// before returning. This can reduce rule count by 20–40% for ontologies with
/// many subclass chains that generate overlapping RL rules.
pub fn owl2datalog(resources: &mut GraphElementManager, ontology: &Ontology) -> Vec<Rule> {
    let mut rules: Vec<Rule> = ontology
        .all_axioms()
        .flat_map(|axiom| axiom2datalog(resources, &axiom))
        .collect();

    rules.extend(equality::get_equality_axioms(resources));

    rules.sort_unstable();
    rules.dedup();
    rules
}

#[cfg(test)]
mod tbox_retraction_tests {
    //! End-to-end coverage for incremental TBox retraction
    //! ([#162](https://github.com/daghovland/rdf-datalog/issues/162)):
    //! `Ontology::remove_axiom` + `axiom2datalog` +
    //! `IncrementalReasoner::apply_rule_deletions`. Lives here (not in
    //! `datalog::incremental`'s test module) because `owl2rl2datalog` already
    //! depends on `datalog` — the reverse would be a dev-dependency cycle.
    use super::*;
    use dag_rdf::{DEFAULT_GRAPH_ELEMENT_ID, Datastore, Quad};
    use datalog::IncrementalReasoner;
    use ingress::OntologyVersion;
    use owl_ontology::{ClassAxiom, ClassExpression};

    /// Retracting `Dog SubClassOf Animal` must remove the `rdf:type Animal`
    /// assertion it derived for an individual asserted `rdf:type Dog`,
    /// while leaving that base ABox fact itself untouched.
    #[test]
    fn test_remove_axiom_end_to_end_retracts_derived_type_assertions() {
        let mut ds = Datastore::new(100);
        let g = DEFAULT_GRAPH_ELEMENT_ID;

        let dog_iri = IriReference("http://example.org/Dog".to_string());
        let animal_iri = IriReference("http://example.org/Animal".to_string());
        let rex_iri = IriReference("http://example.org/rex".to_string());

        let axiom = Axiom::AxiomClassAxiom(ClassAxiom::SubClassOf(
            vec![],
            ClassExpression::ClassName(FullIri(dog_iri.clone())),
            ClassExpression::ClassName(FullIri(animal_iri.clone())),
        ));
        let mut ontology = Ontology::new(
            vec![],
            OntologyVersion::UnNamedOntology,
            vec![],
            vec![axiom.clone()],
        );

        let rules = owl2datalog(&mut ds.resources, &ontology);

        let dog = ds.resources.add_node_resource(RdfResource::Iri(dog_iri));
        let animal = ds.resources.add_node_resource(RdfResource::Iri(animal_iri));
        let rex = ds.resources.add_node_resource(RdfResource::Iri(rex_iri));
        let rdf_type = rdf_type_id(&mut ds.resources);

        let fact_rex_dog = Quad {
            triple_id: g,
            subject: rex,
            predicate: rdf_type,
            obj: dog,
        };
        ds.named_graphs.add_quad(fact_rex_dog);

        let mut reasoner = IncrementalReasoner::new(rules, &mut ds).unwrap();

        let derived_rex_animal = Quad {
            triple_id: g,
            subject: rex,
            predicate: rdf_type,
            obj: animal,
        };
        assert!(
            ds.named_graphs.contains(&derived_rex_animal),
            "rex should be inferred to be an Animal before axiom retraction"
        );

        assert!(
            ontology.remove_axiom(&axiom),
            "axiom must be found and removed from the ontology model"
        );

        // Per `axiom2datalog`'s documented precondition: `resources` here
        // must be the same manager that compiled the live rule set — reuse
        // `ds.resources`, not a fresh manager.
        let dead_rules = axiom2datalog(&mut ds.resources, &axiom);

        reasoner
            .apply_rule_deletions(&mut ds, &dead_rules)
            .expect("retracting the SubClassOf axiom's rules must not error");

        assert!(
            !ds.named_graphs.contains(&derived_rex_animal),
            "rex should no longer be inferred to be an Animal: the only supporting axiom is gone"
        );
        assert!(
            ds.named_graphs.contains(&fact_rex_dog),
            "the base ABox fact rex a Dog must survive TBox retraction"
        );
    }

    /// `ObjectPropertyAxiom` end-to-end coverage: retracting
    /// `ObjectPropertyDomain(hasParent, Person)` must remove the `rdf:type
    /// Person` assertion it derived for an individual related via
    /// `hasParent`, while the base ABox fact survives. Domain/range is used
    /// here (not `SubObjectPropertyOf`) simply because it was the first
    /// axiom kind wired up for this retraction test; `SubObjectPropertyOf`
    /// (prp-spo1) is now also compiled to rules — see
    /// `sub_object_property_of` above and
    /// [#451](https://github.com/daghovland/rdf-datalog/issues/451).
    #[test]
    fn test_remove_object_property_domain_axiom_end_to_end_retracts_derived_type_assertions() {
        let mut ds = Datastore::new(100);
        let g = DEFAULT_GRAPH_ELEMENT_ID;

        let has_parent_iri = IriReference("http://example.org/hasParent".to_string());
        let person_iri = IriReference("http://example.org/Person".to_string());
        let alice_iri = IriReference("http://example.org/alice".to_string());
        let bob_iri = IriReference("http://example.org/bob".to_string());

        let axiom = Axiom::AxiomObjectPropertyAxiom(ObjectPropertyAxiom::ObjectPropertyDomain(
            vec![],
            ObjectPropertyExpression::NamedObjectProperty(FullIri(has_parent_iri.clone())),
            ClassExpression::ClassName(FullIri(person_iri.clone())),
        ));
        let mut ontology = Ontology::new(
            vec![],
            OntologyVersion::UnNamedOntology,
            vec![],
            vec![axiom.clone()],
        );

        let rules = owl2datalog(&mut ds.resources, &ontology);

        let has_parent = ds
            .resources
            .add_node_resource(RdfResource::Iri(has_parent_iri));
        let person = ds.resources.add_node_resource(RdfResource::Iri(person_iri));
        let alice = ds.resources.add_node_resource(RdfResource::Iri(alice_iri));
        let bob = ds.resources.add_node_resource(RdfResource::Iri(bob_iri));
        let rdf_type = rdf_type_id(&mut ds.resources);

        let fact_alice_has_parent_bob = Quad {
            triple_id: g,
            subject: alice,
            predicate: has_parent,
            obj: bob,
        };
        ds.named_graphs.add_quad(fact_alice_has_parent_bob);

        let mut reasoner = IncrementalReasoner::new(rules, &mut ds).unwrap();

        let derived_alice_person = Quad {
            triple_id: g,
            subject: alice,
            predicate: rdf_type,
            obj: person,
        };
        assert!(
            ds.named_graphs.contains(&derived_alice_person),
            "alice should be inferred to be a Person before axiom retraction"
        );

        assert!(ontology.remove_axiom(&axiom));
        let dead_rules = axiom2datalog(&mut ds.resources, &axiom);

        reasoner
            .apply_rule_deletions(&mut ds, &dead_rules)
            .expect("retracting the ObjectPropertyDomain axiom's rules must not error");

        assert!(
            !ds.named_graphs.contains(&derived_alice_person),
            "alice should no longer be inferred to be a Person: the domain axiom is gone"
        );
        assert!(
            ds.named_graphs.contains(&fact_alice_has_parent_bob),
            "the base ABox fact alice hasParent bob must survive TBox retraction"
        );
    }

    /// `ClassAxiom::EquivalentClasses` end-to-end coverage, exercising the
    /// "shared rule" precondition documented on `axiom2datalog`:
    /// `EquivalentClasses(A, B)` compiles to *two* directional rules
    /// (A⊑B and B⊑A, per `eli_axiom_extractor`'s `A ≡ B ↔ A ⊑ B ∧ B ⊑ A`
    /// expansion) — retracting the whole axiom must retract both, but only
    /// the direction not *also* justified by a separate, surviving
    /// `SubClassOf(A, B)` axiom should actually lose its derived facts.
    ///
    /// Setup: `SubClassOf(A, B)` (axiom1, kept) plus `EquivalentClasses(A,
    /// B)` (axiom2, removed). `axiom2`'s A⊑B direction is a duplicate of
    /// axiom1's rule (`owl2datalog` dedups this at the whole-ontology
    /// level), so per `axiom2datalog`'s documented caller contract, `dead
    /// rules` must be computed as `axiom2datalog(axiom2)` minus
    /// `owl2datalog(ontology-after-removing-axiom2)` — the correct way to
    /// discover A⊑B is still justified and only B⊑A is genuinely dead.
    ///
    /// `x rdf:type A` derives `x rdf:type B` via either direction —
    /// must survive (still justified by axiom1). `y rdf:type B` derives `y
    /// rdf:type A` *only* via axiom2's B⊑A direction — must be retracted.
    #[test]
    fn test_remove_equivalent_classes_axiom_end_to_end_retracts_only_unjustified_direction() {
        let mut ds = Datastore::new(100);
        let g = DEFAULT_GRAPH_ELEMENT_ID;

        let a_iri = IriReference("http://example.org/A".to_string());
        let b_iri = IriReference("http://example.org/B".to_string());
        let x_iri = IriReference("http://example.org/x".to_string());
        let y_iri = IriReference("http://example.org/y".to_string());

        let a_expr = ClassExpression::ClassName(FullIri(a_iri.clone()));
        let b_expr = ClassExpression::ClassName(FullIri(b_iri.clone()));

        // axiom1: A ⊑ B (kept throughout).
        let sub_class_axiom = Axiom::AxiomClassAxiom(ClassAxiom::SubClassOf(
            vec![],
            a_expr.clone(),
            b_expr.clone(),
        ));
        // axiom2: A ≡ B (removed partway through the test).
        let equiv_axiom = Axiom::AxiomClassAxiom(ClassAxiom::EquivalentClasses(
            vec![],
            vec![a_expr.clone(), b_expr.clone()],
        ));

        let mut ontology = Ontology::new(
            vec![],
            OntologyVersion::UnNamedOntology,
            vec![],
            vec![sub_class_axiom.clone(), equiv_axiom.clone()],
        );

        let rules = owl2datalog(&mut ds.resources, &ontology);

        let a = ds.resources.add_node_resource(RdfResource::Iri(a_iri));
        let b = ds.resources.add_node_resource(RdfResource::Iri(b_iri));
        let x = ds.resources.add_node_resource(RdfResource::Iri(x_iri));
        let y = ds.resources.add_node_resource(RdfResource::Iri(y_iri));
        let rdf_type = rdf_type_id(&mut ds.resources);

        let fact_x_a = Quad {
            triple_id: g,
            subject: x,
            predicate: rdf_type,
            obj: a,
        };
        let fact_y_b = Quad {
            triple_id: g,
            subject: y,
            predicate: rdf_type,
            obj: b,
        };
        ds.named_graphs.add_quad(fact_x_a);
        ds.named_graphs.add_quad(fact_y_b);

        let mut reasoner = IncrementalReasoner::new(rules, &mut ds).unwrap();

        let derived_x_b = Quad {
            triple_id: g,
            subject: x,
            predicate: rdf_type,
            obj: b,
        };
        let derived_y_a = Quad {
            triple_id: g,
            subject: y,
            predicate: rdf_type,
            obj: a,
        };
        assert!(
            ds.named_graphs.contains(&derived_x_b),
            "x should be inferred to be a B before retraction (via axiom1 and/or axiom2)"
        );
        assert!(
            ds.named_graphs.contains(&derived_y_a),
            "y should be inferred to be an A before retraction (only via axiom2's B⊑A direction)"
        );

        assert!(ontology.remove_axiom(&equiv_axiom));

        // Per `axiom2datalog`'s documented caller contract: compute the
        // genuinely-dead set as the set difference against the *remaining*
        // ontology's `owl2datalog` output, so a rule still justified by
        // axiom1 (A⊑B) is correctly excluded.
        let equiv_rules = axiom2datalog(&mut ds.resources, &equiv_axiom);
        let remaining_rules = owl2datalog(&mut ds.resources, &ontology);
        let dead_rules: Vec<Rule> = equiv_rules
            .into_iter()
            .filter(|r| !remaining_rules.contains(r))
            .collect();
        assert_eq!(
            dead_rules.len(),
            1,
            "exactly one direction (B⊑A) must be genuinely dead; A⊑B survives via axiom1"
        );

        reasoner
            .apply_rule_deletions(&mut ds, &dead_rules)
            .expect("retracting the genuinely-dead direction must not error");

        assert!(
            ds.named_graphs.contains(&derived_x_b),
            "x's inferred B membership must survive: still justified by the surviving axiom1"
        );
        assert!(
            !ds.named_graphs.contains(&derived_y_a),
            "y's inferred A membership must be gone: its only justification (axiom2's \
             B⊑A direction) was retracted"
        );
        assert!(
            ds.named_graphs.contains(&fact_x_a),
            "base ABox fact x a A must survive TBox retraction"
        );
        assert!(
            ds.named_graphs.contains(&fact_y_b),
            "base ABox fact y a B must survive TBox retraction"
        );
    }
}

#[cfg(test)]
mod abox_deletion_tests {
    //! Regression coverage for [#780](https://github.com/daghovland/rdf-datalog/issues/780),
    //! a follow-up from [#591](https://github.com/daghovland/rdf-datalog/issues/591)'s
    //! deletion-propagation investigation. #590 and #774's regression tests
    //! (`datalog::incremental`'s test module) all used hand-written
    //! `datalog::Rule` values mirroring a transitive-closure rule shape by
    //! hand -- none exercised a rule actually *compiled from an OWL
    //! ontology* via [`owl2datalog`]. The tests below close that gap for
    //! two of the rule shapes #780 names as plausible candidates for
    //! different behaviour: `owl:TransitiveProperty` and
    //! `owl:equivalentClass`. Lives here (not in `datalog::incremental`'s
    //! test module), for the same reason `tbox_retraction_tests` above
    //! does: `owl2rl2datalog` already depends on `datalog`, so the reverse
    //! would be a dev-dependency cycle.
    //!
    //! Both tests use the same oracle-comparison pattern as #590/#774:
    //! apply the real `IncrementalReasoner::apply_deletions` call, then
    //! compare the result against a from-scratch rebuild, with
    //! `IncrementalReasoner::fallback_count()` asserted unchanged so the
    //! test exercises the true incremental BF path rather than the
    //! trivially-correct-by-construction `full_rematerialise` fallback.
    use super::*;
    use dag_rdf::{DEFAULT_GRAPH_ELEMENT_ID, Datastore, Quad};
    use datalog::IncrementalReasoner;
    use ingress::{OntologyVersion, RDF_TYPE};

    /// `owl:TransitiveProperty`, compiled via [`owl2datalog`], interacting
    /// with `apply_deletions`. Base facts: `connectedTo(a,b)`,
    /// `connectedTo(b,c)`, `connectedTo(a,e)`, `connectedTo(e,c)` --
    /// `connectedTo(a,c)` is multiply derived, via both the `a-b-c` and
    /// `a-e-c` paths.
    ///
    /// Step 1 deletes only `connectedTo(a,b)`: `connectedTo(a,c)` must
    /// *survive* (still supported via `a-e-c`) -- the "is retraction
    /// over-eager" direction.
    ///
    /// Step 2 then also deletes `connectedTo(a,e)`: `connectedTo(a,c)` has
    /// now lost both supports and must actually be *retracted* -- the
    /// "is retraction under-eager / stale closure" direction, which is the
    /// one #591's original bug report was actually about.
    #[test]
    fn test_delete_base_fact_through_owl_rl_transitive_property_matches_full_rebuild() {
        let mut ds = Datastore::new(100);
        let g = DEFAULT_GRAPH_ELEMENT_ID;

        let prop_iri = IriReference("http://example.org/connectedTo".to_string());
        let prop_expr = ObjectPropertyExpression::NamedObjectProperty(FullIri(prop_iri.clone()));
        let transitive_axiom = Axiom::AxiomObjectPropertyAxiom(
            ObjectPropertyAxiom::TransitiveObjectProperty(vec![], prop_expr),
        );
        let ontology = Ontology::new(
            vec![],
            OntologyVersion::UnNamedOntology,
            vec![],
            vec![transitive_axiom],
        );

        let rules = owl2datalog(&mut ds.resources, &ontology);
        assert!(
            !rules.is_empty(),
            "owl:TransitiveProperty must compile to at least one OWL2RL rule"
        );

        let prop = ds.resources.add_node_resource(RdfResource::Iri(prop_iri));
        let mk = |ds: &mut Datastore, name: &str| {
            ds.resources
                .add_node_resource(RdfResource::Iri(IriReference(format!(
                    "http://example.org/{name}"
                ))))
        };
        let a = mk(&mut ds, "a");
        let b = mk(&mut ds, "b");
        let c = mk(&mut ds, "c");
        let e = mk(&mut ds, "e");

        let f_ab = Quad {
            triple_id: g,
            subject: a,
            predicate: prop,
            obj: b,
        };
        let f_bc = Quad {
            triple_id: g,
            subject: b,
            predicate: prop,
            obj: c,
        };
        let f_ae = Quad {
            triple_id: g,
            subject: a,
            predicate: prop,
            obj: e,
        };
        let f_ec = Quad {
            triple_id: g,
            subject: e,
            predicate: prop,
            obj: c,
        };
        for f in [f_ab, f_bc, f_ae, f_ec] {
            ds.named_graphs.add_quad(f);
        }

        // Padding: independent two-hop chains (pad_i -> pad2_i -> pad3_i),
        // each on its own disjoint set of nodes, so the retractions below
        // stay under FALLBACK_THRESHOLD and actually exercise the
        // incremental BF path. A *single* edge per padding entry would not
        // do this: `owl:TransitiveProperty`'s compiled rule only derives a
        // new fact from a *chain* of two edges, so an isolated single edge
        // contributes nothing to `total_derived` and the ratio check
        // (`pd.len() / total_derived`) blows past 25% on even a
        // one-fact deletion. Each chain here contributes exactly one
        // derived fact (`pad_i -> pad3_i`), unaffected by the deletions
        // below (independent nodes).
        let mut padding = Vec::new();
        for i in 0..20 {
            let pn = mk(&mut ds, &format!("pad_{i}"));
            let pm = mk(&mut ds, &format!("pad2_{i}"));
            let po = mk(&mut ds, &format!("pad3_{i}"));
            let f1 = Quad {
                triple_id: g,
                subject: pn,
                predicate: prop,
                obj: pm,
            };
            let f2 = Quad {
                triple_id: g,
                subject: pm,
                predicate: prop,
                obj: po,
            };
            ds.named_graphs.add_quad(f1);
            ds.named_graphs.add_quad(f2);
            padding.push(f1);
            padding.push(f2);
        }

        let mut reasoner = IncrementalReasoner::new(rules.clone(), &mut ds).unwrap();

        let f_ac = Quad {
            triple_id: g,
            subject: a,
            predicate: prop,
            obj: c,
        };
        assert!(
            ds.named_graphs.contains(&f_ac),
            "sanity: connectedTo(a,c) must be derived transitively (multiply, via \
             a-b-c and a-e-c)"
        );

        // ── Step 1: delete connectedTo(a,b). connectedTo(a,c) must SURVIVE.
        ds.named_graphs.remove_quad(f_ab);
        let fallback_count_before = reasoner.fallback_count();
        reasoner.apply_deletions(&mut ds, &[f_ab]).unwrap();
        assert_eq!(
            reasoner.fallback_count(),
            fallback_count_before,
            "must exercise the incremental BF path, not the full_rematerialise fallback"
        );

        let mut oracle1 = Datastore::new(100);
        oracle1.resources = ds.resources.clone();
        for f in [f_bc, f_ae, f_ec] {
            oracle1.named_graphs.add_quad(f);
        }
        for &f in &padding {
            oracle1.named_graphs.add_quad(f);
        }
        IncrementalReasoner::new(rules.clone(), &mut oracle1).unwrap();

        assert_eq!(
            ds.named_graphs.contains(&f_ac),
            oracle1.named_graphs.contains(&f_ac),
            "multiply-derived connectedTo(a,c) must match the full-rebuild oracle after \
             deleting only one of its two supports"
        );
        assert!(
            ds.named_graphs.contains(&f_ac),
            "connectedTo(a,c) must actually survive (not just match a buggy oracle) -- \
             it is still derivable via a-e-c"
        );

        // ── Step 2: also delete connectedTo(a,e). Now connectedTo(a,c) has
        // lost BOTH supports and must actually be RETRACTED.
        ds.named_graphs.remove_quad(f_ae);
        let fallback_count_before = reasoner.fallback_count();
        reasoner.apply_deletions(&mut ds, &[f_ae]).unwrap();
        assert_eq!(
            reasoner.fallback_count(),
            fallback_count_before,
            "must exercise the incremental BF path, not the full_rematerialise fallback"
        );

        let mut oracle2 = Datastore::new(100);
        oracle2.resources = ds.resources.clone();
        for f in [f_bc, f_ec] {
            oracle2.named_graphs.add_quad(f);
        }
        for &f in &padding {
            oracle2.named_graphs.add_quad(f);
        }
        IncrementalReasoner::new(rules, &mut oracle2).unwrap();

        assert_eq!(
            ds.named_graphs.contains(&f_ac),
            oracle2.named_graphs.contains(&f_ac),
            "connectedTo(a,c) retraction (both supports now gone) must match the \
             full-rebuild oracle"
        );
        assert!(
            !ds.named_graphs.contains(&f_ac),
            "connectedTo(a,c) must actually be retracted now -- both derivation paths \
             are gone"
        );
    }

    /// `owl:equivalentClass`, compiled via [`owl2datalog`], interacting with
    /// `apply_deletions`. `EquivalentClasses(A, B)` compiles to two
    /// directional rules (`A⊑B` and `B⊑A`), so `x rdf:type A` derives
    /// `x rdf:type B` and vice versa -- unlike the `TransitiveProperty` test
    /// above, each derived fact here has exactly one support (there is no
    /// "multiply derived, survives via the other path" case for a single
    /// `EquivalentClasses` axiom), so this is the "deletion correctly
    /// retracts the mutually-derived membership" edge instead.
    ///
    /// Base facts: `x rdf:type A`, `y rdf:type B`. Materialising derives
    /// `x rdf:type B` (via `A⊑B`) and `y rdf:type A` (via `B⊑A`).
    /// Deleting the base fact `x rdf:type A` must retract `x rdf:type B`
    /// (its only support), while leaving `y rdf:type A`/`y rdf:type B`
    /// untouched (independent derivation chain).
    #[test]
    fn test_delete_base_fact_through_owl_rl_equivalent_class_matches_full_rebuild() {
        let mut ds = Datastore::new(100);
        let g = DEFAULT_GRAPH_ELEMENT_ID;

        let a_iri = IriReference("http://example.org/A".to_string());
        let b_iri = IriReference("http://example.org/B".to_string());
        let a_expr = ClassExpression::ClassName(FullIri(a_iri.clone()));
        let b_expr = ClassExpression::ClassName(FullIri(b_iri.clone()));

        let equiv_axiom =
            Axiom::AxiomClassAxiom(ClassAxiom::EquivalentClasses(vec![], vec![a_expr, b_expr]));
        let ontology = Ontology::new(
            vec![],
            OntologyVersion::UnNamedOntology,
            vec![],
            vec![equiv_axiom.clone()],
        );

        let rules = owl2datalog(&mut ds.resources, &ontology);
        // owl2datalog always appends 4 baseline equality rules (symmetry,
        // subject/object substitution, transitivity -- see
        // `equality::get_equality_axioms`) regardless of the ontology's own
        // axioms, so the total program size here is 2 (this axiom's own
        // A⊑B/B⊑A directional rules) + 4 (baseline), not just 2.
        assert_eq!(
            rules.len(),
            6,
            "EquivalentClasses(A,B) must compile to its two directional rules \
             (A⊑B and B⊑A) plus owl2datalog's 4 always-present baseline \
             equality rules"
        );
        let axiom_rules = axiom2datalog(&mut ds.resources, &equiv_axiom);
        assert_eq!(
            axiom_rules.len(),
            2,
            "EquivalentClasses(A,B) itself must compile to exactly two directional \
             rules (A⊑B and B⊑A)"
        );

        let a_cls = ds.resources.add_node_resource(RdfResource::Iri(a_iri));
        let b_cls = ds.resources.add_node_resource(RdfResource::Iri(b_iri));
        let rdf_type = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(RDF_TYPE.to_string())));
        let mk = |ds: &mut Datastore, name: &str| {
            ds.resources
                .add_node_resource(RdfResource::Iri(IriReference(format!(
                    "http://example.org/{name}"
                ))))
        };
        let x = mk(&mut ds, "x");
        let y = mk(&mut ds, "y");

        let f_x_a = Quad {
            triple_id: g,
            subject: x,
            predicate: rdf_type,
            obj: a_cls,
        };
        let f_y_b = Quad {
            triple_id: g,
            subject: y,
            predicate: rdf_type,
            obj: b_cls,
        };
        for f in [f_x_a, f_y_b] {
            ds.named_graphs.add_quad(f);
        }

        // Padding: additional individuals asserted `rdf:type A`, so each
        // one is actually derived `rdf:type B` by the same A⊑B rule under
        // test, keeping the single-fact retraction below under
        // FALLBACK_THRESHOLD and exercising the incremental BF path. A
        // padding fact using an unrelated class (e.g. `PadCls_i`) would not
        // do this: `EquivalentClasses(A, B)`'s compiled rules are
        // ground-class-specific (`x rdf:type A -> x rdf:type B`, not a
        // generic "any equivalent pair" rule), so a fact about an unrelated
        // class never fires either rule and contributes nothing to
        // `total_derived`.
        let mut padding = Vec::new();
        for i in 0..20 {
            let pad_ind = mk(&mut ds, &format!("pad_ind_{i}"));
            let f = Quad {
                triple_id: g,
                subject: pad_ind,
                predicate: rdf_type,
                obj: a_cls,
            };
            ds.named_graphs.add_quad(f);
            padding.push(f);
        }

        let mut reasoner = IncrementalReasoner::new(rules.clone(), &mut ds).unwrap();

        let f_x_b = Quad {
            triple_id: g,
            subject: x,
            predicate: rdf_type,
            obj: b_cls,
        };
        let f_y_a = Quad {
            triple_id: g,
            subject: y,
            predicate: rdf_type,
            obj: a_cls,
        };
        assert!(
            ds.named_graphs.contains(&f_x_b),
            "sanity: x must be derived to be a B (via A⊑B)"
        );
        assert!(
            ds.named_graphs.contains(&f_y_a),
            "sanity: y must be derived to be an A (via B⊑A)"
        );

        ds.named_graphs.remove_quad(f_x_a);
        let fallback_count_before = reasoner.fallback_count();
        reasoner.apply_deletions(&mut ds, &[f_x_a]).unwrap();
        assert_eq!(
            reasoner.fallback_count(),
            fallback_count_before,
            "must exercise the incremental BF path, not the full_rematerialise fallback"
        );

        let mut oracle = Datastore::new(100);
        oracle.resources = ds.resources.clone();
        oracle.named_graphs.add_quad(f_y_b);
        for &f in &padding {
            oracle.named_graphs.add_quad(f);
        }
        IncrementalReasoner::new(rules, &mut oracle).unwrap();

        assert_eq!(
            ds.named_graphs.contains(&f_x_b),
            oracle.named_graphs.contains(&f_x_b),
            "x rdf:type B must be retracted (its only support, x rdf:type A, was \
             deleted) -- must match the full-rebuild oracle"
        );
        assert!(
            !ds.named_graphs.contains(&f_x_b),
            "x rdf:type B must actually be retracted now"
        );
        assert_eq!(
            ds.named_graphs.contains(&f_y_a),
            oracle.named_graphs.contains(&f_y_a),
            "y rdf:type A must be unaffected (independent derivation chain) -- must \
             match the full-rebuild oracle"
        );
        assert!(
            ds.named_graphs.contains(&f_y_a),
            "y rdf:type A must still hold -- its support (y rdf:type B) was not deleted"
        );
    }
}

#[cfg(test)]
mod prp_spo2_tests {
    //! Unit-level coverage for `prp-spo2` (property chain sub-property
    //! axioms, [#456](https://github.com/daghovland/rdf-datalog/issues/456))
    //! that isn't reachable end-to-end through Turtle, notably a chain
    //! containing an `ObjectPropertyExpression` variant
    //! `get_obj_prop_pattern` can't turn into a pattern
    //! (`ObjectPropertyChain` nested inside another chain — not something
    //! the OWL 2 spec's `owl:propertyChainAxiom` RDF mapping can even
    //! produce, since chain list elements are simple property expressions,
    //! but `property_expression_chain_rule` must still handle it defensively
    //! since the type system allows it). End-to-end coverage of the normal
    //! cases (empty/length-1/length-2/length-3 chains) lives in
    //! `tests/owl_integration.rs`.
    use super::*;
    use dag_rdf::Datastore;

    fn named_prop(iri: &str) -> ObjectPropertyExpression {
        ObjectPropertyExpression::NamedObjectProperty(FullIri(IriReference(iri.to_string())))
    }

    /// A chain containing an unsupported property expression partway through
    /// (here, a nested `ObjectPropertyChain`, which `get_obj_prop_pattern`
    /// returns `None` for) must skip the whole rule, not emit a
    /// partial/wrong one.
    #[test]
    fn chain_with_unsupported_link_skips_whole_rule() {
        let mut ds = Datastore::new(10);
        let chain = vec![
            named_prop("http://example.org/p1"),
            ObjectPropertyExpression::ObjectPropertyChain(vec![
                named_prop("http://example.org/inner1"),
                named_prop("http://example.org/inner2"),
            ]),
            named_prop("http://example.org/p3"),
        ];
        let super_prop = named_prop("http://example.org/q");

        let rules = property_expression_chain_rule(&mut ds.resources, &chain, &super_prop);

        assert!(
            rules.is_empty(),
            "a chain with any unsupported link must produce no rule at all"
        );
    }

    /// Sanity check at the unit level: a well-formed 2-element chain
    /// produces exactly one rule with a 2-atom body and a head spanning
    /// `x0` to `x2`.
    #[test]
    fn well_formed_chain_produces_single_rule_with_n_atom_body() {
        let mut ds = Datastore::new(10);
        let chain = vec![
            named_prop("http://example.org/hasParent"),
            named_prop("http://example.org/hasParent"),
        ];
        let super_prop = named_prop("http://example.org/hasGrandparent");

        let rules = property_expression_chain_rule(&mut ds.resources, &chain, &super_prop);

        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].body.len(), 2);
    }

    /// An empty chain (`PropertyExpressionChain(vec![])`) has no
    /// corresponding entailment and must produce no rule.
    #[test]
    fn empty_chain_produces_no_rule() {
        let mut ds = Datastore::new(10);
        let super_prop = named_prop("http://example.org/q");

        let rules = property_expression_chain_rule(&mut ds.resources, &[], &super_prop);

        assert!(rules.is_empty());
    }
}
