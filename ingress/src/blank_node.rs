/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Blank nodes and anonymous individuals are scoped to the document they

//! Blank nodes, scoped to the document they come from.

use std::collections::HashMap;
use std::fmt;
use std::hash::{BuildHasher, RandomState};
use std::io::Read;

/// A blank node: a number that is unique within one document, together with
/// that document's scope.
///
/// A label such as `_:x` only has a meaning inside the document it is written
/// in (decision 43). Carrying the scope in the node itself means that a node
/// can be copied between stores, parsers and the changelog without ever
/// becoming equal to a node of another document. Nodes are made by a
/// [`BlankNodeScope`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlankNode {
    scope: u64,
    local: u32,
}

impl BlankNode {
    /// The scope of nodes written to a changelog before nodes had a scope.
    /// No [`BlankNodeScope`] ever gets this value.
    const UNSCOPED: u64 = 0;

    /// Rebuilds a node from its stored [`scope`](Self::scope) and
    /// [`local`](Self::local) parts.
    pub fn from_parts(scope: u64, local: u32) -> Self {
        BlankNode { scope, local }
    }

    /// The node for a number stored before nodes had a scope.
    pub fn unscoped(local: u32) -> Self {
        Self::from_parts(Self::UNSCOPED, local)
    }

    /// Identifies the document this node belongs to.
    pub fn scope(self) -> u64 {
        self.scope
    }

    /// The number of this node within its document.
    pub fn local(self) -> u32 {
        self.local
    }
}

/// Writes a label (without the leading `_:`) that differs from the label of
/// every other blank node, and is valid in all RDF syntaxes.
impl fmt::Display for BlankNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "b{:x}_{}", self.scope, self.local)
    }
}

/// The blank nodes of one document: gives each label its node, and makes nodes
/// that have no label.
///
/// "Document" means one act of parsing or generating RDF, for example one
/// request body or one SHACL report. It is not the document's IRI, as the
/// content behind an IRI can change.
#[derive(Debug)]
pub struct BlankNodeScope {
    id: u64,
    node_count: u32,
    labels: HashMap<String, BlankNode>,
}

impl BlankNodeScope {
    fn with_id(id: u64) -> Self {
        BlankNodeScope {
            // Keep clear of `BlankNode::UNSCOPED`.
            id: id.max(1),
            node_count: 0,
            labels: HashMap::new(),
        }
    }

    /// A scope that differs from all others: the right one for anything that is
    /// read or generated once.
    pub fn fresh() -> Self {
        // Every `RandomState` has its own keys, seeded by the operating system.
        Self::with_id(RandomState::new().hash_one(()))
    }

    /// The scope of a document that is read again at every start, such as a
    /// `--data` file. The same name and content always give the same scope, so
    /// changelog entries from an earlier run still refer to the right nodes.
    pub fn for_document(name: &str, mut content: impl Read) -> std::io::Result<Self> {
        // FNV-1a, since the result is compared with scopes stored on disk by
        // other builds and the standard library's hashers may change.
        const PRIME: u64 = 0x0000_0100_0000_01b3;
        let add = |hash: u64, bytes: &[u8]| {
            bytes
                .iter()
                .fold(hash, |h, b| (h ^ u64::from(*b)).wrapping_mul(PRIME))
        };
        let mut hash = add(0xcbf2_9ce4_8422_2325, name.as_bytes());
        // Separates the name from the content; never occurs in UTF-8.
        hash = add(hash, &[0xff]);
        let mut buffer = vec![0; 64 * 1024];
        loop {
            match content.read(&mut buffer) {
                Ok(0) => return Ok(Self::with_id(hash)),
                Ok(n) => hash = add(hash, &buffer[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// Makes a node that differs from all others.
    pub fn new_node(&mut self) -> BlankNode {
        if self.node_count == u32::MAX {
            // Out of numbers: go on in a new scope.
            self.id = Self::fresh().id;
            self.node_count = 0;
        }
        self.node_count += 1;
        BlankNode {
            scope: self.id,
            local: self.node_count,
        }
    }

    /// The node that `label` stands for in this document.
    pub fn node_for_label(&mut self, label: &str) -> BlankNode {
        if let Some(node) = self.labels.get(label) {
            return *node;
        }
        let node = self.new_node();
        self.labels.insert(label.to_owned(), node);
        node
    }
}

impl Default for BlankNodeScope {
    fn default() -> Self {
        Self::fresh()
    }
}

/// A copy starts its own scope. If it kept the original's, both would hand out
/// the same nodes from here on.
impl Clone for BlankNodeScope {
    fn clone(&self) -> Self {
        Self::fresh()
    }
}
