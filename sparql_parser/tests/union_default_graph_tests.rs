//! Tests for the opt-in "union default graph" mode (issue #834):
//! `FROM <urn:x-arq:UnionGraph>` makes the default graph for a query the
//! union of every named graph (plus the real default graph's own
//! triples — see `ActiveGraph::Union`'s doc comment in
//! `sparql_parser::execute` for the design rationale).
//!
//! These tests are deliberately few and high-level — each reads like a
//! specification example, per the convention established for issue #847.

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

fn ctx() -> ParserContext {
    ParserContext {
        prefixes: HashMap::new(),
        base: None,
    }
}

fn run_select(ds: &Datastore, sparql: &str) -> SelectResult {
    let (_, query) = parse_query(sparql, &mut ctx()).expect("query should parse");
    match execute(&query, ds, NetworkPolicy::Deny).expect("query should execute") {
        QueryResult::Select(r) => r,
        _ => panic!("expected SELECT result"),
    }
}

// ── The issue's own repro ────────────────────────────────────────────────

/// Without union mode, an unqualified BGP only ever sees the real default
/// graph — today's behavior, and must stay unchanged.
#[test]
fn unqualified_pattern_sees_nothing_without_union_mode() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:a"), "urn:s", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:b"), "urn:s", "urn:p", "urn:o");

    let r = run_select(&ds, "SELECT ?s WHERE { ?s <urn:p> <urn:o> }");
    assert_eq!(
        r.rows.len(),
        0,
        "unqualified pattern must not see named graphs without FROM <urn:x-arq:UnionGraph>"
    );
}

/// With union mode requested, the same query returns exactly one row: the
/// triple is identical in both named graphs, and a non-DISTINCT SELECT
/// must still produce one solution per distinct triple, not one per
/// contributing graph (a union default graph is a *set* of triples).
#[test]
fn union_mode_returns_one_deduped_row_for_identical_triples_in_two_graphs() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:a"), "urn:s", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:b"), "urn:s", "urn:p", "urn:o");

    let r = run_select(
        &ds,
        "SELECT ?s FROM <urn:x-arq:UnionGraph> WHERE { ?s <urn:p> <urn:o> }",
    );
    assert_eq!(
        r.rows.len(),
        1,
        "union mode must dedup the identical triple shared by both named graphs"
    );
}

/// Union mode also includes the real default graph's own triples
/// (the design choice documented on `ActiveGraph::Union`): a triple
/// asserted only in the default graph still counts.
#[test]
fn union_mode_includes_the_real_default_graph() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, None, "urn:s0", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:a"), "urn:s1", "urn:p", "urn:o");

    let r = run_select(
        &ds,
        "SELECT ?s FROM <urn:x-arq:UnionGraph> WHERE { ?s <urn:p> <urn:o> }",
    );
    assert_eq!(
        r.rows.len(),
        2,
        "union mode must include both the default graph's own triple and the named graph's"
    );
}

// ── Joins across named graphs ────────────────────────────────────────────

/// A join whose two halves live in two different named graphs is only
/// satisfiable under union mode.
#[test]
fn join_across_two_named_graphs_only_satisfiable_under_union_mode() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:a"), "urn:alice", "urn:name", "urn:Alice");
    add_triple_in(&mut ds, Some("urn:b"), "urn:alice", "urn:age", "urn:30");

    let without_union = run_select(
        &ds,
        "SELECT ?x WHERE { ?x <urn:name> <urn:Alice> . ?x <urn:age> <urn:30> }",
    );
    assert_eq!(
        without_union.rows.len(),
        0,
        "the join cannot be satisfied without union mode: each half lives in a different named graph"
    );

    let with_union = run_select(
        &ds,
        "SELECT ?x FROM <urn:x-arq:UnionGraph> WHERE { ?x <urn:name> <urn:Alice> . ?x <urn:age> <urn:30> }",
    );
    assert_eq!(
        with_union.rows.len(),
        1,
        "union mode must join across the two named graphs"
    );
}

// ── `GRAPH ?g` must keep working, even alongside union mode ──────────────

/// `GRAPH ?g` with an explicit variable keeps exposing every named graph
/// exactly as it does today, independent of whether union mode is also
/// requested for the query's own default graph.
#[test]
fn graph_variable_still_exposes_both_named_graphs_with_union_mode_also_set() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:a"), "urn:s", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:b"), "urn:s", "urn:p", "urn:o");

    let r = run_select(
        &ds,
        "SELECT ?g FROM <urn:x-arq:UnionGraph> WHERE { GRAPH ?g { ?s <urn:p> <urn:o> } }",
    );
    assert_eq!(
        r.rows.len(),
        2,
        "GRAPH ?g must still bind once per named graph holding the triple, unaffected by union mode"
    );
}

// ── Write isolation ───────────────────────────────────────────────────────
//
// SPARQL Update (`INSERT DATA`/`LOAD`/...) is parsed and applied by
// `sparql_endpoint`'s own hand-rolled update engine, not by this crate —
// see `sparql_endpoint/tests/union_default_graph_write_isolation.rs` for
// the write-isolation regression test (issue #834's "what must NOT
// change" (b)). This crate only evaluates read queries, so a write
// landing in the wrong graph isn't something this file can exercise; what
// *is* exercised here is that evaluating a query under `Union` never
// mutates the store at all (reads are read-only regardless of mode),
// which the type system already guarantees (`execute` takes `&Datastore`,
// not `&mut Datastore`) — included as an explicit assertion anyway, since
// "the type system already prevents it" is exactly the kind of invariant
// worth pinning down with a test rather than only an argument.
#[test]
fn union_mode_query_does_not_mutate_the_store() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, None, "urn:s0", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:a"), "urn:s1", "urn:p", "urn:o");

    let before = run_select(&ds, "SELECT ?s WHERE { ?s ?p ?o }").rows.len();
    let _ = run_select(
        &ds,
        "SELECT ?s FROM <urn:x-arq:UnionGraph> WHERE { ?s <urn:p> <urn:o> }",
    );
    let after = run_select(&ds, "SELECT ?s WHERE { ?s ?p ?o }").rows.len();
    assert_eq!(
        before, after,
        "evaluating a Union-mode query must not add/remove any quads"
    );
}

// ── CONSTRUCT also respects union mode ───────────────────────────────────

/// `CONSTRUCT` shares `dataset_active_graph`/`EvalCtx` with `SELECT` but is
/// a separate code path — spot-check it also respects union mode.
#[test]
fn construct_respects_union_mode() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:a"), "urn:alice", "urn:name", "urn:Alice");
    add_triple_in(&mut ds, Some("urn:b"), "urn:alice", "urn:age", "urn:30");

    let (_, query) = parse_query(
        "CONSTRUCT { ?x <urn:combined> ?x } \
         FROM <urn:x-arq:UnionGraph> \
         WHERE { ?x <urn:name> <urn:Alice> . ?x <urn:age> <urn:30> }",
        &mut ctx(),
    )
    .expect("CONSTRUCT should parse");
    match execute(&query, &ds, NetworkPolicy::Deny).expect("CONSTRUCT should execute") {
        QueryResult::Construct(triples) => {
            assert_eq!(
                triples.len(),
                1,
                "CONSTRUCT must see the cross-graph join under union mode"
            );
        }
        _ => panic!("expected CONSTRUCT result"),
    }
}
