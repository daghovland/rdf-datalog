/*
Copyright (C) 2025 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Top-level RDF → OWL translation.
//! Mirrors `DagSemTools.RdfOwlTranslator.Rdf2Owl`.

use crate::axiom_parser::{axiom_predicate_ids, axiom_reification_index, extract_axiom};
use crate::class_expression_parser::OntologyDeclarations;
use crate::error::TranslatorError;
use crate::ingress::WellKnownIds;
use dag_rdf::IriReference;
use dag_rdf::datastore::Datastore;
use ingress::*;
use owl_ontology::*;

/// Translate all RDF triples in `datastore` into an OWL 2 `OntologyDocument`.
///
/// This is the main entry point, mirroring `Rdf2Owl.extractOntology`.
///
/// Returns `Err` if the datastore contains a malformed `rdf:List` structure
/// (a cycle, or a node with the wrong number of `rdf:first`/`rdf:rest`
/// triples) anywhere it's referenced by OWL's RDF mapping
/// (`owl:intersectionOf`, `owl:unionOf`, `owl:members`, property chains,
/// etc.) instead of panicking. See
/// <https://github.com/daghovland/rdf-datalog/issues/363>.
pub fn rdf2owl(datastore: &mut Datastore) -> Result<OntologyDocument, TranslatorError> {
    let ids = WellKnownIds::new(&mut datastore.resources);
    let decls = OntologyDeclarations::build(datastore, &ids)?;
    let (ontology_version, imports) = extract_ontology_name(datastore, &ids);
    let axioms = extract_axioms_indexed(datastore, &ids, &decls)?;
    Ok(OntologyDocument::new(
        vec![],
        Ontology::new(imports, ontology_version, vec![], axioms),
    ))
}

/// Extract all OWL axioms using the predicate index.
///
/// Only iterates triples whose predicate can produce an axiom: the fixed set of
/// OWL/RDFS structural predicates plus any declared object- and data-property
/// predicates. Triples with other predicates (rdfs:label, rdfs:comment,
/// annotation properties, custom IRIs) are skipped entirely.
///
/// A `HashSet` over predicate IDs prevents double-iteration if a declared property
/// IRI coincides with a structural predicate IRI (degenerate but possible).
fn extract_axioms_indexed(
    datastore: &Datastore,
    ids: &WellKnownIds,
    decls: &OntologyDeclarations,
) -> Result<Vec<Axiom>, TranslatorError> {
    let pred_ids = axiom_predicate_ids(ids, decls);
    let axiom_reifications = axiom_reification_index(datastore, ids, &pred_ids);

    let mut axioms = Vec::new();
    for &pred_id in &pred_ids {
        for triple in datastore.get_triples_with_predicate(pred_id) {
            if let Some(axiom) = extract_axiom(datastore, ids, decls, &axiom_reifications, &triple)?
            {
                axioms.push(axiom);
            }
        }
    }
    log::debug!(
        "extract_axioms_indexed: {} axiom reification candidates examined",
        axiom_reifications.examined()
    );
    Ok(axioms)
}

fn extract_ontology_version_iri(
    datastore: &Datastore,
    ids: &WellKnownIds,
    ontology_iri_id: dag_rdf::GraphElementId,
) -> Option<IriReference> {
    let triples: Vec<_> = datastore
        .get_triples_with_subject_predicate(ontology_iri_id, ids.owl_version_iri_id)
        .collect();
    if triples.len() > 1 {
        log::warn!("Multiple owl:versionIRI triples found – using first");
    }
    triples
        .first()
        .and_then(|tr| datastore.resources.get_named_resource(tr.obj).cloned())
}

fn extract_ontology_imports(
    datastore: &Datastore,
    ids: &WellKnownIds,
    ontology_iri_id: dag_rdf::GraphElementId,
) -> Vec<IriReference> {
    datastore
        .get_triples_with_subject_predicate(ontology_iri_id, ids.owl_import_id)
        .filter_map(|tr| datastore.resources.get_named_resource(tr.obj).cloned())
        .collect()
}

fn extract_ontology_iri(
    datastore: &Datastore,
    ids: &WellKnownIds,
) -> Option<dag_rdf::GraphElementId> {
    let ontology_type_triples: Vec<_> = datastore
        .get_triples_with_object_predicate(ids.owl_ontology_id, ids.rdf_type_id)
        .collect();
    if ontology_type_triples.len() > 1 {
        log::warn!("Multiple owl:Ontology declarations found – using first");
    }
    ontology_type_triples.first().map(|tr| tr.subject)
}

fn extract_ontology_name(
    datastore: &Datastore,
    ids: &WellKnownIds,
) -> (OntologyVersion, Vec<IriReference>) {
    match extract_ontology_iri(datastore, ids) {
        None => (OntologyVersion::UnNamedOntology, vec![]),
        Some(iri_id) => {
            let iri = match datastore.resources.get_named_resource(iri_id) {
                Some(i) => i.clone(),
                None => return (OntologyVersion::UnNamedOntology, vec![]),
            };
            let imports = extract_ontology_imports(datastore, ids, iri_id);
            let version = match extract_ontology_version_iri(datastore, ids, iri_id) {
                None => OntologyVersion::NamedOntology(iri),
                Some(version_iri) => OntologyVersion::VersionedOntology {
                    ontology_iri: iri,
                    version_iri,
                },
            };
            (version, imports)
        }
    }
}
