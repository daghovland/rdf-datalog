/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Per-dataset route handlers: `/{name}/sparql`, `/{name}/data`, `/{name}/update`.
//!
//! Each handler extracts the dataset from the registry, builds a dataset-scoped
//! AppState, then delegates to the shared inner functions.
//!
//! Groups A, B, F (Fuseki compatibility).
//! Spec: <https://jena.apache.org/documentation/fuseki2/fuseki-server-protocol.html>

use crate::{
    AppState, constraints, graph_store, query, reasoner_delta::apply_reasoner_delta,
    registry::DatasetEntry, sparql_update,
};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::RwLock;

// ── Helpers ───────────────────────────────────────────────────────────────────

async fn get_dataset_entry(state: &AppState, name: &str) -> Option<DatasetEntry> {
    state.registry.read().await.get_entry(name)
}

/// Build a dataset-scoped `AppState` from a full registry `DatasetEntry`,
/// threading that dataset's *own* reasoner cell through — correct for every
/// dataset, not just `"ds"`. Supersedes the old `Arc::ptr_eq`-based
/// aliasing hack (see [#457](https://github.com/daghovland/rdf-datalog/issues/457)):
/// since `DatasetRegistry::new_with_default` registers `"ds"` with the
/// *same* `ReasonerCell` instance as `AppState.reasoner`, pulling the
/// reasoner from the entry is correct-by-construction for `"ds"` too, no
/// special-casing needed. Related: [#390](https://github.com/daghovland/rdf-datalog/issues/390),
/// [#469](https://github.com/daghovland/rdf-datalog/issues/469).
fn dataset_state(state: &AppState, name: &str, entry: DatasetEntry) -> AppState {
    AppState {
        store: entry.store,
        registry: state.registry.clone(),
        config: state.config.clone(),
        jwks_cache: state.jwks_cache.clone(),
        changelog: state.changelog.clone(),
        // Every changelog entry a per-dataset handler logs must be stamped
        // with THIS dataset's name, not the root state's -- see
        // https://github.com/daghovland/rdf-datalog/issues/670.
        dataset_name: name.trim_start_matches('/').to_string(),
        // Each dataset has its own store, hence its own VQS index cache.
        vqs_cache: Arc::new(RwLock::new(None)),
        reasoner: entry.reasoner,
        network_policy: state.network_policy.clone(),
        allow_loopback_for_ssrf_tests: state.allow_loopback_for_ssrf_tests,
        // Transactions are server-wide; per-dataset transactions are not yet supported.
        // See: https://github.com/daghovland/rdf-datalog/issues/125
        transactions: state.transactions.clone(),
        // The blob snapshot backend is server-wide, same as `changelog`.
        snapshot_backend: state.snapshot_backend.clone(),
    }
}

// ── A: per-dataset query (`/{name}/sparql`, `/{name}/query`) ──────────────────

pub async fn dataset_sparql_get(
    State(state): State<AppState>,
    Path(name): Path<String>,
    params: Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> axum::response::Response {
    let Some(ds) = get_dataset_entry(&state, &name).await else {
        return (StatusCode::NOT_FOUND, "Dataset not found").into_response();
    };
    query::sparql_get_with_state(dataset_state(&state, &name, ds), params, headers).await
}

pub async fn dataset_sparql_post(
    State(state): State<AppState>,
    Path(name): Path<String>,
    params: Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    let Some(ds) = get_dataset_entry(&state, &name).await else {
        return (StatusCode::NOT_FOUND, "Dataset not found").into_response();
    };
    query::sparql_post_with_state(dataset_state(&state, &name, ds), params, headers, body).await
}

// ── B: per-dataset GSP (`/{name}/data`, `/{name}/get`) ───────────────────────

pub async fn dataset_data_get(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> axum::response::Response {
    let Some(ds) = get_dataset_entry(&state, &name).await else {
        return (StatusCode::NOT_FOUND, "Dataset not found").into_response();
    };
    graph_store::gsp_get_inner(dataset_state(&state, &name, ds), params, headers).await
}

pub async fn dataset_data_head(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> axum::response::Response {
    let Some(ds) = get_dataset_entry(&state, &name).await else {
        return (StatusCode::NOT_FOUND, "Dataset not found").into_response();
    };
    graph_store::gsp_head_inner(dataset_state(&state, &name, ds), params, headers).await
}

pub async fn dataset_data_put(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    let Some(ds) = get_dataset_entry(&state, &name).await else {
        return (StatusCode::NOT_FOUND, "Dataset not found").into_response();
    };
    graph_store::gsp_put_inner(dataset_state(&state, &name, ds), params, headers, body).await
}

pub async fn dataset_data_post(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    let Some(ds) = get_dataset_entry(&state, &name).await else {
        return (StatusCode::NOT_FOUND, "Dataset not found").into_response();
    };
    // Fuseki /{name}/data creates named graphs on POST even when they don't
    // exist yet — real Fuseki clients rely on this without a prior PUT.
    graph_store::gsp_post_inner(
        dataset_state(&state, &name, ds),
        params,
        headers,
        body,
        true,
    )
    .await
}

pub async fn dataset_data_delete(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> axum::response::Response {
    let Some(ds) = get_dataset_entry(&state, &name).await else {
        return (StatusCode::NOT_FOUND, "Dataset not found").into_response();
    };
    graph_store::gsp_delete_inner(dataset_state(&state, &name, ds), params).await
}

// ── F: per-dataset SPARQL Update (`/{name}/update`) ──────────────────────────

pub async fn dataset_update_post(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    let Some(entry) = get_dataset_entry(&state, &name).await else {
        return (StatusCode::NOT_FOUND, "Dataset not found").into_response();
    };
    let ds = entry.store.clone();
    // Threads this dataset's own reasoner cell through, correct for every
    // dataset (not just `"ds"`) — see the comment on `dataset_state()`.
    // Related: https://github.com/daghovland/rdf-datalog/issues/457,
    // https://github.com/daghovland/rdf-datalog/issues/390
    let ds_state = dataset_state(&state, &name, entry);

    if state.config.read_only {
        return (StatusCode::FORBIDDEN, "Server is in read-only mode").into_response();
    }

    let ct = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let update_str: String = if ct.contains("application/sparql-update") {
        match String::from_utf8(body.to_vec()) {
            Ok(s) => s,
            Err(_) => {
                return (StatusCode::BAD_REQUEST, "Invalid UTF-8 in update body").into_response();
            }
        }
    } else if ct.contains("application/x-www-form-urlencoded") {
        let body_str = match String::from_utf8(body.to_vec()) {
            Ok(s) => s,
            Err(_) => return (StatusCode::BAD_REQUEST, "Invalid UTF-8 in body").into_response(),
        };
        let val = body_str.split('&').find_map(|part| {
            let (k, v) = part.split_once('=')?;
            (k == "update").then(|| v.replace('+', " "))
        });
        match val {
            Some(s) => urlencoding_decode(&s),
            None => {
                return (StatusCode::BAD_REQUEST, "Missing 'update' parameter").into_response();
            }
        }
    } else {
        return (
            StatusCode::BAD_REQUEST,
            "Unsupported Content-Type for SPARQL Update",
        )
            .into_response();
    };

    let ops = match sparql_update::parse_update(&update_str) {
        Ok(ops) => ops,
        Err(e) => {
            return (StatusCode::BAD_REQUEST, format!("Update parse error: {e}")).into_response();
        }
    };

    // Acquire store write lock first, then commit changelog inside the critical
    // section so commit-order == apply-order under concurrent writers.
    let mut store = ds.write().await;

    // Optimistic concurrency control: if the client supplied an If-Match header,
    // its value must match the current store generation ETag.
    // See: https://github.com/daghovland/rdf-datalog/issues/124
    if let Some(if_match) = headers.get("if-match").and_then(|v| v.to_str().ok()) {
        let requested = if_match.trim().trim_matches('"');
        let current = format!("{}", store.generation);
        if requested != current {
            return (
                StatusCode::PRECONDITION_FAILED,
                "Precondition Failed: ETag mismatch",
            )
                .into_response();
        }
    }

    // Parse Turtle content once; build WAL entries and prepared apply in one pass.
    // Stamp with THIS dataset's name (`ds_state.dataset_name`), not the root
    // `state`'s -- `state` here is always the un-scoped top-level AppState
    // (aliasing "ds"), which would silently mislabel every non-"ds" write.
    // See https://github.com/daghovland/rdf-datalog/issues/670.
    let (prepared, log_entries) =
        match sparql_update::prepare_update(&ds_state.dataset_name, &store, ops) {
            Ok(pair) => pair,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    format!("Update prepare error: {e}"),
                )
                    .into_response();
            }
        };

    if let Some(ref changelog) = state.changelog {
        let mut cl = changelog.lock().await;
        if let Err(e) = cl.append_batch(&log_entries) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("persistence error: {e}"),
            )
                .into_response();
        }
    }

    // Per-dataset stores now each have their own reasoner slot (see
    // issue #390 / #469), which is `Some` when a ruleset is currently
    // loaded for this dataset, `None` otherwise.
    let reasoner_slot = ds_state.reasoner.read().await;
    let update_result = if let Some(ref reasoner_arc) = *reasoner_slot {
        let mut reasoner = reasoner_arc.lock().await;
        sparql_update::apply_prepared_update_with_options(
            &mut store,
            prepared,
            Some(&mut *reasoner),
            state.network_policy.clone(),
            state.allow_loopback_for_ssrf_tests,
        )
    } else {
        sparql_update::apply_prepared_update_with_options(
            &mut store,
            prepared,
            None,
            state.network_policy.clone(),
            state.allow_loopback_for_ssrf_tests,
        )
    };
    let has_reasoner = reasoner_slot.is_some();
    drop(reasoner_slot);
    match update_result {
        Ok((net_inserts, net_deletes)) => {
            // Check for owl:Nothing violations. Only meaningful when this
            // request's store has a reasoner (see above).
            // Related: https://github.com/daghovland/rdf-datalog/issues/127
            if has_reasoner {
                let violations = constraints::check_owl_nothing(&store, 10, 10);
                if !violations.is_empty() {
                    // Undo via the reasoner (swapped args: net_inserts are
                    // now undone as deletions, net_deletes restored as
                    // insertions) rather than a raw store mutation --
                    // `apply_deletions`/`apply_insertions` themselves
                    // remove/add the base quads (see their doc comments) *and*
                    // cascade-retract/re-derive any dependent derived facts,
                    // so a raw store-only revert would leave a derived fact
                    // that depended on the rolled-back insert (e.g. the very
                    // `owl:Nothing` instance that triggered this check)
                    // orphaned in the store. This reverts to a state that
                    // was already known-consistent (the pre-update
                    // snapshot), so a Contradiction here would indicate a
                    // bug rather than bad client data; surface it as a 500.
                    // See https://github.com/daghovland/rdf-datalog/issues/301
                    // and https://github.com/daghovland/rdf-datalog/issues/591
                    let reasoner_slot = ds_state.reasoner.read().await;
                    if let Some(ref reasoner_arc) = *reasoner_slot {
                        let mut reasoner = reasoner_arc.lock().await;
                        if let Err(e) = apply_reasoner_delta(
                            &mut reasoner,
                            &mut store,
                            &net_inserts,
                            &net_deletes,
                        ) {
                            return (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                format!(
                                    "failed to roll back after owl:Nothing violation \
                                     (store may be inconsistent): {e}"
                                ),
                            )
                                .into_response();
                        }
                    }
                    let body = constraints::format_409_body(&violations);
                    return (StatusCode::CONFLICT, body).into_response();
                }
            }
            StatusCode::OK.into_response()
        }
        // A genuine Contradiction is a rejected client update that has
        // already been rolled back, reported as 409 like `/sparql` does
        // (see `query.rs`), not as a server error. This was the HTTP 500 in
        // https://github.com/daghovland/rdf-datalog/issues/869.
        Err(sparql_update::UpdateError::Contradiction(msg)) => (
            StatusCode::CONFLICT,
            format!("Transaction rejected: {msg}\n"),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Update execution error: {e}"),
        )
            .into_response(),
    }
}

fn urlencoding_decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            let h1 = chars.next().unwrap_or('0');
            let h2 = chars.next().unwrap_or('0');
            let hex = format!("{h1}{h2}");
            if let Ok(byte) = u8::from_str_radix(&hex, 16) {
                out.push(byte as char);
            }
        } else {
            out.push(c);
        }
    }
    out
}
