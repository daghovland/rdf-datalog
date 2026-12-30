/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! `POST /{dataset}/rules` — load or replace a dataset's live Datalog ruleset at runtime.
//!
//! Parses the request body with `datalog_parser::parse` (the same parser `--rules`/
//! `Config::initial_rules` uses at startup) and **replaces** the target dataset's ruleset
//! from the caller's point of view: any rule not present in the new body stops firing,
//! and every rule in the new body ends up derived, exactly as if the whole reasoner had
//! been rebuilt from scratch. Internally, when a reasoner already exists for the dataset,
//! only the *delta* between the old and new ruleset is applied via
//! `datalog::IncrementalReasoner::apply_rule_insertions`/`apply_rule_deletions` — see
//! [`docs/plans/RULES_ENDPOINT_INCREMENTAL_568_PLAN.md`](https://github.com/daghovland/rdf-datalog/blob/main/docs/plans/RULES_ENDPOINT_INCREMENTAL_568_PLAN.md).
//! When the incremental path can't accept some part of the delta (or there is no
//! existing reasoner to diff against, or the new ruleset is empty), this falls back to
//! (or unconditionally uses, for the no-prior-reasoner/empty-ruleset cases) the original
//! full rebuild: extensional-only facts are extracted, the store is reset to just those,
//! and a fresh `IncrementalReasoner::new` is built. This fallback is never surfaced to
//! the HTTP caller as an error — from the caller's perspective, "add these rules" always
//! succeeds whenever the combined ruleset is stratifiable, whichever internal path
//! achieves it.
//!
//! This is a full-ruleset-replace, not a per-ruleset-scoped add/delete — see
//! [`docs/plans/RUNTIME_RULESET_ENDPOINT_390_PLAN.md`](https://github.com/daghovland/rdf-datalog/blob/main/docs/plans/RUNTIME_RULESET_ENDPOINT_390_PLAN.md)
//! for the scope rationale. An empty (zero-rule) body clears the dataset's ruleset
//! entirely, equivalent to "unload".
//!
//! Related: [#390](https://github.com/daghovland/rdf-datalog/issues/390),
//! [#469](https://github.com/daghovland/rdf-datalog/issues/469),
//! [#568](https://github.com/daghovland/rdf-datalog/issues/568).

use crate::AppState;
use crate::registry::DatasetEntry;
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use dag_rdf::{Datastore, Quad, QuadTable};
use datalog::{IncrementalReasoner, Rule};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::Mutex;

/// `new_rules - old_rules` and `old_rules - new_rules`, by value equality.
/// Rules present in both sets are left out of both lists — untouched by the
/// caller's request, so the diff-driven update leaves them completely alone.
fn diff_rulesets(old_rules: &[Rule], new_rules: &[Rule]) -> (Vec<Rule>, Vec<Rule>) {
    let old_set: HashSet<&Rule> = old_rules.iter().collect();
    let new_set: HashSet<&Rule> = new_rules.iter().collect();
    let added: Vec<Rule> = new_rules
        .iter()
        .filter(|r| !old_set.contains(r))
        .cloned()
        .collect();
    let removed: Vec<Rule> = old_rules
        .iter()
        .filter(|r| !new_set.contains(r))
        .cloned()
        .collect();
    (added, removed)
}

/// Result of [`apply_ruleset_diff`]. `rebuilt` is internal/test-observability
/// only — never surfaced in the HTTP response, which has the same shape
/// regardless of which internal path ran.
#[derive(Debug, PartialEq, Eq)]
struct RulesetUpdateOutcome {
    rebuilt: bool,
}

/// Reset `store.named_graphs` to just its extensional (base) facts and build
/// a fresh `IncrementalReasoner` over `new_rules`. The full-rebuild path,
/// unconditionally used pre-#568 and now used as a fallback whenever the
/// incremental delta application can't cleanly apply.
fn full_rebuild(
    store: &mut Datastore,
    new_rules: &[Rule],
) -> Result<IncrementalReasoner, datalog::ReasoningError> {
    let base_facts: Vec<Quad> = store.named_graphs.extensional_quads().collect();
    let hint = base_facts.len() as u32;
    store.named_graphs = QuadTable::new(hint);
    for q in base_facts {
        store.named_graphs.add_quad(q);
    }
    IncrementalReasoner::new(new_rules.to_vec(), store)
}

/// Update `reasoner`/`store` so the reasoner's active ruleset matches
/// `new_rules`, via the smallest sound path available.
///
/// Diffs `new_rules` against `reasoner.active_rules()`, then tries applying
/// exactly the delta (deletions before insertions — see
/// [`docs/plans/RULES_ENDPOINT_INCREMENTAL_568_PLAN.md`](https://github.com/daghovland/rdf-datalog/blob/main/docs/plans/RULES_ENDPOINT_INCREMENTAL_568_PLAN.md)
/// §3-4) directly against the live reasoner. If either call returns any
/// `Err` — most commonly `ReasoningError::NotStratifiable` from an insertion
/// #474's design conservatively rejects, but any error is treated the same
/// way — falls back to [`full_rebuild`], which is not dependent on the
/// aborted incremental attempt's state: it only ever reads *extensional*
/// facts (untouched by `apply_rule_insertions`/`apply_rule_deletions`, which
/// only add/remove *derived* facts) and replaces `*reasoner` wholesale.
///
/// `new_rules` being identical to the reasoner's current active ruleset is a
/// no-op (`rebuilt: false`, nothing called).
fn apply_ruleset_diff(
    reasoner: &mut IncrementalReasoner,
    store: &mut Datastore,
    new_rules: &[Rule],
) -> Result<RulesetUpdateOutcome, datalog::ReasoningError> {
    let old_rules = reasoner.active_rules();
    let (added, removed) = diff_rulesets(&old_rules, new_rules);
    if added.is_empty() && removed.is_empty() {
        return Ok(RulesetUpdateOutcome { rebuilt: false });
    }

    let incremental_result = (|| -> Result<(), datalog::ReasoningError> {
        if !removed.is_empty() {
            reasoner.apply_rule_deletions(store, &removed)?;
        }
        if !added.is_empty() {
            reasoner.apply_rule_insertions(store, &added)?;
        }
        Ok(())
    })();

    match incremental_result {
        Ok(()) => Ok(RulesetUpdateOutcome { rebuilt: false }),
        Err(_) => {
            *reasoner = full_rebuild(store, new_rules)?;
            Ok(RulesetUpdateOutcome { rebuilt: true })
        }
    }
}

/// Apply `combined` as the dataset's new live ruleset, via the smallest
/// sound path: empty -> unload (strip to extensional facts, drop the
/// reasoner entirely); non-empty with an existing reasoner ->
/// [`apply_ruleset_diff`]; non-empty with no reasoner yet -> lazily create
/// one via [`full_rebuild`].
///
/// On failure (the new combined ruleset is contradictory over the dataset's
/// current base facts), `entry`/`store` are left exactly as they were before
/// the call — mirroring `apply_ruleset_diff`'s/`full_rebuild`'s own
/// rollback contracts — and a human-readable error message is returned for
/// the caller to wrap in a `409`.
async fn apply_combined_ruleset(
    entry: &DatasetEntry,
    store: &mut Datastore,
    combined: &[Rule],
) -> Result<(), String> {
    if combined.is_empty() {
        // No rules at all: unload — no reasoner, and any previously-derived
        // facts are stripped back to extensional-only (there is no diff to
        // apply against "no rules").
        let base_facts: Vec<Quad> = store.named_graphs.extensional_quads().collect();
        let hint = base_facts.len() as u32;
        store.named_graphs = QuadTable::new(hint);
        for q in base_facts {
            store.named_graphs.add_quad(q);
        }
        *entry.reasoner.write().await = None;
        // Changing the ruleset changes the derived facts queries see, so it
        // is a write, but it changes `named_graphs` at the `QuadTable` level,
        // which skips `Datastore`'s generation bump (#899).
        store.generation += 1;
        return Ok(());
    }

    let existing_reasoner = entry.reasoner.read().await.clone();
    if let Some(reasoner_arc) = existing_reasoner {
        let mut reasoner = reasoner_arc.lock().await;
        apply_ruleset_diff(&mut reasoner, store, combined).map_err(|e| e.to_string())?;
    } else {
        let new_reasoner = full_rebuild(store, combined).map_err(|e| e.to_string())?;
        *entry.reasoner.write().await = Some(Arc::new(Mutex::new(new_reasoner)));
    }
    // See the unload branch above (#899).
    store.generation += 1;
    Ok(())
}

/// The deduplicated union of every ruleset id's rules in `map`, except
/// `exclude_id` — "what should the live combined ruleset contain if
/// `exclude_id` were replaced/removed", by `Rule` value-equality. Used by
/// both `POST /{dataset}/rules/{id}` (unioned with the request body's newly
/// parsed rules) and `DELETE /{dataset}/rules/{id}` (used as-is: the
/// combined ruleset after removing `id` entirely).
fn union_other_rulesets(map: &HashMap<String, Vec<Rule>>, exclude_id: &str) -> Vec<Rule> {
    let mut seen: HashSet<Rule> = HashSet::new();
    let mut result = Vec::new();
    for (id, rules) in map.iter() {
        if id == exclude_id {
            continue;
        }
        for r in rules {
            if seen.insert(r.clone()) {
                result.push(r.clone());
            }
        }
    }
    result
}

/// Append `extra` to `base`, skipping any rule already present in `base` by
/// value-equality (so a rule shared with another still-live ruleset isn't
/// duplicated in the combined set passed to [`apply_ruleset_diff`]).
fn merge_rules_into(base: &mut Vec<Rule>, extra: &[Rule]) {
    let mut seen: HashSet<Rule> = base.iter().cloned().collect();
    for r in extra {
        if seen.insert(r.clone()) {
            base.push(r.clone());
        }
    }
}

// ── Shared apply logic (#475) ────────────────────────────────────────────────
//
// The functions below are the actual state-mutating core of each rules
// endpoint, factored out so both the live HTTP handlers *and* startup replay
// of the durable ruleset changelog (`lib.rs::serve_on_listener`, see
// [`docs/plans/PERSIST_RULESETS_475_PLAN.md`](https://github.com/daghovland/rdf-datalog/blob/main/docs/plans/PERSIST_RULESETS_475_PLAN.md))
// share exactly one implementation. Each takes the raw rules text (never a
// pre-parsed `Vec<Rule>`) since `datalog_parser::parse` must intern IRIs
// into whichever `Datastore` it's handed, and startup replay hands it a
// freshly-reconstructed store.

/// Distinguishes a parse failure (caller should map to `400`) from a
/// ruleset-application failure (caller should map to `409`), so both the
/// HTTP handlers and startup replay can react appropriately.
#[derive(Debug)]
pub(crate) enum RulesetApplyError {
    Parse(String),
    Conflict(String),
}

impl std::fmt::Display for RulesetApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RulesetApplyError::Parse(e) => write!(f, "Datalog parse error: {e}"),
            RulesetApplyError::Conflict(e) => write!(
                f,
                "ruleset is contradictory over the dataset's existing data: {e}"
            ),
        }
    }
}

/// Core of `POST /{dataset}/rules`: parse `rules_text`, replace the
/// dataset's entire live ruleset, and clear the id-scoped bookkeeping (a
/// full replace discards all previously-loaded rules regardless of source).
/// Returns the number of rules loaded.
pub(crate) async fn apply_replace_ruleset_text(
    entry: &DatasetEntry,
    store: &mut Datastore,
    rules_text: &str,
) -> Result<usize, RulesetApplyError> {
    let rules = datalog_parser::parse(rules_text, store).map_err(RulesetApplyError::Parse)?;
    let rules_loaded = rules.len();

    apply_combined_ruleset(entry, store, &rules)
        .await
        .map_err(RulesetApplyError::Conflict)?;

    // This is a full replace: it discards *all* previously-loaded rules
    // regardless of source, so no named ruleset id (from
    // `POST /{dataset}/rules/{id}`, #473) can meaningfully survive it —
    // clear the id-scoped bookkeeping too. See
    // `docs/plans/RULESET_SCOPED_DELETE_473_PLAN.md`.
    entry.rulesets.write().await.clear();

    Ok(rules_loaded)
}

/// Core of `POST /{dataset}/rules/{ruleset-id}`: parse `rules_text`, union it
/// with every other still-live named ruleset, apply the combined result, and
/// update the id-scoped bookkeeping. Returns the number of rules loaded for
/// `ruleset_id` (an empty body unloads just this id).
pub(crate) async fn apply_set_named_ruleset_text(
    entry: &DatasetEntry,
    store: &mut Datastore,
    ruleset_id: &str,
    rules_text: &str,
) -> Result<usize, RulesetApplyError> {
    let rules = datalog_parser::parse(rules_text, store).map_err(RulesetApplyError::Parse)?;
    let rules_loaded = rules.len();

    let mut rulesets = entry.rulesets.write().await;
    let mut combined = union_other_rulesets(&rulesets, ruleset_id);
    merge_rules_into(&mut combined, &rules);

    apply_combined_ruleset(entry, store, &combined)
        .await
        .map_err(RulesetApplyError::Conflict)?;

    if rules.is_empty() {
        rulesets.remove(ruleset_id);
    } else {
        rulesets.insert(ruleset_id.to_string(), rules);
    }

    Ok(rules_loaded)
}

/// Core of `DELETE /{dataset}/rules/{ruleset-id}`: retract exactly the named
/// ruleset. Returns `Ok(None)` if `ruleset_id` was never loaded (caller maps
/// this to `404` for the live HTTP handler, or a silent skip for replay,
/// since a delete of an already-absent id is a legitimate no-op either way).
pub(crate) async fn apply_delete_named_ruleset(
    entry: &DatasetEntry,
    store: &mut Datastore,
    ruleset_id: &str,
) -> Result<Option<usize>, RulesetApplyError> {
    let mut rulesets = entry.rulesets.write().await;
    if !rulesets.contains_key(ruleset_id) {
        return Ok(None);
    }

    let combined = union_other_rulesets(&rulesets, ruleset_id);
    apply_combined_ruleset(entry, store, &combined)
        .await
        .map_err(RulesetApplyError::Conflict)?;

    let removed = rulesets
        .remove(ruleset_id)
        .expect("checked contains_key above");
    Ok(Some(removed.len()))
}

pub async fn dataset_rules_post(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    if state.config.read_only {
        return (StatusCode::FORBIDDEN, "Server is in read-only mode").into_response();
    }

    let ct = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !(ct.is_empty() || ct.contains("text/x-datalog") || ct.contains("text/plain")) {
        return (
            StatusCode::BAD_REQUEST,
            "Content-Type must be text/x-datalog or text/plain",
        )
            .into_response();
    }

    let Some(entry) = state.registry.read().await.get_entry(&name) else {
        return (StatusCode::NOT_FOUND, "Dataset not found").into_response();
    };

    let body_str = match String::from_utf8(body.to_vec()) {
        Ok(s) => s,
        Err(_) => return (StatusCode::BAD_REQUEST, "Invalid UTF-8 in rules body").into_response(),
    };

    // Hold the store write lock across parse + rebuild: `datalog_parser::parse`
    // interns new IRIs into the store as it parses, and a failed parse must
    // leave the dataset completely untouched (no partial interning visible,
    // no ruleset change) — see plan doc test
    // `test_post_rules_parse_error_leaves_dataset_untouched`.
    let mut store = entry.store.write().await;
    let rules_loaded = match apply_replace_ruleset_text(&entry, &mut store, &body_str).await {
        Ok(n) => n,
        Err(RulesetApplyError::Parse(e)) => {
            return (StatusCode::BAD_REQUEST, format!("Datalog parse error: {e}")).into_response();
        }
        Err(RulesetApplyError::Conflict(e)) => {
            return (
                StatusCode::CONFLICT,
                format!("New ruleset is contradictory over the dataset's existing data: {e}"),
            )
                .into_response();
        }
    };

    // Durably record the operation (#475) only now that it's known to have
    // actually succeeded — see the plan doc's "when to log" section for why
    // this is the safer ordering here (unlike the quad-mutation changelog
    // path, which logs an already-validated operation before applying it).
    if let Some(ref changelog) = state.changelog {
        let mut cl = changelog.lock().await;
        if let Err(e) = cl.log_replace_ruleset(&name, &body_str) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("persistence error: {e}"),
            )
                .into_response();
        }
    }

    (
        StatusCode::OK,
        Json(serde_json::json!({"rules_loaded": rules_loaded})),
    )
        .into_response()
}

/// `POST /{dataset}/rules/{ruleset-id}` — load/replace *one named ruleset's*
/// rules within the dataset's live combined ruleset, leaving every other
/// named ruleset (and any rules loaded via the plain no-id
/// `POST /{dataset}/rules`, until the next full-replace) untouched.
///
/// See `docs/plans/RULESET_SCOPED_DELETE_473_PLAN.md` for the full design.
pub async fn dataset_rules_id_post(
    State(state): State<AppState>,
    Path((name, ruleset_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    if state.config.read_only {
        return (StatusCode::FORBIDDEN, "Server is in read-only mode").into_response();
    }

    let ct = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !(ct.is_empty() || ct.contains("text/x-datalog") || ct.contains("text/plain")) {
        return (
            StatusCode::BAD_REQUEST,
            "Content-Type must be text/x-datalog or text/plain",
        )
            .into_response();
    }

    let Some(entry) = state.registry.read().await.get_entry(&name) else {
        return (StatusCode::NOT_FOUND, "Dataset not found").into_response();
    };

    let body_str = match String::from_utf8(body.to_vec()) {
        Ok(s) => s,
        Err(_) => return (StatusCode::BAD_REQUEST, "Invalid UTF-8 in rules body").into_response(),
    };

    // Same lock-across-parse-and-rebuild rationale as `dataset_rules_post`.
    let mut store = entry.store.write().await;
    let rules_loaded =
        match apply_set_named_ruleset_text(&entry, &mut store, &ruleset_id, &body_str).await {
            Ok(n) => n,
            Err(RulesetApplyError::Parse(e)) => {
                return (StatusCode::BAD_REQUEST, format!("Datalog parse error: {e}"))
                    .into_response();
            }
            Err(RulesetApplyError::Conflict(e)) => {
                return (
                    StatusCode::CONFLICT,
                    format!("New ruleset is contradictory over the dataset's existing data: {e}"),
                )
                    .into_response();
            }
        };

    // See the "when to log" note in `dataset_rules_post`: log only now that
    // the operation is known to have actually succeeded.
    if let Some(ref changelog) = state.changelog {
        let mut cl = changelog.lock().await;
        if let Err(e) = cl.log_set_named_ruleset(&name, &ruleset_id, &body_str) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("persistence error: {e}"),
            )
                .into_response();
        }
    }

    (
        StatusCode::OK,
        Json(serde_json::json!({"rules_loaded": rules_loaded, "ruleset_id": ruleset_id})),
    )
        .into_response()
}

/// `DELETE /{dataset}/rules/{ruleset-id}` — retract exactly the named
/// ruleset's rules from the dataset's live combined ruleset. A rule that
/// also belongs to a *different* still-live ruleset id survives (and its
/// derivations remain materialised), since it's still present in the
/// recomputed combined ruleset via that other id.
///
/// `404` if the dataset doesn't exist, or if `ruleset_id` was never loaded
/// (or was already deleted) for this dataset.
pub async fn dataset_rules_id_delete(
    State(state): State<AppState>,
    Path((name, ruleset_id)): Path<(String, String)>,
) -> axum::response::Response {
    if state.config.read_only {
        return (StatusCode::FORBIDDEN, "Server is in read-only mode").into_response();
    }

    let Some(entry) = state.registry.read().await.get_entry(&name) else {
        return (StatusCode::NOT_FOUND, "Dataset not found").into_response();
    };

    let mut store = entry.store.write().await;
    let rules_removed = match apply_delete_named_ruleset(&entry, &mut store, &ruleset_id).await {
        Ok(Some(n)) => n,
        Ok(None) => return (StatusCode::NOT_FOUND, "Ruleset not found").into_response(),
        Err(RulesetApplyError::Parse(e)) => {
            // Unreachable in practice (DELETE has no body to parse), kept
            // exhaustive since `apply_delete_named_ruleset` shares the error
            // type with the parse-capable operations.
            return (StatusCode::BAD_REQUEST, format!("Datalog parse error: {e}")).into_response();
        }
        Err(RulesetApplyError::Conflict(e)) => {
            return (
                StatusCode::CONFLICT,
                format!("Remaining ruleset is contradictory over the dataset's existing data: {e}"),
            )
                .into_response();
        }
    };

    // See the "when to log" note in `dataset_rules_post`: log only now that
    // the operation is known to have actually succeeded.
    if let Some(ref changelog) = state.changelog {
        let mut cl = changelog.lock().await;
        if let Err(e) = cl.log_delete_named_ruleset(&name, &ruleset_id) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("persistence error: {e}"),
            )
                .into_response();
        }
    }

    (
        StatusCode::OK,
        Json(serde_json::json!({"rules_removed": rules_removed, "ruleset_id": ruleset_id})),
    )
        .into_response()
}

// ── Unit tests for the diff/dispatch logic (#568) ───────────────────────────
//
// These are deliberately at the `apply_ruleset_diff`/`diff_rulesets` level,
// not HTTP-level: `rebuilt` (which internal path ran) is exactly the kind of
// implementation detail an HTTP black-box test cannot observe without adding
// test-only surface to the response, which would violate "preserve the
// existing response shape" from the issue. Existing HTTP-level tests in
// `sparql_endpoint/tests/runtime_ruleset.rs` remain the regression net for
// status codes, content negotiation, and dataset isolation.
#[cfg(test)]
mod tests {
    use super::*;
    use dag_rdf::{DEFAULT_GRAPH_ELEMENT_ID, IriReference, QuadPattern, RdfResource, Term};
    use datalog::{RuleAtom, RuleHead};

    /// A store pre-loaded with distinct interned predicates
    /// `base1`/`base2`/`base3`/`blocked` and a single subject/object pair
    /// `a`/`b`, plus (graph id, a, b, base1, base2, base3, blocked).
    #[allow(clippy::type_complexity)]
    fn setup_store() -> (Datastore, u32, u32, u32, u32, u32, u32) {
        let mut ds = Datastore::new(64);
        let g = DEFAULT_GRAPH_ELEMENT_ID;
        let a = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/a".to_string(),
            )));
        let b = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/b".to_string(),
            )));
        let base1 = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/base1".to_string(),
            )));
        let base2 = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/base2".to_string(),
            )));
        let base3 = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/base3".to_string(),
            )));
        let _blocked = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/blocked".to_string(),
            )));
        ds.named_graphs.add_quad(Quad {
            triple_id: g,
            subject: a,
            predicate: base1,
            obj: b,
        });
        ds.named_graphs.add_quad(Quad {
            triple_id: g,
            subject: a,
            predicate: base2,
            obj: b,
        });
        ds.named_graphs.add_quad(Quad {
            triple_id: g,
            subject: a,
            predicate: base3,
            obj: b,
        });
        (ds, g, a, b, base1, base2, base3)
    }

    /// `{ ?x from ?y } => { ?x to ?y }`, a simple copy rule for `from`/`to`
    /// predicates supplied by the caller — used to build several disjoint
    /// derivation rules (`derive_rule(from, q1)`, `derive_rule(from, q2)`, …)
    /// that don't interact with each other.
    fn derive_rule(g: u32, from: u32, to: u32) -> Rule {
        Rule {
            head: RuleHead::NormalHead(QuadPattern {
                graph: Term::Resource(g),
                subject: Term::Variable("x".to_string()),
                predicate: Term::Resource(to),
                object: Term::Variable("y".to_string()),
            }),
            body: vec![RuleAtom::PositivePattern(QuadPattern {
                graph: Term::Resource(g),
                subject: Term::Variable("x".to_string()),
                predicate: Term::Resource(from),
                object: Term::Variable("y".to_string()),
            })],
        }
    }

    fn quad(g: u32, s: u32, p: u32, o: u32) -> Quad {
        Quad {
            triple_id: g,
            subject: s,
            predicate: p,
            obj: o,
        }
    }

    // ── diff_rulesets ────────────────────────────────────────────────────

    #[test]
    fn test_diff_rulesets_pure_addition() {
        let (_ds, g, _a, _b, base1, base2, _base3) = setup_store();
        let q1 = base1; // placeholder distinct id, not queried in this test
        let a_rule = derive_rule(g, base1, q1);
        let b_rule = derive_rule(g, base2, q1);
        let new_rules = [a_rule.clone(), b_rule.clone()];
        let (added, removed) = diff_rulesets(std::slice::from_ref(&a_rule), &new_rules);
        assert_eq!(added, vec![b_rule]);
        assert!(removed.is_empty());
    }

    #[test]
    fn test_diff_rulesets_pure_removal() {
        let (_ds, g, _a, _b, base1, base2, _base3) = setup_store();
        let q1 = base1;
        let a_rule = derive_rule(g, base1, q1);
        let b_rule = derive_rule(g, base2, q1);
        let (added, removed) = diff_rulesets(&[a_rule.clone(), b_rule.clone()], &[a_rule]);
        assert!(added.is_empty());
        assert_eq!(removed, vec![b_rule]);
    }

    #[test]
    fn test_diff_rulesets_mixed() {
        let (_ds, g, _a, _b, base1, base2, base3) = setup_store();
        let q1 = base1;
        let a_rule = derive_rule(g, base1, q1);
        let b_rule = derive_rule(g, base2, q1);
        let c_rule = derive_rule(g, base3, q1);
        let (added, removed) =
            diff_rulesets(&[a_rule.clone(), b_rule.clone()], &[a_rule, c_rule.clone()]);
        assert_eq!(added, vec![c_rule]);
        assert_eq!(removed, vec![b_rule]);
    }

    #[test]
    fn test_diff_rulesets_unchanged_is_empty() {
        let (_ds, g, _a, _b, base1, base2, _base3) = setup_store();
        let q1 = base1;
        let a_rule = derive_rule(g, base1, q1);
        let b_rule = derive_rule(g, base2, q1);
        let (added, removed) = diff_rulesets(
            &[a_rule.clone(), b_rule.clone()],
            &[a_rule.clone(), b_rule.clone()],
        );
        assert!(added.is_empty());
        assert!(removed.is_empty());
    }

    // ── apply_ruleset_diff ──────────────────────────────────────────────

    #[test]
    fn test_apply_ruleset_diff_pure_addition_is_incremental() {
        let (mut ds, g, a, b, base1, base2, _base3) = setup_store();
        let q1 = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/q1".to_string(),
            )));
        let q2 = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/q2".to_string(),
            )));
        let a_rule = derive_rule(g, base1, q1);
        let b_rule = derive_rule(g, base2, q2);
        let mut reasoner = IncrementalReasoner::new(vec![a_rule.clone()], &mut ds).unwrap();

        let outcome = apply_ruleset_diff(&mut reasoner, &mut ds, &[a_rule, b_rule]).unwrap();

        assert!(
            !outcome.rebuilt,
            "a disjoint pure addition must take the incremental path"
        );
        assert!(ds.named_graphs.contains(&quad(g, a, q1, b)));
        assert!(ds.named_graphs.contains(&quad(g, a, q2, b)));
    }

    #[test]
    fn test_apply_ruleset_diff_pure_removal_is_incremental() {
        let (mut ds, g, a, b, base1, base2, _base3) = setup_store();
        let q1 = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/q1".to_string(),
            )));
        let q2 = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/q2".to_string(),
            )));
        let a_rule = derive_rule(g, base1, q1);
        let b_rule = derive_rule(g, base2, q2);
        let mut reasoner =
            IncrementalReasoner::new(vec![a_rule.clone(), b_rule.clone()], &mut ds).unwrap();
        assert!(ds.named_graphs.contains(&quad(g, a, q2, b)));

        let outcome = apply_ruleset_diff(&mut reasoner, &mut ds, &[a_rule]).unwrap();

        assert!(
            !outcome.rebuilt,
            "a pure removal must take the incremental path"
        );
        assert!(ds.named_graphs.contains(&quad(g, a, q1, b)));
        assert!(
            !ds.named_graphs.contains(&quad(g, a, q2, b)),
            "removed rule's derived fact must be gone"
        );
    }

    #[test]
    fn test_apply_ruleset_diff_mixed_add_remove_is_incremental() {
        let (mut ds, g, a, b, base1, base2, base3) = setup_store();
        let q1 = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/q1".to_string(),
            )));
        let q2 = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/q2".to_string(),
            )));
        let q3 = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/q3".to_string(),
            )));
        let a_rule = derive_rule(g, base1, q1);
        let b_rule = derive_rule(g, base2, q2);
        let c_rule = derive_rule(g, base3, q3);
        let mut reasoner =
            IncrementalReasoner::new(vec![a_rule.clone(), b_rule.clone()], &mut ds).unwrap();

        let outcome = apply_ruleset_diff(&mut reasoner, &mut ds, &[a_rule, c_rule]).unwrap();

        assert!(
            !outcome.rebuilt,
            "a mixed add+remove with no interaction must take the incremental path"
        );
        assert!(ds.named_graphs.contains(&quad(g, a, q1, b)));
        assert!(
            !ds.named_graphs.contains(&quad(g, a, q2, b)),
            "removed rule's derived fact must be gone"
        );
        assert!(ds.named_graphs.contains(&quad(g, a, q3, b)));
    }

    /// An addition that #474's `apply_rule_insertions` rejects
    /// (`NotStratifiable`, because an existing rule negates the new rule's
    /// head) must still succeed from the caller's point of view via the
    /// full-rebuild fallback.
    #[test]
    fn test_apply_ruleset_diff_falls_back_on_not_stratifiable() {
        let (mut ds, g, a, b, _base1, _base2, _base3) = setup_store();
        let p = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/p".to_string(),
            )));
        let blocked = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/blocked".to_string(),
            )));
        let flag = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/flag".to_string(),
            )));
        let source = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/source".to_string(),
            )));
        ds.named_graphs.add_quad(quad(g, a, p, b));

        // Existing rule: flag(x,y) :- p(x,y), NOT blocked(x,y)
        let flag_rule = Rule {
            head: RuleHead::NormalHead(QuadPattern {
                graph: Term::Resource(g),
                subject: Term::Variable("x".to_string()),
                predicate: Term::Resource(flag),
                object: Term::Variable("y".to_string()),
            }),
            body: vec![
                RuleAtom::PositivePattern(QuadPattern {
                    graph: Term::Resource(g),
                    subject: Term::Variable("x".to_string()),
                    predicate: Term::Resource(p),
                    object: Term::Variable("y".to_string()),
                }),
                RuleAtom::NotPattern(QuadPattern {
                    graph: Term::Resource(g),
                    subject: Term::Variable("x".to_string()),
                    predicate: Term::Resource(blocked),
                    object: Term::Variable("y".to_string()),
                }),
            ],
        };
        let mut reasoner = IncrementalReasoner::new(vec![flag_rule.clone()], &mut ds).unwrap();
        assert!(
            ds.named_graphs.contains(&quad(g, a, flag, b)),
            "flag should be derived before the conflicting addition"
        );

        // New rule: blocked(x,y) :- source(x,y) -- an existing rule (flag)
        // negates `blocked`, so `apply_rule_insertions` alone would reject
        // this with NotStratifiable.
        let blocked_rule = derive_rule(g, source, blocked);
        ds.named_graphs.add_quad(quad(g, a, source, b));

        let outcome =
            apply_ruleset_diff(&mut reasoner, &mut ds, &[flag_rule, blocked_rule]).unwrap();

        assert!(
            outcome.rebuilt,
            "conflicting addition must fall back to a full rebuild"
        );
        assert!(
            ds.named_graphs.contains(&quad(g, a, blocked, b)),
            "blocked must be derived by the new rule after the rebuild"
        );
        assert!(
            !ds.named_graphs.contains(&quad(g, a, flag, b)),
            "flag must no longer hold: NOT blocked is now false, matching a from-scratch rebuild"
        );
    }

    #[test]
    fn test_apply_ruleset_diff_unchanged_is_noop() {
        let (mut ds, g, a, b, base1, base2, _base3) = setup_store();
        let q1 = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/q1".to_string(),
            )));
        let q2 = ds
            .resources
            .add_node_resource(RdfResource::Iri(IriReference(
                "http://example.org/q2".to_string(),
            )));
        let a_rule = derive_rule(g, base1, q1);
        let b_rule = derive_rule(g, base2, q2);
        let mut reasoner =
            IncrementalReasoner::new(vec![a_rule.clone(), b_rule.clone()], &mut ds).unwrap();

        let outcome = apply_ruleset_diff(&mut reasoner, &mut ds, &[a_rule, b_rule]).unwrap();

        assert!(!outcome.rebuilt, "an unchanged ruleset must be a no-op");
        assert!(ds.named_graphs.contains(&quad(g, a, q1, b)));
        assert!(ds.named_graphs.contains(&quad(g, a, q2, b)));
    }
}
