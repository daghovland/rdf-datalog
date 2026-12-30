/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Buffered inserts and deletes of base facts, kept in operation order.
//!
//! A SPARQL Update request, and an open transaction, buffer their changes
//! and apply them to the live store together. The operations still run in
//! order (SPARQL 1.1 Update §3.1.3), so for each quad the last operation
//! that touched it decides the outcome. [`PendingDelta`] keeps that outcome
//! as two disjoint sets:
//!
//! - inserting a quad drops it from the pending deletes,
//! - deleting a quad drops it from the pending inserts, and records the
//!   delete only if the quad is a base fact of the live store. Deleting a
//!   quad that is only derived is a no-op (decision 11,
//!   [#888](https://github.com/daghovland/rdf-datalog/issues/888)).
//!
//! Because the sets are disjoint, the buffered state is the live store plus
//! the inserts minus the deletes, whatever order they are applied in. See
//! [#898](https://github.com/daghovland/rdf-datalog/issues/898).

use crate::reasoner_delta::is_deletable;
use dag_rdf::Datastore;
use dag_rdf::ingress::Quad;
use indexmap::IndexSet;

/// Pending inserts and deletes of base facts; see the [module docs](self).
#[derive(Debug, Default, Clone)]
pub struct PendingDelta {
    inserts: IndexSet<Quad>,
    deletes: IndexSet<Quad>,
}

impl PendingDelta {
    /// An empty delta.
    pub fn new() -> Self {
        Self::default()
    }

    /// Buffer an insert of `q`, overriding any earlier buffered delete.
    pub fn insert(&mut self, q: Quad) {
        self.deletes.swap_remove(&q);
        self.inserts.insert(q);
    }

    /// Buffer a delete of `q`, overriding any earlier buffered insert. The
    /// delete is kept only if `q` is a base fact of `store` (the live
    /// store, which buffered changes have not touched).
    pub fn delete(&mut self, store: &Datastore, q: Quad) {
        self.inserts.swap_remove(&q);
        if is_deletable(store, &q) {
            self.deletes.insert(q);
        }
    }

    /// The buffered inserts.
    pub fn inserts(&self) -> impl Iterator<Item = Quad> + '_ {
        self.inserts.iter().copied()
    }

    /// The buffered deletes, all base facts of the live store when they
    /// were buffered.
    pub fn deletes(&self) -> impl Iterator<Item = Quad> + '_ {
        self.deletes.iter().copied()
    }

    /// Take the buffered changes that still change `store`'s base facts,
    /// as `(deletes, inserts)`, leaving the delta empty.
    ///
    /// Deletes of quads that are no longer base facts are dropped (#888),
    /// and so are inserts of quads that already are: a re-asserted base fact
    /// is no change, and listing it would make a rollback delete it (#877).
    /// The two lists are disjoint.
    pub fn take_net(&mut self, store: &Datastore) -> (Vec<Quad>, Vec<Quad>) {
        let deletes = std::mem::take(&mut self.deletes)
            .into_iter()
            .filter(|q| is_deletable(store, q))
            .collect();
        let inserts = std::mem::take(&mut self.inserts)
            .into_iter()
            .filter(|q| !store.named_graphs.is_extensional(q))
            .collect();
        (deletes, inserts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dag_rdf::{GraphElement, IriReference, RdfResource};

    fn quad(store: &mut Datastore, s: &str) -> Quad {
        let mut id = |iri: &str| {
            store
                .resources
                .add_resource(GraphElement::NodeOrEdge(RdfResource::Iri(IriReference(
                    iri.to_string(),
                ))))
        };
        Quad {
            triple_id: dag_rdf::ingress::DEFAULT_GRAPH_ELEMENT_ID,
            subject: id(s),
            predicate: id("http://example.org/p"),
            obj: id("http://example.org/o"),
        }
    }

    #[test]
    fn later_operation_wins() {
        let mut store = Datastore::new(16);
        let base = quad(&mut store, "http://example.org/base");
        let new = quad(&mut store, "http://example.org/new");
        store.add_quad(base);

        let mut delta = PendingDelta::new();
        delta.delete(&store, base);
        delta.insert(base);
        delta.insert(new);
        delta.delete(&store, new);
        assert_eq!(delta.inserts().collect::<Vec<_>>(), vec![base]);
        assert_eq!(delta.deletes().count(), 0);

        // `base` is already a base fact, so re-inserting it is no change.
        assert_eq!(delta.take_net(&store), (vec![], vec![]));
    }

    #[test]
    fn delete_after_insert_of_base_fact_deletes_it() {
        let mut store = Datastore::new(16);
        let base = quad(&mut store, "http://example.org/base");
        store.add_quad(base);

        let mut delta = PendingDelta::new();
        delta.insert(base);
        delta.delete(&store, base);
        assert_eq!(delta.take_net(&store), (vec![base], vec![]));
        assert_eq!(delta.inserts().count() + delta.deletes().count(), 0);
    }
}
