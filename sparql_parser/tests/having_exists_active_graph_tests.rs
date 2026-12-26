//! Tests for issue #857: `HAVING (EXISTS { ... })` / `HAVING (NOT EXISTS
//! { ... })` must evaluate its graph pattern against the query's actual
//! active graph — the one chosen by `FROM <g>`, or the union default graph
//! of `FROM <urn:x-arq:UnionGraph>` (#834) — exactly like `FILTER EXISTS`
//! already does, rather than always against the real default graph.

use dag_rdf::{Datastore, GraphElement, IriReference, Quad, RdfResource, DEFAULT_GRAPH_ELEMENT_ID};
use sparql_parser::{
    execute, parse_query, NetworkPolicy, ParserContext, QueryResult, SelectResult,
};
use std::collections::HashMap;

// ── Helpers ───────────────────────────────────────────────────────────────

fn iri(s: &str) -> GraphElement {
    GraphElement::NodeOrEdge(RdfResource::Iri(IriReference(s.to_string())))
}

fn add_triple_in(ds: &mut Datastore, graph: Option<&str>, s: &str, p: &str, o: &str) {
    let g = match graph {
        Some(g) => ds.add_resource(iri(g)),
        None => DEFAULT_GRAPH_ELEMENT_ID,
    };
    let s = ds.add_resource(iri(s));
    let p = ds.add_resource(iri(p));
    let o = ds.add_resource(iri(o));
    ds.add_quad(Quad {
        triple_id: g,
        subject: s,
        predicate: p,
        obj: o,
    });
}

fn run_select(ds: &Datastore, sparql: &str) -> SelectResult {
    let mut ctx = ParserContext {
        prefixes: HashMap::new(),
        base: None,
    };
    let (_, query) = parse_query(sparql, &mut ctx).expect("query should parse");
    match execute(&query, ds, NetworkPolicy::Deny).expect("query should execute") {
        QueryResult::Select(r) => r,
        _ => panic!("expected SELECT result"),
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────

/// Control: with no `FROM` clause the active graph is the real default
/// graph, and `HAVING EXISTS` sees the flag stored there.
#[test]
fn having_exists_without_from_uses_real_default_graph() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, None, "urn:s", "urn:p", "urn:o");
    add_triple_in(&mut ds, None, "urn:s", "urn:flag", "urn:yes");

    let r = run_select(
        &ds,
        "SELECT ?s (COUNT(*) AS ?c) WHERE { ?s <urn:p> ?o } \
         GROUP BY ?s HAVING (EXISTS { ?s <urn:flag> <urn:yes> })",
    );
    assert_eq!(r.rows.len(), 1);
}

/// `FROM <urn:g>` makes `<urn:g>` the default graph; the flag lives only
/// there, so `HAVING EXISTS` must find it.
#[test]
#[ignore = "red phase, fixed by #857"]
fn having_exists_respects_from_graph() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:g"), "urn:s", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:g"), "urn:s", "urn:flag", "urn:yes");

    let r = run_select(
        &ds,
        "SELECT ?s (COUNT(*) AS ?c) FROM <urn:g> WHERE { ?s <urn:p> ?o } \
         GROUP BY ?s HAVING (EXISTS { ?s <urn:flag> <urn:yes> })",
    );
    assert_eq!(
        r.rows.len(),
        1,
        "HAVING EXISTS must look in the FROM graph, not the real default graph"
    );
}

/// The flag lives only in the real default graph, which is *not* the
/// active graph under `FROM <urn:g>`, so `HAVING NOT EXISTS` must keep
/// the group.
#[test]
#[ignore = "red phase, fixed by #857"]
fn having_not_exists_respects_from_graph() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:g"), "urn:s", "urn:p", "urn:o");
    add_triple_in(&mut ds, None, "urn:s", "urn:flag", "urn:yes");

    let r = run_select(
        &ds,
        "SELECT ?s (COUNT(*) AS ?c) FROM <urn:g> WHERE { ?s <urn:p> ?o } \
         GROUP BY ?s HAVING (NOT EXISTS { ?s <urn:flag> <urn:yes> })",
    );
    assert_eq!(
        r.rows.len(),
        1,
        "the real default graph's flag must not be visible under FROM <urn:g>"
    );
}

/// Under the union default graph (#834), the grouped data and the flag
/// sit in two different named graphs; both are part of the active graph.
#[test]
#[ignore = "red phase, fixed by #857"]
fn having_exists_respects_union_default_graph() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:g1"), "urn:s", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:s", "urn:flag", "urn:yes");

    let r = run_select(
        &ds,
        "SELECT ?s (COUNT(*) AS ?c) FROM <urn:x-arq:UnionGraph> \
         WHERE { ?s <urn:p> ?o } \
         GROUP BY ?s HAVING (EXISTS { ?s <urn:flag> <urn:yes> })",
    );
    assert_eq!(
        r.rows.len(),
        1,
        "HAVING EXISTS must see every named graph under union mode"
    );
}

/// `HAVING NOT EXISTS` under union mode: the flag in a named graph is
/// visible, so the group is dropped.
#[test]
#[ignore = "red phase, fixed by #857"]
fn having_not_exists_respects_union_default_graph() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:g1"), "urn:s", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:s", "urn:flag", "urn:yes");

    let r = run_select(
        &ds,
        "SELECT ?s (COUNT(*) AS ?c) FROM <urn:x-arq:UnionGraph> \
         WHERE { ?s <urn:p> ?o } \
         GROUP BY ?s HAVING (NOT EXISTS { ?s <urn:flag> <urn:yes> })",
    );
    assert_eq!(r.rows.len(), 0);
}

/// An explicit `GRAPH <g2>` inside the `EXISTS` overrides the `FROM`
/// default graph for its own pattern, as it does in `FILTER EXISTS`.
#[test]
fn having_exists_with_graph_inside_from_named() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:g1"), "urn:s", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:s", "urn:flag", "urn:yes");

    let r = run_select(
        &ds,
        "SELECT ?s (COUNT(*) AS ?c) FROM <urn:g1> FROM NAMED <urn:g2> \
         WHERE { ?s <urn:p> ?o } \
         GROUP BY ?s HAVING (EXISTS { GRAPH <urn:g2> { ?s <urn:flag> <urn:yes> } })",
    );
    assert_eq!(r.rows.len(), 1);

    // And the same flag is *not* visible without the GRAPH wrapper, since
    // <urn:g2> is not the default graph.
    let r = run_select(
        &ds,
        "SELECT ?s (COUNT(*) AS ?c) FROM <urn:g1> FROM NAMED <urn:g2> \
         WHERE { ?s <urn:p> ?o } \
         GROUP BY ?s HAVING (EXISTS { ?s <urn:flag> <urn:yes> })",
    );
    assert_eq!(r.rows.len(), 0);
}

/// A grouped subquery inherits the outer query's active graph, and its
/// `HAVING EXISTS` must use that graph too.
#[test]
#[ignore = "red phase, fixed by #857"]
fn having_exists_in_subquery_respects_outer_from_graph() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:g"), "urn:s", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:g"), "urn:s", "urn:flag", "urn:yes");

    let r = run_select(
        &ds,
        "SELECT ?s FROM <urn:g> WHERE { \
           { SELECT ?s (COUNT(*) AS ?c) WHERE { ?s <urn:p> ?o } \
             GROUP BY ?s HAVING (EXISTS { ?s <urn:flag> <urn:yes> }) } \
         }",
    );
    assert_eq!(r.rows.len(), 1);
}
