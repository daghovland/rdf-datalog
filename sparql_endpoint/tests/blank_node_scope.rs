/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Blank nodes are scoped to the document or request they come from
//! (decision 43), also when they arrive over HTTP or are replayed from the
//! changelog after a restart. File loading is covered by
//! `tests/blank_node_scope.rs` in the root crate.

mod common;

use common::TestServer;

const PREFIX: &str = "PREFIX : <http://ex.org/>";

async fn update(server: &TestServer, update: &str) {
    let resp = server
        .client
        .post(server.sparql_url())
        .header("content-type", "application/sparql-update")
        .body(format!("{PREFIX} {update}"))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "{update}: {}", resp.status());
}

async fn post_turtle(server: &TestServer, turtle: &str) {
    let resp = server
        .client
        .post(server.gsp_default_url())
        .header("content-type", "text/turtle")
        .body(format!("@prefix : <http://ex.org/> . {turtle}"))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "{turtle}: {}", resp.status());
}

async fn ask(server: &TestServer, pattern: &str) -> bool {
    let resp = server
        .client
        .get(server.sparql_query_url(&format!("{PREFIX} ASK {{ {pattern} }}")))
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    body["boolean"].as_bool().unwrap()
}

/// SPARQL 1.1 Update §3.1.1: blank nodes in `INSERT DATA` are new nodes.
#[tokio::test]
#[ignore = "requests share blank nodes: https://github.com/daghovland/rdf-datalog/issues/905"]
async fn same_label_in_two_insert_data_requests_is_two_nodes() {
    let server = TestServer::start_writable("").await;
    update(&server, "INSERT DATA { _:b a :C }").await;
    update(&server, "INSERT DATA { _:b a :E }").await;
    assert!(ask(&server, "?x a :C . ?y a :E").await);
    assert!(!ask(&server, "?x a :C, :E").await);
}

#[tokio::test]
#[ignore = "requests share blank nodes: https://github.com/daghovland/rdf-datalog/issues/905"]
async fn same_label_in_two_graph_store_uploads_is_two_nodes() {
    let server = TestServer::start_writable("").await;
    post_turtle(&server, "_:b a :C .").await;
    post_turtle(&server, "_:b a :E .").await;
    assert!(ask(&server, "?x a :C . ?y a :E").await);
    assert!(!ask(&server, "?x a :C, :E").await);
}

/// SPARQL 1.1 Update §3.1.3: a blank node in an `INSERT` template is a new
/// node for each solution.
#[tokio::test]
#[ignore = "template nodes are one fixed node: https://github.com/daghovland/rdf-datalog/issues/933"]
async fn insert_template_makes_a_new_node_for_each_solution() {
    let server = TestServer::start_writable(
        "<http://ex.org/a> a <http://ex.org/C> . <http://ex.org/b> a <http://ex.org/C> .",
    )
    .await;
    update(&server, "INSERT { ?x :p _:n } WHERE { ?x a :C }").await;
    assert!(ask(&server, ":a :p ?m . :b :p ?n").await);
    assert!(!ask(&server, ":a :p ?n . :b :p ?n").await);
}

#[tokio::test]
#[ignore = "BNODE() ignores the store: https://github.com/daghovland/rdf-datalog/issues/933"]
async fn bnode_function_in_an_update_makes_a_node_unlike_any_stored_one() {
    // More stored nodes than any other test in this file makes with BNODE(),
    // so a counter that ignores the store is sure to hit one of them.
    let stored: String = (0..50)
        .map(|i| format!("_:s{i} a <http://ex.org/Stored> . "))
        .collect();
    let server = TestServer::start_writable(&stored).await;
    for _ in 0..3 {
        update(
            &server,
            "INSERT { ?n a :New } WHERE { BIND(BNODE() AS ?n) }",
        )
        .await;
    }
    assert!(ask(&server, "?n a :New").await);
    assert!(!ask(&server, "?n a :New, :Stored").await);
}

/// A node made after a restart must not reuse the identity of a replayed one.
#[tokio::test]
#[ignore = "replayed numbers are reused: https://github.com/daghovland/rdf-datalog/issues/905"]
async fn new_node_after_restart_differs_from_replayed_nodes() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_writable_persistent("", dir.path()).await;
    update(&server, "INSERT DATA { _:b a :C }").await;
    server.shutdown().await;

    let server = TestServer::start_writable_persistent("", dir.path()).await;
    update(&server, "INSERT DATA { _:b a :E }").await;
    assert!(ask(&server, "?x a :C . ?y a :E").await);
    assert!(!ask(&server, "?x a :C, :E").await);
}

/// The changelog can refer to a blank node from a preloaded file. Replaying
/// it after a restart must still reach that node (decision 35).
#[tokio::test]
async fn changes_to_a_preloaded_blank_node_survive_a_restart() {
    let preloaded =
        "_:x <http://ex.org/name> \"x\" ; <http://ex.org/old> 1 . _:y <http://ex.org/name> \"y\" .";
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_writable_persistent(preloaded, dir.path()).await;
    update(
        &server,
        "DELETE { ?n :old ?v } INSERT { ?n :new 2 } WHERE { ?n :name \"x\" ; :old ?v }",
    )
    .await;
    server.shutdown().await;

    let server = TestServer::start_writable_persistent(preloaded, dir.path()).await;
    assert!(ask(&server, "?n :name \"x\" ; :new 2").await);
    assert!(!ask(&server, "?n :old ?v").await);
}
