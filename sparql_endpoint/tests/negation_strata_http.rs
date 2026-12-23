/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! The exact HTTP scenario from
//! [#869](https://github.com/daghovland/rdf-datalog/issues/869): deleting a
//! fact that blocks a `NOT` must retract facts in a higher stratum that
//! depended on the opposite `NOT`, through `POST /ds/update`.

mod common;

use dag_rdf::Datastore;
use std::sync::Arc;
use tokio::sync::RwLock;

const RULES: &str = "prefix ex: <http://example.org/>
ex:A [?x] :- ex:Seed [?x], NOT ex:Flag [?x] .
ex:B [?x] :- ex:Seed [?x], NOT ex:A [?x] .
";

const CONSTRAINT: &str = "false :- ex:A [?x], ex:B [?x] .\n";

async fn start(with_constraint: bool) -> common::TestServer {
    let mut ds = Datastore::new(1024);
    let text = if with_constraint {
        format!("{RULES}{CONSTRAINT}")
    } else {
        RULES.to_string()
    };
    let rules = datalog_parser::parse(&text, &mut ds).expect("rules must parse");
    common::TestServer::start_with_store_and_rules(Arc::new(RwLock::new(ds)), rules, false).await
}

async fn update(server: &common::TestServer, sparql: &str) -> reqwest::StatusCode {
    server
        .client
        .post(server.dataset_update_url("ds"))
        .header("content-type", "application/sparql-update")
        .body(format!("PREFIX ex: <http://example.org/>\n{sparql}"))
        .send()
        .await
        .expect("POST update failed")
        .status()
}

async fn ask(server: &common::TestServer, pattern: &str) -> bool {
    let query = format!("PREFIX ex: <http://example.org/>\nASK {{ {pattern} }}");
    let resp = server
        .client
        .get(server.sparql_query_url(&query))
        .header("accept", "application/sparql-results+json")
        .send()
        .await
        .expect("GET ASK failed");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.expect("body must be JSON");
    body["boolean"].as_bool().expect("ASK result")
}

async fn check(with_constraint: bool) {
    let server = start(with_constraint).await;

    let status = update(&server, "INSERT DATA { ex:x a ex:Seed, ex:Flag . }").await;
    assert!(status.is_success(), "insert failed: {status}");
    assert!(ask(&server, "ex:x a ex:B").await);
    assert!(!ask(&server, "ex:x a ex:A").await);

    let status = update(&server, "DELETE DATA { ex:x a ex:Flag . }").await;
    assert!(status.is_success(), "delete failed: {status}");
    assert!(ask(&server, "ex:x a ex:Seed").await, "Seed(x) is kept");
    assert!(ask(&server, "ex:x a ex:A").await, "A(x) now holds");
    assert!(
        !ask(&server, "ex:x a ex:B").await,
        "B(x) depended on NOT A(x) and must be retracted"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn delete_flag_retracts_stale_b() {
    check(false).await;
}

#[tokio::test]
async fn delete_flag_with_constraint_succeeds() {
    check(true).await;
}

/// A genuine contradiction on `/{dataset}/update` is a rejected client
/// update (409), as on `/sparql`, not a server error (500).
#[tokio::test]
async fn genuine_contradiction_on_dataset_update_is_409() {
    let server = start(true).await;
    let status = update(&server, "INSERT DATA { ex:x a ex:A, ex:B . }").await;
    assert_eq!(status, reqwest::StatusCode::CONFLICT);
    assert!(
        !ask(&server, "ex:x a ex:A").await,
        "the rejected insert is rolled back"
    );
    server.shutdown().await;
}
