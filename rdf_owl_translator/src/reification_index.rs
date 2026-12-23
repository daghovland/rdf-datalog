/*
Copyright (C) 2025 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Index of reification nodes (`owl:Axiom` / `owl:Annotation` blank nodes)
//! by the `(owl:annotatedSource, owl:annotatedProperty, owl:annotatedTarget)`
//! triple they reify.

use crate::ingress::WellKnownIds;
use dag_rdf::GraphElementId;
use dag_rdf::datastore::Datastore;
use std::cell::Cell;
use std::collections::HashMap;

/// Reification nodes keyed by the
/// `(owl:annotatedSource, owl:annotatedProperty, owl:annotatedTarget)` triple
/// they reify. Built once per translation.
///
/// Why this exists: finding the reifications of a triple by scanning every
/// `owl:annotatedSource` reification of its subject and checking each one
/// costs one object-predicate lookup plus up to three `contains_triple`
/// probes per candidate, for every triple looked up. Two lookups did that:
/// - meta-annotations ([#823](https://github.com/daghovland/rdf-datalog/issues/823)):
///   3,757,783 candidates for 650,409 annotation triples on the Gene
///   Ontology, about 300 ms of `rdf2owl`;
/// - axiom annotations ([#831](https://github.com/daghovland/rdf-datalog/issues/831)):
///   395,833 candidates for 302,133 axiom triples on the Gene Ontology, none
///   of them a match, about 290 ms of `rdf2owl`.
///
/// Each caller decides which nodes to index (by `rdf:type`, and for axiom
/// annotations only nodes whose `owl:annotatedProperty` can produce an
/// axiom), so on the Gene Ontology both indexes are empty and every lookup is
/// a miss on an empty map.
///
/// The `examined` counter records the work done: one per node indexed plus
/// one per node returned by a lookup. Tests assert on it instead of on
/// wall-clock time.
///
/// Downsides: one map entry (a key of three ids plus a `Vec` of node ids) per
/// indexed node is held for the duration of the translation; the counter is a
/// diagnostic-only value (read by tests and `debug` log lines) costing one
/// add per node; and `Cell` makes the index `!Sync`, which is fine because
/// translation is single-threaded. If the index is measured to cost more than
/// it saves, it can be removed and the scans restored.
#[derive(Debug, Default)]
pub(crate) struct ReificationIndex {
    reifications: HashMap<(GraphElementId, GraphElementId, GraphElementId), Vec<GraphElementId>>,
    examined: Cell<usize>,
}

impl ReificationIndex {
    /// Index each node in `nodes` under every
    /// `(source, property, target)` combination it carries, keeping only
    /// properties for which `keep_property` holds. A node with several
    /// sources, properties or targets reifies every combination, as the old
    /// scans did. Each node must be given once.
    pub(crate) fn build(
        datastore: &Datastore,
        ids: &WellKnownIds,
        nodes: impl IntoIterator<Item = GraphElementId>,
        keep_property: impl Fn(GraphElementId) -> bool,
    ) -> Self {
        let index = ReificationIndex::default();
        let mut reifications: HashMap<_, Vec<GraphElementId>> = HashMap::new();
        for node in nodes {
            index.examined.set(index.examined.get() + 1);
            for property in
                datastore.get_triples_with_subject_predicate(node, ids.owl_annotated_property_id)
            {
                if !keep_property(property.obj) {
                    continue;
                }
                for source in
                    datastore.get_triples_with_subject_predicate(node, ids.owl_annotated_source_id)
                {
                    for target in datastore
                        .get_triples_with_subject_predicate(node, ids.owl_annotated_target_id)
                    {
                        reifications
                            .entry((source.obj, property.obj, target.obj))
                            .or_default()
                            .push(node);
                    }
                }
            }
        }
        ReificationIndex {
            reifications,
            ..index
        }
    }

    /// The indexed nodes that reify `(subject, property, obj)`.
    pub(crate) fn reifications_of(
        &self,
        subject: GraphElementId,
        property: GraphElementId,
        obj: GraphElementId,
    ) -> &[GraphElementId] {
        if self.reifications.is_empty() {
            return &[];
        }
        let found = self
            .reifications
            .get(&(subject, property, obj))
            .map_or(&[][..], Vec::as_slice);
        self.examined.set(self.examined.get() + found.len());
        found
    }

    /// Nodes looked at so far: each indexed node once, plus each node
    /// returned by [`Self::reifications_of`].
    pub(crate) fn examined(&self) -> usize {
        self.examined.get()
    }

    /// The underlying map, for tests that measure its size.
    #[cfg(test)]
    pub(crate) fn map(
        &self,
    ) -> &HashMap<(GraphElementId, GraphElementId, GraphElementId), Vec<GraphElementId>> {
        &self.reifications
    }

    /// Red-phase helper for #831: records `n` nodes examined by a scan
    /// outside the index.
    pub(crate) fn note_examined(&self, n: usize) {
        self.examined.set(self.examined.get() + n);
    }
}
