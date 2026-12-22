use std::collections::HashMap;

use ingress::{GraphElement, IriReference, RdfResource};

use crate::RmlError;
use crate::ast::{
    FunctionCall, LogicalSourceRef, MappingDocument, ObjectMap, TermMap, TermType, TriplesMap,
};
use crate::functions::resolve_builtin;
use crate::plan::{
    FormatFunction, FunctionCallLogic, GenerationLogic, JoinAlgorithm, JoinCondition, LogicalJoin,
    LogicalPlan, LogicalProjection, LogicalScan, OutputAttr, ParamSource, TermPattern,
};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// Choose between the two join tiers described in `RML_SQL_PLAN.md`'s
/// "Efficient joins" section: a database-side `SqlPushdown` when both sides
/// are SQL sources on the same connection, otherwise the source-agnostic
/// Rust-side `HashJoin` (`RML_JOIN_PLAN.md`). Pure and independently
/// testable — see [#354](https://github.com/daghovland/rdf-datalog/issues/354).
///
/// `SqlConnection::MsSql` is deliberately excluded from `SqlPushdown`, even
/// when both sides share the same connection: `sources/sql.rs`'s pushdown
/// helpers (`quote_identifier`, `discover_columns`'s `LIMIT 0`) are written
/// for SQLite/Postgres's dialect and aren't valid T-SQL (bracket quoting,
/// `TOP 0`). A MS SQL Server to MS SQL Server join falls back to
/// `HashJoin` instead — correctness over an optimization this issue didn't
/// need. See [#845](https://github.com/daghovland/rdf-datalog/issues/845)
/// and the MS SQL Server pushdown follow-up,
/// [#850](https://github.com/daghovland/rdf-datalog/issues/850).
pub fn choose_join_algorithm(
    child_source: &LogicalSourceRef,
    parent_source: &LogicalSourceRef,
) -> JoinAlgorithm {
    match (child_source, parent_source) {
        (LogicalSourceRef::Sql(c), LogicalSourceRef::Sql(p))
            if c.connection == p.connection
                && !matches!(c.connection, crate::ast::SqlConnection::MsSql(_)) =>
        {
            JoinAlgorithm::SqlPushdown
        }
        _ => JoinAlgorithm::HashJoin,
    }
}

pub fn translate(mapping: &MappingDocument) -> Result<Vec<LogicalPlan>, RmlError> {
    let parent_by_id: HashMap<&IriReference, &TriplesMap> =
        mapping.triples_maps.iter().map(|tm| (&tm.id, tm)).collect();

    let mut plans = Vec::new();
    for tm in &mapping.triples_maps {
        translate_triples_map(tm, &parent_by_id, &mut plans)?;
    }
    Ok(plans)
}

fn make_scan(tm: &TriplesMap) -> LogicalPlan {
    LogicalPlan::Scan(LogicalScan {
        source: tm.logical_source.source.clone(),
        reference_formulation: tm.logical_source.reference_formulation.clone(),
        iterator: tm.logical_source.iterator.clone(),
    })
}

/// Convert a parameter's own value-producing `TermMap` (restricted to
/// Template/Reference/Constant — see `docs/plans/RML_FNML_PLAN.md`) into a
/// `ParamSource`. A nested `FunctionCall` here is function composition,
/// deferred per the plan.
fn term_map_to_param_source(term_map: &TermMap) -> Result<ParamSource, RmlError> {
    match term_map {
        TermMap::Constant(elem) => Ok(ParamSource::Constant(elem.clone())),
        TermMap::Template(t) => Ok(ParamSource::Template(t.clone())),
        TermMap::Reference(r) => Ok(ParamSource::Reference(r.clone())),
        TermMap::FunctionCall(fc) => Err(RmlError::UnknownFunction(format!(
            "nested function composition is not supported (parameter value depends on {})",
            fc.function_iri.0
        ))),
    }
}

fn function_call_to_logic(
    fc: &FunctionCall,
    term_type: TermType,
    language: Option<String>,
    datatype: Option<IriReference>,
) -> Result<GenerationLogic, RmlError> {
    let function = resolve_builtin(&fc.function_iri)
        .ok_or_else(|| RmlError::UnknownFunction(fc.function_iri.0.clone()))?;
    let params = fc
        .parameters
        .iter()
        .map(|p| Ok((p.param_iri.clone(), term_map_to_param_source(&p.value_map)?)))
        .collect::<Result<Vec<_>, RmlError>>()?;
    Ok(GenerationLogic::Function(FunctionCallLogic {
        function,
        params,
        term_type,
        language,
        datatype,
    }))
}

fn term_map_to_logic(
    term_map: &TermMap,
    term_type: TermType,
    om: Option<&ObjectMap>,
) -> Result<GenerationLogic, RmlError> {
    let language = om.and_then(|o| o.language.clone());
    let datatype = om.and_then(|o| o.datatype.clone());
    match term_map {
        TermMap::Constant(elem) => Ok(GenerationLogic::Constant(elem.clone())),
        TermMap::Template(t) => Ok(GenerationLogic::Dynamic(FormatFunction {
            pattern: TermPattern::Template(t.clone()),
            term_type,
            language,
            datatype,
        })),
        TermMap::Reference(r) => Ok(GenerationLogic::Dynamic(FormatFunction {
            pattern: TermPattern::Reference(r.clone()),
            term_type,
            language,
            datatype,
        })),
        TermMap::FunctionCall(fc) => function_call_to_logic(fc, term_type, language, datatype),
    }
}

fn translate_triples_map(
    tm: &TriplesMap,
    parent_by_id: &HashMap<&IriReference, &TriplesMap>,
    plans: &mut Vec<LogicalPlan>,
) -> Result<(), RmlError> {
    let subject_logic =
        term_map_to_logic(&tm.subject_map.term_map, tm.subject_map.term_type, None)?;

    // One plan per predicate × object pair in each PredicateObjectMap
    for pom in &tm.predicate_object_maps {
        for (pred_map, pred_type) in &pom.predicate_maps {
            let pred_logic = term_map_to_logic(pred_map, *pred_type, None)?;
            for obj_map in &pom.object_maps {
                let (input, obj_logic) = match &obj_map.parent_triples_map {
                    Some(parent_id) => {
                        let parent_tm = parent_by_id.get(parent_id).ok_or_else(|| {
                            RmlError::MappingParse(format!(
                                "unknown rml:parentTriplesMap {parent_id:?}"
                            ))
                        })?;
                        let conditions: Vec<JoinCondition> = obj_map
                            .join_conditions
                            .iter()
                            .map(|jc| JoinCondition {
                                left_column: jc.child.clone(),
                                right_column: jc.parent.clone(),
                            })
                            .collect();
                        let join_obj_logic = term_map_to_logic(
                            &parent_tm.subject_map.term_map,
                            parent_tm.subject_map.term_type,
                            None,
                        )?;
                        let algorithm = choose_join_algorithm(
                            &tm.logical_source.source,
                            &parent_tm.logical_source.source,
                        );
                        let join = LogicalPlan::Join(LogicalJoin {
                            left: Box::new(make_scan(tm)),
                            right: Box::new(make_scan(parent_tm)),
                            conditions,
                            algorithm,
                        });
                        (join, join_obj_logic)
                    }
                    None => (
                        make_scan(tm),
                        term_map_to_logic(&obj_map.term_map, obj_map.term_type, Some(obj_map))?,
                    ),
                };

                let mut attrs = vec![
                    (OutputAttr::Subject, subject_logic.clone()),
                    (OutputAttr::Predicate, pred_logic.clone()),
                    (OutputAttr::Object, obj_logic),
                ];

                // Graph from subject map or predicate-object map (first wins)
                if let Some(gm) = tm
                    .subject_map
                    .graph_maps
                    .iter()
                    .chain(pom.graph_maps.iter())
                    .next()
                {
                    let g_logic = term_map_to_logic(&gm.term_map, TermType::Iri, None)?;
                    attrs.push((OutputAttr::Graph, g_logic));
                }

                plans.push(LogicalPlan::Projection(LogicalProjection {
                    input: Box::new(input),
                    attrs,
                }));
            }
        }
    }

    // rml:class shorthands: one plan per class, predicate = rdf:type, object = class IRI
    for class_iri in &tm.subject_map.classes {
        let pred_elem =
            GraphElement::NodeOrEdge(RdfResource::Iri(IriReference(RDF_TYPE.to_string())));
        let obj_elem = GraphElement::NodeOrEdge(RdfResource::Iri(class_iri.clone()));
        let attrs = vec![
            (OutputAttr::Subject, subject_logic.clone()),
            (OutputAttr::Predicate, GenerationLogic::Constant(pred_elem)),
            (OutputAttr::Object, GenerationLogic::Constant(obj_elem)),
        ];
        plans.push(LogicalPlan::Projection(LogicalProjection {
            input: Box::new(make_scan(tm)),
            attrs,
        }));
    }

    Ok(())
}
