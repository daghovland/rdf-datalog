/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! The operations of one SPARQL Update request run in order (SPARQL 1.1
//! Update §3.1.3), even though the endpoint buffers their inserts and
//! deletes and applies them together. See
//! [#898](https://github.com/daghovland/rdf-datalog/issues/898).
//!
//! - `DELETE DATA {X} ; INSERT DATA {X}` ends with X present.
//! - `INSERT DATA {X} ; DELETE DATA {X}` ends with X absent.
//! - In one `DELETE {..} INSERT {..} WHERE {..}`, deletes apply before
//!   inserts, so a quad both deleted and inserted ends up present.
//! - A later operation's WHERE sees what earlier operations did.
//! - The same holds for the updates buffered in a transaction, within one
//!   request and across requests.
//!
//! Deleting a derived-only quad is still a no-op (decision 11, #888).
//! With a reasoner, a later WHERE clause does not yet see what the
//! reasoner derives from earlier operations of the request
//! ([#921](https://github.com/daghovland/rdf-datalog/issues/921)); those
//! tests are ignored.
//! Each test checks the live store and the store replayed from the
//! changelog after a restart.

mod common;

use reqwest::StatusCode;

/// `ex:A` is derived from `ex:Seed`.
const SEED_RULES: &str = "prefix ex: <http://example.org/>
ex:A [?x] :- ex:Seed [?x] .
";

const X: &str = "ex:x a ex:K";

async fn update(server: &common::TestServer, sparql: &str) {
    let resp = server
        .client
        .post(server.sparql_url())
        .header("content-type", "application/sparql-update")
        .body(format!("PREFIX ex: <http://example.org/>\n{sparql}"))
        .send()
        .await
        .expect("POST update failed");
    let status = resp.status();
    assert!(
        status.is_success(),
        "update must be accepted, got {status}: {sparql}"
    );
}

async fn load_rules(server: &common::TestServer, rules: &str) {
    let resp = server
        .client
        .post(server.dataset_rules_url("ds"))
        .header("content-type", "text/x-datalog")
        .body(rules.to_string())
        .send()
        .await
        .expect("POST rules failed");
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    assert_eq!(status, 200, "loading rules failed: {body}");
}

async fn ask_url(server: &common::TestServer, url: String) -> bool {
    let resp = server
        .client
        .get(url)
        .header("accept", "application/sparql-results+json")
        .send()
        .await
        .expect("GET ASK failed (did the restarted server fail to start?)");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.expect("body must be JSON");
    body["boolean"].as_bool().expect("ASK result")
}

fn ask_query(pattern: &str) -> String {
    format!("PREFIX ex: <http://example.org/>\nASK {{ {pattern} }}")
}

async fn ask(server: &common::TestServer, pattern: &str) -> bool {
    ask_url(server, server.sparql_query_url(&ask_query(pattern))).await
}

async fn assert_state(server: &common::TestServer, when: &str, present: &[&str], absent: &[&str]) {
    for p in present {
        assert!(ask(server, p).await, "{when}: `{p}` must be present");
    }
    for a in absent {
        assert!(!ask(server, a).await, "{when}: `{a}` must be absent");
    }
}

/// Start a persistent server (loading `rules` if given), run `body`
/// against it, check `present`/`absent`, restart from the changelog and
/// check them again.
async fn with_restart<F, Fut>(rules: Option<&str>, body: F, present: &[&str], absent: &[&str])
where
    F: FnOnce(common::TestServer) -> Fut,
    Fut: std::future::Future<Output = common::TestServer>,
{
    let dir = tempfile::tempdir().unwrap();
    {
        let server = common::TestServer::start_writable_persistent("", dir.path()).await;
        if let Some(rules) = rules {
            load_rules(&server, rules).await;
        }
        let server = body(server).await;
        assert_state(&server, "live", present, absent).await;
        server.shutdown().await;
    }
    let server = common::TestServer::start_writable_persistent("", dir.path()).await;
    assert_state(&server, "after restart", present, absent).await;
    server.shutdown().await;
}

/// Run `updates` in turn (each must be accepted), with no reasoner.
async fn run_scenario(updates: &[&str], present: &[&str], absent: &[&str]) {
    let updates: Vec<String> = updates.iter().map(|u| u.to_string()).collect();
    with_restart(
        None,
        |server| async move {
            for u in &updates {
                update(&server, u).await;
            }
            server
        },
        present,
        absent,
    )
    .await;
}

// ── DELETE DATA / INSERT DATA of the same quad ──────────────────────────────

/// The original report of #898.
#[tokio::test]
async fn delete_then_insert_of_base_fact_leaves_it_present() {
    run_scenario(
        &[
            "INSERT DATA { ex:x a ex:K . }",
            "DELETE DATA { ex:x a ex:K . } ; INSERT DATA { ex:x a ex:K . }",
        ],
        &[X],
        &[],
    )
    .await;
}

#[tokio::test]
async fn insert_then_delete_of_base_fact_leaves_it_absent() {
    run_scenario(
        &[
            "INSERT DATA { ex:x a ex:K . }",
            "INSERT DATA { ex:x a ex:K . } ; DELETE DATA { ex:x a ex:K . }",
        ],
        &[],
        &[X],
    )
    .await;
}

#[tokio::test]
async fn insert_then_delete_of_new_quad_leaves_it_absent() {
    run_scenario(
        &["INSERT DATA { ex:x a ex:K . } ; DELETE DATA { ex:x a ex:K . }"],
        &[],
        &[X],
    )
    .await;
}

/// The last of several alternating operations wins.
#[tokio::test]
async fn alternating_operations_last_one_wins() {
    run_scenario(
        &[
            "INSERT DATA { ex:x a ex:K . ex:y a ex:K . }",
            "DELETE DATA { ex:x a ex:K . } ; INSERT DATA { ex:x a ex:K . } ; \
             DELETE DATA { ex:x a ex:K . } ; INSERT DATA { ex:x a ex:K . } ; \
             INSERT DATA { ex:y a ex:K . } ; DELETE DATA { ex:y a ex:K . } ; \
             INSERT DATA { ex:y a ex:K . } ; DELETE DATA { ex:y a ex:K . }",
        ],
        &[X],
        &["ex:y a ex:K"],
    )
    .await;
}

/// With a reasoner, deleting a derived-only quad is a no-op (#888), and
/// the later insert then makes it a base fact: it survives losing its
/// support.
#[tokio::test]
async fn delete_then_insert_of_derived_only_quad_makes_it_a_base_fact() {
    with_restart(
        Some(SEED_RULES),
        |server| async move {
            update(&server, "INSERT DATA { ex:s a ex:Seed . }").await;
            update(
                &server,
                "DELETE DATA { ex:s a ex:A . } ; INSERT DATA { ex:s a ex:A . }",
            )
            .await;
            update(&server, "DELETE DATA { ex:s a ex:Seed . }").await;
            server
        },
        &["ex:s a ex:A"],
        &["ex:s a ex:Seed"],
    )
    .await;
}

/// With a reasoner, `INSERT ; DELETE` of a quad that is derived only
/// leaves it derived only: it goes with its support.
#[tokio::test]
async fn insert_then_delete_of_derived_only_quad_leaves_it_derived_only() {
    with_restart(
        Some(SEED_RULES),
        |server| async move {
            update(&server, "INSERT DATA { ex:s a ex:Seed . }").await;
            update(
                &server,
                "INSERT DATA { ex:s a ex:A . } ; DELETE DATA { ex:s a ex:A . }",
            )
            .await;
            assert_state(&server, "while supported", &["ex:s a ex:A"], &[]).await;
            update(&server, "DELETE DATA { ex:s a ex:Seed . }").await;
            server
        },
        &[],
        &["ex:s a ex:A", "ex:s a ex:Seed"],
    )
    .await;
}

// ── One DELETE/INSERT ... WHERE operation ────────────────────────────────────

/// §3.1.3: within one operation, deletes apply before inserts, so a quad
/// both deleted and inserted ends up present.
#[tokio::test]
async fn delete_insert_where_of_same_quad_leaves_it_present() {
    run_scenario(
        &[
            "INSERT DATA { ex:x a ex:K . }",
            "DELETE { ?s a ex:K } INSERT { ?s a ex:K } WHERE { ?s a ex:K }",
        ],
        &[X],
        &[],
    )
    .await;
}

// ── Later WHERE clauses see earlier operations ──────────────────────────────

#[tokio::test]
async fn delete_where_sees_earlier_insert_data() {
    run_scenario(
        &["INSERT DATA { ex:x a ex:K . } ; DELETE WHERE { ex:x a ex:K }"],
        &[],
        &[X],
    )
    .await;
}

#[tokio::test]
async fn delete_where_sees_earlier_insert_data_of_base_fact() {
    run_scenario(
        &[
            "INSERT DATA { ex:x a ex:K . }",
            "INSERT DATA { ex:x a ex:K . } ; DELETE WHERE { ex:x a ex:K }",
        ],
        &[],
        &[X],
    )
    .await;
}

#[tokio::test]
async fn insert_where_does_not_see_quad_deleted_earlier() {
    run_scenario(
        &[
            "INSERT DATA { ex:x a ex:K . }",
            "DELETE DATA { ex:x a ex:K . } ; INSERT { ?s a ex:Y } WHERE { ?s a ex:K }",
        ],
        &[],
        &[X, "ex:x a ex:Y"],
    )
    .await;
}

#[tokio::test]
async fn insert_where_sees_quad_reinserted_earlier() {
    run_scenario(
        &[
            "INSERT DATA { ex:x a ex:K . }",
            "DELETE DATA { ex:x a ex:K . } ; INSERT DATA { ex:x a ex:K . } ; \
             INSERT { ?s a ex:Y } WHERE { ?s a ex:K }",
        ],
        &[X, "ex:x a ex:Y"],
        &[],
    )
    .await;
}

// ── Transactions ─────────────────────────────────────────────────────────────

async fn begin(server: &common::TestServer) -> String {
    let resp = server
        .client
        .post(server.transaction_begin_url())
        .send()
        .await
        .expect("POST begin failed");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.expect("begin body must be JSON");
    body["txId"].as_str().expect("txId").to_string()
}

fn tx_url(server: &common::TestServer, tx: &str) -> String {
    format!("{}?txId={tx}", server.sparql_url())
}

async fn tx_update(server: &common::TestServer, tx: &str, sparql: &str) {
    let resp = server
        .client
        .post(tx_url(server, tx))
        .header("content-type", "application/sparql-update")
        .body(format!("PREFIX ex: <http://example.org/>\n{sparql}"))
        .send()
        .await
        .expect("POST tx update failed");
    assert_eq!(resp.status(), StatusCode::OK, "tx update: {sparql}");
}

async fn tx_ask(server: &common::TestServer, tx: &str, pattern: &str) -> bool {
    let url = format!(
        "{}&query={}",
        tx_url(server, tx),
        urlencoding::encode(&ask_query(pattern))
    );
    ask_url(server, url).await
}

async fn commit(server: &common::TestServer, tx: &str) {
    let resp = server
        .client
        .post(server.transaction_commit_url(tx))
        .send()
        .await
        .expect("POST commit failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT, "commit");
}

/// Insert `ex:x a ex:K` (when `existing`), then run each request of
/// `requests` in one transaction, check the transaction's own view of X
/// against `expected`, commit, and check X live and after a restart.
async fn run_tx_scenario(rules: Option<&str>, setup: &[&str], requests: &[&str], expected: bool) {
    let setup: Vec<String> = setup.iter().map(|u| u.to_string()).collect();
    let requests: Vec<String> = requests.iter().map(|u| u.to_string()).collect();
    let (present, absent): (&[&str], &[&str]) = if expected { (&[X], &[]) } else { (&[], &[X]) };
    with_restart(
        rules,
        |server| async move {
            for u in &setup {
                update(&server, u).await;
            }
            let tx = begin(&server).await;
            for r in &requests {
                tx_update(&server, &tx, r).await;
            }
            assert_eq!(
                tx_ask(&server, &tx, X).await,
                expected,
                "transaction view of `{X}` before commit"
            );
            commit(&server, &tx).await;
            server
        },
        present,
        absent,
    )
    .await;
}

#[tokio::test]
async fn tx_delete_then_insert_in_one_request_leaves_base_fact_present() {
    run_tx_scenario(
        None,
        &["INSERT DATA { ex:x a ex:K . }"],
        &["DELETE DATA { ex:x a ex:K . } ; INSERT DATA { ex:x a ex:K . }"],
        true,
    )
    .await;
}

#[tokio::test]
async fn tx_delete_then_insert_in_two_requests_leaves_base_fact_present() {
    run_tx_scenario(
        None,
        &["INSERT DATA { ex:x a ex:K . }"],
        &[
            "DELETE DATA { ex:x a ex:K . }",
            "INSERT DATA { ex:x a ex:K . }",
        ],
        true,
    )
    .await;
}

#[tokio::test]
async fn tx_insert_then_delete_in_one_request_leaves_base_fact_absent() {
    run_tx_scenario(
        None,
        &["INSERT DATA { ex:x a ex:K . }"],
        &["INSERT DATA { ex:x a ex:K . } ; DELETE DATA { ex:x a ex:K . }"],
        false,
    )
    .await;
}

#[tokio::test]
async fn tx_insert_then_delete_in_two_requests_leaves_base_fact_absent() {
    run_tx_scenario(
        None,
        &["INSERT DATA { ex:x a ex:K . }"],
        &[
            "INSERT DATA { ex:x a ex:K . }",
            "DELETE DATA { ex:x a ex:K . }",
        ],
        false,
    )
    .await;
}

#[tokio::test]
async fn tx_insert_then_delete_of_new_quad_leaves_it_absent() {
    run_tx_scenario(
        None,
        &[],
        &[
            "INSERT DATA { ex:x a ex:K . }",
            "DELETE DATA { ex:x a ex:K . }",
        ],
        false,
    )
    .await;
}

/// In a transaction too, `DELETE ; INSERT` of a derived-only quad makes it
/// a base fact that survives losing its support.
#[tokio::test]
async fn tx_delete_then_insert_of_derived_only_quad_makes_it_a_base_fact() {
    with_restart(
        Some(SEED_RULES),
        |server| async move {
            update(&server, "INSERT DATA { ex:s a ex:Seed . }").await;
            let tx = begin(&server).await;
            tx_update(&server, &tx, "DELETE DATA { ex:s a ex:A . }").await;
            tx_update(&server, &tx, "INSERT DATA { ex:s a ex:A . }").await;
            commit(&server, &tx).await;
            update(&server, "DELETE DATA { ex:s a ex:Seed . }").await;
            server
        },
        &["ex:s a ex:A"],
        &["ex:s a ex:Seed"],
    )
    .await;
}

// ── Later WHERE clauses with a reasoner ──────────────────────────────────────

/// A WHERE clause sees what the reasoner derives from an earlier operation
/// of the same request, as it would if the operations were sent as separate
/// requests.
#[tokio::test]
#[ignore = "WHERE does not see the reasoner's consequences of earlier operations; see #921"]
async fn insert_where_sees_quad_derived_from_earlier_insert() {
    with_restart(
        Some(SEED_RULES),
        |server| async move {
            update(
                &server,
                "INSERT DATA { ex:s a ex:Seed . } ; INSERT { ?x a ex:Z } WHERE { ?x a ex:A }",
            )
            .await;
            server
        },
        &["ex:s a ex:A", "ex:s a ex:Z"],
        &[],
    )
    .await;
}

/// Deleting the base fact of a quad that is also derived leaves it
/// visible (#888), to a later WHERE clause of the same request too.
#[tokio::test]
#[ignore = "WHERE does not see the reasoner's consequences of earlier operations; see #921"]
async fn insert_where_sees_derived_quad_after_deleting_its_base_fact() {
    with_restart(
        Some(SEED_RULES),
        |server| async move {
            update(&server, "INSERT DATA { ex:s a ex:Seed . ex:s a ex:A . }").await;
            update(
                &server,
                "DELETE DATA { ex:s a ex:A . } ; INSERT { ?x a ex:Z } WHERE { ?x a ex:A }",
            )
            .await;
            server
        },
        &["ex:s a ex:A", "ex:s a ex:Z"],
        &[],
    )
    .await;
}
