/*
Copyright (C) 2025 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Parses anonymous OWL class expressions and restrictions from RDF triples.
//! Mirrors `DagSemTools.RdfOwlTranslator.ClassExpressionParser`.

use crate::error::TranslatorError;
use crate::ingress::{
    WellKnownIds, get_rdf_list_elements, topological_sort, try_get_bool_literal,
    try_get_individual, try_get_non_negative_integer_literal,
};
use crate::reification_index::ReificationIndex;
use dag_rdf::datastore::Datastore;
use dag_rdf::ingress::Triple;
use dag_rdf::{GraphElement, GraphElementId, IriReference, RdfResource};
use ingress::*;
use num_bigint::BigInt;
use owl_ontology::*;
use std::collections::{HashMap, HashSet};

/// The IRI for `owl:Thing`: the fallback for a data range used as a class,
/// and a discarded placeholder in the `owl:hasValue` builder.
const OWL_THING_IRI: &str = "http://www.w3.org/2002/07/owl#Thing";

/// Holds the parsed OWL declarations (CE, DR, OPE, DPE, AP, Individuals, Annotations).
/// Built up by `ClassExpressionParser`.
pub struct OntologyDeclarations {
    pub class_expressions: HashMap<GraphElementId, ClassExpression>,
    pub data_ranges: HashMap<GraphElementId, DataRange>,
    pub object_property_expressions: HashMap<GraphElementId, ObjectPropertyExpression>,
    pub data_property_expressions: HashMap<GraphElementId, DataProperty>,
    pub annotation_properties: HashMap<GraphElementId, AnnotationProperty>,
    pub annotations: HashMap<GraphElementId, Vec<Annotation>>,
    /// Untyped blank nodes whose shape was inferred as a class expression
    /// but failed to build (e.g. an `owl:oneOf` of literals, which is really
    /// a data-range shape), or whose shape is ambiguous. The error is only
    /// returned if the node is used as a class; see [`Self::class_expression`]
    /// and [#837](https://github.com/daghovland/rdf-datalog/issues/837).
    deferred_class_expression_errors: HashMap<GraphElementId, TranslatorError>,
    /// Blank nodes typed `rdfs:Datatype`. Anonymous data ranges are not
    /// parsed into [`DataRange`]s yet, but used as a class they get the same
    /// treatment as a named data range (see [`Self::class_expression`]).
    anonymous_data_ranges: HashSet<GraphElementId>,
}

impl OntologyDeclarations {
    /// Build initial declarations from the triple store.
    ///
    /// Returns `Err` if any `rdf:List` structure referenced by an anonymous
    /// class expression or restriction (`owl:oneOf`, `owl:intersectionOf`,
    /// `owl:unionOf`, `owl:onProperties`) is malformed. See
    /// <https://github.com/daghovland/rdf-datalog/issues/363>.
    pub fn build(datastore: &Datastore, ids: &WellKnownIds) -> Result<Self, TranslatorError> {
        let class_expressions = build_class_declarations(datastore, ids);
        let data_ranges = build_data_range_declarations(datastore, ids);
        let object_property_expressions = build_object_property_declarations(datastore, ids);
        let data_property_expressions = build_data_property_declarations(datastore, ids);
        let annotation_properties = build_annotation_property_declarations(datastore, ids);
        let individuals = build_individual_declarations(datastore, ids);
        let annotations = build_annotations(datastore, ids, &annotation_properties, &individuals);

        let mut decls = OntologyDeclarations {
            class_expressions,
            data_ranges,
            object_property_expressions,
            data_property_expressions,
            annotation_properties,
            annotations,
            deferred_class_expression_errors: HashMap::new(),
            anonymous_data_ranges: anonymous_data_range_nodes(datastore, ids),
        };

        // Parse anonymous class expressions and restrictions in a single unified
        // topological sort so cross-type dependencies (e.g. an owl:Class node whose
        // member list contains owl:Restriction blank nodes) are resolved correctly.
        parse_anonymous_exprs(datastore, ids, &mut decls)?;

        Ok(decls)
    }

    pub fn get_annotations(&self, id: GraphElementId) -> Vec<Annotation> {
        self.annotations.get(&id).cloned().unwrap_or_default()
    }

    /// Get a class expression for `id`.
    ///
    /// Returns the parsed class expression if known, or a named-class
    /// expression for IRI resources. A data range used as a class still
    /// falls back to `owl:Thing` with a warning.
    ///
    /// Returns `Err(TranslatorError::MalformedClassExpression)` for a blank
    /// node that is not a recognised class expression, and for a literal or
    /// triple term used as a class. These used to become `owl:Thing`, which
    /// is unsound in subclass position: `owl:Thing rdfs:subClassOf :B` makes
    /// every individual a `:B`. See
    /// [#837](https://github.com/daghovland/rdf-datalog/issues/837).
    pub fn class_expression(
        &self,
        id: GraphElementId,
        resources: &dag_rdf::GraphElementManager,
    ) -> Result<ClassExpression, TranslatorError> {
        if let Some(ce) = self.class_expressions.get(&id) {
            return Ok(ce.clone());
        }
        if let Some(err) = self.deferred_class_expression_errors.get(&id) {
            return Err(err.clone());
        }
        if self.data_ranges.contains_key(&id) || self.anonymous_data_ranges.contains(&id) {
            log::warn!(
                "OWL: {:?} used as class but declared as data range — using owl:Thing",
                resources.get_graph_element(id)
            );
            return Ok(ClassExpression::ClassName(FullIri(IriReference(
                OWL_THING_IRI.to_string(),
            ))));
        }
        match resources.get_resource(id) {
            Some(RdfResource::Iri(iri)) => Ok(ClassExpression::ClassName(FullIri(iri.clone()))),
            Some(RdfResource::AnonymousBlankNode(_)) => {
                Err(TranslatorError::MalformedClassExpression(format!(
                    "blank node {:?} is used as a class but is not a recognised OWL class \
                     expression (expected rdf:type owl:Class with owl:intersectionOf, \
                     owl:unionOf, owl:complementOf or owl:oneOf, or owl:onProperty with a \
                     restriction predicate; OWL 2 Mapping to RDF Graphs §3.2.4, Table 13)",
                    resources.get_graph_element(id)
                )))
            }
            None => Err(TranslatorError::MalformedClassExpression(format!(
                "{:?} is used as a class but is neither an IRI nor a blank node",
                resources.get_graph_element(id)
            ))),
        }
    }

    pub fn data_range(
        &self,
        id: GraphElementId,
        resources: &dag_rdf::GraphElementManager,
    ) -> DataRange {
        if let Some(dr) = self.data_ranges.get(&id) {
            return dr.clone();
        }
        // Built-in XSD datatypes (`xsd:integer`, `xsd:string`, ...) are
        // datatypes per the RDF/XSD specs without needing an explicit
        // `a rdfs:Datatype` declaration triple in the graph — and
        // `owl2rl2datalog::owl2rdf` does not emit one for a datatype that
        // only ever appears as a `DataPropertyRange`/similar target, since
        // that structural mapping only declares *named entities the
        // ontology introduces* (classes/properties/individuals), not
        // referenced XSD vocabulary. Recognise the fixed set of built-in
        // XSD *datatype* IRIs (not the whole `xsd:` namespace — that also
        // contains constraining-facet IRIs like `xsd:minLength` that are
        // never valid data ranges) so such a reference round-trips as the
        // real datatype rather than falling back to `owl:Literal`. See
        // [#179](https://github.com/daghovland/rdf-datalog/issues/179).
        const BUILTIN_XSD_DATATYPES: &[&str] = &[
            XSD_STRING,
            XSD_BOOLEAN,
            XSD_DECIMAL,
            XSD_FLOAT,
            XSD_DOUBLE,
            XSD_DURATION,
            XSD_DATE_TIME,
            XSD_TIME,
            XSD_DATE,
            XSD_INT,
            XSD_INTEGER,
            XSD_NON_NEGATIVE_INTEGER,
            XSD_HEX_BINARY,
            XSD_BASE64_BINARY,
            XSD_ANY_URI,
        ];
        if let Some(RdfResource::Iri(iri)) = resources.get_resource(id)
            && BUILTIN_XSD_DATATYPES.contains(&iri.0.as_str())
        {
            return DataRange::NamedDataRange(FullIri(iri.clone()));
        }
        log::warn!(
            "OWL: {:?} used as data range but not declared — using owl:Literal",
            resources.get_graph_element(id)
        );
        DataRange::NamedDataRange(FullIri(IriReference(
            "http://www.w3.org/2002/07/owl#Literal".to_string(),
        )))
    }

    pub fn object_property_expression(
        &self,
        id: GraphElementId,
        resources: &dag_rdf::GraphElementManager,
    ) -> ObjectPropertyExpression {
        if let Some(ope) = self.object_property_expressions.get(&id) {
            return ope.clone();
        }
        if self.data_property_expressions.contains_key(&id)
            || self.annotation_properties.contains_key(&id)
        {
            log::warn!(
                "OWL: {:?} used as object property but declared as data/annotation property — \
                 treating as named object property",
                resources.get_graph_element(id)
            );
        }
        match resources.get_named_resource(id) {
            Some(iri) => ObjectPropertyExpression::NamedObjectProperty(FullIri(iri.clone())),
            None => {
                log::warn!(
                    "OWL: {:?} used as object property but not found — using owl:topObjectProperty",
                    resources.get_graph_element(id)
                );
                ObjectPropertyExpression::NamedObjectProperty(FullIri(IriReference(
                    "http://www.w3.org/2002/07/owl#topObjectProperty".to_string(),
                )))
            }
        }
    }

    pub fn data_property_expression(
        &self,
        id: GraphElementId,
        resources: &dag_rdf::GraphElementManager,
    ) -> DataProperty {
        if let Some(dp) = self.data_property_expressions.get(&id) {
            return dp.clone();
        }
        if self.object_property_expressions.contains_key(&id)
            || self.annotation_properties.contains_key(&id)
        {
            log::warn!(
                "OWL: {:?} used as data property but declared as object/annotation property — \
                 treating as named data property",
                resources.get_graph_element(id)
            );
        }
        match resources.get_named_resource(id) {
            Some(iri) => FullIri(iri.clone()),
            None => {
                log::warn!(
                    "OWL: {:?} used as data property but not found — using owl:topDataProperty",
                    resources.get_graph_element(id)
                );
                FullIri(IriReference(
                    "http://www.w3.org/2002/07/owl#topDataProperty".to_string(),
                ))
            }
        }
    }

    /// Returns the object or data property axiom (whichever is declared).
    pub fn object_or_data_property<T>(
        &self,
        id: GraphElementId,
        resources: &dag_rdf::GraphElementManager,
        object_fn: impl Fn(ObjectPropertyExpression) -> T,
        data_fn: impl Fn(DataProperty) -> T,
    ) -> T {
        let is_obj = self.object_property_expressions.contains_key(&id);
        let is_data = self.data_property_expressions.contains_key(&id);
        match (is_obj, is_data) {
            (true, false) => object_fn(self.object_property_expression(id, resources)),
            (false, true) => data_fn(self.data_property_expression(id, resources)),
            _ => {
                // Fallback: try IRI-based heuristic, default to object property
                if let Some(iri) = resources.get_named_resource(id) {
                    object_fn(ObjectPropertyExpression::NamedObjectProperty(FullIri(
                        iri.clone(),
                    )))
                } else {
                    log::warn!(
                        "OWL: {:?} not declared as object or data property — \
                         using owl:topObjectProperty",
                        resources.get_graph_element(id)
                    );
                    object_fn(ObjectPropertyExpression::NamedObjectProperty(FullIri(
                        IriReference("http://www.w3.org/2002/07/owl#topObjectProperty".to_string()),
                    )))
                }
            }
        }
    }
}

// ── Initial declaration builders ───────────────────────────────────────────

fn get_initial_declarations(
    datastore: &Datastore,
    ids: &WellKnownIds,
    type_id: GraphElementId,
) -> Vec<(GraphElementId, IriReference)> {
    let mut result: Vec<(GraphElementId, IriReference)> = datastore
        .get_triples_with_object_predicate(type_id, ids.rdf_type_id)
        .filter_map(|tr| {
            datastore
                .resources
                .get_named_resource(tr.subject)
                .map(|iri| (tr.subject, iri.clone()))
        })
        .collect();

    // Also collect axiom-annotated declarations (second part of Table 7)
    let ann_decls: Vec<(GraphElementId, IriReference)> = datastore
        .get_triples_with_object_predicate(type_id, ids.owl_annotated_target_id)
        .filter(|tr| {
            let ax = tr.subject;
            datastore.contains_triple(&dag_rdf::ingress::Triple {
                subject: ax,
                predicate: ids.rdf_type_id,
                obj: ids.owl_axiom_id,
            }) && datastore.contains_triple(&dag_rdf::ingress::Triple {
                subject: ax,
                predicate: ids.owl_annotated_property_id,
                obj: ids.rdf_type_id,
            })
        })
        .flat_map(|tr| {
            datastore
                .get_triples_with_subject_predicate(tr.subject, ids.owl_annotated_source_id)
                .filter_map(|src_tr| {
                    datastore
                        .resources
                        .get_named_resource(src_tr.obj)
                        .map(|iri| (src_tr.obj, iri.clone()))
                })
                .collect::<Vec<_>>()
        })
        .collect();

    result.extend(ann_decls);
    result
}

fn build_class_declarations(
    datastore: &Datastore,
    ids: &WellKnownIds,
) -> HashMap<GraphElementId, ClassExpression> {
    let mut map: HashMap<GraphElementId, ClassExpression> =
        get_initial_declarations(datastore, ids, ids.owl_class_id)
            .into_iter()
            .map(|(id, iri)| (id, ClassExpression::ClassName(FullIri(iri))))
            .collect();

    // Also treat subjects and objects of rdfs:subClassOf as classes
    for tr in datastore.get_triples_with_predicate(ids.rdfs_sub_class_of_id) {
        for &class_id in &[tr.subject, tr.obj] {
            if let Some(iri) = datastore.resources.get_named_resource(class_id) {
                map.entry(class_id)
                    .or_insert_with(|| ClassExpression::ClassName(FullIri(iri.clone())));
            }
        }
    }

    map
}

fn build_data_range_declarations(
    datastore: &Datastore,
    ids: &WellKnownIds,
) -> HashMap<GraphElementId, DataRange> {
    let mut map: HashMap<GraphElementId, DataRange> =
        get_initial_declarations(datastore, ids, ids.rdfs_datatype_id)
            .into_iter()
            .map(|(id, iri)| (id, DataRange::NamedDataRange(FullIri(iri))))
            .collect();

    // rdfs:Literal is always a datatype
    if let Some(iri) = datastore.resources.get_named_resource(ids.rdfs_literal_id) {
        map.entry(ids.rdfs_literal_id)
            .or_insert_with(|| DataRange::NamedDataRange(FullIri(iri.clone())));
    }

    map
}

fn build_object_property_declarations(
    datastore: &Datastore,
    ids: &WellKnownIds,
) -> HashMap<GraphElementId, ObjectPropertyExpression> {
    let mut map: HashMap<GraphElementId, ObjectPropertyExpression> =
        get_initial_declarations(datastore, ids, ids.owl_object_property_id)
            .into_iter()
            .map(|(id, iri)| {
                (
                    id,
                    ObjectPropertyExpression::NamedObjectProperty(FullIri(iri)),
                )
            })
            .collect();

    // Also detect inverse object properties: _:x owl:inverseOf y
    for tr in datastore.get_triples_with_predicate(ids.owl_object_inverse_of_id) {
        if let Some(obj_iri) = datastore.resources.get_named_resource(tr.obj) {
            let inv = ObjectPropertyExpression::InverseObjectProperty(Box::new(
                ObjectPropertyExpression::NamedObjectProperty(FullIri(obj_iri.clone())),
            ));
            map.entry(tr.subject).or_insert(inv);
        }
    }

    map
}

fn build_data_property_declarations(
    datastore: &Datastore,
    ids: &WellKnownIds,
) -> HashMap<GraphElementId, DataProperty> {
    get_initial_declarations(datastore, ids, ids.owl_datatype_property_id)
        .into_iter()
        .map(|(id, iri)| (id, FullIri(iri)))
        .collect()
}

fn build_annotation_property_declarations(
    datastore: &Datastore,
    ids: &WellKnownIds,
) -> HashMap<GraphElementId, AnnotationProperty> {
    get_initial_declarations(datastore, ids, ids.owl_annotation_property_id)
        .into_iter()
        .map(|(id, iri)| (id, FullIri(iri)))
        .collect()
}

fn build_individual_declarations(
    datastore: &Datastore,
    ids: &WellKnownIds,
) -> HashMap<GraphElementId, Individual> {
    get_initial_declarations(datastore, ids, ids.owl_named_individual_id)
        .into_iter()
        .map(|(id, iri)| (id, Individual::NamedIndividual(FullIri(iri))))
        .collect()
}

fn build_annotations(
    datastore: &Datastore,
    ids: &WellKnownIds,
    annotation_properties: &HashMap<GraphElementId, AnnotationProperty>,
    individuals: &HashMap<GraphElementId, Individual>,
) -> HashMap<GraphElementId, Vec<Annotation>> {
    let (map, stats) =
        build_annotations_with_stats(datastore, ids, annotation_properties, individuals);
    log::debug!(
        "build_annotations: {} meta-annotation reification candidates examined",
        stats.reification_candidates_examined
    );
    map
}

/// Work done by [`build_annotations`]: how many reification nodes the
/// meta-annotation lookup looked at.
///
/// Why this exists ([#823](https://github.com/daghovland/rdf-datalog/issues/823)):
/// the first version of the meta-annotation lookup ([#804]) scanned every
/// `owl:annotatedSource` reification of the annotated subject once per
/// annotation triple. On the Gene Ontology that examined 3,757,783 candidates
/// (all `owl:Axiom` nodes) for 650,409 annotation triples and found nothing,
/// about 300 ms of `rdf2owl`. The counter lets tests assert on that work
/// deterministically instead of on wall-clock time.
///
/// Downsides: it widens this module's internals with a diagnostic-only value
/// (it is only read by tests and the `debug` log line in `build_annotations`),
/// and it adds one add per candidate (to a `Cell` counter inside the
/// [`ReificationIndex`] since #831). It can be removed, together with the
/// tests that read it, if that is judged too costly. See
/// `docs/plans/RDF2OWL_META_ANNOTATION_PERF_823_PLAN.md`.
///
/// [#804]: https://github.com/daghovland/rdf-datalog/pull/804
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AnnotationBuildStats {
    /// Reification nodes looked at: each `owl:Annotation` node once while
    /// building the [`ReificationIndex`], plus each node returned by an
    /// index lookup.
    pub reification_candidates_examined: usize,
}

fn build_annotations_with_stats(
    datastore: &Datastore,
    ids: &WellKnownIds,
    annotation_properties: &HashMap<GraphElementId, AnnotationProperty>,
    individuals: &HashMap<GraphElementId, Individual>,
) -> (
    HashMap<GraphElementId, Vec<Annotation>>,
    AnnotationBuildStats,
) {
    let index = meta_annotation_index(datastore, ids);
    let mut map: HashMap<GraphElementId, Vec<Annotation>> = HashMap::new();

    for (&ann_prop_id, ann_prop) in annotation_properties {
        for tr in datastore.get_triples_with_predicate(ann_prop_id) {
            let annotated_obj = tr.subject;
            let obj_gel = datastore.resources.get_graph_element(tr.obj);
            let ann_value = create_annotation_value(individuals, tr.obj, obj_gel);
            let nested = meta_annotations(
                datastore,
                &index,
                annotation_properties,
                individuals,
                annotated_obj,
                ann_prop_id,
                tr.obj,
            );
            map.entry(annotated_obj).or_default().push(Annotation {
                property: ann_prop.clone(),
                value: ann_value,
                annotations: nested,
            });
        }
    }

    let stats = AnnotationBuildStats {
        reification_candidates_examined: index.examined(),
    };
    (map, stats)
}

/// `owl:Annotation` reification nodes by the triple they reify
/// ([#823](https://github.com/daghovland/rdf-datalog/issues/823); see
/// [`ReificationIndex`] for why).
fn meta_annotation_index(datastore: &Datastore, ids: &WellKnownIds) -> ReificationIndex {
    let nodes = datastore
        .get_triples_with_object_predicate(ids.owl_annotation_id, ids.rdf_type_id)
        .map(|tr| tr.subject);
    ReificationIndex::build(datastore, ids, nodes, |_| true)
}

/// Recover meta-annotations (annotations on an annotation) for the base
/// triple `(subject, ann_prop_id, obj)`, the RDF->OWL mirror of
/// `owl2rl2datalog::owl_to_rdf::Translator::emit_annotation`'s `TANN`
/// encoding (not an intra-doc link: `rdf_owl_translator` doesn't depend on
/// `owl2rl2datalog`), per the W3C mapping spec's recursive
/// [Translation of Annotations](https://www.w3.org/TR/owl2-mapping-to-rdf/#Translation_of_Annotations)
/// rule: find the `owl:Annotation`-typed blank node (if any) whose
/// `owl:annotatedSource`/`owl:annotatedProperty`/`owl:annotatedTarget`
/// reify exactly this triple, and recursively collect *its* own
/// annotation-property triples as the nested `Annotation.annotations`
/// (which may themselves carry further meta-annotations, reified the same
/// way one level deeper). See
/// [#711](https://github.com/daghovland/rdf-datalog/issues/711)
/// (originally raised as [#589](https://github.com/daghovland/rdf-datalog/issues/589)).
fn meta_annotations(
    datastore: &Datastore,
    index: &ReificationIndex,
    annotation_properties: &HashMap<GraphElementId, AnnotationProperty>,
    individuals: &HashMap<GraphElementId, Individual>,
    subject: GraphElementId,
    ann_prop_id: GraphElementId,
    obj: GraphElementId,
) -> Vec<Annotation> {
    let mut result = Vec::new();
    for &reification in index.reifications_of(subject, ann_prop_id, obj) {
        for (&meta_prop_id, meta_prop) in annotation_properties {
            for tr in datastore.get_triples_with_subject_predicate(reification, meta_prop_id) {
                let obj_gel = datastore.resources.get_graph_element(tr.obj);
                let meta_value = create_annotation_value(individuals, tr.obj, obj_gel);
                let nested = meta_annotations(
                    datastore,
                    index,
                    annotation_properties,
                    individuals,
                    reification,
                    meta_prop_id,
                    tr.obj,
                );
                result.push(Annotation {
                    property: meta_prop.clone(),
                    value: meta_value,
                    annotations: nested,
                });
            }
        }
    }
    result
}

fn create_annotation_value(
    individuals: &HashMap<GraphElementId, Individual>,
    res_id: GraphElementId,
    gel: &GraphElement,
) -> AnnotationValue {
    if let Some(ind) = individuals.get(&res_id) {
        return AnnotationValue::IndividualAnnotation(ind.clone());
    }
    match gel {
        GraphElement::NodeOrEdge(RdfResource::Iri(iri)) => {
            AnnotationValue::IriAnnotation(FullIri(iri.clone()))
        }
        GraphElement::NodeOrEdge(RdfResource::AnonymousBlankNode(n)) => {
            AnnotationValue::IndividualAnnotation(Individual::AnonymousIndividual(*n))
        }
        GraphElement::GraphLiteral(_lit) => AnnotationValue::LiteralAnnotation(gel.clone()),
        // Triple terms cannot appear as OWL annotation values; treat as literal placeholder (#143).
        GraphElement::TripleTerm(_) => AnnotationValue::LiteralAnnotation(gel.clone()),
    }
}

// ── Anonymous class expressions and restrictions (Table 13 in the spec) ────

fn is_owl_axiom_predicate(pred_id: GraphElementId, ids: &WellKnownIds) -> bool {
    pred_id == ids.owl_intersection_of_id
        || pred_id == ids.owl_union_of_id
        || pred_id == ids.owl_complement_of_id
        || pred_id == ids.owl_one_of_id
}

/// Callback type for lazily building a [`ClassExpression`] once all its
/// dependencies have been resolved via topological sort.
///
/// Returns `Err(TranslatorError::MalformedClassExpression)` when the node's
/// asserted shape is structurally invalid (an `owl:oneOf` list with no
/// valid individual members, an `owl:hasValue` restriction whose value
/// isn't a valid individual, or an `owl:hasSelf` restriction whose value
/// isn't a recognised boolean `true`) — see
/// <https://github.com/daghovland/rdf-datalog/issues/426>. Translation
/// rejects the whole document on such input rather than approximating with
/// `owl:Thing`, since that approximation is unsound whenever the malformed
/// expression is later referenced from subclass position.
type ClassExprBuilder = Box<
    dyn Fn(
        &OntologyDeclarations,
        &dag_rdf::GraphElementManager,
    ) -> Result<ClassExpression, TranslatorError>,
>;

/// A lazily-built anonymous node (either an `owl:Class` or `owl:Restriction`
/// blank node) with its dependency set.  All nodes are collected into one list
/// and sorted together so cross-type dependencies (e.g. an `owl:Class`
/// intersection whose member list contains `owl:Restriction` blank nodes) are
/// resolved in the right order.
struct AnonExpr {
    id: GraphElementId,
    predecessors: Vec<GraphElementId>,
    builder: ClassExprBuilder,
    /// `true` for an untyped node whose kind was inferred from its triples
    /// (#837). A build error for such a node is deferred until the node is
    /// used as a class, since the same shape may be a data range.
    inferred: bool,
}

fn is_anon_blank_node(datastore: &Datastore, id: GraphElementId) -> bool {
    matches!(
        datastore.resources.get_resource(id),
        Some(RdfResource::AnonymousBlankNode(_))
    )
}

/// Collect builders for anonymous `owl:Class` nodes (intersectionOf, unionOf,
/// complementOf, oneOf).  Dependencies include **all** anonymous blank-node
/// list members, regardless of whether they appear in `class_expressions`
/// yet — the unified topological sort handles ordering across both class
/// expressions and restrictions.
///
/// A node with more than one defining triple (two different constructors, or
/// one constructor with two different lists) is not a valid OWL 2 encoding:
/// whichever triple defines it, the others are left unconsumed (OWL 2 Mapping
/// to RDF Graphs §3.2.5). It gets a `MalformedClassExpression` error, returned
/// in the second component and raised only when the node is used as a class,
/// as for untyped nodes
/// ([#909](https://github.com/daghovland/rdf-datalog/issues/909)).
fn collect_anon_class_exprs(
    datastore: &Datastore,
    ids: &WellKnownIds,
) -> Result<AnonExprsWithErrors, TranslatorError> {
    let anon_class_subjects: Vec<GraphElementId> = datastore
        .get_triples_with_object_predicate(ids.owl_class_id, ids.rdf_type_id)
        .filter_map(|tr| match datastore.resources.get_resource(tr.subject) {
            Some(RdfResource::AnonymousBlankNode(_)) => Some(tr.subject),
            _ => None,
        })
        .collect();

    let mut exprs: Vec<AnonExpr> = Vec::new();
    let mut errors = HashMap::new();

    for subj in anon_class_subjects {
        let triples: Vec<Triple> = datastore.get_triples_with_subject(subj).collect();
        let defining: Vec<&Triple> = triples
            .iter()
            .filter(|tr| is_owl_axiom_predicate(tr.predicate, ids))
            .collect();

        // A typed restriction node may also be `a owl:Class` (e.g. after
        // RDFS materialisation); with no class constructor it is skipped
        // below and built as a restriction. With one, it is both.
        let has_restriction_property = triples.iter().any(|tr| {
            tr.predicate == ids.owl_on_property_id || tr.predicate == ids.owl_on_properties_id
        });
        let defining_tr = match defining.as_slice() {
            [_] if has_restriction_property => {
                let node = datastore.resources.get_graph_element(subj);
                errors.insert(
                    subj,
                    TranslatorError::MalformedClassExpression(format!(
                        "owl:Class blank node {node:?} has both a class constructor \
                         (owl:intersectionOf/unionOf/complementOf/oneOf) and owl:onProperty, \
                         so it is neither a class expression nor a restriction"
                    )),
                );
                continue;
            }
            [tr] => *tr,
            [] => {
                log::warn!(
                    "Anonymous owl:Class {} without defining expression – skipped",
                    subj
                );
                continue;
            }
            _ => {
                let node = datastore.resources.get_graph_element(subj);
                errors.insert(
                    subj,
                    TranslatorError::MalformedClassExpression(format!(
                        "owl:Class blank node {node:?} has {} defining triples \
                         (owl:intersectionOf/unionOf/complementOf/oneOf); a class \
                         expression has exactly one (OWL 2 Mapping to RDF Graphs §3.2.5)",
                        defining.len()
                    )),
                );
                continue;
            }
        };

        exprs.push(build_anon_class_expr(datastore, ids, subj, defining_tr)?);
    }

    Ok((exprs, errors))
}

/// Build the [`AnonExpr`] for blank node `subj` from its single defining
/// `owl:intersectionOf`/`owl:unionOf`/`owl:complementOf`/`owl:oneOf` triple.
fn build_anon_class_expr(
    datastore: &Datastore,
    ids: &WellKnownIds,
    subj: GraphElementId,
    defining_tr: &Triple,
) -> Result<AnonExpr, TranslatorError> {
    let pred_id = defining_tr.predicate;
    let obj_id = defining_tr.obj;

    let (predecessors, builder): (Vec<GraphElementId>, ClassExprBuilder) =
        if pred_id == ids.owl_complement_of_id {
            let dep = obj_id;
            let preds = if is_anon_blank_node(datastore, dep) {
                vec![dep]
            } else {
                vec![]
            };
            (
                preds,
                Box::new(move |decls: &OntologyDeclarations, res| {
                    Ok(ClassExpression::ObjectComplementOf(Box::new(
                        decls.class_expression(dep, res)?,
                    )))
                }),
            )
        } else if pred_id == ids.owl_one_of_id {
            let list_items = get_rdf_list_elements(
                &|s, p| datastore.get_triples_with_subject_predicate(s, p).collect(),
                ids,
                obj_id,
            )?;
            (
                vec![],
                Box::new(move |_decls: &OntologyDeclarations, res| {
                    // Skip malformed members (e.g. a literal used where an
                    // individual is expected) rather than aborting the whole
                    // owl:oneOf — an ObjectOneOf missing one bad member is
                    // more useful than none at all. See
                    // <https://github.com/daghovland/rdf-datalog/issues/363>.
                    let individuals: Vec<Individual> = list_items
                        .iter()
                        .filter_map(|&id| {
                            let gel = res.get_graph_element(id);
                            match try_get_individual(gel) {
                                Ok(ind) => Some(ind),
                                Err(e) => {
                                    log::warn!(
                                        "owl:oneOf member is not a valid individual: {e} — skipping"
                                    );
                                    None
                                }
                            }
                        })
                        .collect();
                    if individuals.is_empty() && !list_items.is_empty() {
                        // Every member was malformed. Previously this fell
                        // back to owl:Thing (same convention as owl:hasValue
                        // below) — but that's unsound whenever this class
                        // expression ends up referenced from subclass
                        // position (see
                        // <https://github.com/daghovland/rdf-datalog/issues/426>),
                        // so per Dag's revised scope on #426 this now
                        // rejects the whole translation instead of silently
                        // approximating.
                        return Err(TranslatorError::MalformedClassExpression(
                            "owl:oneOf has no valid individual members left after \
                             skipping malformed ones"
                                .to_string(),
                        ));
                    }
                    Ok(ClassExpression::ObjectOneOf(individuals))
                }),
            )
        } else {
            // intersectionOf or unionOf: list of class expressions
            let list_items = get_rdf_list_elements(
                &|s, p| datastore.get_triples_with_subject_predicate(s, p).collect(),
                ids,
                obj_id,
            )?;
            // Include ALL anonymous blank-node list members as predecessors.
            // Named resources and already-declared class expressions are not
            // in the node set so topological_sort will ignore them safely.
            let deps: Vec<GraphElementId> = list_items
                .iter()
                .filter(|&&dep| is_anon_blank_node(datastore, dep))
                .copied()
                .collect();

            if pred_id == ids.owl_intersection_of_id {
                (
                    deps,
                    Box::new(move |decls: &OntologyDeclarations, res| {
                        Ok(ClassExpression::ObjectIntersectionOf(
                            list_items
                                .iter()
                                .map(|&id| decls.class_expression(id, res))
                                .collect::<Result<_, _>>()?,
                        ))
                    }),
                )
            } else {
                // unionOf
                (
                    deps,
                    Box::new(move |decls: &OntologyDeclarations, res| {
                        Ok(ClassExpression::ObjectUnionOf(
                            list_items
                                .iter()
                                .map(|&id| decls.class_expression(id, res))
                                .collect::<Result<_, _>>()?,
                        ))
                    }),
                )
            }
        };

    Ok(AnonExpr {
        id: subj,
        predecessors,
        builder,
        inferred: false,
    })
}

/// Collect builders for anonymous `owl:Restriction` nodes.
///
/// A node whose shape is ambiguous (see [`restriction_shape_error`]) gets its
/// error in the second component, raised only when it is used as a class.
/// A malformed `owl:onProperties` list still fails the whole translation.
fn collect_anon_restriction_exprs(
    datastore: &Datastore,
    ids: &WellKnownIds,
) -> Result<AnonExprsWithErrors, TranslatorError> {
    let restriction_subjects: Vec<GraphElementId> = datastore
        .get_triples_with_object_predicate(ids.owl_restriction_id, ids.rdf_type_id)
        .filter_map(|tr| match datastore.resources.get_resource(tr.subject) {
            Some(RdfResource::AnonymousBlankNode(_)) => Some(tr.subject),
            other => {
                log::warn!(
                    "owl:Restriction used on non-blank-node {:?} — skipped",
                    other
                );
                None
            }
        })
        .collect();

    let mut result = Vec::with_capacity(restriction_subjects.len());
    let mut errors = HashMap::new();
    for subj in restriction_subjects {
        match restriction_expr(datastore, ids, subj) {
            Ok(Some(anon)) => result.push(anon),
            Ok(None) => {}
            Err(e @ TranslatorError::MalformedClassExpression(_)) => {
                errors.insert(subj, e);
            }
            Err(e) => return Err(e),
        }
    }
    Ok((result, errors))
}

/// Build the [`AnonExpr`] for restriction node `subj` from its non-`rdf:type`
/// triples, or `Ok(None)` if no restriction shape matches.
///
/// Returns `Err(TranslatorError::MalformedClassExpression)` when the shape is
/// ambiguous (see [`restriction_shape_error`]).
fn restriction_expr(
    datastore: &Datastore,
    ids: &WellKnownIds,
    subj: GraphElementId,
) -> Result<Option<AnonExpr>, TranslatorError> {
    let triples: Vec<Triple> = datastore
        .get_triples_with_subject(subj)
        .filter(|tr| tr.predicate != ids.rdf_type_id)
        .collect();

    if let Some(msg) = restriction_shape_error(ids, &triples) {
        let node = datastore.resources.get_graph_element(subj);
        return Err(TranslatorError::MalformedClassExpression(format!(
            "restriction blank node {node:?} {msg}, so which restriction it is \
             is ambiguous (OWL 2 Mapping to RDF Graphs §3.2.5)"
        )));
    }

    let pred_iris: Vec<String> = triples
        .iter()
        .filter_map(|tr| {
            datastore
                .resources
                .get_named_resource(tr.predicate)
                .map(|iri| iri.0.clone())
        })
        .collect();

    build_restriction(datastore, ids, subj, &triples, &pred_iris)
}

/// Describe why a restriction node's triples do not determine one
/// restriction, or `None` if they do (or are merely incomplete, which
/// [`build_restriction`] handles).
///
/// A restriction has no class constructor, one property (`owl:onProperty` or
/// `owl:onProperties`),
/// one restriction predicate (`owl:someValuesFrom`, `owl:allValuesFrom`,
/// `owl:hasValue`, `owl:hasSelf` or one of the six cardinalities) and, only
/// with a qualified cardinality, one `owl:onClass` or `owl:onDataRange`
/// ([§3.2.4, Table 13](https://www.w3.org/TR/owl2-mapping-to-rdf/#Parsing_of_Expressions)).
/// [`build_restriction`] picks the first predicate it looks for and ignores
/// the rest, so more than one of a kind used to drop triples silently
/// ([#909](https://github.com/daghovland/rdf-datalog/issues/909)).
fn restriction_shape_error(ids: &WellKnownIds, triples: &[Triple]) -> Option<String> {
    let count = |preds: &[GraphElementId]| {
        triples
            .iter()
            .filter(|tr| preds.contains(&tr.predicate))
            .count()
    };
    let qualified = [
        ids.owl_qualified_cardinality_id,
        ids.owl_min_qualified_cardinality_id,
        ids.owl_max_qualified_cardinality_id,
    ];
    let unqualified = [
        ids.owl_some_values_from_id,
        ids.owl_all_values_from_id,
        ids.owl_has_value_id,
        ids.owl_has_self_id,
        ids.owl_cardinality_id,
        ids.owl_min_cardinality_id,
        ids.owl_max_cardinality_id,
    ];
    let properties = count(&[ids.owl_on_property_id, ids.owl_on_properties_id]);
    let restriction_preds = count(&qualified) + count(&unqualified);
    let fillers = count(&[ids.owl_on_class_id, ids.owl_on_data_range_id]);
    let constructors = triples
        .iter()
        .filter(|tr| is_owl_axiom_predicate(tr.predicate, ids))
        .count();
    if constructors > 0 {
        Some(
            "has a class constructor (owl:intersectionOf/unionOf/complementOf/oneOf) \
             as well"
                .to_string(),
        )
    } else if properties > 1 {
        Some(format!(
            "has {properties} owl:onProperty/owl:onProperties triples"
        ))
    } else if restriction_preds > 1 {
        Some(format!(
            "has {restriction_preds} restriction triples (owl:someValuesFrom, \
             owl:allValuesFrom, owl:hasValue, owl:hasSelf or a cardinality)"
        ))
    } else if fillers > 1 {
        Some(format!("has {fillers} owl:onClass/owl:onDataRange triples"))
    } else if fillers == 1 && count(&unqualified) == 1 {
        Some("has owl:onClass or owl:onDataRange without a qualified cardinality".to_string())
    } else {
        None
    }
}

/// Blank nodes typed `rdfs:Datatype`: anonymous data ranges (Table 12 of the
/// OWL 2 RDF mapping).
fn anonymous_data_range_nodes(
    datastore: &Datastore,
    ids: &WellKnownIds,
) -> HashSet<GraphElementId> {
    datastore
        .get_triples_with_object_predicate(ids.rdfs_datatype_id, ids.rdf_type_id)
        .map(|tr| tr.subject)
        .filter(|&subj| is_anon_blank_node(datastore, subj))
        .collect()
}

/// Anonymous nodes that could be built, plus the errors for nodes whose shape
/// is contradictory, ambiguous or malformed. The errors are raised only when
/// the node is used as a class
/// ([#837](https://github.com/daghovland/rdf-datalog/issues/837),
/// [#909](https://github.com/daghovland/rdf-datalog/issues/909)).
type AnonExprsWithErrors = (Vec<AnonExpr>, HashMap<GraphElementId, TranslatorError>);

/// Collect builders for blank nodes with no `rdf:type owl:Class`,
/// `owl:Restriction` or `rdfs:Datatype` triple, inferring the construct from
/// the node's own triples
/// ([#837](https://github.com/daghovland/rdf-datalog/issues/837)).
///
/// The OWL 2 RDF mapping requires the typing triple
/// ([§3.2.4, Table 13](https://www.w3.org/TR/owl2-mapping-to-rdf/#Parsing_of_Expressions)),
/// so this is a deliberate leniency, the same one the OWL API's non-strict
/// parser applies (its `matchesLax` checks only for the predicates):
/// - exactly one of `owl:intersectionOf`/`owl:unionOf`/`owl:complementOf`/
///   `owl:oneOf`, and no `owl:onProperty(ies)`: a class expression;
/// - `owl:onProperty` or `owl:onProperties`, and no class constructor: a
///   restriction, parsed like a typed `owl:Restriction`.
///
/// Any other combination is contradictory or ambiguous and gets an error.
/// None of these errors is raised here: [`OntologyDeclarations::class_expression`]
/// returns them only when the node is used as a class. The same predicates
/// also build data ranges (Table 12), so an untyped `[ owl:oneOf ("a") ]` used
/// as the range of a data property must not reject the document.
fn collect_untyped_anon_exprs(datastore: &Datastore, ids: &WellKnownIds) -> AnonExprsWithErrors {
    let restriction_preds = [ids.owl_on_property_id, ids.owl_on_properties_id];
    let marker_preds = [
        ids.owl_intersection_of_id,
        ids.owl_union_of_id,
        ids.owl_complement_of_id,
        ids.owl_one_of_id,
        ids.owl_on_property_id,
        ids.owl_on_properties_id,
    ];
    let mut candidates: Vec<GraphElementId> = marker_preds
        .iter()
        .flat_map(|&p| datastore.get_triples_with_predicate(p).map(|tr| tr.subject))
        .filter(|&subj| is_anon_blank_node(datastore, subj))
        .collect();
    candidates.sort_unstable();
    candidates.dedup();

    let owl_types = [
        ids.owl_class_id,
        ids.owl_restriction_id,
        ids.rdfs_datatype_id,
    ];
    let mut exprs = Vec::new();
    let mut errors = HashMap::new();
    for subj in candidates {
        let is_typed = owl_types.iter().any(|&t| {
            datastore.contains_triple(&Triple {
                subject: subj,
                predicate: ids.rdf_type_id,
                obj: t,
            })
        });
        if is_typed {
            continue;
        }
        let triples: Vec<Triple> = datastore.get_triples_with_subject(subj).collect();
        let defining: Vec<&Triple> = triples
            .iter()
            .filter(|tr| is_owl_axiom_predicate(tr.predicate, ids))
            .collect();
        let is_restriction = triples
            .iter()
            .any(|tr| restriction_preds.contains(&tr.predicate));
        let node = datastore.resources.get_graph_element(subj);
        let built = match (defining.as_slice(), is_restriction) {
            ([], true) => restriction_expr(datastore, ids, subj),
            ([tr], false) => build_anon_class_expr(datastore, ids, subj, tr).map(Some),
            ([], false) => Ok(None),
            (_, true) => Err(TranslatorError::MalformedClassExpression(format!(
                "untyped blank node {node:?} has both a class constructor \
                 (owl:intersectionOf/unionOf/complementOf/oneOf) and owl:onProperty, \
                 so it is neither a class expression nor a restriction"
            ))),
            (_, false) => Err(TranslatorError::MalformedClassExpression(format!(
                "untyped blank node {node:?} has {} class constructor triples \
                 (owl:intersectionOf/unionOf/complementOf/oneOf); which one defines it \
                 is ambiguous",
                defining.len()
            ))),
        };
        match built {
            Ok(Some(mut anon)) => {
                anon.inferred = true;
                exprs.push(anon);
            }
            Ok(None) => {}
            Err(e) => {
                errors.insert(subj, e);
            }
        }
    }
    (exprs, errors)
}

/// Parse all anonymous class expressions and restrictions in one unified
/// topological sort.  This correctly handles cross-type dependencies such as
/// an `owl:Class` intersection whose member list contains `owl:Restriction`
/// blank nodes (and vice-versa).
fn parse_anonymous_exprs(
    datastore: &Datastore,
    ids: &WellKnownIds,
    decls: &mut OntologyDeclarations,
) -> Result<(), TranslatorError> {
    let (mut all, class_errors) = collect_anon_class_exprs(datastore, ids)?;
    let (restrictions, restriction_errors) = collect_anon_restriction_exprs(datastore, ids)?;
    all.extend(restrictions);
    let (untyped, untyped_errors) = collect_untyped_anon_exprs(datastore, ids);
    all.extend(untyped);
    decls.deferred_class_expression_errors.extend(
        class_errors
            .into_iter()
            .chain(restriction_errors)
            .chain(untyped_errors),
    );

    // Deduplicate: a node that is both owl:Class and owl:Restriction typed
    // (unusual but defensive) should only appear once.
    {
        let mut seen = std::collections::HashSet::new();
        all.retain(|e| seen.insert(e.id));
    }

    let ids_vec: Vec<GraphElementId> = all.iter().map(|e| e.id).collect();
    let pred_map: HashMap<GraphElementId, Vec<GraphElementId>> =
        all.iter().map(|e| (e.id, e.predecessors.clone())).collect();
    let builder_map: HashMap<GraphElementId, usize> =
        all.iter().enumerate().map(|(i, e)| (e.id, i)).collect();

    let sorted = topological_sort(&ids_vec, &pred_map)?;

    for id in sorted {
        if let Some(&idx) = builder_map.get(&id) {
            let anon = &all[idx];
            match (anon.builder)(decls, &datastore.resources) {
                Ok(expr) => {
                    decls.class_expressions.insert(id, expr);
                }
                // An inferred node may really be a data range; its error
                // only matters if it is used as a class (#837).
                Err(e) if anon.inferred => {
                    decls.deferred_class_expression_errors.insert(id, e);
                }
                Err(e) => return Err(e),
            }
        }
    }

    Ok(())
}

fn find_triple_obj(triples: &[Triple], predicate_id: GraphElementId) -> Option<GraphElementId> {
    triples
        .iter()
        .find(|tr| tr.predicate == predicate_id)
        .map(|tr| tr.obj)
}

fn require_triple_obj(
    triples: &[Triple],
    predicate_id: GraphElementId,
    desc: &str,
) -> Option<GraphElementId> {
    let result = find_triple_obj(triples, predicate_id);
    if result.is_none() {
        log::warn!("Missing {} in OWL restriction — skipping restriction", desc);
    }
    result
}

fn require_cardinality(
    triples: &[Triple],
    card_pred_id: GraphElementId,
    resources: &dag_rdf::GraphElementManager,
) -> Option<BigInt> {
    let obj_id = require_triple_obj(triples, card_pred_id, "cardinality")?;
    let gel = resources.get_graph_element(obj_id);
    let result = try_get_non_negative_integer_literal(gel);
    if result.is_none() {
        log::warn!(
            "Invalid cardinality value: {:?} — skipping restriction",
            gel
        );
    }
    result
}

/// Build an [`AnonExpr`] for an `owl:Restriction` blank node.
///
/// Returns `Err` only when the restriction's `owl:onProperties` list is a
/// malformed `rdf:List` (see
/// <https://github.com/daghovland/rdf-datalog/issues/363>). All other
/// unresolvable shapes return `Ok(None)` with a `log::warn!`; the node then
/// has no class expression, and using it as a class is an error (see
/// [`OntologyDeclarations::class_expression`] and
/// [#837](https://github.com/daghovland/rdf-datalog/issues/837)).
fn build_restriction(
    datastore: &Datastore,
    ids: &WellKnownIds,
    subj: GraphElementId,
    triples: &[Triple],
    pred_iris: &[String],
) -> Result<Option<AnonExpr>, TranslatorError> {
    // Determine which kind of restriction this is based on predicates present
    let has = |iri: &str| pred_iris.iter().any(|s| s == iri);

    if has(OWL_ON_PROPERTIES) {
        // Data(All|Some)ValuesFrom with multiple properties
        let Some(on_props_id) =
            require_triple_obj(triples, ids.owl_on_properties_id, "owl:onProperties")
        else {
            return Ok(None);
        };
        let list_items = get_rdf_list_elements(
            &|s, p| datastore.get_triples_with_subject_predicate(s, p).collect(),
            ids,
            on_props_id,
        )?;
        let values_from_id = if has(OWL_ALL_VALUES_FROM) {
            let Some(v) =
                require_triple_obj(triples, ids.owl_all_values_from_id, "owl:allValuesFrom")
            else {
                return Ok(None);
            };
            v
        } else if has(OWL_SOME_VALUES_FROM) {
            let Some(v) =
                require_triple_obj(triples, ids.owl_some_values_from_id, "owl:someValuesFrom")
            else {
                return Ok(None);
            };
            v
        } else {
            log::warn!("owl:onProperties without allValuesFrom or someValuesFrom — skipping");
            return Ok(None);
        };
        let use_all = has(OWL_ALL_VALUES_FROM);
        return Ok(Some(AnonExpr {
            id: subj,
            predecessors: vec![],
            inferred: false,
            builder: Box::new(move |decls: &OntologyDeclarations, res| {
                let props: Vec<DataProperty> = list_items
                    .iter()
                    .map(|&id| decls.data_property_expression(id, res))
                    .collect();
                let dr = decls.data_range(values_from_id, res);
                Ok(if use_all {
                    ClassExpression::DataAllValuesFrom(props, dr)
                } else {
                    ClassExpression::DataSomeValuesFrom(props, dr)
                })
            }),
        }));
    }

    Ok(build_restriction_rest(
        datastore, ids, subj, triples, pred_iris,
    ))
}

/// The remaining `owl:Restriction` shapes, none of which touch an
/// `rdf:List` and so cannot produce a [`TranslatorError`]. Split out of
/// [`build_restriction`] purely to keep that function's fallible
/// `owl:onProperties` branch small.
fn build_restriction_rest(
    datastore: &Datastore,
    ids: &WellKnownIds,
    subj: GraphElementId,
    triples: &[Triple],
    pred_iris: &[String],
) -> Option<AnonExpr> {
    let has = |iri: &str| pred_iris.iter().any(|s| s == iri);

    if has(OWL_SOME_VALUES_FROM) {
        let y = require_triple_obj(triples, ids.owl_on_property_id, "owl:onProperty")?;
        let z = require_triple_obj(triples, ids.owl_some_values_from_id, "owl:someValuesFrom")?;
        let deps = if is_anon_blank_node(datastore, z) {
            vec![z]
        } else {
            vec![]
        };
        Some(AnonExpr {
            id: subj,
            predecessors: deps,
            inferred: false,
            builder: Box::new(move |decls: &OntologyDeclarations, res| {
                decls.object_or_data_property(
                    y,
                    res,
                    |ope| {
                        Ok(ClassExpression::ObjectSomeValuesFrom(
                            ope,
                            Box::new(decls.class_expression(z, res)?),
                        ))
                    },
                    |dp| {
                        Ok(ClassExpression::DataSomeValuesFrom(
                            vec![dp],
                            decls.data_range(z, res),
                        ))
                    },
                )
            }),
        })
    } else if has(OWL_ALL_VALUES_FROM) {
        let y = require_triple_obj(triples, ids.owl_on_property_id, "owl:onProperty")?;
        let z = require_triple_obj(triples, ids.owl_all_values_from_id, "owl:allValuesFrom")?;
        let deps = if is_anon_blank_node(datastore, z) {
            vec![z]
        } else {
            vec![]
        };
        Some(AnonExpr {
            id: subj,
            predecessors: deps,
            inferred: false,
            builder: Box::new(move |decls: &OntologyDeclarations, res| {
                decls.object_or_data_property(
                    y,
                    res,
                    |ope| {
                        Ok(ClassExpression::ObjectAllValuesFrom(
                            ope,
                            Box::new(decls.class_expression(z, res)?),
                        ))
                    },
                    |dp| {
                        Ok(ClassExpression::DataAllValuesFrom(
                            vec![dp],
                            decls.data_range(z, res),
                        ))
                    },
                )
            }),
        })
    } else if has(OWL_HAS_VALUE) {
        let y = require_triple_obj(triples, ids.owl_on_property_id, "owl:onProperty")?;
        let z_id = require_triple_obj(triples, ids.owl_has_value_id, "owl:hasValue")?;
        let z_gel = datastore.resources.get_graph_element(z_id).clone();
        Some(AnonExpr {
            id: subj,
            predecessors: vec![],
            inferred: false,
            builder: Box::new(move |decls: &OntologyDeclarations, res| {
                // `object_or_data_property`'s callbacks must be `Fn`, not
                // `FnMut`, so a `RefCell` carries the malformed-input
                // signal out of the object-property arm instead of a
                // captured `mut` local.
                let malformed: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);
                let result = decls.object_or_data_property(
                    y,
                    res,
                    |ope| match try_get_individual(&z_gel) {
                        Ok(ind) => ClassExpression::ObjectHasValue(ope, ind),
                        Err(e) => {
                            // Previously this fell back to owl:Thing — but
                            // that's unsound whenever this class expression
                            // ends up referenced from subclass position
                            // (see
                            // <https://github.com/daghovland/rdf-datalog/issues/426>),
                            // so per Dag's revised scope on #426 this now
                            // rejects the whole translation instead of
                            // silently approximating. The placeholder value
                            // returned here is discarded below once
                            // `malformed` is checked.
                            *malformed.borrow_mut() = Some(format!(
                                "owl:hasValue object is not a valid individual: {e}"
                            ));
                            ClassExpression::ClassName(FullIri(IriReference(
                                OWL_THING_IRI.to_string(),
                            )))
                        }
                    },
                    |dp| ClassExpression::DataHasValue(dp, z_gel.clone()),
                );
                match malformed.into_inner() {
                    Some(msg) => Err(TranslatorError::MalformedClassExpression(msg)),
                    None => Ok(result),
                }
            }),
        })
    } else if has(OWL_HAS_SELF) {
        let y = require_triple_obj(triples, ids.owl_on_property_id, "owl:onProperty")?;
        let self_id = require_triple_obj(triples, ids.owl_has_self_id, "owl:hasSelf")?;
        Some(AnonExpr {
            id: subj,
            predecessors: vec![],
            inferred: false,
            builder: Box::new(move |decls: &OntologyDeclarations, res| {
                // Both branches below previously fell back to owl:Thing —
                // unsound whenever this class expression ends up referenced
                // from subclass position (see
                // <https://github.com/daghovland/rdf-datalog/issues/426>),
                // so per Dag's revised scope on #426 both now reject the
                // whole translation instead of silently approximating.
                let gel = res.get_graph_element(self_id);
                let has_self = match try_get_bool_literal(gel) {
                    Some(v) => v,
                    None => {
                        return Err(TranslatorError::MalformedClassExpression(format!(
                            "owl:hasSelf value is not boolean: {:?}",
                            gel
                        )));
                    }
                };
                if has_self {
                    let ope = decls.object_property_expression(y, res);
                    Ok(ClassExpression::ObjectHasSelf(ope))
                } else {
                    Err(TranslatorError::MalformedClassExpression(
                        "owl:hasSelf with false value is not expressible as an OWL 2 \
                         class expression"
                            .to_string(),
                    ))
                }
            }),
        })
    } else if has(OWL_ON_CLASS) {
        // Qualified cardinality on object property
        let y = require_triple_obj(triples, ids.owl_on_property_id, "owl:onProperty")?;
        let z = require_triple_obj(triples, ids.owl_on_class_id, "owl:onClass")?;
        let deps = if is_anon_blank_node(datastore, z) {
            vec![z]
        } else {
            vec![]
        };
        let (card_id, card_type) = if has(OWL_MAX_QUALIFIED_CARDINALITY) {
            (ids.owl_max_qualified_cardinality_id, 0u8)
        } else if has(OWL_MIN_QUALIFIED_CARDINALITY) {
            (ids.owl_min_qualified_cardinality_id, 1u8)
        } else if has(OWL_QUALIFIED_CARDINALITY) {
            (ids.owl_qualified_cardinality_id, 2u8)
        } else {
            log::warn!("owl:onClass without qualified cardinality — skipping");
            return None;
        };
        let n = require_cardinality(triples, card_id, &datastore.resources)?;
        Some(AnonExpr {
            id: subj,
            predecessors: deps,
            inferred: false,
            builder: Box::new(move |decls: &OntologyDeclarations, res| {
                let ope = decls.object_property_expression(y, res);
                let ce = Box::new(decls.class_expression(z, res)?);
                Ok(match card_type {
                    0 => ClassExpression::ObjectMaxQualifiedCardinality(n.clone(), ope, ce),
                    1 => ClassExpression::ObjectMinQualifiedCardinality(n.clone(), ope, ce),
                    _ => ClassExpression::ObjectExactQualifiedCardinality(n.clone(), ope, ce),
                })
            }),
        })
    } else if has(OWL_ON_DATA_RANGE) {
        // Qualified cardinality on data property
        let y = require_triple_obj(triples, ids.owl_on_property_id, "owl:onProperty")?;
        let z = require_triple_obj(triples, ids.owl_on_data_range_id, "owl:onDataRange")?;
        let (card_id, card_type) = if has(OWL_MAX_QUALIFIED_CARDINALITY) {
            (ids.owl_max_qualified_cardinality_id, 0u8)
        } else if has(OWL_MIN_QUALIFIED_CARDINALITY) {
            (ids.owl_min_qualified_cardinality_id, 1u8)
        } else if has(OWL_QUALIFIED_CARDINALITY) {
            (ids.owl_qualified_cardinality_id, 2u8)
        } else {
            log::warn!("owl:onDataRange without qualified cardinality — skipping");
            return None;
        };
        let n = require_cardinality(triples, card_id, &datastore.resources)?;
        Some(AnonExpr {
            id: subj,
            predecessors: vec![],
            inferred: false,
            builder: Box::new(move |decls: &OntologyDeclarations, res| {
                let dp = decls.data_property_expression(y, res);
                let dr = decls.data_range(z, res);
                Ok(match card_type {
                    0 => ClassExpression::DataMaxQualifiedCardinality(n.clone(), dp, dr),
                    1 => ClassExpression::DataMinQualifiedCardinality(n.clone(), dp, dr),
                    _ => ClassExpression::DataExactQualifiedCardinality(n.clone(), dp, dr),
                })
            }),
        })
    } else if has(OWL_MIN_CARDINALITY) {
        let y = require_triple_obj(triples, ids.owl_on_property_id, "owl:onProperty")?;
        let n = require_cardinality(triples, ids.owl_min_cardinality_id, &datastore.resources)?;
        Some(AnonExpr {
            id: subj,
            predecessors: vec![],
            inferred: false,
            builder: Box::new(move |decls: &OntologyDeclarations, res| {
                let ope = decls.object_property_expression(y, res);
                Ok(ClassExpression::ObjectMinCardinality(n.clone(), ope))
            }),
        })
    } else if has(OWL_MAX_CARDINALITY) {
        let y = require_triple_obj(triples, ids.owl_on_property_id, "owl:onProperty")?;
        let n = require_cardinality(triples, ids.owl_max_cardinality_id, &datastore.resources)?;
        Some(AnonExpr {
            id: subj,
            predecessors: vec![],
            inferred: false,
            builder: Box::new(move |decls: &OntologyDeclarations, res| {
                let ope = decls.object_property_expression(y, res);
                Ok(ClassExpression::ObjectMaxCardinality(n.clone(), ope))
            }),
        })
    } else if has(OWL_CARDINALITY) {
        let y = require_triple_obj(triples, ids.owl_on_property_id, "owl:onProperty")?;
        let n = require_cardinality(triples, ids.owl_cardinality_id, &datastore.resources)?;
        Some(AnonExpr {
            id: subj,
            predecessors: vec![],
            inferred: false,
            builder: Box::new(move |decls: &OntologyDeclarations, res| {
                let ope = decls.object_property_expression(y, res);
                Ok(ClassExpression::ObjectExactQualifiedCardinality(
                    n.clone(),
                    ope,
                    Box::new(ClassExpression::ClassName(FullIri(IriReference(
                        OWL_THING.to_string(),
                    )))),
                ))
            }),
        })
    } else {
        log::warn!(
            "Invalid owl:Restriction {}: no recognized restriction predicate found — skipping",
            subj
        );
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RDFS_LABEL_IRI: &str = "http://www.w3.org/2000/01/rdf-schema#label";
    const RDFS_COMMENT_IRI: &str = "http://www.w3.org/2000/01/rdf-schema#comment";
    const HAS_DB_XREF_IRI: &str = "http://www.geneontology.org/formats/oboInOwl#hasDbXref";

    fn iri(ds: &mut Datastore, s: &str) -> GraphElementId {
        ds.add_node_resource(RdfResource::Iri(IriReference(s.to_string())))
    }

    fn lit(ds: &mut Datastore, s: String) -> GraphElementId {
        ds.add_literal_resource(RdfLiteral::LiteralString(s))
    }

    fn add(
        ds: &mut Datastore,
        subject: GraphElementId,
        predicate: GraphElementId,
        obj: GraphElementId,
    ) {
        ds.add_triple(Triple {
            subject,
            predicate,
            obj,
        });
    }

    /// Reify `(source, property, target)` with a fresh blank node of type
    /// `reification_type` (`owl:Axiom` or `owl:Annotation`), returning it.
    fn reify(
        ds: &mut Datastore,
        ids: &WellKnownIds,
        reification_type: GraphElementId,
        (source, property, target): (GraphElementId, GraphElementId, GraphElementId),
    ) -> GraphElementId {
        let node = ds.resources.create_unnamed_anon_resource();
        add(ds, node, ids.rdf_type_id, reification_type);
        add(ds, node, ids.owl_annotated_source_id, source);
        add(ds, node, ids.owl_annotated_property_id, property);
        add(ds, node, ids.owl_annotated_target_id, target);
        node
    }

    fn annotations_with_stats(
        ds: &Datastore,
        ids: &WellKnownIds,
    ) -> (
        HashMap<GraphElementId, Vec<Annotation>>,
        AnnotationBuildStats,
    ) {
        let annotation_properties = build_annotation_property_declarations(ds, ids);
        let individuals = build_individual_declarations(ds, ids);
        build_annotations_with_stats(ds, ids, &annotation_properties, &individuals)
    }

    /// Gene-Ontology-shaped input: one class with `n` annotation triples
    /// (synonyms/definitions), each reified by its own `owl:Axiom` node that
    /// carries a `hasDbXref`, and no `owl:Annotation` node anywhere.
    fn go_shaped(n: usize) -> (Datastore, WellKnownIds) {
        let mut ds = Datastore::new(1_000);
        let ids = WellKnownIds::new(&mut ds.resources);
        let label = iri(&mut ds, RDFS_LABEL_IRI);
        let xref = iri(&mut ds, HAS_DB_XREF_IRI);
        add(
            &mut ds,
            label,
            ids.rdf_type_id,
            ids.owl_annotation_property_id,
        );
        add(
            &mut ds,
            xref,
            ids.rdf_type_id,
            ids.owl_annotation_property_id,
        );
        let class = iri(&mut ds, "http://purl.obolibrary.org/obo/GO_0000001");
        add(&mut ds, class, ids.rdf_type_id, ids.owl_class_id);
        for i in 0..n {
            let value = lit(&mut ds, format!("synonym {i}"));
            add(&mut ds, class, label, value);
            let axiom = reify(&mut ds, &ids, ids.owl_axiom_id, (class, label, value));
            let xref_value = lit(&mut ds, format!("GOC:{i}"));
            add(&mut ds, axiom, xref, xref_value);
        }
        (ds, ids)
    }

    /// Regression test for #823: with no `owl:Annotation` node in the store
    /// (the Gene Ontology has 131,783 `owl:Axiom` reifications and zero
    /// `owl:Annotation` ones), the meta-annotation lookup #804 added must not
    /// examine any candidate reification. Today it scans every
    /// `owl:annotatedSource` reification of the annotated subject once per
    /// annotation triple on that subject: `n * n` candidates for this input.
    #[test]
    fn meta_annotation_lookup_examines_no_candidates_without_owl_annotation_nodes() {
        let n = 20;
        let (ds, ids) = go_shaped(n);
        let (map, stats) = annotations_with_stats(&ds, &ids);

        let total: usize = map.values().map(Vec::len).sum();
        assert_eq!(
            total,
            2 * n,
            "n labels on the class + n xrefs on the axioms"
        );
        assert!(
            map.values().flatten().all(|a| a.annotations.is_empty()),
            "no meta-annotations exist in this input"
        );
        assert_eq!(
            stats.reification_candidates_examined, 0,
            "no owl:Annotation node exists, so no candidate should be examined"
        );
    }

    /// Regression test for #823: when meta-annotations do exist, the lookup
    /// work must grow with the number of `owl:Annotation` reifications, not
    /// with (annotations on a subject) x (reifications of that subject). One
    /// `owl:Axiom` node carries `n` annotations, each meta-annotated through
    /// its own `owl:Annotation` node; today every one of the `n` annotation
    /// triples examines all `n` reifications (`n * n` candidates). See the
    /// plan doc for what counts as a candidate.
    #[test]
    fn meta_annotation_lookup_work_is_linear_in_owl_annotation_nodes() {
        let n = 20;
        let mut ds = Datastore::new(1_000);
        let ids = WellKnownIds::new(&mut ds.resources);
        let label = iri(&mut ds, RDFS_LABEL_IRI);
        let comment = iri(&mut ds, RDFS_COMMENT_IRI);
        let xref = iri(&mut ds, HAS_DB_XREF_IRI);
        for p in [label, comment, xref] {
            add(&mut ds, p, ids.rdf_type_id, ids.owl_annotation_property_id);
        }
        let class = iri(&mut ds, "http://example.org/C");
        let parent = iri(&mut ds, "http://example.org/D");
        add(&mut ds, class, ids.rdfs_sub_class_of_id, parent);
        let axiom = reify(
            &mut ds,
            &ids,
            ids.owl_axiom_id,
            (class, ids.rdfs_sub_class_of_id, parent),
        );
        for i in 0..n {
            let value = lit(&mut ds, format!("GOC:{i}"));
            add(&mut ds, axiom, xref, value);
            let ann = reify(&mut ds, &ids, ids.owl_annotation_id, (axiom, xref, value));
            let meta_value = lit(&mut ds, format!("source {i}"));
            add(&mut ds, ann, comment, meta_value);
        }

        let (map, stats) = annotations_with_stats(&ds, &ids);

        let on_axiom = map.get(&axiom).expect("the owl:Axiom node is annotated");
        assert_eq!(on_axiom.len(), n);
        assert!(
            on_axiom.iter().all(|a| a.annotations.len() == 1),
            "each xref carries exactly its own meta-annotation; got {on_axiom:?}"
        );
        // Counted: each owl:Annotation node once while indexing, plus each
        // lookup hit. Linear in n; today it is n * n.
        assert!(
            stats.reification_candidates_examined <= 2 * n,
            "expected at most {} candidates (linear in the owl:Annotation nodes), examined {}",
            2 * n,
            stats.reification_candidates_examined
        );
    }

    fn rss_kb() -> u64 {
        std::fs::read_to_string("/proc/self/status")
            .unwrap_or_default()
            .lines()
            .find_map(|l| l.strip_prefix("VmRSS:"))
            .and_then(|v| v.split_whitespace().next()?.parse().ok())
            .unwrap_or(0)
    }

    /// Cost of the [`ReificationIndex`] on an input with many
    /// `owl:Annotation` nodes ([#823](https://github.com/daghovland/rdf-datalog/issues/823)):
    /// entries, build time, resident-memory growth, and the cost of the work
    /// counter per lookup. Prints numbers, asserts nothing about time.
    /// Run: `cargo test --release -p rdf-owl-translator --lib index_cost -- --ignored --nocapture`
    #[test]
    #[ignore = "measurement, prints numbers; https://github.com/daghovland/rdf-datalog/issues/823"]
    fn meta_annotation_index_cost() {
        for n in [100_000usize, 1_000_000] {
            let mut ds = Datastore::new((6 * n) as u32);
            let ids = WellKnownIds::new(&mut ds.resources);
            let source = iri(&mut ds, "http://example.org/S");
            let property = iri(&mut ds, RDFS_LABEL_IRI);
            let mut nodes = Vec::with_capacity(n);
            let mut keys = Vec::with_capacity(n);
            for i in 0..n {
                let target = lit(&mut ds, format!("v{i}"));
                nodes.push(reify(
                    &mut ds,
                    &ids,
                    ids.owl_annotation_id,
                    (source, property, target),
                ));
                keys.push(target);
            }

            let rss_before = rss_kb();
            let t = std::time::Instant::now();
            let index = meta_annotation_index(&ds, &ids);
            let build = t.elapsed();
            let rss_after = rss_kb();
            assert_eq!(index.map().len(), n);
            // size_of x capacity: bucket = key (3 ids) + Vec header, plus one
            // control byte; each Vec also owns a heap allocation of one id
            // (the allocator rounds that up, typically to 16-24 bytes).
            let bucket = std::mem::size_of::<(
                (GraphElementId, GraphElementId, GraphElementId),
                Vec<GraphElementId>,
            )>();
            let table = index.map().capacity() * (bucket + 1);
            println!(
                "n={n}: entries={} build={build:?} rss_delta={} KB \
                 table(size_of x capacity)={} KB + {} vec allocations",
                index.map().len(),
                rss_after.saturating_sub(rss_before),
                table / 1024,
                index.map().len(),
            );

            // Counter overhead: the same n lookups with and without it.
            let t = std::time::Instant::now();
            let mut hits = 0usize;
            for &k in &keys {
                hits += index.map().get(&(source, property, k)).map_or(0, Vec::len);
            }
            let plain = t.elapsed();
            let examined_before = index.examined();
            let t = std::time::Instant::now();
            for &k in &keys {
                hits += index.reifications_of(source, property, k).len();
            }
            let counted = t.elapsed();
            assert_eq!(index.examined() - examined_before, n);
            println!("n={n}: {n} lookups plain={plain:?} counted={counted:?} (hits {hits})");
            let _ = nodes;
        }
    }
}
