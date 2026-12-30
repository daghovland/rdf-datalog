//! Tests for issue #897: SPARQL 1.1 §13.2 RDF dataset semantics for
//! `FROM` / `FROM NAMED` clauses.
//!
//! - The default graph is the RDF merge of every `FROM` graph. A triple held
//!   by two `FROM` graphs is one triple of the merge, so it gives one
//!   solution, not two. A `FROM` IRI the store has never seen is an empty
//!   graph, not a fallback to the store's real default graph.
//! - Once a query has any `FROM` or `FROM NAMED` clause, its named graphs
//!   are exactly those listed in `FROM NAMED` (none if there are only
//!   `FROM`s), and its default graph is the merge of the `FROM`s (empty if
//!   there are only `FROM NAMED`s).
//! - A query with no dataset clause keeps the store's own dataset.
//! - `FROM <urn:x-arq:UnionGraph>` (#834) is a store-mode overlay, not a real
//!   dataset clause: on its own it leaves the named graphs unrestricted.

use dag_rdf::{Datastore, GraphElement, IriReference, Quad, RdfResource, DEFAULT_GRAPH_ELEMENT_ID};
use sparql_parser::{
    execute, parse_query, NetworkPolicy, ParserContext, QueryResult, SelectResult,
};
use std::collections::{BTreeSet, HashMap};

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

fn run(ds: &Datastore, sparql: &str) -> QueryResult {
    let mut ctx = ParserContext {
        prefixes: HashMap::new(),
        base: None,
    };
    let (rest, query) = parse_query(sparql, &mut ctx).expect("query should parse");
    assert!(rest.trim().is_empty(), "unparsed query tail: {rest:?}");
    execute(&query, ds, NetworkPolicy::Deny).expect("query should execute")
}

fn run_select(ds: &Datastore, sparql: &str) -> SelectResult {
    match run(ds, sparql) {
        QueryResult::Select(r) => r,
        _ => panic!("expected SELECT result"),
    }
}

/// The IRI strings bound to `var`, one entry per row (duplicates kept, so
/// a test can check that a merged triple gives one row and not two).
fn column(r: &SelectResult, var: &str) -> Vec<String> {
    let mut out: Vec<String> = r
        .rows
        .iter()
        .map(|row| match row.get(var) {
            Some(GraphElement::NodeOrEdge(RdfResource::Iri(IriReference(s)))) => s.clone(),
            other => panic!("expected ?{var} bound to an IRI, got {other:?}"),
        })
        .collect();
    out.sort();
    out
}

fn strs(v: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = v.iter().map(|s| s.to_string()).collect();
    out.sort();
    out
}

/// Store used by most tests: one triple in the real default graph and one
/// in each of two named graphs, all with the same predicate.
fn three_graph_store() -> Datastore {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, None, "urn:d", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:g1"), "urn:a", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:b", "urn:p", "urn:o");
    ds
}

// ── No dataset clause: unchanged behaviour ────────────────────────────────

/// Control: with no dataset clause the default graph is the store's own
/// default graph and `GRAPH ?g` ranges over the store's named graphs.
#[test]
fn no_dataset_clause_keeps_store_dataset() {
    let ds = three_graph_store();
    let r = run_select(&ds, "SELECT ?s WHERE { ?s <urn:p> <urn:o> }");
    assert_eq!(column(&r, "s"), strs(&["urn:d"]));

    let r = run_select(&ds, "SELECT ?g WHERE { GRAPH ?g { ?s <urn:p> <urn:o> } }");
    let graphs = column(&r, "g");
    assert!(graphs.contains(&"urn:g1".to_string()), "{graphs:?}");
    assert!(graphs.contains(&"urn:g2".to_string()), "{graphs:?}");
}

// ── FROM: merge of several graphs ─────────────────────────────────────────

/// Two `FROM` clauses: the default graph is the merge of both graphs.
#[test]
fn two_from_clauses_merge() {
    let ds = three_graph_store();
    let r = run_select(
        &ds,
        "SELECT ?s FROM <urn:g1> FROM <urn:g2> WHERE { ?s <urn:p> <urn:o> }",
    );
    assert_eq!(column(&r, "s"), strs(&["urn:a", "urn:b"]));
}

/// A triple stored in both `FROM` graphs is one triple of the RDF merge,
/// so a non-DISTINCT SELECT returns it once.
#[test]
fn triple_in_both_from_graphs_appears_once() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:g1"), "urn:a", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:a", "urn:p", "urn:o");
    let r = run_select(
        &ds,
        "SELECT ?s FROM <urn:g1> FROM <urn:g2> WHERE { ?s <urn:p> <urn:o> }",
    );
    assert_eq!(column(&r, "s"), strs(&["urn:a"]));
}

/// Repeating the same `FROM` clause does not duplicate solutions.
#[test]
fn repeated_from_clause_does_not_duplicate() {
    let ds = three_graph_store();
    let r = run_select(
        &ds,
        "SELECT ?s FROM <urn:g1> FROM <urn:g1> WHERE { ?s <urn:p> <urn:o> }",
    );
    assert_eq!(column(&r, "s"), strs(&["urn:a"]));
}

/// A BGP can join triples that come from different `FROM` graphs: the
/// merge is one graph.
#[test]
fn bgp_joins_across_merged_from_graphs() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:g1"), "urn:a", "urn:knows", "urn:b");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:b", "urn:name", "urn:Bob");
    let r = run_select(
        &ds,
        "SELECT ?n FROM <urn:g1> FROM <urn:g2> \
         WHERE { <urn:a> <urn:knows> ?x . ?x <urn:name> ?n }",
    );
    assert_eq!(column(&r, "n"), strs(&["urn:Bob"]));
}

/// A `FROM` IRI that names no graph in the store is an empty graph — the
/// query must not fall back to the store's real default graph.
#[test]
fn from_unknown_graph_is_empty_default_graph() {
    let ds = three_graph_store();
    let r = run_select(
        &ds,
        "SELECT ?s FROM <urn:unknown> WHERE { ?s <urn:p> <urn:o> }",
    );
    assert!(r.rows.is_empty(), "got {:?}", r.rows);
}

/// An unknown `FROM` IRI contributes nothing to the merge, but the other
/// `FROM` graphs still do.
#[test]
fn from_unknown_then_known_uses_only_known_graph() {
    let ds = three_graph_store();
    let r = run_select(
        &ds,
        "SELECT ?s FROM <urn:unknown> FROM <urn:g2> WHERE { ?s <urn:p> <urn:o> }",
    );
    assert_eq!(column(&r, "s"), strs(&["urn:b"]));
}

/// ASK sees the merged default graph.
#[test]
fn ask_sees_merged_from_graphs() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:g1"), "urn:a", "urn:knows", "urn:b");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:b", "urn:name", "urn:Bob");
    let q = "ASK FROM <urn:g1> FROM <urn:g2> \
             { <urn:a> <urn:knows> ?x . ?x <urn:name> <urn:Bob> }";
    match run(&ds, q) {
        QueryResult::Ask(b) => assert!(b, "ASK over the merge should be true"),
        _ => panic!("expected ASK result"),
    }
}

/// CONSTRUCT's WHERE clause sees the merged default graph.
#[test]
fn construct_sees_merged_from_graphs() {
    let ds = three_graph_store();
    let q = "CONSTRUCT { ?s <urn:q> <urn:x> } FROM <urn:g1> FROM <urn:g2> \
             WHERE { ?s <urn:p> <urn:o> }";
    match run(&ds, q) {
        QueryResult::Construct(triples) => {
            let subjects: BTreeSet<String> = triples
                .iter()
                .map(|t| match &t.subject {
                    GraphElement::NodeOrEdge(RdfResource::Iri(IriReference(s))) => s.clone(),
                    other => panic!("unexpected subject {other:?}"),
                })
                .collect();
            assert_eq!(
                subjects,
                ["urn:a", "urn:b"].iter().map(|s| s.to_string()).collect()
            );
        }
        _ => panic!("expected CONSTRUCT result"),
    }
}

/// A transitive property path can step from one `FROM` graph into another.
#[test]
fn property_path_crosses_merged_from_graphs() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:g1"), "urn:a", "urn:p", "urn:b");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:b", "urn:p", "urn:c");
    let r = run_select(
        &ds,
        "SELECT ?o FROM <urn:g1> FROM <urn:g2> WHERE { <urn:a> <urn:p>+ ?o }",
    );
    assert_eq!(column(&r, "o"), strs(&["urn:b", "urn:c"]));
}

/// `p*` with both ends unbound enumerates the nodes and paths of the
/// merged graph: zero-length pairs for every node, plus one-step pairs.
#[test]
fn zero_or_more_path_with_unbound_ends_over_merge() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, None, "urn:z", "urn:p", "urn:z2");
    add_triple_in(&mut ds, Some("urn:g1"), "urn:a", "urn:p", "urn:b");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:c", "urn:p", "urn:d");
    let r = run_select(
        &ds,
        "SELECT ?x ?y FROM <urn:g1> FROM <urn:g2> WHERE { ?x <urn:p>* ?y }",
    );
    let mut pairs: Vec<(String, String)> = r
        .rows
        .iter()
        .map(|row| {
            let get = |v: &str| match row.get(v) {
                Some(GraphElement::NodeOrEdge(RdfResource::Iri(IriReference(s)))) => s.clone(),
                other => panic!("unexpected ?{v}: {other:?}"),
            };
            (get("x"), get("y"))
        })
        .collect();
    pairs.sort();
    let mut expected: Vec<(String, String)> = [
        ("urn:a", "urn:a"),
        ("urn:a", "urn:b"),
        ("urn:b", "urn:b"),
        ("urn:c", "urn:c"),
        ("urn:c", "urn:d"),
        ("urn:d", "urn:d"),
    ]
    .iter()
    .map(|(x, y)| (x.to_string(), y.to_string()))
    .collect();
    expected.sort();
    assert_eq!(pairs, expected);
}

/// A negated property set scans the merged graph, and a triple held by
/// both `FROM` graphs gives one solution.
#[test]
fn negated_property_set_over_merge() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, None, "urn:a", "urn:p", "urn:default");
    add_triple_in(&mut ds, Some("urn:g1"), "urn:a", "urn:p", "urn:b");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:a", "urn:p", "urn:b");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:a", "urn:r", "urn:c");
    let r = run_select(
        &ds,
        "SELECT ?o FROM <urn:g1> FROM <urn:g2> WHERE { <urn:a> !<urn:q> ?o }",
    );
    assert_eq!(column(&r, "o"), strs(&["urn:b", "urn:c"]));
}

/// FILTER EXISTS evaluates against the merged default graph.
#[test]
fn filter_exists_sees_merged_from_graphs() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:g1"), "urn:a", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:g1"), "urn:b", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:a", "urn:flag", "urn:yes");
    let r = run_select(
        &ds,
        "SELECT ?s FROM <urn:g1> FROM <urn:g2> \
         WHERE { ?s <urn:p> <urn:o> FILTER EXISTS { ?s <urn:flag> <urn:yes> } }",
    );
    assert_eq!(column(&r, "s"), strs(&["urn:a"]));
}

/// A subquery sees the same merged default graph as the outer query.
#[test]
fn subquery_sees_merged_from_graphs() {
    let ds = three_graph_store();
    let r = run_select(
        &ds,
        "SELECT ?s FROM <urn:g1> FROM <urn:g2> \
         WHERE { { SELECT ?s WHERE { ?s <urn:p> <urn:o> } } }",
    );
    assert_eq!(column(&r, "s"), strs(&["urn:a", "urn:b"]));
}

/// HAVING EXISTS (#857, PR #895) evaluates against the merged default graph.
#[test]
fn having_exists_sees_merged_from_graphs() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:g1"), "urn:a", "urn:p", "urn:o");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:a", "urn:flag", "urn:yes");
    let r = run_select(
        &ds,
        "SELECT ?s (COUNT(*) AS ?c) FROM <urn:g1> FROM <urn:g2> \
         WHERE { ?s <urn:p> ?o } \
         GROUP BY ?s HAVING (EXISTS { ?s <urn:flag> <urn:yes> })",
    );
    assert_eq!(column(&r, "s"), strs(&["urn:a"]));
}

// ── FROM NAMED: restricts the named graphs ────────────────────────────────

/// `FROM NAMED <g1>` limits `GRAPH ?g` to `<g1>`.
#[test]
fn from_named_limits_graph_variable() {
    let ds = three_graph_store();
    let r = run_select(
        &ds,
        "SELECT ?g ?s FROM NAMED <urn:g1> WHERE { GRAPH ?g { ?s <urn:p> <urn:o> } }",
    );
    assert_eq!(column(&r, "g"), strs(&["urn:g1"]));
    assert_eq!(column(&r, "s"), strs(&["urn:a"]));
}

/// `GRAPH <g2>` matches nothing when `<g2>` is not listed in `FROM NAMED`.
#[test]
fn from_named_limits_graph_constant() {
    let ds = three_graph_store();
    let r = run_select(
        &ds,
        "SELECT ?s FROM NAMED <urn:g1> WHERE { GRAPH <urn:g2> { ?s <urn:p> <urn:o> } }",
    );
    assert!(r.rows.is_empty(), "got {:?}", r.rows);

    let r = run_select(
        &ds,
        "SELECT ?s FROM NAMED <urn:g1> WHERE { GRAPH <urn:g1> { ?s <urn:p> <urn:o> } }",
    );
    assert_eq!(column(&r, "s"), strs(&["urn:a"]));
}

/// A `?g` already bound (here by VALUES) to a graph outside `FROM NAMED`
/// matches nothing.
#[test]
fn from_named_limits_bound_graph_variable() {
    let ds = three_graph_store();
    let r = run_select(
        &ds,
        "SELECT ?s FROM NAMED <urn:g1> WHERE { \
           VALUES ?g { <urn:g2> } GRAPH ?g { ?s <urn:p> <urn:o> } }",
    );
    assert!(r.rows.is_empty(), "got {:?}", r.rows);
}

/// Several `FROM NAMED` clauses each add a named graph.
#[test]
fn several_from_named_clauses() {
    let ds = three_graph_store();
    let r = run_select(
        &ds,
        "SELECT ?g FROM NAMED <urn:g1> FROM NAMED <urn:g2> \
         WHERE { GRAPH ?g { ?s <urn:p> <urn:o> } }",
    );
    assert_eq!(column(&r, "g"), strs(&["urn:g1", "urn:g2"]));
}

/// With only `FROM NAMED` clauses, the default graph is empty.
#[test]
fn from_named_alone_gives_empty_default_graph() {
    let ds = three_graph_store();
    let r = run_select(
        &ds,
        "SELECT ?s FROM NAMED <urn:g1> WHERE { ?s <urn:p> <urn:o> }",
    );
    assert!(r.rows.is_empty(), "got {:?}", r.rows);
}

/// With only `FROM` clauses, there are no named graphs: `GRAPH ?g` and
/// `GRAPH <g>` match nothing, even for a graph that is a `FROM` graph.
#[test]
fn from_alone_leaves_no_named_graphs() {
    let ds = three_graph_store();
    let r = run_select(
        &ds,
        "SELECT ?g FROM <urn:g1> WHERE { GRAPH ?g { ?s <urn:p> <urn:o> } }",
    );
    assert!(r.rows.is_empty(), "GRAPH ?g: got {:?}", r.rows);

    let r = run_select(
        &ds,
        "SELECT ?s FROM <urn:g1> WHERE { GRAPH <urn:g1> { ?s <urn:p> <urn:o> } }",
    );
    assert!(r.rows.is_empty(), "GRAPH <g1>: got {:?}", r.rows);
}

/// `FROM` and `FROM NAMED` together: default graph from the `FROM`s, named
/// graphs from the `FROM NAMED`s.
#[test]
fn from_and_from_named_together() {
    let ds = three_graph_store();
    let r = run_select(
        &ds,
        "SELECT ?s ?t FROM <urn:g1> FROM NAMED <urn:g2> WHERE { \
           ?s <urn:p> <urn:o> GRAPH ?g { ?t <urn:p> <urn:o> } }",
    );
    assert_eq!(column(&r, "s"), strs(&["urn:a"]));
    assert_eq!(column(&r, "t"), strs(&["urn:b"]));
}

/// A property path inside `GRAPH ?g` is limited to the `FROM NAMED` graphs.
#[test]
fn from_named_limits_graph_variable_in_property_path() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:g1"), "urn:a", "urn:p", "urn:b");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:a", "urn:p", "urn:c");
    let r = run_select(
        &ds,
        "SELECT ?g ?o FROM NAMED <urn:g1> WHERE { GRAPH ?g { <urn:a> <urn:p>+ ?o } }",
    );
    assert_eq!(column(&r, "g"), strs(&["urn:g1"]));
    assert_eq!(column(&r, "o"), strs(&["urn:b"]));
}

/// With no dataset clause, a transitive path inside an unbound `GRAPH ?g`
/// stays within one named graph per solution and binds `?g`: it must not
/// step from `<g1>` into `<g2>`.
#[test]
fn graph_variable_property_path_stays_in_one_graph() {
    let mut ds = Datastore::new(1_000);
    add_triple_in(&mut ds, Some("urn:g1"), "urn:a", "urn:p", "urn:b");
    add_triple_in(&mut ds, Some("urn:g2"), "urn:b", "urn:p", "urn:c");
    let r = run_select(
        &ds,
        "SELECT ?g ?o WHERE { GRAPH ?g { <urn:a> <urn:p>+ ?o } }",
    );
    assert_eq!(column(&r, "g"), strs(&["urn:g1"]));
    assert_eq!(column(&r, "o"), strs(&["urn:b"]));
}

/// A subquery sees the same `FROM NAMED` restriction as the outer query.
#[test]
fn subquery_sees_from_named_restriction() {
    let ds = three_graph_store();
    let r = run_select(
        &ds,
        "SELECT ?g FROM NAMED <urn:g1> WHERE { \
           { SELECT ?g WHERE { GRAPH ?g { ?s <urn:p> <urn:o> } } } }",
    );
    assert_eq!(column(&r, "g"), strs(&["urn:g1"]));
}

/// FILTER EXISTS { GRAPH ?g ... } sees the same `FROM NAMED` restriction.
#[test]
fn exists_sees_from_named_restriction() {
    let ds = three_graph_store();
    // `urn:b` is only in g2, which is not a named graph of this dataset.
    let r = run_select(
        &ds,
        "SELECT ?s FROM <urn:g2> FROM NAMED <urn:g1> WHERE { \
           ?s <urn:p> <urn:o> FILTER EXISTS { GRAPH ?g { ?s <urn:p> <urn:o> } } }",
    );
    assert!(r.rows.is_empty(), "got {:?}", r.rows);
}

// ── Union default graph (#834) interaction ────────────────────────────────

/// `FROM <urn:x-arq:UnionGraph>` together with `FROM NAMED` restricts the
/// named graphs to the listed ones, and the default graph stays the union.
#[test]
fn union_graph_with_from_named_restricts_named_graphs() {
    let ds = three_graph_store();
    let r = run_select(
        &ds,
        "SELECT ?g FROM <urn:x-arq:UnionGraph> FROM NAMED <urn:g1> \
         WHERE { GRAPH ?g { ?s <urn:p> <urn:o> } }",
    );
    assert_eq!(column(&r, "g"), strs(&["urn:g1"]));

    let r = run_select(
        &ds,
        "SELECT ?s FROM <urn:x-arq:UnionGraph> FROM NAMED <urn:g1> \
         WHERE { ?s <urn:p> <urn:o> }",
    );
    assert_eq!(column(&r, "s"), strs(&["urn:a", "urn:b", "urn:d"]));
}
