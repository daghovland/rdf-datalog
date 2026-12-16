/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Translate parsed SHACL shapes into stratified Datalog rules.
//!
//! # Encoding
//!
//! Every derived fact goes into the working (data-clone) store as a triple with a
//! *synthetic* predicate IRI from `vocab::int_*` / `vocab::viol_*`.  No synthetic
//! IRI ever collides with real data because they all start with `urn:dagalog:shacl:`.
//!
//! After `evaluate_rules` runs, any triple whose predicate is in `viol_preds` is one
//! `ValidationResult`.
//!
//! # Cross-graph safety
//!
//! IRIs read from the **shapes** store are stored as plain `String`s in `ParsedShape`.
//! Before use in a rule body, they are re-interned into the **working** store via
//! `graph::intern_iri`.  A shapes-store `GraphElementId` is never used in a rule.
//!
//! The sole exception is `InnerShapeRef::shapes_id`, which is passed back to the
//! shapes store only (never inserted into a data-store triple or rule body directly).

use crate::ViolMeta;
use crate::evaluate::regex_with_flags;
use crate::graph;
use crate::shapes::{ElemValue, NodeKindValue, ParsedShape, PropConstraint, Target};
use crate::vocab::*;
use dag_rdf::query::get_default_graph_pattern;
use dag_rdf::{Datastore, GraphElement, GraphElementId, QuadPattern, RdfLiteral, Term};
use datalog::types::{Rule, RuleAtom, RuleHead};
use ingress::{RDF_TYPE, RDFS_SUB_CLASS_OF};
use sparql_parser::ast::{BinaryOp, Expression, UnaryOp};

// ── Entry point ───────────────────────────────────────────────────────────────

/// `(rules, viol_preds)` — see [`shapes_to_rules`]'s doc comment. Named so
/// clippy's `type_complexity` lint doesn't flag the nested `Vec<(_, _)>`
/// inside a `Result`.
type RulesAndViolPreds = (Vec<Rule>, Vec<(GraphElementId, ViolMeta)>);

/// Translate all parsed shapes into Datalog rules.
///
/// Returns `(rules, viol_preds)`.  Every triple `(n, p, v)` in the working store
/// after `evaluate_rules` where `p` is one of `viol_preds` is one `ValidationResult`,
/// with metadata given by the paired `ViolMeta` (the producing shape's `sh:severity`,
/// IRI, `sh:message`, the property path if any, and the constraint-component IRI).
pub fn shapes_to_rules(
    parsed: &[ParsedShape],
    shapes: &Datastore,
    data: &Datastore,
    work: &mut Datastore,
) -> Result<RulesAndViolPreds, String> {
    let true_id = graph::intern_iri(work, INT_TRUE);
    let nil_id = graph::intern_iri(work, INT_NIL);
    let rdf_type_id = graph::intern_iri(work, RDF_TYPE);

    let mut rules: Vec<Rule> = Vec::new();
    let mut viol_preds: Vec<(GraphElementId, ViolMeta)> = Vec::new();

    for shape in parsed {
        // sh:deactivated — a deactivated shape produces no results from any of
        // its constraints (SHACL §3). Skip rule generation for it entirely,
        // including its targets, so it never even becomes eligible for
        // violation reporting. See #262.
        if shape.deactivated {
            continue;
        }

        let si = shape.idx;
        let target_pred = graph::intern_iri(work, &int_target(si));

        // Target rules
        rules.extend(target_rules(shape, target_pred, true_id, data, work)?);

        // Property shape constraints
        for prop in &shape.property_shapes {
            // A property shape can itself carry sh:deactivated (independent of
            // the parent node shape's flag). See #262.
            if prop.deactivated {
                continue;
            }
            let path_id = crate::path::resolve_one_path(work, &prop.path, si, prop.idx);
            for (ci, constraint) in prop.constraints.iter().enumerate() {
                let key = (si, prop.idx, ci);
                let new = prop_constraint_rules(
                    constraint,
                    key,
                    Some(path_id),
                    target_pred,
                    true_id,
                    nil_id,
                    rdf_type_id,
                    &mut rules,
                    work,
                );
                viol_preds.extend(new.into_iter().map(|v| {
                    (
                        v,
                        ViolMeta::new_with_overrides(
                            shapes,
                            shape,
                            prop.shapes_id,
                            Some(prop.path.clone()),
                            constraint.component_iri(),
                            prop.severity.clone(),
                            prop.message.clone(),
                        ),
                    )
                }));
            }
        }

        // Node-level (pathless) constraints — sh:class/sh:hasValue/sh:in declared
        // directly on the shape (no sh:path). The rule body checks the constraint
        // directly against the focus-node variable instead of a path-traversed
        // value variable. See #260.
        for (ci, constraint) in shape.node_constraints.iter().enumerate() {
            let key = (si, NODE_LEVEL_PI_BASE + ci, 0);
            let new = prop_constraint_rules(
                constraint,
                key,
                None,
                target_pred,
                true_id,
                nil_id,
                rdf_type_id,
                &mut rules,
                work,
            );
            viol_preds.extend(new.into_iter().map(|v| {
                (
                    v,
                    ViolMeta::new(
                        shapes,
                        shape,
                        shape.shapes_id,
                        None,
                        constraint.component_iri(),
                    ),
                )
            }));
        }

        // sh:nodeKind at node-shape (pathless) level — a dedicated
        // `ParsedShape::node_kind` field (not routed through
        // `node_constraints`/`prop_constraint_rules` above, see #260), so
        // handled directly here with the same `node_kind_expr` builder used
        // for the property-shape-scoped case. sh:value for a node-shape-
        // scoped violation is the focus node itself (#310/#312). Mirrors the
        // `viol_node_kind(shape.idx, usize::MAX)` IRI previously minted by
        // `evaluate::eval_all` for this same field. See
        // docs/plans/EXPRESSION_PLAN.md Phase E4 / #62.
        if let Some(nk) = &shape.node_kind {
            let viol = graph::intern_iri(work, &viol_node_kind(si, usize::MAX));
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    Term::Variable("n".into()),
                    Term::Resource(viol),
                    Term::Variable("n".into()),
                )),
                body: vec![
                    pos(
                        Term::Variable("n".into()),
                        Term::Resource(target_pred),
                        Term::Resource(true_id),
                    ),
                    RuleAtom::FilterAtom(Expression::Unary(
                        UnaryOp::Not,
                        Box::new(node_kind_expr("n", nk)),
                    )),
                ],
            });
            viol_preds.push((
                viol,
                ViolMeta::new(shapes, shape, shape.shapes_id, None, CC_NODE_KIND),
            ));
        }

        // sh:closed — handled in lib.rs::pre_compute_violations (queries original data graph
        // before any Datalog materialisation, avoiding synthetic-predicate contamination).

        // sh:not — evaluated directly in evaluate.rs::eval_all (see #258): the
        // negated inner shape may use constraints (datatype, pattern, ranges, ...)
        // that cannot be expressed as Datalog rule bodies, so full inner-shape
        // conformance is checked via `shape_conforms_for_node` before any
        // Datalog materialisation, the same way sh:xone already was.

        // sh:and — evaluated directly in evaluate.rs::eval_all: reports ONE
        // sh:AndConstraintComponent violation (sourced from the enclosing
        // shape) when any inner shape fails to conform, via
        // `shape_conforms_for_node` — rather than generating Datalog rules
        // per inner branch/constraint, which used to leak that branch's own
        // constraint component instead of sh:and's. See
        // https://github.com/daghovland/rdf-datalog/issues/309.

        // sh:or — evaluated directly in evaluate.rs::eval_all (see #258), for the
        // same reason as sh:not above.

        // sh:xone — evaluated directly in evaluate.rs::eval_all (requires counting
        // conforming sub-shapes; see `eval_xone`).
    }

    Ok((rules, viol_preds))
}

// ── Target rules ──────────────────────────────────────────────────────────────

fn target_rules(
    shape: &ParsedShape,
    target_pred: GraphElementId,
    true_id: GraphElementId,
    data: &Datastore,
    work: &mut Datastore,
) -> Result<Vec<Rule>, String> {
    let mut rules = Vec::new();
    for target in &shape.targets {
        match target {
            Target::Node(elem) => {
                let node_id = intern_elem(elem, work);
                rules.push(fact(node_id, target_pred, true_id));
            }
            Target::Class(class_iri) | Target::ImplicitClass(class_iri) => {
                // Resolved as ground facts (rather than a single `?n rdf:type
                // $class` rule) so the `rdfs:subClassOf*` closure required by
                // SHACL spec §2.1.3.1 applies here too — `work` still equals
                // the original data graph at this point in the pipeline, so
                // querying it directly is safe and matches
                // `crate::class_target_instances`, the same helper the
                // direct-evaluation path (`data_targets`) uses. See #312.
                for node_id in crate::class_target_instances(work, class_iri) {
                    rules.push(fact(node_id, target_pred, true_id));
                }
            }
            Target::SubjectsOf(pred_iri) => {
                let pred_id = graph::intern_iri(work, pred_iri);
                rules.push(Rule {
                    head: RuleHead::NormalHead(dgp(
                        Term::Variable("n".into()),
                        Term::Resource(target_pred),
                        Term::Resource(true_id),
                    )),
                    body: vec![pos(
                        Term::Variable("n".into()),
                        Term::Resource(pred_id),
                        Term::Variable("o".into()),
                    )],
                });
            }
            Target::ObjectsOf(pred_iri) => {
                let pred_id = graph::intern_iri(work, pred_iri);
                rules.push(Rule {
                    head: RuleHead::NormalHead(dgp(
                        Term::Variable("n".into()),
                        Term::Resource(target_pred),
                        Term::Resource(true_id),
                    )),
                    body: vec![pos(
                        Term::Variable("s".into()),
                        Term::Resource(pred_id),
                        Term::Variable("n".into()),
                    )],
                });
            }
            Target::Sparql(sq) => {
                // Resolved as ground facts, like Target::Class above — and,
                // crucially, executed against `data` (the pristine store),
                // never `work`: by the time `target_rules` runs, `work`
                // already carries synthetic `urn:dagalog:shacl:*` triples
                // from `pre_compute_violations` (sh:closed, Phase 2
                // constraints), and an arbitrary SPARQL target query (unlike
                // Target::Class's fixed rdf:type/rdfs:subClassOf* pattern)
                // could easily match those and make the target set depend on
                // which other shapes happened to run first. An execution-time
                // failure is a hard `Err` here, the same as `data_targets`'s
                // identical `Target::Sparql` arm — see
                // [#522](https://github.com/daghovland/rdf-datalog/issues/522)
                // (this was previously a warn-and-skip; see #54 for the
                // original scope decision that deferred fixing it).
                let elems =
                    crate::sparql_constraints::eval_sparql_target(sq, data).map_err(|e| {
                        format!(
                            "sh:target SPARQLTarget query failed for shape {:?}: {e}",
                            shape.iri
                        )
                    })?;
                for elem in elems {
                    let node_id = work.add_resource(elem);
                    rules.push(fact(node_id, target_pred, true_id));
                }
            }
        }
    }
    Ok(rules)
}

// ── Property constraint rules ─────────────────────────────────────────────────

/// Returns the violation predicate IDs produced for this constraint.
/// `key = (shape_idx, prop_idx, constraint_idx)` for unique IRI names.
#[allow(clippy::too_many_arguments)]
fn prop_constraint_rules(
    constraint: &PropConstraint,
    key: (usize, usize, usize),
    path_id: Option<GraphElementId>,
    target_pred: GraphElementId,
    true_id: GraphElementId,
    nil_id: GraphElementId,
    rdf_type_id: GraphElementId,
    rules: &mut Vec<Rule>,
    work: &mut Datastore,
) -> Vec<GraphElementId> {
    let (si, pi, ci) = key;

    // sh:minCount / sh:maxCount are Property constraint components (spec §4.2):
    // they only make sense with a sh:path. A node-level (pathless) shape carrying
    // one is not meaningful — skip it rather than fabricate a self-cardinality
    // semantics. See #260.
    if path_id.is_none()
        && matches!(
            constraint,
            PropConstraint::MinCount(_) | PropConstraint::MaxCount(_)
        )
    {
        log::debug!(
            "sh:minCount/sh:maxCount without sh:path (node-level) is not meaningful; skipping ({si},{pi},{ci})"
        );
        return vec![];
    }

    // Value variable + optional path-traversal atom shared across the
    // Datalog-translated constraint types below. For a property-shape
    // constraint (`path_id = Some`), the value being tested is reached via
    // `path(node_var, value_var)`; for a node-level (pathless) constraint
    // (`path_id = None`), the value being tested IS the focus node itself,
    // so `value_var` is aliased to `"n"` and no path atom is emitted. See #260.
    let value_var: &str = if path_id.is_some() { "v" } else { "n" };
    let path_atom = |node_var: &str| -> Option<RuleAtom> {
        path_id.map(|pid| {
            pos(
                Term::Variable(node_var.into()),
                Term::Resource(pid),
                Term::Variable(value_var.into()),
            )
        })
    };

    match constraint {
        // §4.2.1 sh:minCount
        PropConstraint::MinCount(0) => vec![],
        PropConstraint::MinCount(n) => {
            // n >= 1: has_val(node, true) :- target(node), N pairwise-distinct
            // values of `path` co-occur on `node`. For n = 1 this degenerates to
            // exactly the original single-value existence check (no inequality
            // atoms at all). Violation fires when the target node does NOT have
            // N distinct values, i.e. fewer than N values are present.
            let has_val = graph::intern_iri(work, &int_has_val(si, pi));
            let ok_body = n_distinct_values_body(*n, "n", target_pred, true_id, path_id.unwrap());
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    Term::Variable("n".into()),
                    Term::Resource(has_val),
                    Term::Resource(true_id),
                )),
                body: ok_body,
            });
            let viol = graph::intern_iri(work, &viol_min_count(si, pi));
            // violation: target(n), NOT has_val(n)
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    Term::Variable("n".into()),
                    Term::Resource(viol),
                    Term::Resource(nil_id),
                )),
                body: vec![
                    pos(
                        Term::Variable("n".into()),
                        Term::Resource(target_pred),
                        Term::Resource(true_id),
                    ),
                    neg(
                        Term::Variable("n".into()),
                        Term::Resource(has_val),
                        Term::Resource(true_id),
                    ),
                ],
            });
            vec![viol]
        }

        // §4.2.2 sh:maxCount
        PropConstraint::MaxCount(0) => {
            let viol = graph::intern_iri(work, &viol_max_count(si, pi));
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    Term::Variable("n".into()),
                    Term::Resource(viol),
                    Term::Variable("v".into()),
                )),
                body: vec![
                    pos(
                        Term::Variable("n".into()),
                        Term::Resource(target_pred),
                        Term::Resource(true_id),
                    ),
                    pos(
                        Term::Variable("n".into()),
                        Term::Resource(path_id.unwrap()),
                        Term::Variable("v".into()),
                    ),
                ],
            });
            vec![viol]
        }
        PropConstraint::MaxCount(n) => {
            // maxCount N ≥ 1: violation iff N+1 pairwise-distinct values co-occur
            // on the target node's `path`. For N = 1 this degenerates to exactly
            // the original two-distinct-values check.
            let viol = graph::intern_iri(work, &viol_max_count(si, pi));
            let body = n_distinct_values_body(*n + 1, "n", target_pred, true_id, path_id.unwrap());
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    Term::Variable("n".into()),
                    Term::Resource(viol),
                    Term::Resource(true_id),
                )),
                body,
            });
            vec![viol]
        }

        // §4.1.1 sh:class
        //
        // A value node conforms to sh:class C if it has rdf:type C, or
        // rdf:type of any (transitive) rdfs:subClassOf-subclass of C, per
        // SHACL's "SHACL instance" definition — no external OWL-RL/RDFS
        // reasoner required, just the transitive closure of subclass edges
        // already present in the data graph. See
        // <https://github.com/daghovland/rdf-datalog/issues/265>.
        //
        // Encoded as a reflexive-transitive "is-subclass-or-self-of C"
        // predicate (`subclass_star`), recursively defined over
        // rdfs:subClassOf, then joined against rdf:type:
        //   subclass_star(C, true).
        //   subclass_star(X, true) :- X rdfsSubClassOf Y, subclass_star(Y, true).
        //   has_class(v, true) :- v rdf:type X, subclass_star(X, true).
        PropConstraint::Class(class_iri) => {
            let class_id = graph::intern_iri(work, class_iri);
            let rdfs_sub_class_of_id = graph::intern_iri(work, RDFS_SUB_CLASS_OF);
            let subclass_star = graph::intern_iri(
                work,
                &format!("urn:dagalog:shacl:subClassStar:{si}:{pi}:{ci}"),
            );
            // Reflexive base case: C is trivially a "subclass-or-self" of C,
            // so a direct rdf:type C still conforms exactly as before.
            rules.push(fact(class_id, subclass_star, true_id));
            // Recursive case: X is subclass_star of C if X directly
            // rdfs:subClassOf some Y that is itself subclass_star of C.
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    Term::Variable("x".into()),
                    Term::Resource(subclass_star),
                    Term::Resource(true_id),
                )),
                body: vec![
                    pos(
                        Term::Variable("x".into()),
                        Term::Resource(rdfs_sub_class_of_id),
                        Term::Variable("y".into()),
                    ),
                    pos(
                        Term::Variable("y".into()),
                        Term::Resource(subclass_star),
                        Term::Resource(true_id),
                    ),
                ],
            });
            // helper: value IS an instance of class (directly or via subclass closure)
            let has_class =
                graph::intern_iri(work, &format!("urn:dagalog:shacl:hasClass:{si}:{pi}:{ci}"));
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    Term::Variable("v".into()),
                    Term::Resource(has_class),
                    Term::Resource(true_id),
                )),
                body: vec![
                    pos(
                        Term::Variable("v".into()),
                        Term::Resource(rdf_type_id),
                        Term::Variable("t".into()),
                    ),
                    pos(
                        Term::Variable("t".into()),
                        Term::Resource(subclass_star),
                        Term::Resource(true_id),
                    ),
                ],
            });
            let viol = graph::intern_iri(work, &viol_class(si, pi));
            let mut body = vec![pos(
                Term::Variable("n".into()),
                Term::Resource(target_pred),
                Term::Resource(true_id),
            )];
            body.extend(path_atom("n"));
            body.push(neg(
                Term::Variable(value_var.into()),
                Term::Resource(has_class),
                Term::Resource(true_id),
            ));
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    Term::Variable("n".into()),
                    Term::Resource(viol),
                    Term::Variable(value_var.into()),
                )),
                body,
            });
            vec![viol]
        }

        // §4.8.2 sh:hasValue
        PropConstraint::HasValue(elem) => {
            let val_id = intern_elem(elem, work);
            let has_val = graph::intern_iri(work, &int_has_val(si, pi));
            // Property shape: has_val(n) :- target(n), [n, path, specific_val]
            // Node-level (#260): the focus node itself must BE specific_val, so
            // the head/body are grounded on val_id directly rather than a
            // path-traversed value variable — has_val(val_id) :- target(val_id).
            let (head_node, has_val_body) = match path_id {
                Some(pid) => (
                    Term::Variable("n".into()),
                    vec![
                        pos(
                            Term::Variable("n".into()),
                            Term::Resource(target_pred),
                            Term::Resource(true_id),
                        ),
                        pos(
                            Term::Variable("n".into()),
                            Term::Resource(pid),
                            Term::Resource(val_id),
                        ),
                    ],
                ),
                None => (
                    Term::Resource(val_id),
                    vec![pos(
                        Term::Resource(val_id),
                        Term::Resource(target_pred),
                        Term::Resource(true_id),
                    )],
                ),
            };
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    head_node,
                    Term::Resource(has_val),
                    Term::Resource(true_id),
                )),
                body: has_val_body,
            });
            let viol = graph::intern_iri(work, &viol_has_value(si, pi));
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    Term::Variable("n".into()),
                    Term::Resource(viol),
                    Term::Resource(nil_id),
                )),
                body: vec![
                    pos(
                        Term::Variable("n".into()),
                        Term::Resource(target_pred),
                        Term::Resource(true_id),
                    ),
                    neg(
                        Term::Variable("n".into()),
                        Term::Resource(has_val),
                        Term::Resource(true_id),
                    ),
                ],
            });
            vec![viol]
        }

        // §4.8.3 sh:in
        PropConstraint::In(allowed) => {
            let in_list = graph::intern_iri(work, &int_in_list(si, pi));
            for elem in allowed {
                let val_id = intern_elem(elem, work);
                rules.push(fact(val_id, in_list, true_id));
            }
            let viol = graph::intern_iri(work, &viol_in(si, pi));
            let mut body = vec![pos(
                Term::Variable("n".into()),
                Term::Resource(target_pred),
                Term::Resource(true_id),
            )];
            body.extend(path_atom("n"));
            body.push(neg(
                Term::Variable(value_var.into()),
                Term::Resource(in_list),
                Term::Resource(true_id),
            ));
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    Term::Variable("n".into()),
                    Term::Resource(viol),
                    Term::Variable(value_var.into()),
                )),
                body,
            });
            vec![viol]
        }

        // §4.1.3 sh:nodeKind — ported to a FilterAtom-guarded Datalog rule.
        // See docs/plans/EXPRESSION_PLAN.md Phase E4 / #62: `ISIRI`/`ISBLANK`/
        // `ISLITERAL` match `GraphElement` variants directly (no lossy string
        // conversion, no comparison-error edge cases), so this is a clean 1:1
        // with the shared `matches_node_kind` helper — which stays, since
        // `constraint_conforms` (the recursive sh:and/or/not/xone/node/
        // qualifiedValueShape conformance checker) still calls it directly.
        PropConstraint::NodeKind(nk) => {
            let viol = graph::intern_iri(work, &viol_node_kind(si, pi));
            let mut body = vec![pos(
                Term::Variable("n".into()),
                Term::Resource(target_pred),
                Term::Resource(true_id),
            )];
            body.extend(path_atom("n"));
            body.push(RuleAtom::FilterAtom(Expression::Unary(
                UnaryOp::Not,
                Box::new(node_kind_expr(value_var, nk)),
            )));
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    Term::Variable("n".into()),
                    Term::Resource(viol),
                    Term::Variable(value_var.into()),
                )),
                body,
            });
            vec![viol]
        }

        // §4.4.4 sh:languageIn — ported to a FilterAtom-guarded Datalog rule.
        // See docs/plans/EXPRESSION_PLAN.md Phase E4 / #62: `LANG()` returns
        // `""` for any non-`LangLiteral` value without erroring, and
        // `LANGMATCHES("", tag)` is `false` for every concrete tag, so "not a
        // language-tagged literal ⇒ violates" (#266/#303) falls out of the
        // SPARQL semantics with no special-casing. `lang_matches` (the shared
        // helper) stays, since `constraint_conforms` still calls it directly.
        PropConstraint::LanguageIn(tags) => {
            let viol = graph::intern_iri(work, &viol_language_in(si, pi));
            let mut body = vec![pos(
                Term::Variable("n".into()),
                Term::Resource(target_pred),
                Term::Resource(true_id),
            )];
            body.extend(path_atom("n"));
            body.push(RuleAtom::FilterAtom(Expression::Unary(
                UnaryOp::Not,
                Box::new(language_in_expr(value_var, tags)),
            )));
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    Term::Variable("n".into()),
                    Term::Resource(viol),
                    Term::Variable(value_var.into()),
                )),
                body,
            });
            vec![viol]
        }

        // §4.1.2 sh:datatype — ported to a FilterAtom-guarded Datalog rule
        // (#631, following #62/#632's Phase E4 pattern).
        // `DATATYPE(v) = D` alone would miss #325's lexical-well-formedness
        // requirement (a `TypedLiteral` tagged `D` whose lexical form doesn't
        // actually parse under `D`, e.g. `"aldi"^^xsd:integer`, must still
        // violate) — `IS_LEXICALLY_VALID` is a non-standard internal
        // extension added specifically for this (see its doc comment in
        // sparql_parser/src/execute/functions.rs) that ports
        // `has_datatype`/`is_well_formed_lexical`'s exact per-datatype-IRI
        // checks without changing `DATATYPE()`'s own spec-correct semantics.
        // `has_datatype`/`is_well_formed_lexical` themselves stay in
        // evaluate.rs — still used by `constraint_conforms`.
        PropConstraint::Datatype(dt_iri) => {
            let viol = graph::intern_iri(work, &viol_datatype(si, pi));
            let mut body = vec![pos(
                Term::Variable("n".into()),
                Term::Resource(target_pred),
                Term::Resource(true_id),
            )];
            body.extend(path_atom("n"));
            body.push(RuleAtom::FilterAtom(Expression::Unary(
                UnaryOp::Not,
                Box::new(Expression::Binary(
                    Box::new(Expression::Binary(
                        Box::new(Expression::FunctionCall(
                            "DATATYPE".into(),
                            vec![Expression::Variable(value_var.into())],
                        )),
                        BinaryOp::Eq,
                        Box::new(Expression::Constant(GraphElement::NodeOrEdge(
                            dag_rdf::RdfResource::Iri(ingress::IriReference(dt_iri.clone())),
                        ))),
                    )),
                    BinaryOp::And,
                    Box::new(Expression::FunctionCall(
                        "IS_LEXICALLY_VALID".into(),
                        vec![
                            Expression::Variable(value_var.into()),
                            Expression::Constant(GraphElement::NodeOrEdge(
                                dag_rdf::RdfResource::Iri(ingress::IriReference(dt_iri.clone())),
                            )),
                        ],
                    )),
                )),
            )));
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    Term::Variable("n".into()),
                    Term::Resource(viol),
                    Term::Variable(value_var.into()),
                )),
                body,
            });
            vec![viol]
        }

        // §4.3 value range — ported to FilterAtom-guarded Datalog rules
        // (#631). `FILTER(!(v <op> bound))` relies on the same
        // error-defaults-to-false-then-negates-to-true mechanics PR #632
        // established for sh:nodeKind/sh:languageIn: an incomparable pair
        // (per the now type-aware `compare_graph_elements`, #631) makes the
        // comparison evaluate to `None`, which `eval_expression_bool`'s
        // `Unary(Not, _)` arm treats as `false` before negating — i.e.
        // "cannot be validly compared to the bound" correctly becomes a
        // violation (the same rule already applied to `sh:lessThan`, #303),
        // with no special-casing needed here.
        PropConstraint::MinInclusive(bound) => range_constraint_rule(
            bound,
            BinaryOp::Ge,
            &viol_min_inclusive(si, pi),
            value_var,
            target_pred,
            true_id,
            path_atom,
            rules,
            work,
        ),
        PropConstraint::MaxInclusive(bound) => range_constraint_rule(
            bound,
            BinaryOp::Le,
            &viol_max_inclusive(si, pi),
            value_var,
            target_pred,
            true_id,
            path_atom,
            rules,
            work,
        ),
        PropConstraint::MinExclusive(bound) => range_constraint_rule(
            bound,
            BinaryOp::Gt,
            &viol_min_exclusive(si, pi),
            value_var,
            target_pred,
            true_id,
            path_atom,
            rules,
            work,
        ),
        PropConstraint::MaxExclusive(bound) => range_constraint_rule(
            bound,
            BinaryOp::Lt,
            &viol_max_exclusive(si, pi),
            value_var,
            target_pred,
            true_id,
            path_atom,
            rules,
            work,
        ),

        // §4.4.3 sh:pattern — ported to a FilterAtom-guarded Datalog rule
        // (#631). `REGEX(STR(v), pattern, flags)` relies on #631's
        // `graph_element_to_string` widening (used by both `STR()` and
        // `REGEX()`'s text argument) to cover every literal kind, not just
        // string-shaped ones — matching `lexical_form`'s coverage. A blank
        // node value node still correctly always-violates: `STR()` returns
        // `None` for a blank node (`graph_element_to_string` only handles
        // literals/IRIs), so the inner `REGEX(...)` call errors, which
        // `Not(_)` — same mechanics as above — turns into `true`. An invalid
        // regex pattern is checked at rule-*generation* time (mirroring the
        // existing `evaluate::regex_with_flags`/`Regex::new` skip-with-
        // warning behavior) so a shape with a broken pattern still produces
        // no rule/no violations, rather than becoming "every value violates"
        // via the same error-to-true mechanics.
        PropConstraint::Pattern(pat, flags) => {
            let full_pat = regex_with_flags(pat, flags.as_deref());
            if let Err(e) = regex::Regex::new(&full_pat) {
                log::warn!("sh:pattern regex '{}' invalid: {e}", pat);
                return vec![];
            }
            let viol = graph::intern_iri(work, &viol_pattern(si, pi));
            let mut regex_args = vec![
                Expression::FunctionCall(
                    "STR".into(),
                    vec![Expression::Variable(value_var.into())],
                ),
                Expression::Constant(GraphElement::GraphLiteral(RdfLiteral::LiteralString(
                    pat.clone(),
                ))),
            ];
            if let Some(f) = flags {
                regex_args.push(Expression::Constant(GraphElement::GraphLiteral(
                    RdfLiteral::LiteralString(f.clone()),
                )));
            }
            let mut body = vec![pos(
                Term::Variable("n".into()),
                Term::Resource(target_pred),
                Term::Resource(true_id),
            )];
            body.extend(path_atom("n"));
            body.push(RuleAtom::FilterAtom(Expression::Unary(
                UnaryOp::Not,
                Box::new(Expression::FunctionCall("REGEX".into(), regex_args)),
            )));
            rules.push(Rule {
                head: RuleHead::NormalHead(dgp(
                    Term::Variable("n".into()),
                    Term::Resource(viol),
                    Term::Variable(value_var.into()),
                )),
                body,
            });
            vec![viol]
        }

        // §4.5.3 sh:lessThan / §4.5.4 sh:lessThanOrEquals — ported to
        // FilterAtom-guarded Datalog rules (#637, completing the #62/#631
        // scope split out in #637). Per spec, "... or where the two values
        // cannot be compared, there is a validation result" — an
        // incomparable pair (including cross-datatype, e.g. a number vs. a
        // date) violates just like a failed `<`/`<=`, which falls out of the
        // same error-defaults-to-false-then-negates-to-true mechanics used
        // by the range constraints above (`compare_graph_elements` is
        // type-aware per #631). See `less_than_constraint_rule`'s own doc
        // comment for how the spec's per-`(value, otherValue)`-failing-pair
        // multiplicity requirement (#343) — which a single fixed Datalog
        // rule head cannot produce by minting a fresh predicate per pair the
        // way the former Rust path did — is encoded instead.
        PropConstraint::LessThan(other_path) => less_than_constraint_rule(
            other_path,
            BinaryOp::Lt,
            &viol_less_than(si, pi),
            value_var,
            target_pred,
            true_id,
            path_atom,
            rules,
            work,
        ),
        PropConstraint::LessThanOrEquals(other_path) => less_than_constraint_rule(
            other_path,
            BinaryOp::Le,
            &viol_less_than_or_equals(si, pi),
            value_var,
            target_pred,
            true_id,
            path_atom,
            rules,
            work,
        ),

        // Phase 2 constraints — evaluated in evaluate.rs, skip here
        PropConstraint::MinLength(_)
        | PropConstraint::MaxLength(_)
        | PropConstraint::UniqueLang
        | PropConstraint::Equals(_)
        | PropConstraint::Disjoint(_)
        | PropConstraint::NodeShape(_)
        | PropConstraint::QualifiedValueShape { .. } => {
            vec![]
        }
    }
}

/// Build a `sh:minInclusive`/`sh:maxInclusive`/`sh:minExclusive`/
/// `sh:maxExclusive` FilterAtom rule: `FILTER(!(v <op> bound))`, where `op`
/// is the comparison that must hold for conformance (`>=` for
/// `sh:minInclusive`, etc.). If `bound` isn't a literal (a malformed shape —
/// per spec the bound must be a literal), mirrors
/// `evaluate::range_violates`'s `_ => true` fallback: every value node
/// unconditionally violates, via a constant-`true` FilterAtom rather than a
/// comparison.
#[allow(clippy::too_many_arguments)]
fn range_constraint_rule(
    bound: &ElemValue,
    op: BinaryOp,
    viol_iri: &str,
    value_var: &str,
    target_pred: GraphElementId,
    true_id: GraphElementId,
    path_atom: impl Fn(&str) -> Option<RuleAtom>,
    rules: &mut Vec<Rule>,
    work: &mut Datastore,
) -> Vec<GraphElementId> {
    let viol = graph::intern_iri(work, viol_iri);
    let mut body = vec![pos(
        Term::Variable("n".into()),
        Term::Resource(target_pred),
        Term::Resource(true_id),
    )];
    body.extend(path_atom("n"));
    let filter_expr = match elem_value_to_constant(bound) {
        Some(bound_const) => Expression::Unary(
            UnaryOp::Not,
            Box::new(Expression::Binary(
                Box::new(Expression::Variable(value_var.into())),
                op,
                Box::new(bound_const),
            )),
        ),
        None => Expression::Constant(GraphElement::GraphLiteral(RdfLiteral::BooleanLiteral(true))),
    };
    body.push(RuleAtom::FilterAtom(filter_expr));
    rules.push(Rule {
        head: RuleHead::NormalHead(dgp(
            Term::Variable("n".into()),
            Term::Resource(viol),
            Term::Variable(value_var.into()),
        )),
        body,
    });
    vec![viol]
}

/// Build a `sh:lessThan`/`sh:lessThanOrEquals` FilterAtom rule:
/// `FILTER(!(v <op> ov))`, with `ov` traversed via `other_path` — always a
/// simple predicate IRI per the SHACL spec (never a compound path), unlike
/// this constraint's own `sh:path`, which — per #260 — `path_atom`/
/// `value_var` already generalize over (a path-traversed value for a
/// property-shape constraint, or the focus node itself for a node-level
/// one).
///
/// # Per-pair violation multiplicity (#343)
///
/// Per <https://www.w3.org/TR/shacl/#LessThanConstraintComponent>'s
/// SPARQL-based validator (`?this $PATH ?value . ?this $lessThan
/// ?otherValue`, one result row per failing pair), a violation must be
/// reported once per failing `(value, otherValue)` pair, not once per
/// distinct `value` — so a value that fails against several `otherValue`s
/// produces that many (content-identical) results. The former hand-coded
/// Rust path (`evaluate.rs`, before #637) produced this by minting a fresh
/// violation predicate per derivation at runtime
/// (`vocab::viol_discriminated`); a single Datalog rule, translated once at
/// rule-*generation* time before any data is known, cannot mint predicates
/// like that.
///
/// Instead, this binds the derived violation quad's **graph** position —
/// otherwise unused by these synthetic marker triples, which every other
/// constraint always places in the default graph — to `?otherValue`. That
/// makes the full quad `(otherValue, focus, viol_pred, value)` the
/// discriminator: two distinct failing pairs sharing the same `(focus,
/// value)` (but a different `otherValue`) no longer collapse into one quad
/// under the store's full-quad dedup, exactly as the W3C suite's
/// `lessThan-002` fixture (#341) requires. `collect_violations`
/// (`shacl/src/lib.rs`) is widened to scan quads by predicate across *all*
/// graphs, not just the default graph, to pick these up — a safe superset,
/// since every violation predicate is a freshly-interned synthetic
/// `urn:dagalog:shacl:...` IRI that can never collide with a real named
/// graph already present in the data.
#[allow(clippy::too_many_arguments)]
fn less_than_constraint_rule(
    other_path: &str,
    op: BinaryOp,
    viol_iri: &str,
    value_var: &str,
    target_pred: GraphElementId,
    true_id: GraphElementId,
    path_atom: impl Fn(&str) -> Option<RuleAtom>,
    rules: &mut Vec<Rule>,
    work: &mut Datastore,
) -> Vec<GraphElementId> {
    let viol = graph::intern_iri(work, viol_iri);
    let other_path_id = graph::intern_iri(work, other_path);
    let mut body = vec![pos(
        Term::Variable("n".into()),
        Term::Resource(target_pred),
        Term::Resource(true_id),
    )];
    body.extend(path_atom("n"));
    body.push(pos(
        Term::Variable("n".into()),
        Term::Resource(other_path_id),
        Term::Variable("ov".into()),
    ));
    body.push(RuleAtom::FilterAtom(Expression::Unary(
        UnaryOp::Not,
        Box::new(Expression::Binary(
            Box::new(Expression::Variable(value_var.into())),
            op,
            Box::new(Expression::Variable("ov".into())),
        )),
    )));
    rules.push(Rule {
        head: RuleHead::NormalHead(QuadPattern {
            graph: Term::Variable("ov".into()),
            subject: Term::Variable("n".into()),
            predicate: Term::Resource(viol),
            object: Term::Variable(value_var.into()),
        }),
        body,
    });
    vec![viol]
}

/// Convert a shape-constraint bound `ElemValue` (e.g. the value of
/// `sh:minInclusive`) directly into a `GraphElement` constant, for use in a
/// `FilterAtom` expression — no `Datastore` interning needed since
/// `Expression::Constant` carries a value, not a `GraphElementId`. Returns
/// `None` for `ElemValue::BlankNode` (not a valid range-constraint bound
/// per spec; the caller falls back to "always violates", matching
/// `bound_to_comparable`'s existing `None` case).
fn elem_value_to_constant(elem: &ElemValue) -> Option<Expression> {
    match elem {
        ElemValue::Iri(iri) => Some(Expression::Constant(GraphElement::NodeOrEdge(
            dag_rdf::RdfResource::Iri(ingress::IriReference(iri.clone())),
        ))),
        ElemValue::BlankNode(_) => None,
        ElemValue::Literal {
            value,
            datatype,
            lang,
        } => {
            let lit = if let Some(lang) = lang {
                RdfLiteral::LangLiteral {
                    lang: lang.clone(),
                    literal: value.clone(),
                    direction: None,
                }
            } else if let Some(dt) = datatype {
                RdfLiteral::TypedLiteral {
                    type_iri: ingress::IriReference(dt.clone()),
                    literal: value.clone(),
                }
            } else {
                RdfLiteral::LiteralString(value.clone())
            };
            Some(Expression::Constant(GraphElement::GraphLiteral(lit)))
        }
    }
}

// ── Pattern / rule constructors ───────────────────────────────────────────────

fn dgp(s: Term, p: Term, o: Term) -> QuadPattern {
    get_default_graph_pattern(s, p, o)
}

fn pos(s: Term, p: Term, o: Term) -> RuleAtom {
    RuleAtom::PositivePattern(dgp(s, p, o))
}

fn neg(s: Term, p: Term, o: Term) -> RuleAtom {
    RuleAtom::NotPattern(dgp(s, p, o))
}

/// Build the SPARQL expression testing whether `value_var` matches an
/// `sh:nodeKind` value, mirroring `evaluate::matches_node_kind`'s semantics
/// exactly: `ISIRI`/`ISBLANK`/`ISLITERAL` on the `GraphElement` variant
/// directly, OR'd together for the composite kinds. See
/// docs/plans/EXPRESSION_PLAN.md Phase E4 / #62.
fn node_kind_expr(value_var: &str, nk: &NodeKindValue) -> Expression {
    let is_iri =
        || Expression::FunctionCall("ISIRI".into(), vec![Expression::Variable(value_var.into())]);
    let is_blank = || {
        Expression::FunctionCall(
            "ISBLANK".into(),
            vec![Expression::Variable(value_var.into())],
        )
    };
    let is_literal = || {
        Expression::FunctionCall(
            "ISLITERAL".into(),
            vec![Expression::Variable(value_var.into())],
        )
    };
    match nk {
        NodeKindValue::IRI => is_iri(),
        NodeKindValue::BlankNode => is_blank(),
        NodeKindValue::Literal => is_literal(),
        NodeKindValue::BlankNodeOrIRI => {
            Expression::Binary(Box::new(is_blank()), BinaryOp::Or, Box::new(is_iri()))
        }
        NodeKindValue::BlankNodeOrLiteral => {
            Expression::Binary(Box::new(is_blank()), BinaryOp::Or, Box::new(is_literal()))
        }
        NodeKindValue::IRIOrLiteral => {
            Expression::Binary(Box::new(is_iri()), BinaryOp::Or, Box::new(is_literal()))
        }
    }
}

/// Build the SPARQL expression testing whether `value_var` is a
/// language-tagged literal whose tag matches one of `tags`, mirroring
/// `evaluate::lang_matches`'s semantics: `LANGMATCHES(LANG(value_var), tag)`
/// OR'd across every allowed tag. `LANG()` returns `""` for any non-
/// `LangLiteral` value (literal or not) without erroring, and
/// `LANGMATCHES("", tag)` is `false` for every concrete tag, so a
/// non-language-tagged or non-literal value node correctly falls through to
/// "does not match" with no special-casing needed. An empty `tags` list
/// (not permitted by the SHACL grammar, but handled defensively here)
/// evaluates to the constant `false`, i.e. every value node violates. See
/// docs/plans/EXPRESSION_PLAN.md Phase E4 / #62.
fn language_in_expr(value_var: &str, tags: &[String]) -> Expression {
    let lang_matches = |tag: &str| {
        Expression::FunctionCall(
            "LANGMATCHES".into(),
            vec![
                Expression::FunctionCall(
                    "LANG".into(),
                    vec![Expression::Variable(value_var.into())],
                ),
                Expression::Constant(GraphElement::GraphLiteral(RdfLiteral::LiteralString(
                    tag.to_string(),
                ))),
            ],
        )
    };
    let mut tags_iter = tags.iter();
    let Some(first) = tags_iter.next() else {
        return Expression::Constant(GraphElement::GraphLiteral(RdfLiteral::BooleanLiteral(
            false,
        )));
    };
    tags_iter.fold(lang_matches(first), |acc, tag| {
        Expression::Binary(Box::new(acc), BinaryOp::Or, Box::new(lang_matches(tag)))
    })
}

/// Build the body atoms asserting that `count` pairwise-distinct values of
/// `path_id` co-occur on `node_var`, which must be a `target_pred` instance:
///
/// `target(node_var, true) ∧ path(node_var, v1) ∧ … ∧ path(node_var, v_count)
///   ∧ (vi ≠ vj for all 1 ≤ i < j ≤ count)`
///
/// `count = 0` yields just the target check (no path/inequality atoms);
/// `count = 1` yields the target check plus a single existence atom (no
/// inequalities, since there is nothing to compare).
///
/// This is the shared N-ary co-occurrence pattern behind both `sh:maxCount N`
/// (violation fires when `count = N+1` distinct values are found) and
/// `sh:minCount N` (an "ok" predicate fires when `count = N` distinct values
/// are found; the constraint is violated when that predicate does NOT hold).
/// See the "Cardinality for N > 1" section of `docs/plans/SHACL_PLAN.md`.
fn n_distinct_values_body(
    count: u64,
    node_var: &str,
    target_pred: GraphElementId,
    true_id: GraphElementId,
    path_id: GraphElementId,
) -> Vec<RuleAtom> {
    let vars: Vec<String> = (1..=count).map(|i| format!("{node_var}_v{i}")).collect();

    let mut body = vec![pos(
        Term::Variable(node_var.into()),
        Term::Resource(target_pred),
        Term::Resource(true_id),
    )];
    for v in &vars {
        body.push(pos(
            Term::Variable(node_var.into()),
            Term::Resource(path_id),
            Term::Variable(v.clone()),
        ));
    }
    for i in 0..vars.len() {
        for j in (i + 1)..vars.len() {
            body.push(RuleAtom::NotEqualsAtom(
                Term::Variable(vars[i].clone()),
                Term::Variable(vars[j].clone()),
            ));
        }
    }
    body
}

fn fact(s: GraphElementId, p: GraphElementId, o: GraphElementId) -> Rule {
    Rule {
        head: RuleHead::NormalHead(dgp(Term::Resource(s), Term::Resource(p), Term::Resource(o))),
        body: vec![],
    }
}

/// Intern an `ElemValue` into the working store and return its `GraphElementId`.
pub fn intern_elem(elem: &ElemValue, work: &mut Datastore) -> GraphElementId {
    use dag_rdf::{GraphElement, RdfLiteral, RdfResource};
    use ingress::IriReference as IngIri;
    match elem {
        ElemValue::Iri(iri) => graph::intern_iri(work, iri),
        ElemValue::BlankNode(n) => work
            .resources
            .add_node_resource(RdfResource::AnonymousBlankNode(*n)),
        ElemValue::Literal {
            value,
            datatype,
            lang,
        } => {
            let lit = if let Some(lang) = lang {
                RdfLiteral::LangLiteral {
                    lang: lang.clone(),
                    literal: value.clone(),
                    direction: None,
                }
            } else if let Some(dt) = datatype {
                RdfLiteral::TypedLiteral {
                    type_iri: IngIri(dt.clone()),
                    literal: value.clone(),
                }
            } else {
                RdfLiteral::LiteralString(value.clone())
            };
            work.resources.add_resource(GraphElement::GraphLiteral(lit))
        }
    }
}
