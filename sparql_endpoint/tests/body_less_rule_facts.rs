/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! A fact written in a ruleset (`ex:Manager[ex:Alice] .`) belongs to the
//! ruleset: it goes when the ruleset is replaced, live and after compaction and
//! restart, and it is not written to the changelog as data. See
//! [#913](https://github.com/daghovland/rdf-datalog/issues/913) and decisions 11
//! and 34 (`backlog/decisions/`).

mod common;

const ALICE_FACT_RULESET: &str = r#"
PREFIX ex: <http://ex/>
ex:Manager[ex:Alice] .
ex:Employee[?x] :- ex:Manager[?x] .
"#;

/// No rule uses the fact. Otherwise the reasoner happens to add it again after a
/// delete, which would hide the bug.
const ALICE_FACT_UNUSED_RULESET: &str = r#"
PREFIX ex: <http://ex/>
ex:Manager[ex:Alice] .
ex:Cat[?x] :- ex:Lion[?x] .
"#;

const UNRELATED_RULESET: &str = r#"
PREFIX ex: <http://ex/>
ex:Cat[?x] :- ex:Lion[?x] .
"#;

const ALICE_IS_MANAGER: &str = "ASK { <http://ex/Alice> a <http://ex/Manager> }";
const ALICE_IS_EMPLOYEE: &str = "ASK { <http://ex/Alice> a <http://ex/Employee> }";
const INSERT_ALICE: &str = "INSERT DATA { <http://ex/Alice> a <http://ex/Manager> }";
const DELETE_ALICE: &str = "DELETE DATA { <http://ex/Alice> a <http://ex/Manager> }";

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
    assert!(resp.status().is_success(), "query: {}", resp.status());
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
    assert!(resp.status().is_success(), "update: {}", resp.status());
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

#[tokio::test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/913"]
async fn replacing_the_ruleset_removes_its_facts() {
    let server = common::TestServer::start_writable("").await;
    load_rules(&server, ALICE_FACT_RULESET).await;
    assert!(ask(&server, ALICE_IS_EMPLOYEE).await, "ruleset is loaded");

    load_rules(&server, UNRELATED_RULESET).await;

    assert!(!ask(&server, ALICE_IS_MANAGER).await, "the rule fact");
    assert!(!ask(&server, ALICE_IS_EMPLOYEE).await, "its consequence");
}

#[tokio::test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/913"]
async fn replacing_the_ruleset_after_compact_and_restart_removes_its_facts() {
    let dir = tempfile::tempdir().unwrap();
    {
        let server = common::TestServer::start_writable_persistent("", dir.path()).await;
        load_rules(&server, ALICE_FACT_RULESET).await;
        assert_eq!(
            compact(&server).await,
            1,
            "the compacted log must hold the ruleset entry only"
        );
        server.shutdown().await;
    }

    let server = common::TestServer::start_writable_persistent("", dir.path()).await;
    assert!(
        ask(&server, ALICE_IS_MANAGER).await,
        "replaying the ruleset must bring its fact back"
    );
    load_rules(&server, UNRELATED_RULESET).await;
    assert!(!ask(&server, ALICE_IS_MANAGER).await);
}

/// Decision 11: deleting a derived-only quad is a no-op.
#[tokio::test]
#[ignore = "red phase of https://github.com/daghovland/rdf-datalog/issues/913"]
async fn deleting_a_rule_fact_is_a_no_op() {
    let server = common::TestServer::start_writable("").await;
    load_rules(&server, ALICE_FACT_UNUSED_RULESET).await;
    update(&server, DELETE_ALICE).await;
    assert!(ask(&server, ALICE_IS_MANAGER).await);
}

/// Decision 34's exception: the same quad, inserted as data, outlives the
/// ruleset. Passes already; guards against the fix removing too much.
#[tokio::test]
async fn a_rule_fact_also_inserted_as_data_survives_ruleset_replace() {
    let server = common::TestServer::start_writable("").await;
    load_rules(&server, ALICE_FACT_RULESET).await;
    update(&server, INSERT_ALICE).await;
    load_rules(&server, UNRELATED_RULESET).await;
    assert!(ask(&server, ALICE_IS_MANAGER).await, "inserted as data");
    assert!(!ask(&server, ALICE_IS_EMPLOYEE).await, "derived only");
}
