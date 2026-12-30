/*
Copyright (C) 2025 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

use crate::ingress::{DEFAULT_GRAPH_ELEMENT_ID, GraphElementId, Quad, Triple};
use crate::{
    BlankNodeScope, GraphElement, GraphElementManager, IriReference, QuadTable, RdfLiteral,
    RdfResource, TripleTermKey,
};

/// Top-level RDF dataset store, mirroring DagSemTools.Rdf.Datastore.
///
/// Contains:
/// - `named_graphs`: the main quad store for all named and default-graph triples.
/// - `reified_triples`: quads for RDF reification (triple IDs as graph component).
/// - `resources`: the interning store mapping GraphElement ↔ GraphElementId.
#[derive(Clone)]
pub struct Datastore {
    /// Quads for RDF reification (triple IDs as graph component).
    pub reified_triples: QuadTable,
    /// The main quad store for all named and default-graph triples.
    pub named_graphs: QuadTable,
    /// The interning store mapping `GraphElement` ↔ `GraphElementId`.
    pub resources: GraphElementManager,
    /// Monotonically increasing write counter.  Incremented on every mutating
    /// operation.  Used as an ETag value so HTTP clients can detect stale caches.
    pub generation: u64,
}

impl Datastore {
    /// Creates an empty `Datastore`, sizing internal capacity from `init_rdf_size`.
    pub fn new(init_rdf_size: u32) -> Self {
        let init_triples = std::cmp::max(10, (init_rdf_size / 60) as usize) as u32;
        Datastore {
            reified_triples: QuadTable::new(init_triples),
            named_graphs: QuadTable::new(init_triples),
            resources: GraphElementManager::new(init_rdf_size),
            generation: 0,
        }
    }

    // ── Resource management ──────────────────────────────────────────────────

    /// Interns `resource` and returns its `GraphElementId`.
    pub fn add_resource(&mut self, resource: GraphElement) -> GraphElementId {
        self.resources.add_resource(resource)
    }

    /// Interns an RDF literal and returns its `GraphElementId`.
    pub fn add_literal_resource(&mut self, literal: RdfLiteral) -> GraphElementId {
        self.resources.add_literal_resource(literal)
    }

    /// Interns an RDF node or edge resource and returns its `GraphElementId`.
    pub fn add_node_resource(&mut self, node: RdfResource) -> GraphElementId {
        self.resources.add_node_resource(node)
    }

    /// Runs `read`, which adds one document to this store, with the blank nodes
    /// it makes and the labels it looks up taken from `scope`.
    ///
    /// Everything that reads or generates RDF with blank node labels has to
    /// run inside this, or its labels are shared with other documents.
    pub fn in_blank_node_scope<T>(
        &mut self,
        scope: BlankNodeScope,
        read: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let outer = std::mem::replace(&mut self.resources.blank_nodes, scope);
        let result = read(self);
        self.resources.blank_nodes = outer;
        result
    }

    /// Creates and interns a new blank node, unlike any other.
    pub fn new_anonymous_blank_node(&mut self) -> GraphElementId {
        self.resources.create_unnamed_anon_resource()
    }

    // ── Triple / quad insertion ───────────────────────────────────────────────

    /// Add a triple to the default graph.
    pub fn add_triple(&mut self, triple: Triple) {
        let quad = Quad {
            triple_id: DEFAULT_GRAPH_ELEMENT_ID,
            subject: triple.subject,
            predicate: triple.predicate,
            obj: triple.obj,
        };
        self.named_graphs.add_quad(quad);
        self.generation += 1;
    }

    /// Add a quad to `named_graphs`.
    pub fn add_quad(&mut self, quad: Quad) {
        self.named_graphs.add_quad(quad);
        self.generation += 1;
    }

    /// Add a triple to the named graph identified by `graph`.
    pub fn add_named_graph_triple(&mut self, graph: GraphElementId, triple: Triple) {
        self.named_graphs.add_quad(Quad {
            triple_id: graph,
            subject: triple.subject,
            predicate: triple.predicate,
            obj: triple.obj,
        });
        self.generation += 1;
    }

    /// Add a triple to `reified_triples` under reification ID `id`.
    pub fn add_reified_triple(&mut self, triple: Triple, id: GraphElementId) {
        self.reified_triples.add_quad(Quad {
            triple_id: id,
            subject: triple.subject,
            predicate: triple.predicate,
            obj: triple.obj,
        });
        self.generation += 1;
    }

    /// Intern an RDF 1.2 embedded triple ("triple term") and record it in
    /// `reified_triples`.
    ///
    /// Two calls with identical `(subject, predicate, obj)` IDs are idempotent:
    /// they return the same `GraphElementId` and insert at most one row in
    /// `reified_triples`.
    ///
    /// Related epic: [#143](https://github.com/daghovland/rdf-datalog/issues/143).
    pub fn add_triple_term(
        &mut self,
        subject: GraphElementId,
        predicate: GraphElementId,
        obj: GraphElementId,
    ) -> GraphElementId {
        let key = GraphElement::TripleTerm(TripleTermKey {
            subject,
            predicate,
            obj,
        });
        // Return existing ID without mutating reified_triples if already interned.
        if let Some(&existing) = self.resources.resource_map.get(&key) {
            return existing;
        }
        let id = self.resources.add_resource(key);
        self.reified_triples.add_quad(Quad {
            triple_id: id,
            subject,
            predicate,
            obj,
        });
        self.generation += 1;
        id
    }

    // ── Quad queries (default graph) ─────────────────────────────────────────

    /// Iterate over default-graph triples with the given subject.
    pub fn get_triples_with_subject(
        &self,
        subject: GraphElementId,
    ) -> impl Iterator<Item = Triple> + '_ {
        self.named_graphs
            .get_quads_with_id_subject(DEFAULT_GRAPH_ELEMENT_ID, subject)
            .map(|q| Triple {
                subject: q.subject,
                predicate: q.predicate,
                obj: q.obj,
            })
    }

    /// Iterate over default-graph triples with the given object.
    pub fn get_triples_with_object(
        &self,
        object: GraphElementId,
    ) -> impl Iterator<Item = Triple> + '_ {
        self.named_graphs
            .get_quads_with_id_object(DEFAULT_GRAPH_ELEMENT_ID, object)
            .map(|q| Triple {
                subject: q.subject,
                predicate: q.predicate,
                obj: q.obj,
            })
    }

    /// Iterate over default-graph triples with the given predicate.
    pub fn get_triples_with_predicate(
        &self,
        predicate: GraphElementId,
    ) -> impl Iterator<Item = Triple> + '_ {
        self.named_graphs
            .get_quads_with_id_predicate(DEFAULT_GRAPH_ELEMENT_ID, predicate)
            .map(|q| Triple {
                subject: q.subject,
                predicate: q.predicate,
                obj: q.obj,
            })
    }

    /// Iterate over default-graph triples with the given subject and predicate.
    pub fn get_triples_with_subject_predicate(
        &self,
        subject: GraphElementId,
        predicate: GraphElementId,
    ) -> impl Iterator<Item = Triple> + '_ {
        self.named_graphs
            .get_quads_with_id_subject_predicate(DEFAULT_GRAPH_ELEMENT_ID, subject, predicate)
            .map(|q| Triple {
                subject: q.subject,
                predicate: q.predicate,
                obj: q.obj,
            })
    }

    /// Iterate over default-graph triples with the given object and predicate.
    pub fn get_triples_with_object_predicate(
        &self,
        object: GraphElementId,
        predicate: GraphElementId,
    ) -> impl Iterator<Item = Triple> + '_ {
        self.named_graphs
            .get_quads_with_id_object_predicate(DEFAULT_GRAPH_ELEMENT_ID, object, predicate)
            .map(|q| Triple {
                subject: q.subject,
                predicate: q.predicate,
                obj: q.obj,
            })
    }

    /// Returns `true` if `triple` exists in the default graph.
    pub fn contains_triple(&self, triple: &Triple) -> bool {
        self.named_graphs.contains(&Quad {
            triple_id: DEFAULT_GRAPH_ELEMENT_ID,
            subject: triple.subject,
            predicate: triple.predicate,
            obj: triple.obj,
        })
    }

    /// Returns `true` if `quad` exists in `named_graphs`.
    pub fn contains_quad(&self, quad: &Quad) -> bool {
        self.named_graphs.contains(quad)
    }

    // ── Graph management ─────────────────────────────────────────────────────

    /// Look up the `GraphElementId` for a named graph IRI, returning `None` if
    /// the IRI has never been interned (graph was never written to).
    pub fn lookup_named_graph_id(&self, iri: &str) -> Option<GraphElementId> {
        let elem = GraphElement::NodeOrEdge(RdfResource::Iri(IriReference(iri.to_owned())));
        self.resources.resource_map.get(&elem).copied()
    }

    /// Return `true` if the graph identified by `graph_id` has at least one quad.
    ///
    /// The default graph (`DEFAULT_GRAPH_ELEMENT_ID`) is always considered to
    /// exist, even when empty, matching SPARQL DROP DEFAULT semantics.
    pub fn named_graph_exists(&self, graph_id: GraphElementId) -> bool {
        if graph_id == DEFAULT_GRAPH_ELEMENT_ID {
            return true;
        }
        self.named_graphs.graph_exists(graph_id)
    }

    /// Remove all quads belonging to graph `graph_id`.
    ///
    /// Equivalent to SPARQL `DROP SILENT GRAPH <g>` / `DROP SILENT DEFAULT`.
    pub fn remove_graph(&mut self, graph_id: GraphElementId) {
        self.named_graphs.remove_graph(graph_id);
        self.generation += 1;
    }

    /// Remove a single quad from named_graphs; no-op if absent.
    pub fn remove_quad(&mut self, quad: crate::ingress::Quad) {
        self.named_graphs.remove_quad(quad);
        self.generation += 1;
    }

    // ── Reified triple queries ────────────────────────────────────────────────

    /// Iterate over reified triples stored under reification ID `id`.
    pub fn get_reified_triples_with_id(
        &self,
        id: GraphElementId,
    ) -> impl Iterator<Item = Triple> + '_ {
        self.reified_triples.get_graph(id).map(|q| Triple {
            subject: q.subject,
            predicate: q.predicate,
            obj: q.obj,
        })
    }

    /// Iterate over reified-triple quads with the given subject.
    pub fn get_reified_triples_with_subject(
        &self,
        subject: GraphElementId,
    ) -> impl Iterator<Item = Quad> + '_ {
        self.reified_triples.get_quads_with_subject(subject)
    }

    /// Iterate over reified-triple quads with the given predicate.
    pub fn get_reified_triples_with_predicate(
        &self,
        predicate: GraphElementId,
    ) -> impl Iterator<Item = Quad> + '_ {
        self.reified_triples.get_quads_with_predicate(predicate)
    }

    /// Return all quads matching the given (optional) graph/subject/predicate/object.
    pub fn quads_matching(
        &self,
        graph: Option<GraphElementId>,
        subject: Option<GraphElementId>,
        predicate: Option<GraphElementId>,
        object: Option<GraphElementId>,
    ) -> Vec<Quad> {
        self.quads_matching_limited(graph, subject, predicate, object, None)
    }

    /// Like [`Datastore::quads_matching`], but stops after at most `limit`
    /// quads when `limit` is `Some`.
    ///
    /// The underlying index scans are lazy iterators, so a bounded `limit`
    /// avoids materialising the whole matching set — the enabler for the
    /// SPARQL `LIMIT` short-circuit (issue #165). `limit == None` behaves
    /// exactly like [`Datastore::quads_matching`] (return everything).
    ///
    /// Truncating quads is only sound for the caller when every returned quad
    /// yields exactly one solution — i.e. the triple pattern has no repeated
    /// variable across its positions. The executor owns that gate; this
    /// method only implements the bounded scan.
    pub fn quads_matching_limited(
        &self,
        graph: Option<GraphElementId>,
        subject: Option<GraphElementId>,
        predicate: Option<GraphElementId>,
        object: Option<GraphElementId>,
        limit: Option<usize>,
    ) -> Vec<Quad> {
        let take = limit.unwrap_or(usize::MAX);
        match (graph, subject, predicate, object) {
            (Some(g), Some(s), Some(p), Some(o)) => {
                if self.named_graphs.contains(&Quad {
                    triple_id: g,
                    subject: s,
                    predicate: p,
                    obj: o,
                }) {
                    vec![Quad {
                        triple_id: g,
                        subject: s,
                        predicate: p,
                        obj: o,
                    }]
                } else {
                    vec![]
                }
            }
            (Some(g), Some(s), Some(p), None) => self
                .named_graphs
                .get_quads_with_id_subject_predicate(g, s, p)
                .take(take)
                .collect(),
            (Some(g), Some(s), None, Some(o)) => self
                .named_graphs
                .get_quads_with_id_subject_object(g, s, o)
                .take(take)
                .collect(),
            (Some(g), None, Some(p), Some(o)) => self
                .named_graphs
                .get_quads_with_id_object_predicate(g, o, p)
                .take(take)
                .collect(),
            (Some(g), Some(s), None, None) => self
                .named_graphs
                .get_quads_with_id_subject(g, s)
                .take(take)
                .collect(),
            (Some(g), None, Some(p), None) => self
                .named_graphs
                .get_quads_with_id_predicate(g, p)
                .take(take)
                .collect(),
            (Some(g), None, None, Some(o)) => self
                .named_graphs
                .get_quads_with_id_object(g, o)
                .take(take)
                .collect(),
            (Some(g), None, None, None) => self.named_graphs.get_graph(g).take(take).collect(),
            (None, Some(s), Some(p), Some(o)) => {
                // This is tricky as we don't have a cross-graph subject-predicate-object index easily accessible that returns quads
                // But we can iterate over all quads and filter, or if we assume it's small...
                self.named_graphs
                    .get_all_quads()
                    .filter(|q| q.subject == s && q.predicate == p && q.obj == o)
                    .take(take)
                    .collect()
            }
            (None, Some(s), Some(p), None) => self
                .named_graphs
                .get_quads_with_subject_predicate(s, p)
                .take(take)
                .collect(),
            (None, Some(s), None, Some(o)) => self
                .named_graphs
                .get_quads_with_subject_object(s, o)
                .take(take)
                .collect(),
            (None, None, Some(p), Some(o)) => self
                .named_graphs
                .get_quads_with_object_predicate(o, p)
                .take(take)
                .collect(),
            (None, Some(s), None, None) => self
                .named_graphs
                .get_quads_with_subject(s)
                .take(take)
                .collect(),
            (None, None, Some(p), None) => self
                .named_graphs
                .get_quads_with_predicate(p)
                .take(take)
                .collect(),
            (None, None, None, Some(o)) => self
                .named_graphs
                .get_quads_with_object(o)
                .take(take)
                .collect(),
            (None, None, None, None) => self.named_graphs.get_all_quads().take(take).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper: intern three distinct IRIs and return their IDs.
    fn three_iris(ds: &mut Datastore) -> (GraphElementId, GraphElementId, GraphElementId) {
        let s = ds.add_node_resource(RdfResource::Iri(IriReference(
            "http://example.org/s".to_string(),
        )));
        let p = ds.add_node_resource(RdfResource::Iri(IriReference(
            "http://example.org/p".to_string(),
        )));
        let o = ds.add_node_resource(RdfResource::Iri(IriReference(
            "http://example.org/o".to_string(),
        )));
        (s, p, o)
    }

    /// Interning the same (s, p, o) triple term twice must return the same ID.
    #[test]
    fn test_triple_term_same_ids_same_element_id() {
        let mut ds = Datastore::new(100);
        let (s, p, o) = three_iris(&mut ds);

        let id1 = ds.add_triple_term(s, p, o);
        let id2 = ds.add_triple_term(s, p, o);

        assert_eq!(
            id1, id2,
            "same (s,p,o) must intern to the same GraphElementId"
        );
    }

    /// Interning two distinct triple terms must yield different IDs.
    #[test]
    fn test_triple_term_different_spdo_different_ids() {
        let mut ds = Datastore::new(100);
        let (s, p, o) = three_iris(&mut ds);
        let o2 = ds.add_node_resource(RdfResource::Iri(IriReference(
            "http://example.org/o2".to_string(),
        )));

        let id1 = ds.add_triple_term(s, p, o);
        let id2 = ds.add_triple_term(s, p, o2);

        assert_ne!(
            id1, id2,
            "different (s,p,o) must intern to different GraphElementIds"
        );
    }

    /// After `add_triple_term`, the triple should appear in `reified_triples`
    /// when queried by the returned ID.
    #[test]
    fn test_triple_term_stored_in_reified_triples() {
        let mut ds = Datastore::new(100);
        let (s, p, o) = three_iris(&mut ds);

        let id = ds.add_triple_term(s, p, o);

        let stored: Vec<_> = ds.get_reified_triples_with_id(id).collect();
        assert_eq!(
            stored.len(),
            1,
            "reified_triples must contain exactly one entry"
        );
        let t = &stored[0];
        assert_eq!(t.subject, s);
        assert_eq!(t.predicate, p);
        assert_eq!(t.obj, o);
    }

    /// Interning the same triple term twice must not create duplicate rows in
    /// `reified_triples`.
    #[test]
    fn test_triple_term_does_not_duplicate_reified_triples() {
        let mut ds = Datastore::new(100);
        let (s, p, o) = three_iris(&mut ds);

        let id = ds.add_triple_term(s, p, o);
        let _ = ds.add_triple_term(s, p, o); // second call must be a no-op

        let stored: Vec<_> = ds.get_reified_triples_with_id(id).collect();
        assert_eq!(
            stored.len(),
            1,
            "second add_triple_term with same args must not duplicate reified_triples"
        );
    }
}
