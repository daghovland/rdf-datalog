/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! A SPARQL Update that the server rejects (409, or any other error) must
//! leave no trace in the changelog, so restarting a persistent dataset
//! reproduces exactly the state clients saw before the restart. See
//! [#877](https://github.com/daghovland/rdf-datalog/issues/877).
//!
//! Every test checks the same invariant twice: once on the live server
//! right after the rejection, and once after a restart that replays the
//! changelog. The rejected quads must be absent and the earlier accepted
//! ones present both times.
//!
//! A request is treated as one atomic unit (SPARQL 1.1 Update §2.2: "Each
//! request SHOULD be treated atomically"), including requests whose eager
//! `CLEAR`/`DROP` flushes earlier operations mid-request (#782).

mod common;

use reqwest::StatusCode;

/// Derives an `owl:Nothing` instance, rejected by the endpoint's
/// `owl:Nothing` check after reasoning.
const NOTHING_RULES: &str = "prefix ex: <http://example.org/>
prefix owl: <http://www.w3.org/2002/07/owl#>
owl:Nothing [?x] :- ex:A [?x], ex:B [?x] .
";

/// A datalog contradiction, rejected by the reasoner itself.
const FALSE_RULES: &str = "prefix ex: <http://example.org/>
false :- ex:A [?x], ex:B [?x] .
";

#[derive(Clone, Copy)]
enum Route {
    /// Root `POST /sparql` (`query.rs::run_update`).
    Root,
    /// `POST /{dataset}/update` (`dataset_routes::dataset_update_post`).
    Dataset,
}

async fn update(server: &common::TestServer, route: Route, sparql: &str) -> StatusCode {
    let url = match route {
        Route::Root => server.sparql_url(),
        Route::Dataset => server.dataset_update_url("ds"),
    };
    server
        .client
        .post(url)
        .header("content-type", "application/sparql-update")
        .body(format!("PREFIX ex: <http://example.org/>\n{sparql}"))
        .send()
        .await
        .expect("POST update failed")
        .status()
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
    assert_eq!(resp.status(), 200, "loading rules failed");
}

async fn ask(server: &common::TestServer, pattern: &str) -> bool {
    let query = format!("PREFIX ex: <http://example.org/>\nASK {{ {pattern} }}");
    let resp = server
        .client
        .get(server.sparql_query_url(&query))
        .header("accept", "application/sparql-results+json")
        .send()
        .await
        .expect("GET ASK failed (did the restarted server fail to start?)");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.expect("body must be JSON");
    body["boolean"].as_bool().expect("ASK result")
}

/// Assert which facts are present and absent, labelled with `when`.
async fn assert_state(
    server: &common::TestServer,
    when: &str,
    present: &[&str],
    absent: &[&str],
) {
    for p in present {
        assert!(ask(server, p).await, "{when}: `{p}` must be present");
    }
    for a in absent {
        assert!(!ask(server, a).await, "{when}: `{a}` must be absent");
    }
}

/// Run `accepted` (must succeed), then `rejected` (must return
/// `expected_status`), then check `present`/`absent` on the live server
/// and again after a restart from the changelog.
#[allow(clippy::too_many_arguments)]
async fn run_scenario(
    rules: Option<&str>,
    route: Route,
    accepted: &str,
    rejected: &str,
    expected_status: StatusCode,
    present: &[&str],
    absent: &[&str],
) {
    let dir = tempfile::tempdir().unwrap();
    {
        let server = common::TestServer::start_writable_persistent("", dir.path()).await;
        if let Some(rules) = rules {
            load_rules(&server, rules).await;
        }
        let status = update(&server, route, accepted).await;
        assert!(status.is_success(), "accepted update failed: {status}");
        let status = update(&server, route, rejected).await;
        assert_eq!(status, expected_status, "rejected update status");
        assert_state(&server, "before restart", present, absent).await;
        server.shutdown().await;
    }
    let server = common::TestServer::start_writable_persistent("", dir.path()).await;
    assert_state(&server, "after restart", present, absent).await;
    server.shutdown().await;
}

// ── Plain rejected INSERT DATA ────────────────────────────────────────────────

const ACCEPTED: &str = "INSERT DATA { ex:ok a ex:A . }";
const REJECTED: &str = "INSERT DATA { ex:bad a ex:A, ex:B . }";
const PRESENT: &[&str] = &["ex:ok a ex:A"];
const ABSENT: &[&str] = &["ex:bad a ex:A", "ex:bad a ex:B"];

#[tokio::test]
async fn owl_nothing_rejection_on_root_route_is_not_replayed() {
    run_scenario(
        Some(NOTHING_RULES),
        Route::Root,
        ACCEPTED,
        REJECTED,
        StatusCode::CONFLICT,
        PRESENT,
        ABSENT,
    )
    .await;
}

#[tokio::test]
async fn owl_nothing_rejection_on_dataset_route_is_not_replayed() {
    run_scenario(
        Some(NOTHING_RULES),
        Route::Dataset,
        ACCEPTED,
        REJECTED,
        StatusCode::CONFLICT,
        PRESENT,
        ABSENT,
    )
    .await;
}

#[tokio::test]
async fn contradiction_rejection_on_root_route_is_not_replayed() {
    run_scenario(
        Some(FALSE_RULES),
        Route::Root,
        ACCEPTED,
        REJECTED,
        StatusCode::CONFLICT,
        PRESENT,
        ABSENT,
    )
    .await;
}

#[tokio::test]
async fn contradiction_rejection_on_dataset_route_is_not_replayed() {
    run_scenario(
        Some(FALSE_RULES),
        Route::Dataset,
        ACCEPTED,
        REJECTED,
        StatusCode::CONFLICT,
        PRESENT,
        ABSENT,
    )
    .await;
}

// ── Rejected request that re-asserts an existing fact ────────────────────────
//
// Rolling back the rejected request must not remove `ex:ok a ex:A`, which
// was there before the request and which the request merely re-asserts.

const REJECTED_REASSERTING: &str = "INSERT DATA { ex:ok a ex:A . ex:bad a ex:A, ex:B . }";

#[tokio::test]
async fn owl_nothing_rollback_keeps_reasserted_existing_fact() {
    run_scenario(
        Some(NOTHING_RULES),
        Route::Root,
        ACCEPTED,
        REJECTED_REASSERTING,
        StatusCode::CONFLICT,
        PRESENT,
        ABSENT,
    )
    .await;
}

#[tokio::test]
async fn contradiction_rollback_keeps_reasserted_existing_fact() {
    run_scenario(
        Some(FALSE_RULES),
        Route::Dataset,
        ACCEPTED,
        REJECTED_REASSERTING,
        StatusCode::CONFLICT,
        PRESENT,
        ABSENT,
    )
    .await;
}

// ── Rejected request with an eager CLEAR mid-request (#782) ──────────────────
//
// `INSERT DATA {y} ; CLEAR DEFAULT ; INSERT DATA {bad}`: the first insert
// and the CLEAR are flushed to the live store before the last part is
// rejected. The whole request must be undone: `ex:ok` (removed by the
// CLEAR) comes back, and `ex:y` (inserted by the first part) is gone.

const REJECTED_WITH_CLEAR: &str = "INSERT DATA { ex:y a ex:Seed . } ;
CLEAR DEFAULT ;
INSERT DATA { ex:bad a ex:A, ex:B . }";
const ABSENT_WITH_CLEAR: &[&str] = &["ex:y a ex:Seed", "ex:bad a ex:A", "ex:bad a ex:B"];

#[tokio::test]
async fn owl_nothing_rejection_after_eager_clear_is_atomic_on_root_route() {
    run_scenario(
        Some(NOTHING_RULES),
        Route::Root,
        ACCEPTED,
        REJECTED_WITH_CLEAR,
        StatusCode::CONFLICT,
        PRESENT,
        ABSENT_WITH_CLEAR,
    )
    .await;
}

#[tokio::test]
async fn owl_nothing_rejection_after_eager_clear_is_atomic_on_dataset_route() {
    run_scenario(
        Some(NOTHING_RULES),
        Route::Dataset,
        ACCEPTED,
        REJECTED_WITH_CLEAR,
        StatusCode::CONFLICT,
        PRESENT,
        ABSENT_WITH_CLEAR,
    )
    .await;
}

#[tokio::test]
async fn contradiction_after_eager_clear_is_atomic_on_root_route() {
    run_scenario(
        Some(FALSE_RULES),
        Route::Root,
        ACCEPTED,
        REJECTED_WITH_CLEAR,
        StatusCode::CONFLICT,
        PRESENT,
        ABSENT_WITH_CLEAR,
    )
    .await;
}

#[tokio::test]
async fn contradiction_after_eager_clear_is_atomic_on_dataset_route() {
    run_scenario(
        Some(FALSE_RULES),
        Route::Dataset,
        ACCEPTED,
        REJECTED_WITH_CLEAR,
        StatusCode::CONFLICT,
        PRESENT,
        ABSENT_WITH_CLEAR,
    )
    .await;
}

/// The same atomicity for a non-409 failure without any reasoner: a `LOAD`
/// rejected by the default `NetworkPolicy::Deny` after an eager `CLEAR`.
#[tokio::test]
async fn rejected_load_after_eager_clear_is_atomic() {
    run_scenario(
        None,
        Route::Dataset,
        ACCEPTED,
        "INSERT DATA { ex:y a ex:Seed . } ;
CLEAR DEFAULT ;
LOAD <http://example.org/data.ttl>",
        StatusCode::INTERNAL_SERVER_ERROR,
        PRESENT,
        &["ex:y a ex:Seed"],
    )
    .await;
}
