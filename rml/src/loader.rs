use std::path::Path;

use dag_rdf::{Datastore, GraphElementId, RdfLiteral, RdfResource};
use ingress::{GraphElement, IriReference};
use turtle::{parse_turtle, parse_turtle_with_base};

use crate::RmlError;
use crate::ast::{
    FunctionCall, FunctionParameter, GraphMap, JoinConditionRef, LogicalSource, LogicalSourceRef,
    MappingDocument, ObjectMap, PredicateObjectMap, ReferenceFormulation, SqlConnection, SqlQuery,
    SqlSourceRef, SubjectMap, TermMap, TermType, TriplesMap,
};
use crate::functions::{FNML_FUNCTION_VALUE, FNO_EXECUTES};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const RML: &str = "http://w3id.org/rml/";
const QL: &str = "http://semweb.mmlab.be/ns/ql#";

fn rml(local: &str) -> String {
    format!("{RML}{local}")
}

fn ql(local: &str) -> String {
    format!("{QL}{local}")
}

/// Load an RML mapping from a Turtle file on disk.
///
/// The file's absolute path is used as the Turtle base IRI so that relative
/// fragment IRIs such as `<#TriplesMap1>` inside the mapping file can be
/// resolved correctly.
pub fn load_mapping(path: &Path) -> Result<MappingDocument, RmlError> {
    let content = std::fs::read_to_string(path)?;
    let mut ds = Datastore::new(1_000);
    // Build a file:// base IRI from the canonical (absolute) path.
    let abs = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let base_iri = format!("file://{}", abs.display());
    parse_turtle_with_base(&mut ds, content.as_bytes(), &base_iri)
        .map_err(|e| RmlError::MappingParse(e.to_string()))?;
    extract_mapping(&ds)
}

/// Load an RML mapping from a Turtle string (convenience for tests).
pub fn load_mapping_from_str(turtle: &str) -> Result<MappingDocument, RmlError> {
    let mut ds = Datastore::new(1_000);
    parse_turtle(&mut ds, turtle.as_bytes()).map_err(|e| RmlError::MappingParse(e.to_string()))?;
    extract_mapping(&ds)
}

fn get_id(ds: &Datastore, iri: &str) -> Option<GraphElementId> {
    let elem = GraphElement::NodeOrEdge(RdfResource::Iri(IriReference(iri.to_string())));
    ds.resources.resource_map.get(&elem).copied()
}

fn get_literal_string(ds: &Datastore, id: GraphElementId) -> Option<&str> {
    match ds.resources.get_graph_element(id) {
        GraphElement::GraphLiteral(RdfLiteral::LiteralString(s)) => Some(s.as_str()),
        GraphElement::GraphLiteral(RdfLiteral::TypedLiteral { literal, .. }) => {
            Some(literal.as_str())
        }
        _ => None,
    }
}

fn get_iri(ds: &Datastore, id: GraphElementId) -> Option<&str> {
    match ds.resources.get_graph_element(id) {
        GraphElement::NodeOrEdge(RdfResource::Iri(IriReference(s))) => Some(s.as_str()),
        _ => None,
    }
}

fn first_obj(
    ds: &Datastore,
    subject: GraphElementId,
    predicate_iri: &str,
) -> Option<GraphElementId> {
    let pred = get_id(ds, predicate_iri)?;
    ds.get_triples_with_subject_predicate(subject, pred)
        .next()
        .map(|t| t.obj)
}

fn all_objs(ds: &Datastore, subject: GraphElementId, predicate_iri: &str) -> Vec<GraphElementId> {
    let Some(pred) = get_id(ds, predicate_iri) else {
        return vec![];
    };
    ds.get_triples_with_subject_predicate(subject, pred)
        .map(|t| t.obj)
        .collect()
}

/// Extract an `fnml:functionValue [ ... ]` node into a `FunctionCall`: one
/// `rml:predicateObjectMap` whose `rml:predicate` is `fno:executes` supplies
/// the function IRI (via its `rml:objectMap`'s `rml:constant`); every other
/// `rml:predicateObjectMap` becomes a named parameter. See
/// `docs/plans/RML_FNML_PLAN.md`.
fn extract_function_call(ds: &Datastore, fm_id: GraphElementId) -> FunctionCall {
    let mut function_iri = IriReference(String::new());
    let mut parameters = Vec::new();

    for pom_id in all_objs(ds, fm_id, &rml("predicateObjectMap")) {
        let Some(pred_iri) = all_objs(ds, pom_id, &rml("predicate"))
            .into_iter()
            .find_map(|id| get_iri(ds, id).map(|s| s.to_string()))
        else {
            continue;
        };
        let Some(om_id) = first_obj(ds, pom_id, &rml("objectMap")) else {
            continue;
        };

        if pred_iri == FNO_EXECUTES {
            if let Some(iri) = first_obj(ds, om_id, &rml("constant")).and_then(|id| get_iri(ds, id))
            {
                function_iri = IriReference(iri.to_string());
            }
        } else {
            let value_map = extract_term_map(ds, om_id);
            parameters.push(FunctionParameter {
                param_iri: IriReference(pred_iri),
                value_map,
            });
        }
    }

    FunctionCall {
        function_iri,
        parameters,
    }
}

fn extract_term_map(ds: &Datastore, node: GraphElementId) -> TermMap {
    if let Some(fm_id) = first_obj(ds, node, FNML_FUNCTION_VALUE) {
        return TermMap::FunctionCall(extract_function_call(ds, fm_id));
    }
    if let Some(s) = first_obj(ds, node, &rml("template")).and_then(|id| get_literal_string(ds, id))
    {
        return TermMap::Template(s.to_string());
    }
    if let Some(s) =
        first_obj(ds, node, &rml("reference")).and_then(|id| get_literal_string(ds, id))
    {
        return TermMap::Reference(s.to_string());
    }
    if let Some(const_id) = first_obj(ds, node, &rml("constant")) {
        let elem = ds.resources.get_graph_element(const_id).clone();
        return TermMap::Constant(elem);
    }
    TermMap::Reference(String::new())
}

fn extract_term_type(ds: &Datastore, node: GraphElementId, default: TermType) -> TermType {
    let Some(tt_id) = first_obj(ds, node, &rml("termType")) else {
        return default;
    };
    match get_iri(ds, tt_id) {
        Some(s) if s == rml("IRI") => TermType::Iri,
        Some(s) if s == rml("BlankNode") => TermType::BlankNode,
        Some(s) if s == rml("Literal") => TermType::Literal,
        _ => default,
    }
}

fn extract_graph_maps(ds: &Datastore, node: GraphElementId) -> Vec<GraphMap> {
    all_objs(ds, node, &rml("graphMap"))
        .into_iter()
        .map(|gm_node| {
            let term_map = extract_term_map(ds, gm_node);
            GraphMap { term_map }
        })
        .collect()
}

fn extract_join_conditions(ds: &Datastore, om_id: GraphElementId) -> Vec<JoinConditionRef> {
    all_objs(ds, om_id, &rml("joinCondition"))
        .into_iter()
        .filter_map(|jc_id| {
            let child =
                first_obj(ds, jc_id, &rml("child")).and_then(|id| get_literal_string(ds, id))?;
            let parent =
                first_obj(ds, jc_id, &rml("parent")).and_then(|id| get_literal_string(ds, id))?;
            Some(JoinConditionRef {
                child: child.to_string(),
                parent: parent.to_string(),
            })
        })
        .collect()
}

/// Resolve a SQL `LogicalSource`'s `rml:source` string into a `SqlConnection`.
///
/// - `"${VAR}"` (exactly one env-var reference, nothing else) → `Postgres`
///   by default, or `MsSql` if `sql_version` names the MS SQL Server
///   dialect (see below) — after confirming `VAR` is actually set in the
///   process environment (`RmlError::MissingEnvVar` if not). Only the
///   variable *name* is stored in the AST — see
///   `ast::SqlConnection::Postgres`/`MsSql`'s doc comments for why.
/// - Anything that looks like a literal connection string/DSN (a URI scheme
///   like `postgres://`, or libpq/ADO.NET `key=value` credential fields
///   such as `password=`) → rejected with `RmlError::InsecureSqlSource`,
///   regardless of whether it would otherwise "work" as a SQLite path. No
///   literal credential is ever accepted from a mapping file — see
///   `docs/plans/RML_SQL_PLAN.md`'s "Credentials" section.
/// - Everything else → `Sqlite`, a filesystem path (unchanged from phases
///   1–2's behaviour), resolved relative to `base_dir` later by
///   `confine_path`.
///
/// `sql_version` is the `LogicalSource` node's optional `rml:sqlVersion`
/// literal (see `extract_logical_source`) — the discriminator between
/// `Postgres` and `MsSql` when `rml:source` is a bare `"${VAR}"` env-var
/// reference, since the loader deliberately never inspects the variable's
/// *value* (only that it's set) to make that choice. Case-insensitively
/// `"mssql"` or `"sqlserver"` selects `MsSql`; anything else (including
/// absent, the default) keeps the pre-existing `Postgres` behaviour. See
/// `ast::SqlConnection::MsSql`'s doc comment and
/// [#845](https://github.com/daghovland/rdf-datalog/issues/845).
fn resolve_sql_connection(
    source_str: &str,
    sql_version: Option<&str>,
) -> Result<SqlConnection, RmlError> {
    if let Some(var_name) = env_var_reference(source_str) {
        if std::env::var(var_name).is_err() {
            return Err(RmlError::MissingEnvVar(var_name.to_string()));
        }
        let is_mssql = sql_version.is_some_and(|v| {
            v.eq_ignore_ascii_case("mssql") || v.eq_ignore_ascii_case("sqlserver")
        });
        return Ok(if is_mssql {
            SqlConnection::MsSql(var_name.to_string())
        } else {
            SqlConnection::Postgres(var_name.to_string())
        });
    }
    if looks_like_connection_string(source_str) {
        return Err(RmlError::InsecureSqlSource {
            property: "rml:source".to_string(),
        });
    }
    Ok(SqlConnection::Sqlite(source_str.into()))
}

/// Parse `"${VAR_NAME}"` (the whole string, nothing before or after) and
/// return `VAR_NAME`, or `None` if `s` doesn't have exactly this shape.
fn env_var_reference(s: &str) -> Option<&str> {
    let inner = s.strip_prefix("${")?.strip_suffix('}')?;
    let mut chars = inner.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    (first_ok && rest_ok).then_some(inner)
}

/// Heuristic rejection of literal database connection strings/DSNs: a URI
/// scheme (`postgres://`, `postgresql://`, `mysql://`, ...), libpq-style
/// `key=value` credential fields (`password=`, or the `host=`/`dbname=`
/// pair together), or ADO.NET-style `Key=Value;...` fields used by MS SQL
/// Server connection strings (`Server=`/`Data Source=`, `Password=`/`Pwd=`,
/// `User ID=`). Deliberately over-inclusive rather than under-inclusive —
/// a SQLite path is never going to contain any of these, so this can't
/// reject a legitimate SQLite `rml:source`.
///
/// Matched case-insensitively: ADO.NET connection strings conventionally
/// capitalize their keys (`Server=`, `Password=`) unlike libpq's
/// lowercase-only `key=value` form, and a literal credential pasted with
/// different casing must not slip past this check by casing alone — see
/// [#845](https://github.com/daghovland/rdf-datalog/issues/845).
fn looks_like_connection_string(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains("://")
        || lower.contains("password=")
        || lower.contains("pwd=")
        || lower.contains("user id=")
        || lower.contains("server=")
        || lower.contains("data source=")
        || (lower.contains("host=") && lower.contains("dbname="))
}

fn extract_logical_source(
    ds: &Datastore,
    tm_id: GraphElementId,
) -> Result<LogicalSource, RmlError> {
    let ls_id =
        first_obj(ds, tm_id, &rml("logicalSource")).ok_or_else(|| RmlError::MissingProperty {
            subject: format!("{tm_id:?}"),
            property: "rml:logicalSource".to_string(),
        })?;

    let source_id =
        first_obj(ds, ls_id, &rml("source")).ok_or_else(|| RmlError::MissingProperty {
            subject: format!("{ls_id:?}"),
            property: "rml:source".to_string(),
        })?;
    let source_str =
        get_literal_string(ds, source_id).ok_or_else(|| RmlError::MissingProperty {
            subject: format!("{ls_id:?}"),
            property: "rml:source (string value)".to_string(),
        })?;

    let reference_formulation = {
        let rf_id = first_obj(ds, ls_id, &rml("referenceFormulation"));
        match rf_id.and_then(|id| get_iri(ds, id)) {
            Some(s) if s == rml("CSV") => ReferenceFormulation::Csv,
            Some(s) if s == rml("JSONPath") || s == ql("JSONPath") => {
                ReferenceFormulation::JsonPath
            }
            Some(s) if s == rml("XPath") || s == ql("XPath") => ReferenceFormulation::XPath,
            _ => ReferenceFormulation::Csv,
        }
    };

    let iterator = first_obj(ds, ls_id, &rml("iterator"))
        .and_then(|id| get_literal_string(ds, id))
        .map(|s| s.to_string());

    // A SQL LogicalSource is discriminated by the presence of rml:tableName
    // or rml:sqlQuery — rml:source is then either a path to a SQLite
    // database file, or a "${VAR}" environment-variable reference to a
    // PostgreSQL or MS SQL Server DSN (see resolve_sql_connection). See
    // docs/plans/RML_SQL_PLAN.md and
    // https://github.com/daghovland/rdf-datalog/issues/26 /
    // https://github.com/daghovland/rdf-datalog/issues/354 /
    // https://github.com/daghovland/rdf-datalog/issues/845.
    // reference_formulation stays Csv either way, since SQL rows are
    // column-keyed exactly like CSV rows.
    let table_name = first_obj(ds, ls_id, &rml("tableName"))
        .and_then(|id| get_literal_string(ds, id))
        .map(|s| s.to_string());
    let sql_query = first_obj(ds, ls_id, &rml("sqlQuery"))
        .and_then(|id| get_literal_string(ds, id))
        .map(|s| s.to_string());
    // Optional dialect discriminator (see resolve_sql_connection's doc
    // comment) — only relevant when rml:source is a "${VAR}" env-var
    // reference; ignored for a plain SQLite file path.
    let sql_version = first_obj(ds, ls_id, &rml("sqlVersion"))
        .and_then(|id| get_literal_string(ds, id))
        .map(|s| s.to_string());

    let source = match (table_name, sql_query) {
        (Some(table), _) => LogicalSourceRef::Sql(SqlSourceRef {
            connection: resolve_sql_connection(source_str, sql_version.as_deref())?,
            query: SqlQuery::Table(table),
        }),
        (None, Some(query)) => LogicalSourceRef::Sql(SqlSourceRef {
            connection: resolve_sql_connection(source_str, sql_version.as_deref())?,
            query: SqlQuery::Query(query),
        }),
        (None, None) => LogicalSourceRef::File(source_str.into()),
    };

    Ok(LogicalSource {
        source,
        reference_formulation,
        iterator,
    })
}

fn extract_subject_map(ds: &Datastore, tm_id: GraphElementId) -> Result<SubjectMap, RmlError> {
    let sm_id =
        first_obj(ds, tm_id, &rml("subjectMap")).ok_or_else(|| RmlError::MissingProperty {
            subject: format!("{tm_id:?}"),
            property: "rml:subjectMap".to_string(),
        })?;

    let term_map = extract_term_map(ds, sm_id);
    let term_type = extract_term_type(ds, sm_id, TermType::Iri);

    let classes = all_objs(ds, sm_id, &rml("class"))
        .into_iter()
        .filter_map(|id| get_iri(ds, id).map(|s| IriReference(s.to_string())))
        .collect();

    let graph_maps = extract_graph_maps(ds, sm_id);

    Ok(SubjectMap {
        term_map,
        term_type,
        classes,
        graph_maps,
    })
}

fn extract_predicate_object_maps(ds: &Datastore, tm_id: GraphElementId) -> Vec<PredicateObjectMap> {
    all_objs(ds, tm_id, &rml("predicateObjectMap"))
        .into_iter()
        .map(|pom_id| {
            // Predicate maps: rml:predicate shorthand or rml:predicateMap
            let mut predicate_maps: Vec<(TermMap, TermType)> = Vec::new();

            // rml:predicate shorthand — constant IRI predicate
            for pred_id in all_objs(ds, pom_id, &rml("predicate")) {
                let elem = ds.resources.get_graph_element(pred_id).clone();
                predicate_maps.push((TermMap::Constant(elem), TermType::Iri));
            }
            // rml:predicateMap (full form)
            for pm_id in all_objs(ds, pom_id, &rml("predicateMap")) {
                let tm = extract_term_map(ds, pm_id);
                let tt = extract_term_type(ds, pm_id, TermType::Iri);
                predicate_maps.push((tm, tt));
            }

            // Object maps: rml:object shorthand or rml:objectMap
            let mut object_maps: Vec<ObjectMap> = Vec::new();

            for obj_id in all_objs(ds, pom_id, &rml("object")) {
                let elem = ds.resources.get_graph_element(obj_id).clone();
                object_maps.push(ObjectMap {
                    term_map: TermMap::Constant(elem),
                    term_type: TermType::Iri,
                    language: None,
                    datatype: None,
                    parent_triples_map: None,
                    join_conditions: vec![],
                });
            }
            for om_id in all_objs(ds, pom_id, &rml("objectMap")) {
                let language = first_obj(ds, om_id, &rml("language"))
                    .and_then(|id| get_literal_string(ds, id))
                    .map(|s| s.to_string());
                let datatype = first_obj(ds, om_id, &rml("datatype"))
                    .and_then(|id| get_iri(ds, id))
                    .map(|s| IriReference(s.to_string()));
                let term_map = extract_term_map(ds, om_id);
                let default_tt = if language.is_some() || datatype.is_some() {
                    TermType::Literal
                } else {
                    match &term_map {
                        // GREL/FnO functions return plain strings by default,
                        // same as rml:reference — see docs/plans/RML_FNML_PLAN.md.
                        TermMap::Reference(_) | TermMap::FunctionCall(_) => TermType::Literal,
                        _ => TermType::Iri,
                    }
                };
                let term_type = extract_term_type(ds, om_id, default_tt);
                let parent_triples_map = first_obj(ds, om_id, &rml("parentTriplesMap"))
                    .and_then(|id| get_iri(ds, id))
                    .map(|s| IriReference(s.to_string()));
                let join_conditions = extract_join_conditions(ds, om_id);

                object_maps.push(ObjectMap {
                    term_map,
                    term_type,
                    language,
                    datatype,
                    parent_triples_map,
                    join_conditions,
                });
            }

            let graph_maps = extract_graph_maps(ds, pom_id);

            PredicateObjectMap {
                predicate_maps,
                object_maps,
                graph_maps,
            }
        })
        .collect()
}

fn extract_mapping(ds: &Datastore) -> Result<MappingDocument, RmlError> {
    let Some(rdf_type_id) = get_id(ds, RDF_TYPE) else {
        return Ok(MappingDocument {
            triples_maps: vec![],
        });
    };
    let Some(triples_map_type_id) = get_id(ds, &rml("TriplesMap")) else {
        return Ok(MappingDocument {
            triples_maps: vec![],
        });
    };

    let tm_ids: Vec<GraphElementId> = ds
        .get_triples_with_predicate(rdf_type_id)
        .filter(|t| t.obj == triples_map_type_id)
        .map(|t| t.subject)
        .collect();

    let mut triples_maps = Vec::new();
    for tm_id in tm_ids {
        let id = match ds.resources.get_graph_element(tm_id) {
            GraphElement::NodeOrEdge(RdfResource::Iri(iri)) => iri.clone(),
            _ => IriReference(format!("_:tm{tm_id:?}")),
        };
        let logical_source = extract_logical_source(ds, tm_id)?;
        let subject_map = extract_subject_map(ds, tm_id)?;
        let predicate_object_maps = extract_predicate_object_maps(ds, tm_id);
        triples_maps.push(TriplesMap {
            id,
            logical_source,
            subject_map,
            predicate_object_maps,
        });
    }

    Ok(MappingDocument { triples_maps })
}

#[cfg(test)]
mod sql_connection_resolution_tests {
    use super::*;

    #[test]
    fn env_var_reference_parses_var_name() {
        assert_eq!(env_var_reference("${DATABASE_URL}"), Some("DATABASE_URL"));
        assert_eq!(env_var_reference("${_x1}"), Some("_x1"));
    }

    #[test]
    fn env_var_reference_rejects_non_var_shapes() {
        assert_eq!(env_var_reference("students.sqlite"), None);
        assert_eq!(env_var_reference("${1BAD}"), None); // can't start with a digit
        assert_eq!(env_var_reference("prefix${VAR}"), None); // must be the whole string
        assert_eq!(env_var_reference("${VAR}suffix"), None);
        assert_eq!(env_var_reference("${}"), None);
    }

    #[test]
    fn looks_like_connection_string_flags_uri_schemes() {
        assert!(looks_like_connection_string("postgres://user:pass@host/db"));
        assert!(looks_like_connection_string("postgresql://host/db"));
        assert!(looks_like_connection_string("mysql://host/db"));
    }

    #[test]
    fn looks_like_connection_string_flags_libpq_keyword_form() {
        assert!(looks_like_connection_string(
            "host=localhost dbname=db password=secret"
        ));
    }

    #[test]
    fn looks_like_connection_string_accepts_plain_sqlite_paths() {
        assert!(!looks_like_connection_string("students.sqlite"));
        assert!(!looks_like_connection_string("data/students.sqlite"));
    }
}
