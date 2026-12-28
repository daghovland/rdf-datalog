/*
Copyright (C) 2025 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

use super::bgp::{eval_triple_pattern, resolve_match_term, MatchTerm};
use super::solutions::{partial_subs_equal, psv_eq};
use super::*;
use crate::profile;

/// Evaluate a property path pattern against the datastore, extending one solution.
/// Zero-hop ("identity") solutions for a path pattern: subject and object
/// must denote the same node. Used by `?` (`ZeroOrOne`) and by the `k == 0`
/// case of bounded repetition (`{0}`, `{0,m}`).
///
/// Per SPARQL 1.1's arbitrary-length-path semantics, when both endpoints are
/// unbound variables the zero-length path connects every node `x` that
/// appears (as a subject or object) in the active graph to itself — see
/// [`graph_nodes`]. When the active graph is itself an unbound `GRAPH ?g`
/// variable, this also enumerates every named graph, binding `?g` per node
/// (mirroring the non-path-pattern `GRAPH ?g` binding behaviour in
/// `eval_triple_pattern_core`). See
/// <https://github.com/daghovland/rdf-datalog/issues/203>.
pub(crate) fn zero_hop_solutions(
    subject_term: &Term,
    object_term: &Term,
    sub: &PartialSub,
    datastore: &Datastore,
    active_graph: &ActiveGraph,
) -> Vec<PartialSub> {
    let s_gel = resolve_term_to_gel(subject_term, sub, datastore);
    let o_gel = resolve_term_to_gel(object_term, sub, datastore);
    match (s_gel, o_gel) {
        // Both bound: must be equal
        (Some(s), Some(o)) if s == o => vec![sub.clone()],
        // Both bound but distinct: no zero-hop solution
        (Some(_), Some(_)) => Vec::new(),
        // Subject bound, object unbound: bind object = subject
        (Some(s), None) => {
            if let Term::Variable(v) = object_term {
                let mut new_sub = sub.clone();
                new_sub.insert(v.clone(), PartialSubValue::Computed(s));
                vec![new_sub]
            } else {
                Vec::new()
            }
        }
        // Object bound, subject unbound: bind subject = object
        (None, Some(o)) => {
            if let Term::Variable(v) = subject_term {
                let mut new_sub = sub.clone();
                new_sub.insert(v.clone(), PartialSubValue::Computed(o));
                vec![new_sub]
            } else {
                Vec::new()
            }
        }
        // Both unbound: one solution per node in the active graph, with
        // subject = object = that node.
        (None, None) => match (subject_term, object_term) {
            (Term::Variable(sv), Term::Variable(ov)) => {
                zero_hop_all_nodes(sv, ov, sub, datastore, active_graph)
            }
            _ => Vec::new(),
        },
    }
}

/// All distinct RDF terms appearing as a subject or object of some quad in
/// graph `graph` (`None` = every graph, matching [`Datastore::quads_matching`]'s
/// wildcard convention).
pub(crate) fn graph_nodes(
    datastore: &Datastore,
    graph: Option<GraphElementId>,
) -> HashSet<GraphElement> {
    datastore
        .quads_matching(graph, None, None, None)
        .into_iter()
        .flat_map(|q| {
            [
                datastore.resources.get_graph_element(q.subject).clone(),
                datastore.resources.get_graph_element(q.obj).clone(),
            ]
        })
        .collect()
}

/// Every distinct graph id that owns at least one quad (used to enumerate an
/// unbound `GRAPH ?g` variable). Includes the default graph id if it holds
/// any quads, matching the existing (non-path-pattern) `GRAPH ?g` binding
/// behaviour in `eval_triple_pattern_core`, which likewise scans with an
/// unconstrained graph argument.
///
/// Under a query with `FROM`/`FROM NAMED` clauses, only the query's
/// `FROM NAMED` graphs are returned (issue #897, see
/// `super::named_graph_allowed`).
pub(crate) fn distinct_graph_ids(datastore: &Datastore) -> HashSet<GraphElementId> {
    datastore
        .quads_matching(None, None, None, None)
        .into_iter()
        .map(|q| q.triple_id)
        .filter(|&id| named_graph_allowed(id))
        .collect()
}

/// All distinct RDF terms appearing as a subject or object in any of the
/// graphs `graphs` (each a [`graph_nodes`] graph argument) — the node set of
/// their merge. See `ActiveGraph::scan`.
fn merged_graph_nodes(
    datastore: &Datastore,
    graphs: &[Option<GraphElementId>],
) -> HashSet<GraphElement> {
    graphs
        .iter()
        .flat_map(|&g| graph_nodes(datastore, g))
        .collect()
}

/// Zero-hop solutions when both path endpoints are unbound variables:
/// bind `subj_var = obj_var = x` for every node `x` in the active graph. If
/// `active_graph` is an unbound `GRAPH ?g` variable, iterate every named
/// graph and bind `?g` accordingly (see [`distinct_graph_ids`]).
pub(crate) fn zero_hop_all_nodes(
    subj_var: &str,
    obj_var: &str,
    sub: &PartialSub,
    datastore: &Datastore,
    active_graph: &ActiveGraph,
) -> Vec<PartialSub> {
    let push_for_graph = |results: &mut Vec<PartialSub>,
                          graph_binding: Option<(&str, GraphElementId)>,
                          nodes: HashSet<GraphElement>| {
        for gel in nodes {
            let mut new_sub = sub.clone();
            if let Some((gvar, id)) = graph_binding {
                new_sub.insert(gvar.to_string(), PartialSubValue::Interned(id));
            }
            new_sub.insert(subj_var.to_string(), PartialSubValue::Computed(gel.clone()));
            new_sub.insert(obj_var.to_string(), PartialSubValue::Computed(gel));
            results.push(new_sub);
        }
    };

    let mut results = Vec::new();
    match active_graph {
        ActiveGraph::Variable(gvar) if sub.get(gvar).and_then(|v| v.to_id(datastore)).is_none() => {
            for gid in distinct_graph_ids(datastore) {
                let nodes = graph_nodes(datastore, Some(gid));
                push_for_graph(&mut results, Some((gvar, gid)), nodes);
            }
        }
        // Every other case binds no graph variable: the node set of the
        // graphs `ActiveGraph::scan` covers — one graph for `Fixed`/bound
        // `Variable`, the whole store at once for `Union` (#834), the
        // merge of the `FROM` graphs for `Merge` (#897). The `HashSet`
        // already dedups nodes, so no separate dedup is needed here the way
        // `eval_triple_pattern_core` needs one for quads.
        _ => {
            let scan = active_graph.scan(sub, datastore);
            let nodes = merged_graph_nodes(datastore, &scan.graphs);
            push_for_graph(&mut results, None, nodes);
        }
    }
    results
}

/// Evaluate a bounded/unbounded repetition path (`p{n}`, `p{n,m}`, `p{n,}`,
/// `p{,m}`).
///
/// Unlike `ZeroOrMore`/`OneOrMore`, which use arbitrary-length-path
/// (fixed-point/BFS) semantics — one solution per reachable pair, regardless
/// of how many distinct walks connect it — bounded repetition uses ordinary
/// sequence (join) semantics: `p{k}` is evaluated as a `k`-fold sequence of
/// `p`, so distinct walks of the same length produce distinct (duplicate)
/// solutions. This matches the W3C property-path test expectations (e.g.
/// `data-diamond.ttl` has two distinct 2-hop walks from `:a` to `:z`, and
/// `:a :p{2} ?z` is expected to produce two solutions with `?z = :z`, not
/// one) — see
/// <https://github.com/daghovland/rdf-datalog/issues/203>.
///
/// For an unbounded lower-bounded range (`{n,}`, `max == None`), this is
/// evaluated as `p{n}` followed by `p*`: exactly `n` hops (preserving walk
/// multiplicity, and safe on cyclic data since it's a fixed number of
/// joins) followed by zero-or-more further hops (fixed-point reachability,
/// so cycles don't cause non-termination or multiplicity blow-up).
pub(crate) fn eval_repeat_path(
    subject_term: &Term,
    inner: &PropertyPath,
    object_term: &Term,
    sub: PartialSub,
    range: (usize, Option<usize>),
    ctx: EvalCtx,
) -> Result<Vec<PartialSub>, ExecError> {
    let (min, max) = range;
    match max {
        Some(max_n) => {
            if min > max_n {
                return Ok(Vec::new());
            }
            // Issue #697: one `"Repeat"` node per `k`, bounded by the
            // query's own `{min,max}` range, not by data size. `k == 0`
            // goes through `eval_exact_repeat`'s `zero_hop_solutions`
            // path, which never touches `pending_children` at all — clear
            // it explicitly before each `k` (rather than relying solely on
            // `eval_path_pattern`'s own entry-guard, which that path never
            // reaches) so `take_pending_children` below is always correct,
            // not just for `k > 0`'s `Sequence`-routed case.
            let profiling = profile::is_active();
            let mut results = Vec::new();
            let mut k_nodes: Vec<profile::ProfileNode> = Vec::new();
            for k in min..=max_n {
                ctx.deadline.check()?;
                if profiling {
                    profile::clear_pending_children();
                }
                let t0 = profiling.then(profile::now);
                let k_results =
                    eval_exact_repeat(subject_term, inner, object_term, sub.clone(), k, ctx)?;
                if let Some(t0) = t0 {
                    let children = profile::take_pending_children();
                    k_nodes.push(profile::ProfileNode::new(
                        "Repeat",
                        Some(format!("{{{k}}}")),
                        1,
                        k_results.len(),
                        t0.elapsed(),
                        children,
                    ));
                }
                results.extend(k_results);
            }
            if profiling {
                profile::set_pending_children(k_nodes);
            }
            Ok(results)
        }
        None => {
            // {min,} == inner{min} / inner*
            let mut steps: Vec<PropertyPath> = (0..min).map(|_| inner.clone()).collect();
            steps.push(PropertyPath::ZeroOrMore(Box::new(inner.clone())));
            let seq = PropertyPath::Sequence(steps);
            eval_path_pattern(subject_term, &seq, object_term, sub, ctx)
        }
    }
}

/// Evaluate `inner{k}` for an exact, non-negative repeat count `k`.
pub(crate) fn eval_exact_repeat(
    subject_term: &Term,
    inner: &PropertyPath,
    object_term: &Term,
    sub: PartialSub,
    k: usize,
    ctx: EvalCtx,
) -> Result<Vec<PartialSub>, ExecError> {
    if k == 0 {
        Ok(zero_hop_solutions(
            subject_term,
            object_term,
            &sub,
            ctx.datastore,
            ctx.active_graph,
        ))
    } else {
        let steps: Vec<PropertyPath> = (0..k).map(|_| inner.clone()).collect();
        let seq = PropertyPath::Sequence(steps);
        eval_path_pattern(subject_term, &seq, object_term, sub, ctx)
    }
}

pub(crate) fn eval_path_pattern(
    subject_term: &Term,
    path: &PropertyPath,
    object_term: &Term,
    sub: PartialSub,
    ctx: EvalCtx,
) -> Result<Vec<PartialSub>, ExecError> {
    let datastore = ctx.datastore;
    let active_graph = ctx.active_graph;
    let deadline = ctx.deadline;
    // Issue #697: establish the invariant every arm below relies on —
    // `pending_children` holds exactly what THIS call set, nothing left
    // over from an unrelated earlier call (e.g. a sibling step evaluated
    // just before this one). A composite arm (`Sequence`, `Alternative`,
    // `ZeroOrOne`, `ZeroOrMore`/`OneOrMore`) re-sets it before returning;
    // a leaf arm (`Iri`, `NegatedSet`) does nothing further, so it stays
    // cleared — correctly reporting "no children" rather than leaking a
    // stale value. No-op when no profiler is active, or while suspended
    // (see `crate::profile::SuspendGuard`) — same one-check cost as every
    // other instrumentation site.
    if profile::is_active() {
        profile::clear_pending_children();
    }
    match path {
        PropertyPath::Iri(gel) => {
            let tp = TriplePattern {
                subject: subject_term.clone(),
                predicate: Term::Constant(gel.clone()),
                object: object_term.clone(),
            };
            eval_triple_pattern(&tp, &sub, None, ctx)
        }

        PropertyPath::Sequence(steps) => {
            if steps.is_empty() {
                return Ok(vec![sub]);
            }
            // Chain: introduce fresh bridge variables for intermediate nodes.
            // Each bridge variable is freshly generated (see
            // `fresh_bridge_var`) rather than named positionally, so nested
            // `Sequence` evaluations (e.g. from `eval_repeat_path`'s `{n,}`
            // desugaring) can never collide with an outer `Sequence`'s own
            // bridge/target variables (issue #203, W3C `pp04`).
            let mut current_subject = subject_term.clone();
            let mut current_subs = vec![sub];
            let n = steps.len();
            let mut bridge_names: Vec<String> = Vec::new();
            // Issue #697: one `"Step"` node per static step, in order —
            // bounded by the query's own step count, not by data size.
            // Each step's inner `eval_path_pattern` call runs once per row
            // in `current_subs` (the step's own fan-in, which can grow
            // beyond 1 as earlier steps fan out) — the same per-row-body
            // shape `Optional` has, so each row's node is merged via
            // `profile::merge_children` into one aggregate per step before
            // moving to the next step, mirroring `Optional`'s "merge
            // immediately, re-set once at the end" discipline.
            let profiling = profile::is_active();
            let mut step_nodes: Vec<profile::ProfileNode> = Vec::new();
            for (i, step) in steps.iter().enumerate() {
                let current_object = if i + 1 == n {
                    object_term.clone()
                } else {
                    let name = fresh_bridge_var();
                    bridge_names.push(name.clone());
                    Term::Variable(name)
                };
                let mut next_subs = Vec::new();
                let mut merged_step: Vec<profile::ProfileNode> = Vec::new();
                for s in current_subs {
                    deadline.check()?;
                    let t0 = profiling.then(profile::now);
                    let extended =
                        eval_path_pattern(&current_subject, step, &current_object, s, ctx)?;
                    if let Some(t0) = t0 {
                        let row_children = profile::take_pending_children();
                        let node = profile::ProfileNode::new(
                            "Step",
                            Some(format!("Step {}: {:?}", i + 1, step)),
                            1,
                            extended.len(),
                            t0.elapsed(),
                            row_children,
                        );
                        profile::merge_children(&mut merged_step, vec![node]);
                    }
                    next_subs.extend(extended);
                }
                // `merged_step` is empty iff this step had zero rows to
                // evaluate (an earlier step already produced no results) —
                // no node for a step that never ran, rather than a
                // misleading zero-invocation placeholder.
                step_nodes.extend(merged_step);
                current_subs = next_subs;
                current_subject = current_object;
            }
            if profiling {
                profile::set_pending_children(step_nodes);
            }
            // Remove internal bridge variables from each solution
            Ok(current_subs
                .into_iter()
                .map(|mut s| {
                    for name in &bridge_names {
                        s.remove(name);
                    }
                    s
                })
                .collect())
        }

        PropertyPath::Alternative(left, right) => {
            // Issue #697: one `"Left"`/`"Right"` node per branch, mirroring
            // `components.rs`'s `Union` arm (same shape: two independent
            // sub-evaluations, each contributing one node to the pending
            // slot via `set_pending_children` — not `profile::finish`,
            // since we're below any `eval_components_budgeted` frame
            // here).
            let profiling = profile::is_active();
            let left_t0 = profiling.then(profile::now);
            let mut left_subs =
                eval_path_pattern(subject_term, left, object_term, sub.clone(), ctx)?;
            let left_node = left_t0.map(|t0| {
                let children = profile::take_pending_children();
                profile::ProfileNode::new(
                    "Left",
                    Some(format!("{left:?}")),
                    1,
                    left_subs.len(),
                    t0.elapsed(),
                    children,
                )
            });

            let right_t0 = profiling.then(profile::now);
            let right_subs = eval_path_pattern(subject_term, right, object_term, sub, ctx)?;
            let right_node = right_t0.map(|t0| {
                let children = profile::take_pending_children();
                profile::ProfileNode::new(
                    "Right",
                    Some(format!("{right:?}")),
                    1,
                    right_subs.len(),
                    t0.elapsed(),
                    children,
                )
            });

            if let (Some(l), Some(r)) = (left_node, right_node) {
                profile::set_pending_children(vec![l, r]);
            }

            left_subs.extend(right_subs);
            Ok(left_subs)
        }

        PropertyPath::Inverse(inner) => {
            // Swap subject and object. Transparent for profiling: `inner`'s
            // recursive call manages `pending_children` itself (or leaves
            // it cleared, per the entry guard above), so no extra node is
            // needed — `Inverse` has no cost or structure of its own.
            eval_path_pattern(object_term, inner, subject_term, sub, ctx)
        }

        PropertyPath::ZeroOrOne(inner) => {
            // Zero hops: subject == object. Cheap, non-recursive — no
            // profiling node of its own; only the one-hop branch (which
            // recurses into `inner`) gets one (issue #697).
            let zero_hop =
                zero_hop_solutions(subject_term, object_term, &sub, datastore, active_graph);
            let profiling = profile::is_active();
            let t0 = profiling.then(profile::now);
            let one_hop = eval_path_pattern(subject_term, inner, object_term, sub, ctx)?;
            if let Some(t0) = t0 {
                let children = profile::take_pending_children();
                let node = profile::ProfileNode::new(
                    "OneHop",
                    Some(format!("{inner:?}")),
                    1,
                    one_hop.len(),
                    t0.elapsed(),
                    children,
                );
                profile::set_pending_children(vec![node]);
            }
            // Deduplicate (zero-hop and one-hop may produce the same solution).
            // Compare by resolved value: zero-hop bindings are `Computed` while
            // one-hop bindings from a BGP match are `Interned`, so the same
            // logical solution can appear in two representations (#141).
            let mut result = zero_hop;
            for s in one_hop {
                deadline.check()?;
                if !result.iter().any(|r| partial_subs_equal(r, &s, datastore)) {
                    result.push(s);
                }
            }
            Ok(result)
        }

        PropertyPath::OneOrMore(inner) => {
            // Issue #697: `transitive_closure`'s BFS suspends profiling
            // for its own duration (see `crate::profile::SuspendGuard` and
            // `transitive_closure`'s doc comment) — it calls
            // `eval_path_pattern` once per queue pop, proportional to
            // graph size, which would otherwise blow up the profile tree
            // (and defeat the "never per matched quad" granularity rule).
            // So this call site builds the ONE aggregate node itself, from
            // its own start/elapsed timing, with no children (there are
            // none — everything inside was suspended).
            let profiling = profile::is_active();
            let t0 = profiling.then(profile::now);
            let result = transitive_closure(subject_term, inner, object_term, sub, false, ctx)?;
            if let Some(t0) = t0 {
                let node = profile::ProfileNode::new(
                    "TransitiveClosure",
                    Some(format!("{inner:?}+")),
                    1,
                    result.len(),
                    t0.elapsed(),
                    Vec::new(),
                );
                profile::set_pending_children(vec![node]);
            }
            Ok(result)
        }

        PropertyPath::ZeroOrMore(inner) => {
            // See the `OneOrMore` arm above (#697) — identical, `*` vs `+`.
            let profiling = profile::is_active();
            let t0 = profiling.then(profile::now);
            let result = transitive_closure(subject_term, inner, object_term, sub, true, ctx)?;
            if let Some(t0) = t0 {
                let node = profile::ProfileNode::new(
                    "TransitiveClosure",
                    Some(format!("{inner:?}*")),
                    1,
                    result.len(),
                    t0.elapsed(),
                    Vec::new(),
                );
                profile::set_pending_children(vec![node]);
            }
            Ok(result)
        }

        PropertyPath::Repeat(inner, min, max) => {
            eval_repeat_path(subject_term, inner, object_term, sub, (*min, *max), ctx)
        }

        PropertyPath::NegatedSet(excluded) => {
            // Same graph scans as `eval_triple_pattern_core`'s core match —
            // see `ActiveGraph::scan` and issues #834/#897.
            let scan = active_graph.scan(&sub, datastore);
            let s_match = resolve_match_term(subject_term, &sub, datastore);
            let o_match = resolve_match_term(object_term, &sub, datastore);
            // See `MatchTerm`: an unsupported endpoint (e.g. a triple term)
            // or a never-interned constant must not silently degrade to an
            // unconstrained wildcard.
            if matches!(s_match, MatchTerm::Never) || matches!(o_match, MatchTerm::Never) {
                return Ok(Vec::new());
            }
            let s = s_match.into_query_arg();
            let o = o_match.into_query_arg();
            let excluded_ids: HashSet<GraphElementId> = excluded
                .iter()
                .filter_map(|gel| datastore.resources.resource_map.get(gel).copied())
                .collect();

            // Same triple-level dedup rationale as `eval_triple_pattern_core`:
            // under `Union` or a `Merge` of several graphs, the same
            // (subject, predicate, object) triple can be scanned once per
            // graph that holds it. See issues #834 and #897.
            let mut seen_triples: Option<
                HashSet<(GraphElementId, GraphElementId, GraphElementId)>,
            > = scan.dedup_triples.then(HashSet::new);

            let mut results = Vec::new();
            let quads = scan
                .graphs
                .iter()
                .flat_map(|&g| datastore.quads_matching(g, s, None, o));
            for quad in quads {
                deadline.check()?;
                if excluded_ids.contains(&quad.predicate) {
                    continue;
                }
                if let Some(seen) = &mut seen_triples {
                    if !seen.insert((quad.subject, quad.predicate, quad.obj)) {
                        continue;
                    }
                }
                let mut new_sub = sub.clone();
                let mut ok = true;
                if let Term::Variable(v) = subject_term {
                    let new_val = PartialSubValue::Interned(quad.subject);
                    match new_sub.get(v) {
                        Some(existing) if !psv_eq(existing, &new_val, datastore) => {
                            ok = false;
                        }
                        _ => {
                            new_sub.insert(v.clone(), new_val);
                        }
                    }
                }
                if let Term::Variable(v) = object_term {
                    let new_val = PartialSubValue::Interned(quad.obj);
                    match new_sub.get(v) {
                        Some(existing) if !psv_eq(existing, &new_val, datastore) => {
                            ok = false;
                        }
                        _ => {
                            new_sub.insert(v.clone(), new_val);
                        }
                    }
                }
                if ok {
                    results.push(new_sub);
                }
            }
            Ok(results)
        }
    }
}

/// Resolve a `Term` to a `GraphElement` using the current solution.
pub(crate) fn resolve_term_to_gel(
    term: &Term,
    sub: &PartialSub,
    datastore: &Datastore,
) -> Option<GraphElement> {
    match term {
        Term::Variable(v) => sub.get(v).map(|val| val.resolve(datastore)),
        Term::Constant(gel) => Some(gel.clone()),
        // Property paths over triple-term endpoints are out of scope for
        // phase R3 (#146); treat as unbound so no path steps match.
        Term::TripleTerm(_) => None,
    }
}

/// Compute transitive closure of `path` from `subject_term` to `object_term`.
///
/// `include_zero` = true for `*` (include starting node), false for `+`.
///
/// Strategy: BFS from the subject if it is bound (forward traversal).
/// If the subject is unbound and the object is bound, reverse BFS using ^path.
///
/// Issue #697: suspends profiling for its entire body. The BFS below calls
/// `eval_path_pattern` once per queue pop — proportional to graph size,
/// i.e. exactly the "never per matched quad" granularity
/// `crate::profile`'s module doc already rules out for BGP patterns — so
/// none of those recursive calls may record anything, no matter how deep
/// or structurally rich `path` is. The `OneOrMore`/`ZeroOrMore` call sites
/// in `eval_path_pattern` build the one aggregate `"TransitiveClosure"`
/// node from their own start/elapsed timing instead, once this function
/// returns and the guard drops.
pub(crate) fn transitive_closure(
    subject_term: &Term,
    path: &PropertyPath,
    object_term: &Term,
    sub: PartialSub,
    include_zero: bool,
    ctx: EvalCtx,
) -> Result<Vec<PartialSub>, ExecError> {
    let _suspend = profile::suspend_guard();
    let datastore = ctx.datastore;
    let active_graph = ctx.active_graph;
    let deadline = ctx.deadline;
    // An unbound `GRAPH ?g`: evaluate the closure once per named graph,
    // with `?g` bound and the active graph fixed to that graph. Without
    // this, the BFS below would follow steps through every graph at once
    // (a path could hop from one named graph into another) and never bind
    // `?g` in its results. `distinct_graph_ids` limits the graphs to the
    // query's `FROM NAMED` graphs when it has dataset clauses (#897). The
    // both-ends-unbound branch below fans out the same way (#203); this
    // covers the bound-endpoint branches too.
    if let ActiveGraph::Variable(gvar) = active_graph {
        if sub.get(gvar).and_then(|v| v.to_id(datastore)).is_none() {
            let mut results = Vec::new();
            for gid in distinct_graph_ids(datastore) {
                let mut scoped_sub = sub.clone();
                scoped_sub.insert(gvar.clone(), PartialSubValue::Interned(gid));
                let scoped_graph = ActiveGraph::Fixed(gid);
                results.extend(transitive_closure(
                    subject_term,
                    path,
                    object_term,
                    scoped_sub,
                    include_zero,
                    ctx.with_active_graph(&scoped_graph),
                )?);
            }
            return Ok(results);
        }
    }

    let subject_gel = resolve_term_to_gel(subject_term, &sub, datastore);
    let object_gel = resolve_term_to_gel(object_term, &sub, datastore);

    // Enumerate all nodes reachable from each concrete starting point
    // by doing BFS with the inner path as a single-hop traversal.
    // Forward BFS: returns all nodes reachable from start_gel.
    // For `include_zero` (p*): includes start_gel itself.
    // For `!include_zero` (p+): excludes start_gel.
    //
    // Issue #372: this `while` loop is the classic "runaway SPARQL query"
    // vector — a transitive-closure property path with no useful bound can
    // do a large amount of work on a big/dense graph before the `visited`
    // cycle guard makes it terminate. Checked every iteration (not batched):
    // it is a whole BGP-shaped `eval_path_pattern` call per pop, so the
    // relative overhead of one extra `Instant::now()` per iteration is
    // negligible next to that.
    let reachable_from = |start_gel: GraphElement| -> Result<Vec<GraphElement>, ExecError> {
        let mut visited: HashSet<GraphElement> = HashSet::new();
        let mut queue = vec![start_gel.clone()];
        while let Some(current) = queue.pop() {
            deadline.check()?;
            let current_term = Term::Constant(current.clone());
            let next_subs = eval_path_pattern(
                &current_term,
                path,
                &Term::Variable("__tc_next".to_string()),
                sub.clone(),
                ctx,
            )?;
            for s in next_subs {
                if let Some(next_val) = s.get("__tc_next") {
                    let next_gel = next_val.resolve(datastore);
                    if visited.insert(next_gel.clone()) {
                        queue.push(next_gel);
                    }
                }
            }
        }
        if include_zero {
            visited.insert(start_gel);
        }
        Ok(visited.into_iter().collect())
    };

    match (subject_gel, object_gel) {
        (Some(s_gel), Some(o_gel)) => {
            // Both bound: check if object is reachable from subject
            let reachable = reachable_from(s_gel)?;
            if reachable.contains(&o_gel) {
                Ok(vec![sub])
            } else {
                Ok(Vec::new())
            }
        }
        (Some(s_gel), None) => {
            // Subject bound, object unbound: enumerate all reachable nodes
            let reachable = reachable_from(s_gel)?;
            if let Term::Variable(obj_var) = object_term {
                Ok(reachable
                    .into_iter()
                    .map(|gel| {
                        let mut new_sub = sub.clone();
                        new_sub.insert(obj_var.clone(), PartialSubValue::Computed(gel));
                        new_sub
                    })
                    .collect())
            } else {
                Ok(Vec::new())
            }
        }
        (None, Some(o_gel)) => {
            // Object bound, subject unbound: BFS backwards using inverse path.
            // `visited` collects nodes that can reach o_gel in ≥1 hops.
            // For `include_zero` (p*) also include o_gel itself (0 hops).
            let inverse_path = PropertyPath::Inverse(Box::new(path.clone()));
            let reachable = {
                let mut visited: HashSet<GraphElement> = HashSet::new();
                let mut queue = vec![o_gel.clone()];
                while let Some(current) = queue.pop() {
                    deadline.check()?;
                    let current_term = Term::Constant(current.clone());
                    let next_subs = eval_path_pattern(
                        &current_term,
                        &inverse_path,
                        &Term::Variable("__tc_prev".to_string()),
                        sub.clone(),
                        ctx,
                    )?;
                    for s in next_subs {
                        if let Some(prev_val) = s.get("__tc_prev") {
                            let prev_gel = prev_val.resolve(datastore);
                            if visited.insert(prev_gel.clone()) {
                                queue.push(prev_gel);
                            }
                        }
                    }
                }
                if include_zero {
                    visited.insert(o_gel);
                }
                visited
            };
            if let Term::Variable(subj_var) = subject_term {
                Ok(reachable
                    .into_iter()
                    .map(|gel| {
                        let mut new_sub = sub.clone();
                        new_sub.insert(subj_var.clone(), PartialSubValue::Computed(gel));
                        new_sub
                    })
                    .collect())
            } else {
                Ok(Vec::new())
            }
        }
        (None, None) => {
            // Both unbound: enumerate all nodes reachable from any node in
            // each active graph. For each subject node, find all objects
            // reachable from it. This is expensive; for now use the
            // bound-subject BFS for each node.
            //
            // When `active_graph` is an unbound `GRAPH ?g` variable, this
            // must range over every named graph and bind `?g` per graph
            // (rather than collapsing to a single unscoped, un-bound scan,
            // which silently left `?g` unbound in every produced solution —
            // see https://github.com/daghovland/rdf-datalog/issues/203,
            // W3C `pp35`).
            let (subj_var, obj_var) = match (subject_term, object_term) {
                (Term::Variable(s), Term::Variable(o)) => (s, o),
                _ => return Ok(Vec::new()),
            };

            let reachable_from_in = |start_gel: GraphElement,
                                     base_sub: &PartialSub,
                                     ag: &ActiveGraph|
             -> Result<Vec<GraphElement>, ExecError> {
                let mut visited: HashSet<GraphElement> = HashSet::new();
                let mut queue = vec![start_gel.clone()];
                while let Some(current) = queue.pop() {
                    deadline.check()?;
                    let current_term = Term::Constant(current.clone());
                    let next_subs = eval_path_pattern(
                        &current_term,
                        path,
                        &Term::Variable("__tc_next".to_string()),
                        base_sub.clone(),
                        ctx.with_active_graph(ag),
                    )?;
                    for s in next_subs {
                        if let Some(next_val) = s.get("__tc_next") {
                            let next_gel = next_val.resolve(datastore);
                            if visited.insert(next_gel.clone()) {
                                queue.push(next_gel);
                            }
                        }
                    }
                }
                if include_zero {
                    visited.insert(start_gel);
                }
                Ok(visited.into_iter().collect())
            };

            // One (base_sub, resolved_active_graph, graphs) tuple per
            // scope to scan; `graphs` are the `graph_nodes` arguments whose
            // merged node set seeds that scope's BFS.
            let graph_scopes: Vec<(PartialSub, ActiveGraph, Vec<Option<GraphElementId>>)> =
                match active_graph {
                    ActiveGraph::Variable(v)
                        if sub.get(v).and_then(|val| val.to_id(datastore)).is_none() =>
                    {
                        distinct_graph_ids(datastore)
                            .into_iter()
                            .map(|id| {
                                let mut s2 = sub.clone();
                                s2.insert(v.clone(), PartialSubValue::Interned(id));
                                (s2, ActiveGraph::Fixed(id), vec![Some(id)])
                            })
                            .collect()
                    }
                    // Unlike `Variable` with an unbound `?g` (which fans
                    // out into one scope per named graph, each binding a
                    // different `?g`), every other case carries no
                    // variable to bind, so it gets exactly one scope over
                    // the graphs `ActiveGraph::scan` covers: one graph for
                    // `Fixed`/bound `Variable` (none if the bound graph is
                    // outside the query's `FROM NAMED` graphs), every graph
                    // unconstrained for `Union` (#834), the `FROM` graphs
                    // for `Merge` (#897).
                    _ => {
                        let scan = active_graph.scan(&sub, datastore);
                        if scan.graphs.is_empty() {
                            Vec::new()
                        } else {
                            vec![(sub.clone(), active_graph.clone(), scan.graphs)]
                        }
                    }
                };

            let mut results = Vec::new();
            for (base_sub, ag, graphs) in graph_scopes {
                let all_subjects = merged_graph_nodes(datastore, &graphs);
                for s_gel in all_subjects {
                    // The Cartesian-product-shaped outer loop this function
                    // description already flags as "expensive" — check here
                    // too, not just inside the inner BFS, so a query with
                    // many subject nodes but a cheap per-subject BFS still
                    // gets bounded (#372).
                    deadline.check()?;
                    let reachable = reachable_from_in(s_gel.clone(), &base_sub, &ag)?;
                    for o_gel in reachable {
                        let mut new_sub = base_sub.clone();
                        new_sub.insert(subj_var.clone(), PartialSubValue::Computed(s_gel.clone()));
                        new_sub.insert(obj_var.clone(), PartialSubValue::Computed(o_gel));
                        if !results
                            .iter()
                            .any(|r| partial_subs_equal(r, &new_sub, datastore))
                        {
                            results.push(new_sub);
                        }
                    }
                }
            }
            Ok(results)
        }
    }
}

// ── Aggregate helpers ─────────────────────────────────────────────────────────
