/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Write-isolation regression test for the opt-in "union default graph"
//! mode (issue #834): a write with no explicit `GRAPH` (`INSERT DATA`)
//! must always land in the real default graph, never spread across every
//! graph or land somewhere undefined, even when other queries against the
//! same dataset request union mode via `FROM <urn:x-arq:UnionGraph>`.
//! Union mode is a per-query, read-time overlay over pattern matching
//! (see `ActiveGraph::Union`'s doc comment in `sparql_parser::execute`);
//! it has no write-side counterpart at all — SPARQL Update has no
//! equivalent of `FROM <urn:x-arq:UnionGraph>`, so there is no way to even
//! *ask* for a write to be affected by union mode, by construction. This
//! test pins that down with an actual repro rather than relying only on
//! that argument.

mod common;

#[tokio::test]
async fn insert_data_lands_in_default_graph_regardless_of_union_mode_queries() {
    let server = common::TestServer::start_writable("").await;

    // Seed two named graphs that, together, would satisfy a query only
    // under union mode (same shape as the sparql_parser-level repro).
    let seed = r#"
        INSERT DATA {
          GRAPH <urn:a> { <urn:s> <urn:p> <urn:o-a> }
          GRAPH <urn:b> { <urn:s> <urn:p> <urn:o-b> }
        }
    "#;
    let resp = server
        .client
        .post(server.dataset_update_url("ds"))
        .header("content-type", "application/sparql-update")
        .body(seed)
        .send()
        .await
        .expect("seed update failed");
    assert_eq!(resp.status(), 200, "seed INSERT DATA must succeed");

    // Issue a union-mode read against the dataset (exercising the new
    // feature) before the write under test, so there's no doubt the two
    // interact within the same request lifetime/connection.
    let union_query = r#"SELECT ?o FROM <urn:x-arq:UnionGraph> WHERE { <urn:s> <urn:p> ?o }"#;
    let resp = server
        .client
        .get(server.sparql_query_url(union_query))
        .send()
        .await
        .expect("union-mode query failed");
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        body["results"]["bindings"].as_array().map(|a| a.len()),
        Some(2),
        "sanity check: union mode should see both named graphs' triples"
    );

    // Now a plain write with no explicit GRAPH.
    let write = r#"INSERT DATA { <urn:s> <urn:p> <urn:o-default> }"#;
    let resp = server
        .client
        .post(server.dataset_update_url("ds"))
        .header("content-type", "application/sparql-update")
        .body(write)
        .send()
        .await
        .expect("write failed");
    assert_eq!(resp.status(), 200, "INSERT DATA with no GRAPH must succeed");

    // It must be visible under a plain (non-union) query against the
    // default graph...
    let default_ask = r#"ASK { <urn:s> <urn:p> <urn:o-default> }"#;
    let resp = server
        .client
        .get(server.sparql_query_url(default_ask))
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        body["boolean"], true,
        "the write must have landed in the real default graph"
    );

    // ...and must NOT have been spread into either named graph.
    for graph in ["urn:a", "urn:b"] {
        let ask = format!("ASK {{ GRAPH <{graph}> {{ <urn:s> <urn:p> <urn:o-default> }} }}");
        let resp = server
            .client
            .get(server.sparql_query_url(&ask))
            .send()
            .await
            .unwrap();
        let body: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(
            body["boolean"], false,
            "the write must not have landed in named graph {graph}"
        );
    }
}
