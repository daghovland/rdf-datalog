/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Deletion acts on extensional (base) facts only (decision 11 in
//! `backlog/decisions/decision-11.ttl`, issue
//! [#888](https://github.com/daghovland/rdf-datalog/issues/888)).
//!
//! - Deleting a quad that is only derived is a no-op; the request succeeds.
//! - Deleting a quad that is both a base fact and derived removes the base
//!   fact; the quad stays visible while it is still derived.
//! - Deleting a graph deletes the base facts in it. Derived quads change
//!   only through normal reasoner maintenance.
//! - Rolling back a rejected request never turns a derived quad into a
//!   base fact.
//!
//! Whether a derived quad was wrongly promoted to a base fact is observed
//! by deleting its only support afterwards: a derived quad disappears, a
//! base fact stays. Where the changelog is written only after a request is
//! accepted (SPARQL Update, #877), the tests also restart the persistent
//! dataset and check that the replayed state matches the live one. Graph
//! Store Protocol requests still write the changelog before applying
//! (#883), so their rejection tests check the live store only.

mod common;

use reqwest::StatusCode;

/// `ex:A` is derived from `ex:Seed`; `ex:A` and `ex:B` together are a
/// contradiction. The rules of the original report in #888.
const SEED_RULES: &str = "prefix ex: <http://example.org/>
ex:A [?x] :- ex:Seed [?x] .
false :- ex:A [?x], ex:B [?x] .
";

/// Same as [`SEED_RULES`], but the request is rejected by the endpoint's
/// `owl:Nothing` check after reasoning rather than by the reasoner itself.
const SEED_NOTHING_RULES: &str = "prefix ex: <http://example.org/>
prefix owl: <http://www.w3.org/2002/07/owl#>
ex:A [?x] :- ex:Seed [?x] .
owl:Nothing [?x] :- ex:A [?x], ex:B [?x] .
";

/// Rules whose heads name graph `ex:g`:
/// - `ex:A` is derived into `ex:g` from `ex:Seed` in the default graph, so
///   it survives losing everything in `ex:g`.
/// - `ex:C` is derived into `ex:g` from `ex:D` in `ex:g`, so it loses its
///   support when `ex:g`'s base facts go.
const GRAPH_HEAD_RULES: &str = "prefix ex: <http://example.org/>
ex:A [?x] ex:g :- ex:Seed [?x] .
ex:C [?x] ex:g :- ex:D [?x] ex:g .
";

/// `ex:A` is derived into graph `ex:g` from `ex:Seed`. Every `ex:Seed`
/// needs an `ex:Guard` in `ex:g`, so deleting graph `ex:g` (which holds the
/// guard and the derived `ex:A`) is rejected.
const GUARDED_GRAPH_RULES: &str = "prefix ex: <http://example.org/>
ex:A [?x] ex:g :- ex:Seed [?x] .
false :- ex:Seed [?x], NOT ex:Guard [?x] ex:g .
";

/// `ex:A` in the default graph is derived from `ex:Seed` in any named
/// graph: the scenario of #776.
const CROSS_GRAPH_RULES: &str = "prefix ex: <http://example.org/>
ex:A [?x] :- ex:Seed [?x] ?g .
";

const G: &str = "http://example.org/g";

#[derive(Clone, Copy, Debug)]
enum Route {
    /// Root `POST /sparql` (`query.rs::run_update`).
    Root,
    /// `POST /{dataset}/update` (`dataset_routes::dataset_update_post`).
    Dataset,
}

const ROUTES: [Route; 2] = [Route::Root, Route::Dataset];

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

async fn accepted(server: &common::TestServer, route: Route, sparql: &str) {
    let status = update(server, route, sparql).await;
    assert!(
        status.is_success(),
        "{route:?}: update must be accepted, got {status}: {sparql}"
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
async fn assert_state(server: &common::TestServer, when: &str, present: &[&str], absent: &[&str]) {
    for p in present {
        assert!(ask(server, p).await, "{when}: `{p}` must be present");
    }
    for a in absent {
        assert!(!ask(server, a).await, "{when}: `{a}` must be absent");
    }
}

/// Start a persistent server in `dir`, run `body` against it, check
/// `present`/`absent`, restart from the changelog and check them again.
async fn with_restart<F, Fut>(rules: &str, body: F, present: &[&str], absent: &[&str])
where
    F: FnOnce(common::TestServer) -> Fut,
    Fut: std::future::Future<Output = common::TestServer>,
{
    let dir = tempfile::tempdir().unwrap();
    {
        let server = common::TestServer::start_writable_persistent("", dir.path()).await;
        load_rules(&server, rules).await;
        let server = body(server).await;
        assert_state(&server, "live", present, absent).await;
        server.shutdown().await;
    }
    let server = common::TestServer::start_writable_persistent("", dir.path()).await;
    assert_state(&server, "after restart", present, absent).await;
    server.shutdown().await;
}

// ── DELETE DATA of a derived-only quad ───────────────────────────────────────

/// Deleting a quad that is only derived is accepted and changes nothing;
/// the quad is still derived after a restart, and goes away with its
/// support (it was not turned into a base fact).
#[tokio::test]
async fn delete_data_of_derived_only_quad_is_a_no_op() {
    for route in ROUTES {
        with_restart(
            SEED_RULES,
            |server| async move {
                accepted(&server, route, "INSERT DATA { ex:s a ex:Seed . }").await;
                accepted(&server, route, "DELETE DATA { ex:s a ex:A . }").await;
                assert_state(&server, "after DELETE DATA", &["ex:s a ex:A"], &[]).await;
                server
            },
            &["ex:s a ex:A", "ex:s a ex:Seed"],
            &[],
        )
        .await;
    }
}

// ── The original reproduction of #888 ─────────────────────────────────────────

/// A rejected request that deletes a derived-only quad must not leave that
/// quad behind as a base fact: after its support is deleted, the quad is
/// gone both live and after a restart.
#[tokio::test]
async fn rejected_delete_data_does_not_promote_derived_quad() {
    for route in ROUTES {
        with_restart(
            SEED_RULES,
            |server| async move {
                accepted(&server, route, "INSERT DATA { ex:s a ex:Seed . }").await;
                let status = update(
                    &server,
                    route,
                    "DELETE DATA { ex:s a ex:A . } ; INSERT DATA { ex:bad a ex:A, ex:B . }",
                )
                .await;
                assert_eq!(status, StatusCode::CONFLICT, "{route:?}");
                accepted(&server, route, "DELETE DATA { ex:s a ex:Seed . }").await;
                server
            },
            &[],
            &["ex:s a ex:A", "ex:s a ex:Seed", "ex:bad a ex:A"],
        )
        .await;
    }
}

/// Same, with the request rejected by the `owl:Nothing` check after
/// reasoning, whose rollback goes through `AppliedUpdate::roll_back`.
#[tokio::test]
async fn owl_nothing_rejected_delete_data_does_not_promote_derived_quad() {
    for route in ROUTES {
        with_restart(
            SEED_NOTHING_RULES,
            |server| async move {
                accepted(&server, route, "INSERT DATA { ex:s a ex:Seed . }").await;
                let status = update(
                    &server,
                    route,
                    "DELETE DATA { ex:s a ex:A . } ; INSERT DATA { ex:bad a ex:A, ex:B . }",
                )
                .await;
                assert_eq!(status, StatusCode::CONFLICT, "{route:?}");
                accepted(&server, route, "DELETE DATA { ex:s a ex:Seed . }").await;
                server
            },
            &[],
            &["ex:s a ex:A", "ex:s a ex:Seed", "ex:bad a ex:A"],
        )
        .await;
    }
}

// ── DELETE ... WHERE ──────────────────────────────────────────────────────────

/// `DELETE ... WHERE` matches over the full closure, so its delete
/// template can name derived-only quads. Deleting them is a no-op, and a
/// rejected request does not promote them.
#[tokio::test]
async fn delete_where_of_derived_only_quad_is_a_no_op_and_never_promoted() {
    for route in ROUTES {
        let server = common::TestServer::start_writable("").await;
        load_rules(&server, SEED_RULES).await;
        accepted(&server, route, "INSERT DATA { ex:s a ex:Seed . }").await;

        accepted(&server, route, "DELETE { ?x a ex:A } WHERE { ?x a ex:A }").await;
        assert_state(&server, "after DELETE WHERE", &["ex:s a ex:A"], &[]).await;

        let status = update(
            &server,
            route,
            "DELETE { ?x a ex:A } INSERT { ex:bad a ex:A, ex:B } WHERE { ?x a ex:A }",
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{route:?}");
        assert_state(&server, "after rejection", &["ex:s a ex:A"], &["ex:bad a ex:A"]).await;

        accepted(&server, route, "DELETE DATA { ex:s a ex:Seed . }").await;
        assert_state(&server, "after deleting the support", &[], &["ex:s a ex:A"]).await;
        server.shutdown().await;
    }
}

// ── A quad that is both a base fact and derived ──────────────────────────────

/// `DELETE DATA` of a quad that is both asserted and derived removes the
/// base fact: the quad stays visible while derived, and goes with its
/// support.
#[tokio::test]
async fn delete_data_of_base_and_derived_quad_removes_the_base_fact() {
    for route in ROUTES {
        with_restart(
            SEED_RULES,
            |server| async move {
                accepted(&server, route, "INSERT DATA { ex:s a ex:Seed, ex:A . }").await;
                accepted(&server, route, "DELETE DATA { ex:s a ex:A . }").await;
                assert_state(&server, "after DELETE DATA", &["ex:s a ex:A"], &[]).await;
                accepted(&server, route, "DELETE DATA { ex:s a ex:Seed . }").await;
                server
            },
            &[],
            &["ex:s a ex:A", "ex:s a ex:Seed"],
        )
        .await;
    }
}

// ── Graph deletion with rules that derive into the graph ─────────────────────

/// Data for [`GRAPH_HEAD_RULES`]: `ex:s a ex:Seed` in the default graph,
/// and `ex:u a ex:D`, `ex:v a ex:Plain` in `ex:g`.
const GRAPH_HEAD_DATA: &str =
    "INSERT DATA { ex:s a ex:Seed . GRAPH ex:g { ex:u a ex:D . ex:v a ex:Plain . } }";

/// After the base facts of `ex:g` are gone: `ex:A` (supported from the
/// default graph) is still derived into `ex:g`, `ex:C` (supported from
/// `ex:g`) is not.
const AFTER_GRAPH_DROP_PRESENT: &[&str] = &["GRAPH ex:g { ex:s a ex:A }", "ex:s a ex:Seed"];
const AFTER_GRAPH_DROP_ABSENT: &[&str] = &[
    "GRAPH ex:g { ex:u a ex:D }",
    "GRAPH ex:g { ex:v a ex:Plain }",
    "GRAPH ex:g { ex:u a ex:C }",
];

/// `DROP GRAPH`/`CLEAR GRAPH` delete the base facts of the graph. Derived
/// quads in it that are still supported stay, those that lost support go,
/// and the restarted server agrees.
#[tokio::test]
async fn drop_graph_deletes_base_facts_and_keeps_supported_derived_quads() {
    for op in ["DROP GRAPH ex:g", "CLEAR GRAPH ex:g", "DROP NAMED", "CLEAR NAMED"] {
        with_restart(
            GRAPH_HEAD_RULES,
            |server| async move {
                accepted(&server, Route::Dataset, GRAPH_HEAD_DATA).await;
                assert_state(
                    &server,
                    "before the drop",
                    &["GRAPH ex:g { ex:s a ex:A }", "GRAPH ex:g { ex:u a ex:C }"],
                    &[],
                )
                .await;
                accepted(&server, Route::Dataset, op).await;
                server
            },
            AFTER_GRAPH_DROP_PRESENT,
            AFTER_GRAPH_DROP_ABSENT,
        )
        .await;
    }
}

/// After the drop, the derived quad left in `ex:g` is still derived, not a
/// base fact: it goes when its support does, live and after a restart.
#[tokio::test]
async fn drop_graph_does_not_turn_remaining_derived_quads_into_base_facts() {
    with_restart(
        GRAPH_HEAD_RULES,
        |server| async move {
            accepted(&server, Route::Dataset, GRAPH_HEAD_DATA).await;
            accepted(&server, Route::Dataset, "DROP GRAPH ex:g").await;
            accepted(&server, Route::Dataset, "DELETE DATA { ex:s a ex:Seed . }").await;
            server
        },
        &[],
        &["GRAPH ex:g { ex:s a ex:A }", "ex:s a ex:Seed"],
    )
    .await;
}

/// A rejected request containing `DROP GRAPH ex:g` (an eager op, #782)
/// leaves the derived quads in `ex:g` derived, not base facts.
#[tokio::test]
async fn rejected_request_with_drop_graph_does_not_promote_derived_quads() {
    let rules = format!("{GRAPH_HEAD_RULES}false :- ex:A [?x], ex:B [?x] .\n");
    with_restart(
        &rules,
        |server| async move {
            accepted(&server, Route::Dataset, GRAPH_HEAD_DATA).await;
            let status = update(
                &server,
                Route::Dataset,
                "DROP GRAPH ex:g ; INSERT DATA { ex:bad a ex:A, ex:B . }",
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert_state(
                &server,
                "after rejection",
                &[
                    "GRAPH ex:g { ex:s a ex:A }",
                    "GRAPH ex:g { ex:u a ex:C }",
                    "GRAPH ex:g { ex:u a ex:D }",
                ],
                &["ex:bad a ex:A"],
            )
            .await;
            accepted(
                &server,
                Route::Dataset,
                "DELETE DATA { ex:s a ex:Seed . GRAPH ex:g { ex:u a ex:D . } }",
            )
            .await;
            server
        },
        &["GRAPH ex:g { ex:v a ex:Plain }"],
        &["GRAPH ex:g { ex:s a ex:A }", "GRAPH ex:g { ex:u a ex:C }"],
    )
    .await;
}

/// Data for [`GUARDED_GRAPH_RULES`]: `ex:s a ex:Seed` in the default
/// graph, its guard in `ex:g`; `ex:s a ex:A` is derived into `ex:g`.
const GUARDED_DATA: &str = "INSERT DATA { ex:s a ex:Seed . GRAPH ex:g { ex:s a ex:Guard . } }";

/// A `DROP GRAPH` that the reasoner itself rejects (it removes the guard)
/// rolls back without turning the derived `ex:A` in `ex:g` into a base
/// fact.
#[tokio::test]
async fn rejected_drop_graph_does_not_promote_derived_quads() {
    for route in ROUTES {
        with_restart(
            GUARDED_GRAPH_RULES,
            |server| async move {
                accepted(&server, route, GUARDED_DATA).await;
                let status = update(&server, route, "DROP GRAPH ex:g").await;
                assert_eq!(status, StatusCode::CONFLICT, "{route:?}");
                assert_state(
                    &server,
                    "after rejection",
                    &["GRAPH ex:g { ex:s a ex:Guard }", "GRAPH ex:g { ex:s a ex:A }"],
                    &[],
                )
                .await;
                accepted(&server, route, "DELETE DATA { ex:s a ex:Seed . }").await;
                server
            },
            &["GRAPH ex:g { ex:s a ex:Guard }"],
            &["GRAPH ex:g { ex:s a ex:A }"],
        )
        .await;
    }
}

/// `CLEAR DEFAULT` with a default-graph fact derived from a named graph
/// (#776): the derived fact is not a base fact of the default graph, so it
/// stays while its support in `ex:g` does, live and after a restart.
#[tokio::test]
async fn clear_default_keeps_default_graph_quads_derived_from_a_named_graph() {
    with_restart(
        CROSS_GRAPH_RULES,
        |server| async move {
            accepted(
                &server,
                Route::Dataset,
                "INSERT DATA { ex:t a ex:Other . GRAPH ex:g { ex:s a ex:Seed . } }",
            )
            .await;
            accepted(&server, Route::Dataset, "CLEAR DEFAULT").await;
            server
        },
        &["ex:s a ex:A", "GRAPH ex:g { ex:s a ex:Seed }"],
        &["ex:t a ex:Other"],
    )
    .await;
}

// ── Graph Store Protocol ──────────────────────────────────────────────────────

async fn gsp(
    server: &common::TestServer,
    method: reqwest::Method,
    url: String,
    body: Option<&str>,
) -> StatusCode {
    let mut req = server.client.request(method, url);
    if let Some(body) = body {
        req = req.header("content-type", "text/turtle").body(body.to_string());
    }
    req.send().await.expect("GSP request failed").status()
}

/// GSP `DELETE` of a graph deletes its base facts only; derived quads in
/// it that are still supported stay, and the restarted server agrees.
#[tokio::test]
async fn gsp_delete_deletes_base_facts_and_keeps_supported_derived_quads() {
    with_restart(
        GRAPH_HEAD_RULES,
        |server| async move {
            accepted(&server, Route::Dataset, GRAPH_HEAD_DATA).await;
            let status = gsp(
                &server,
                reqwest::Method::DELETE,
                server.gsp_named_graph_url(G),
                None,
            )
            .await;
            assert!(status.is_success(), "GSP DELETE failed: {status}");
            server
        },
        AFTER_GRAPH_DROP_PRESENT,
        AFTER_GRAPH_DROP_ABSENT,
    )
    .await;
}

/// GSP `PUT` replaces the base facts of the graph; derived quads in it
/// that are still supported stay.
#[tokio::test]
async fn gsp_put_replaces_base_facts_and_keeps_supported_derived_quads() {
    let mut absent = AFTER_GRAPH_DROP_ABSENT.to_vec();
    absent.push("GRAPH ex:g { ex:w a ex:C }");
    let mut present = AFTER_GRAPH_DROP_PRESENT.to_vec();
    present.push("GRAPH ex:g { ex:w a ex:New }");
    with_restart(
        GRAPH_HEAD_RULES,
        |server| async move {
            accepted(&server, Route::Dataset, GRAPH_HEAD_DATA).await;
            let status = gsp(
                &server,
                reqwest::Method::PUT,
                server.gsp_named_graph_url(G),
                Some("<http://example.org/w> a <http://example.org/New> ."),
            )
            .await;
            assert!(status.is_success(), "GSP PUT failed: {status}");
            server
        },
        &present,
        &absent,
    )
    .await;
}

/// A GSP `DELETE`/`PUT` that the reasoner rejects (it removes the guard)
/// rolls back without turning the derived `ex:A` in `ex:g` into a base
/// fact. Live store only: GSP still writes the changelog before applying
/// (#883).
#[tokio::test]
async fn rejected_gsp_delete_and_put_do_not_promote_derived_quads() {
    for method in [reqwest::Method::DELETE, reqwest::Method::PUT] {
        let server = common::TestServer::start_writable("").await;
        load_rules(&server, GUARDED_GRAPH_RULES).await;
        accepted(&server, Route::Dataset, GUARDED_DATA).await;
        let body = (method == reqwest::Method::PUT)
            .then_some("<http://example.org/w> a <http://example.org/New> .");
        let status = gsp(&server, method.clone(), server.gsp_named_graph_url(G), body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{method}");
        assert_state(
            &server,
            "after rejection",
            &["GRAPH ex:g { ex:s a ex:Guard }", "GRAPH ex:g { ex:s a ex:A }"],
            &["GRAPH ex:g { ex:w a ex:New }"],
        )
        .await;
        accepted(&server, Route::Dataset, "DELETE DATA { ex:s a ex:Seed . }").await;
        assert_state(
            &server,
            "after deleting the support",
            &["GRAPH ex:g { ex:s a ex:Guard }"],
            &["GRAPH ex:g { ex:s a ex:A }"],
        )
        .await;
        server.shutdown().await;
    }
}

// ── Transactions ──────────────────────────────────────────────────────────────

async fn begin_transaction(server: &common::TestServer) -> String {
    let resp = server
        .client
        .post(server.transaction_begin_url())
        .send()
        .await
        .expect("POST /transaction/begin failed");
    let body: serde_json::Value = resp.json().await.unwrap();
    body["txId"].as_str().expect("txId").to_owned()
}

async fn buffer(server: &common::TestServer, tx_id: &str, sparql: &str) {
    let resp = server
        .client
        .post(format!(
            "{}/sparql?txId={}",
            server.base_url,
            urlencoding::encode(tx_id)
        ))
        .header("content-type", "application/sparql-update")
        .body(format!("PREFIX ex: <http://example.org/>\n{sparql}"))
        .send()
        .await
        .expect("POST buffered update failed");
    assert_eq!(resp.status(), 200, "buffering failed: {sparql}");
}

async fn commit(server: &common::TestServer, tx_id: &str) -> StatusCode {
    server
        .client
        .post(server.transaction_commit_url(tx_id))
        .send()
        .await
        .expect("commit failed")
        .status()
}

/// A transaction deleting a derived-only quad commits as a no-op.
#[tokio::test]
async fn transaction_delete_of_derived_only_quad_is_a_no_op() {
    let server = common::TestServer::start_writable("").await;
    load_rules(&server, SEED_RULES).await;
    accepted(&server, Route::Root, "INSERT DATA { ex:s a ex:Seed . }").await;
    let tx = begin_transaction(&server).await;
    buffer(&server, &tx, "DELETE DATA { ex:s a ex:A . }").await;
    assert!(commit(&server, &tx).await.is_success());
    assert_state(&server, "after commit", &["ex:s a ex:A"], &[]).await;
    accepted(&server, Route::Root, "DELETE DATA { ex:s a ex:Seed . }").await;
    assert_state(&server, "after deleting the support", &[], &["ex:s a ex:A"]).await;
    server.shutdown().await;
}

/// A rejected commit that deleted a derived-only quad does not promote it,
/// whether the reasoner rejects it or the `owl:Nothing` check does (the
/// commit's own undo path).
#[tokio::test]
async fn rejected_transaction_commit_does_not_promote_derived_quad() {
    for rules in [SEED_RULES, SEED_NOTHING_RULES] {
        let server = common::TestServer::start_writable("").await;
        load_rules(&server, rules).await;
        accepted(&server, Route::Root, "INSERT DATA { ex:s a ex:Seed . }").await;
        let tx = begin_transaction(&server).await;
        buffer(&server, &tx, "DELETE DATA { ex:s a ex:A . }").await;
        buffer(&server, &tx, "INSERT DATA { ex:bad a ex:A, ex:B . }").await;
        assert_eq!(commit(&server, &tx).await, StatusCode::CONFLICT, "{rules}");
        assert_state(&server, "after rejection", &["ex:s a ex:A"], &["ex:bad a ex:A"]).await;
        accepted(&server, Route::Root, "DELETE DATA { ex:s a ex:Seed . }").await;
        assert_state(&server, "after deleting the support", &[], &["ex:s a ex:A"]).await;
        server.shutdown().await;
    }
}
