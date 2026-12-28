/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! `POST /$/compact` must rewrite the changelog with base (extensional)
//! facts only. A derived quad written into the compacted log would come back
//! as a base fact on restart, so deleting the fact it depended on, or
//! changing the ruleset, would no longer remove it. See
//! [#904](https://github.com/daghovland/rdf-datalog/issues/904) and decision
//! 11 (`backlog/decisions/decision-11.ttl`): deletion and the changelog act
//! on base facts only, and replay reasons afterwards.

mod common;

const MANAGER_IMPLIES_EMPLOYEE: &str = r#"
PREFIX ex: <http://ex/>
ex:Employee[?x] :- ex:Manager[?x] .
"#;

const MANAGER_IMPLIES_CONTRACTOR: &str = r#"
PREFIX ex: <http://ex/>
ex:Contractor[?x] :- ex:Manager[?x] .
"#;

const ALICE_IS_EMPLOYEE: &str = "ASK { <http://ex/Alice> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://ex/Employee> }";
const ALICE_IS_CONTRACTOR: &str = "ASK { <http://ex/Alice> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://ex/Contractor> }";
const ALICE_IS_MANAGER: &str = "ASK { <http://ex/Alice> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://ex/Manager> }";

async fn ask(server: &common::TestServer, sparql: &str) -> bool {
    let url = format!(
        "{}?query={}",
        server.dataset_sparql_url("ds"),
        urlencoding::encode(sparql)
    );
    let resp = server
        .client
        .get(url)
        .header("Accept", "application/sparql-results+json")
        .send()
        .await
        .expect("query request failed");
    assert!(
        resp.status().is_success(),
        "query failed: {}",
        resp.status()
    );
    let body: serde_json::Value = resp.json().await.expect("invalid JSON");
    body["boolean"].as_bool().expect("boolean field")
}

async fn update(server: &common::TestServer, sparql: &str) {
    let resp = server
        .client
        .post(server.dataset_update_url("ds"))
        .header("content-type", "application/sparql-update")
        .body(sparql.to_owned())
        .send()
        .await
        .expect("update request failed");
    assert!(
        resp.status().is_success(),
        "update failed: {}",
        resp.status()
    );
}

async fn load_rules(server: &common::TestServer, rules: &str) {
    let resp = server
        .client
        .post(server.dataset_rules_url("ds"))
        .header("content-type", "text/x-datalog")
        .body(rules.to_owned())
        .send()
        .await
        .expect("POST rules failed");
    assert_eq!(resp.status(), 200, "loading rules must succeed");
}

/// Runs `POST /$/compact` and returns the response's `entries_after`.
async fn compact(server: &common::TestServer) -> u64 {
    let resp = server
        .client
        .post(server.admin_compact_url())
        .send()
        .await
        .expect("compact request failed");
    assert_eq!(resp.status(), 200, "compact must succeed");
    let body: serde_json::Value = resp.json().await.expect("invalid JSON");
    body["entries_after"].as_u64().expect("entries_after field")
}

const INSERT_ALICE_MANAGER: &str = "INSERT DATA { <http://ex/Alice> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://ex/Manager> }";
const DELETE_ALICE_MANAGER: &str = "DELETE DATA { <http://ex/Alice> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://ex/Manager> }";

/// Load rules, insert a base fact, compact, restart, delete the base fact:
/// the quad derived from it must be gone.
#[tokio::test]
async fn derived_quad_is_removed_with_its_base_fact_after_compact_and_restart() {
    let dir = tempfile::tempdir().unwrap();

    {
        let server = common::TestServer::start_writable_persistent("", dir.path()).await;
        load_rules(&server, MANAGER_IMPLIES_EMPLOYEE).await;
        update(&server, INSERT_ALICE_MANAGER).await;
        assert!(ask(&server, ALICE_IS_EMPLOYEE).await, "rule must derive");
        compact(&server).await;
        server.shutdown().await;
    }

    let server = common::TestServer::start_writable_persistent("", dir.path()).await;
    assert!(
        ask(&server, ALICE_IS_EMPLOYEE).await,
        "derived quad must be re-derived after restart"
    );
    update(&server, DELETE_ALICE_MANAGER).await;
    assert!(!ask(&server, ALICE_IS_MANAGER).await, "base fact deleted");
    assert!(
        !ask(&server, ALICE_IS_EMPLOYEE).await,
        "derived quad must go with the base fact it depended on"
    );
}

/// A ruleset change after compaction and restart drops what the old rules
/// derived.
#[tokio::test]
async fn ruleset_change_after_compact_and_restart_drops_old_derivations() {
    let dir = tempfile::tempdir().unwrap();

    {
        let server = common::TestServer::start_writable_persistent("", dir.path()).await;
        load_rules(&server, MANAGER_IMPLIES_EMPLOYEE).await;
        update(&server, INSERT_ALICE_MANAGER).await;
        compact(&server).await;
        server.shutdown().await;
    }

    let server = common::TestServer::start_writable_persistent("", dir.path()).await;
    load_rules(&server, MANAGER_IMPLIES_CONTRACTOR).await;
    assert!(
        !ask(&server, ALICE_IS_EMPLOYEE).await,
        "old ruleset's derivation must be dropped by the ruleset replace"
    );
    assert!(
        ask(&server, ALICE_IS_CONTRACTOR).await,
        "new ruleset's derivation must be present"
    );
    assert!(ask(&server, ALICE_IS_MANAGER).await, "base fact must stay");
}

/// Base facts, in the default graph and in a named graph, survive
/// compaction and restart unchanged, and only they (plus the ruleset entry)
/// are written to the compacted log.
#[tokio::test]
async fn base_facts_and_named_graphs_survive_compaction() {
    let dir = tempfile::tempdir().unwrap();

    {
        let server = common::TestServer::start_writable_persistent("", dir.path()).await;
        load_rules(&server, MANAGER_IMPLIES_EMPLOYEE).await;
        update(&server, INSERT_ALICE_MANAGER).await;
        update(
            &server,
            "INSERT DATA { GRAPH <http://ex/g> { <http://ex/Bob> <http://ex/knows> <http://ex/Alice> } }",
        )
        .await;
        let entries_after = compact(&server).await;
        assert_eq!(
            entries_after, 3,
            "compacted log must hold the two base quads and the ruleset entry, not derived quads"
        );
        server.shutdown().await;
    }

    let server = common::TestServer::start_writable_persistent("", dir.path()).await;
    assert!(
        ask(&server, ALICE_IS_MANAGER).await,
        "default-graph base fact"
    );
    assert!(
        ask(
            &server,
            "ASK { GRAPH <http://ex/g> { <http://ex/Bob> <http://ex/knows> <http://ex/Alice> } }"
        )
        .await,
        "named-graph base fact must survive in its graph"
    );
    assert!(
        ask(&server, ALICE_IS_EMPLOYEE).await,
        "re-derived on replay"
    );
}
