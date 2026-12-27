/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Every accepted write must reach the changelog, so restarting a
//! persistent dataset reproduces exactly the base facts clients saw before
//! the restart. See [#884](https://github.com/daghovland/rdf-datalog/issues/884).
//!
//! Each test checks the same facts twice: on the live server after the
//! writes, and after a restart that replays the changelog.
//!
//! Covered: `INSERT/DELETE ... WHERE`, `LOAD`, transaction commits, and
//! `CLEAR`/`DROP NAMED`/`ALL` of a graph that an earlier operation in the
//! same request created. The changelog must hold base facts only, never
//! quads the reasoner derived ([#888](https://github.com/daghovland/rdf-datalog/issues/888)).

mod common;

use dag_rdf::{GraphElement, IriReference, RdfResource};
use ingress::NetworkPolicy;
use reqwest::StatusCode;
use sparql_endpoint::persistence::{QuadChangelog, changelog_db_path};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// `ex:A` is derived from `ex:Seed`.
const SEED_RULES: &str = "prefix ex: <http://example.org/>
ex:A [?x] :- ex:Seed [?x] .
";

#[derive(Clone, Copy, Debug)]
enum Route {
    /// Root `POST /sparql` (`query.rs::run_update`).
    Root,
    /// `POST /{dataset}/update` (`dataset_routes::dataset_update_post`).
    Dataset,
}

/// Generate one test per [`Route`] calling `$scenario(route)`.
macro_rules! per_route {
    ($scenario:ident, $root:ident, $dataset:ident) => {
        #[tokio::test]
        async fn $root() {
            $scenario(Route::Root).await;
        }
        #[tokio::test]
        async fn $dataset() {
            $scenario(Route::Dataset).await;
        }
    };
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

async fn accepted(server: &common::TestServer, route: Route, sparql: &str) {
    let status = update(server, route, sparql).await;
    assert!(status.is_success(), "update `{sparql}` failed: {status}");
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
async fn assert_state(server: &common::TestServer, when: &str, present: &[&str], absent: &[&str]) {
    for p in present {
        assert!(ask(server, p).await, "{when}: `{p}` must be present");
    }
    for a in absent {
        assert!(!ask(server, a).await, "{when}: `{a}` must be absent");
    }
}

/// Run each of `updates` in turn on a fresh persistent dataset (each must
/// succeed), then check `present`/`absent` live and after a restart.
async fn run_scenario(route: Route, updates: &[&str], present: &[&str], absent: &[&str]) {
    let dir = tempfile::tempdir().unwrap();
    {
        let server = common::TestServer::start_writable_persistent("", dir.path()).await;
        for u in updates {
            accepted(&server, route, u).await;
        }
        assert_state(&server, "live", present, absent).await;
        server.shutdown().await;
    }
    let server = common::TestServer::start_writable_persistent("", dir.path()).await;
    assert_state(&server, "after restart", present, absent).await;
    server.shutdown().await;
}

// ── INSERT/DELETE ... WHERE ──────────────────────────────────────────────────

async fn insert_where(route: Route) {
    run_scenario(
        route,
        &[
            "INSERT DATA { ex:s ex:p ex:o . }",
            "INSERT { ?s ex:q ?o } WHERE { ?s ex:p ?o }",
        ],
        &["ex:s ex:p ex:o", "ex:s ex:q ex:o"],
        &[],
    )
    .await;
}
per_route!(
    insert_where,
    insert_where_survives_restart_root,
    insert_where_survives_restart_dataset
);

async fn delete_where(route: Route) {
    run_scenario(
        route,
        &[
            "INSERT DATA { ex:s ex:p ex:o . ex:t ex:p ex:o . }",
            "DELETE WHERE { ex:s ex:p ?o }",
        ],
        &["ex:t ex:p ex:o"],
        &["ex:s ex:p ex:o"],
    )
    .await;
}
per_route!(
    delete_where,
    delete_where_survives_restart_root,
    delete_where_survives_restart_dataset
);

async fn delete_insert_where(route: Route) {
    run_scenario(
        route,
        &[
            "INSERT DATA { ex:s ex:p ex:o . }",
            "DELETE { ?s ex:p ?o } INSERT { ?s ex:q ?o } WHERE { ?s ex:p ?o }",
        ],
        &["ex:s ex:q ex:o"],
        &["ex:s ex:p ex:o"],
    )
    .await;
}
per_route!(
    delete_insert_where,
    delete_insert_where_survives_restart_root,
    delete_insert_where_survives_restart_dataset
);

/// The WHERE clause sees the earlier `INSERT DATA` of the same request, and
/// the result of both survives.
async fn insert_where_after_insert_data_in_one_request(route: Route) {
    run_scenario(
        route,
        &["INSERT DATA { ex:s ex:p ex:o . } ; INSERT { ?s ex:q ?o } WHERE { ?s ex:p ?o }"],
        &["ex:s ex:p ex:o", "ex:s ex:q ex:o"],
        &[],
    )
    .await;
}
per_route!(
    insert_where_after_insert_data_in_one_request,
    insert_where_after_insert_data_in_one_request_root,
    insert_where_after_insert_data_in_one_request_dataset
);

// ── CLEAR/DROP of a graph created earlier in the same request ─────────────────

async fn clear_named_after_creating_graph(route: Route) {
    run_scenario(
        route,
        &["INSERT DATA { GRAPH ex:g { ex:s ex:p ex:o . } } ; CLEAR NAMED"],
        &[],
        &["GRAPH ex:g { ex:s ex:p ex:o }"],
    )
    .await;
}
per_route!(
    clear_named_after_creating_graph,
    clear_named_removes_graph_created_in_same_request_root,
    clear_named_removes_graph_created_in_same_request_dataset
);

async fn drop_all_after_creating_graph(route: Route) {
    run_scenario(
        route,
        &[
            "INSERT DATA { ex:d ex:p ex:o . }",
            "INSERT DATA { GRAPH ex:g { ex:s ex:p ex:o . } } ; DROP ALL ; INSERT DATA { ex:after ex:p ex:o . }",
        ],
        &["ex:after ex:p ex:o"],
        &["GRAPH ex:g { ex:s ex:p ex:o }", "ex:d ex:p ex:o"],
    )
    .await;
}
per_route!(
    drop_all_after_creating_graph,
    drop_all_removes_graph_created_in_same_request_root,
    drop_all_removes_graph_created_in_same_request_dataset
);

/// A graph created and a fact written by `INSERT ... WHERE` earlier in the
/// request are cleared by `CLEAR ALL`; a later `INSERT ... WHERE` in the
/// same request sees the cleared state.
async fn clear_all_between_pattern_updates(route: Route) {
    run_scenario(
        route,
        &[
            "INSERT DATA { ex:s ex:p ex:o . }",
            "INSERT DATA { GRAPH ex:g { ex:s ex:p ex:o . } } ; \
             INSERT { ?s ex:r ?o } WHERE { ?s ex:p ?o } ; CLEAR ALL ; \
             INSERT DATA { ex:t ex:p ex:o . } ; INSERT { ?s ex:q ?o } WHERE { ?s ex:p ?o }",
        ],
        &["ex:t ex:p ex:o", "ex:t ex:q ex:o"],
        &[
            "ex:s ex:p ex:o",
            "ex:s ex:r ex:o",
            "GRAPH ex:g { ex:s ex:p ex:o }",
            "ex:s ex:q ex:o",
        ],
    )
    .await;
}
per_route!(
    clear_all_between_pattern_updates,
    clear_all_between_pattern_updates_root,
    clear_all_between_pattern_updates_dataset
);

/// Ordering guard: `INSERT ; CLEAR ; INSERT` of the same fact ends with it
/// present, `INSERT ; CLEAR` of another ends with it absent.
async fn insert_clear_insert(route: Route) {
    run_scenario(
        route,
        &[
            "INSERT DATA { ex:x ex:p ex:o . ex:y ex:p ex:o . } ; CLEAR DEFAULT ; \
           INSERT DATA { ex:y ex:p ex:o . }",
        ],
        &["ex:y ex:p ex:o"],
        &["ex:x ex:p ex:o"],
    )
    .await;
}
per_route!(
    insert_clear_insert,
    insert_clear_insert_survives_restart_root,
    insert_clear_insert_survives_restart_dataset
);

/// `DELETE DATA X ; INSERT DATA X` of an existing fact: whatever the live
/// outcome is (that is #898's to decide), the replayed store must agree.
async fn delete_insert_same_fact_replays_like_live(route: Route) {
    let dir = tempfile::tempdir().unwrap();
    let pattern = "ex:x ex:p ex:o";
    let live = {
        let server = common::TestServer::start_writable_persistent("", dir.path()).await;
        accepted(&server, route, "INSERT DATA { ex:x ex:p ex:o . }").await;
        accepted(
            &server,
            route,
            "DELETE DATA { ex:x ex:p ex:o . } ; INSERT DATA { ex:x ex:p ex:o . }",
        )
        .await;
        let live = ask(&server, pattern).await;
        server.shutdown().await;
        live
    };
    let server = common::TestServer::start_writable_persistent("", dir.path()).await;
    assert_eq!(
        ask(&server, pattern).await,
        live,
        "after restart `{pattern}` must be as it was live"
    );
    server.shutdown().await;
}
per_route!(
    delete_insert_same_fact_replays_like_live,
    delete_insert_same_fact_replays_like_live_root,
    delete_insert_same_fact_replays_like_live_dataset
);

// ── Derived quads are not logged ─────────────────────────────────────────────

/// Base facts written by `INSERT ... WHERE` survive a restart, and the quads
/// the reasoner derived from them are not in the changelog: replaying it
/// without rules yields no `ex:A`, and after a restart deleting the base
/// fact removes the derived one.
async fn derived_quads_not_logged(route: Route) {
    let dir = tempfile::tempdir().unwrap();
    {
        let server = common::TestServer::start_writable_persistent("", dir.path()).await;
        load_rules(&server, SEED_RULES).await;
        accepted(&server, route, "INSERT DATA { ex:x ex:p ex:o . }").await;
        accepted(
            &server,
            route,
            "INSERT { ?x a ex:Seed } WHERE { ?x ex:p ex:o }",
        )
        .await;
        // Matches the derived `ex:x a ex:A` and copies it under another
        // predicate: the copy is a base fact, `ex:x a ex:A` is not.
        accepted(
            &server,
            route,
            "INSERT { ?x ex:was ex:A } WHERE { ?x a ex:A }",
        )
        .await;
        assert_state(
            &server,
            "live",
            &["ex:x a ex:Seed", "ex:x a ex:A", "ex:x ex:was ex:A"],
            &[],
        )
        .await;
        server.shutdown().await;
    }

    let a_type_quads = {
        let changelog = QuadChangelog::open(&changelog_db_path(dir.path())).unwrap();
        let mut ds = dag_rdf::datastore::Datastore::new(1024);
        changelog.replay_into(&mut ds).unwrap();
        let rdf_type = GraphElement::NodeOrEdge(RdfResource::Iri(IriReference(
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#type".to_string(),
        )));
        let ex_a = GraphElement::NodeOrEdge(RdfResource::Iri(IriReference(
            "http://example.org/A".to_string(),
        )));
        let replayed_seed = ds.named_graphs.get_all_quads().any(|q| {
            matches!(ds.resources.get_graph_element(q.obj),
                GraphElement::NodeOrEdge(RdfResource::Iri(IriReference(i))) if i == "http://example.org/Seed")
        });
        assert!(replayed_seed, "the `ex:Seed` base fact must be logged");
        ds.named_graphs
            .get_all_quads()
            .filter(|q| {
                *ds.resources.get_graph_element(q.predicate) == rdf_type
                    && *ds.resources.get_graph_element(q.obj) == ex_a
            })
            .count()
    };
    assert_eq!(a_type_quads, 0, "derived `ex:x a ex:A` must not be logged");

    let server = common::TestServer::start_writable_persistent("", dir.path()).await;
    assert_state(
        &server,
        "after restart",
        &["ex:x a ex:Seed", "ex:x a ex:A", "ex:x ex:was ex:A"],
        &[],
    )
    .await;
    accepted(&server, route, "DELETE WHERE { ?x a ex:Seed }").await;
    assert_state(
        &server,
        "after deleting the base fact",
        &["ex:x ex:was ex:A"],
        &["ex:x a ex:Seed", "ex:x a ex:A"],
    )
    .await;
    server.shutdown().await;
}
per_route!(
    derived_quads_not_logged,
    derived_quads_are_not_logged_root,
    derived_quads_are_not_logged_dataset
);

// ── LOAD ─────────────────────────────────────────────────────────────────────

const LOADED_TURTLE: &str =
    "<http://example.org/l> <http://example.org/p> <http://example.org/o> .\n";

async fn run_load_scenario(load: impl Fn(&str) -> String, present: &str) {
    let mock_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/data.ttl"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(LOADED_TURTLE)
                .insert_header("content-type", "text/turtle"),
        )
        .mount(&mock_server)
        .await;
    let url = format!("{}/data.ttl", mock_server.uri());

    let dir = tempfile::tempdir().unwrap();
    {
        let server = common::TestServer::start_writable_persistent_with_network_policy(
            dir.path(),
            NetworkPolicy::Allow,
        )
        .await;
        accepted(&server, Route::Dataset, &load(&url)).await;
        assert_state(&server, "live", &[present], &[]).await;
        server.shutdown().await;
    }
    let server = common::TestServer::start_writable_persistent_with_network_policy(
        dir.path(),
        NetworkPolicy::Deny,
    )
    .await;
    assert_state(&server, "after restart", &[present], &[]).await;
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn load_into_default_graph_survives_restart() {
    run_load_scenario(|url| format!("LOAD <{url}>"), "ex:l ex:p ex:o").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn load_into_named_graph_survives_restart() {
    run_load_scenario(
        |url| format!("LOAD <{url}> INTO GRAPH <http://example.org/g>"),
        "GRAPH ex:g { ex:l ex:p ex:o }",
    )
    .await;
}

// ── Transaction commit ───────────────────────────────────────────────────────

async fn begin(server: &common::TestServer) -> String {
    let resp = server
        .client
        .post(format!("{}/transaction/begin", server.base_url))
        .send()
        .await
        .expect("POST /transaction/begin failed");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    body["txId"].as_str().expect("txId").to_string()
}

async fn tx_update(server: &common::TestServer, tx: &str, sparql: &str) {
    let resp = server
        .client
        .post(format!("{}?txId={tx}", server.sparql_url()))
        .header("content-type", "application/sparql-update")
        .body(format!("PREFIX ex: <http://example.org/>\n{sparql}"))
        .send()
        .await
        .expect("transactional update failed");
    assert!(resp.status().is_success(), "tx update: {}", resp.status());
}

async fn commit(server: &common::TestServer, tx: &str) {
    let resp = server
        .client
        .post(format!("{}/transaction/{tx}/commit", server.base_url))
        .send()
        .await
        .expect("commit failed");
    assert_eq!(resp.status(), 204, "commit");
}

#[tokio::test]
async fn transaction_commit_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let present = &["ex:new ex:p ex:o", "ex:kept ex:p ex:o"];
    let absent = &["ex:old ex:p ex:o"];
    {
        let server = common::TestServer::start_writable_persistent("", dir.path()).await;
        accepted(
            &server,
            Route::Root,
            "INSERT DATA { ex:old ex:p ex:o . ex:kept ex:p ex:o . }",
        )
        .await;
        let tx = begin(&server).await;
        tx_update(&server, &tx, "INSERT DATA { ex:new ex:p ex:o . }").await;
        tx_update(&server, &tx, "DELETE DATA { ex:old ex:p ex:o . }").await;
        commit(&server, &tx).await;
        assert_state(&server, "live", present, absent).await;
        server.shutdown().await;
    }
    let server = common::TestServer::start_writable_persistent("", dir.path()).await;
    assert_state(&server, "after restart", present, absent).await;
    server.shutdown().await;
}
