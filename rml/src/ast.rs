use std::path::PathBuf;

use ingress::{GraphElement, IriReference};

#[derive(Debug, Clone)]
pub struct MappingDocument {
    pub triples_maps: Vec<TriplesMap>,
}

#[derive(Debug, Clone)]
pub struct TriplesMap {
    pub id: IriReference,
    pub logical_source: LogicalSource,
    pub subject_map: SubjectMap,
    pub predicate_object_maps: Vec<PredicateObjectMap>,
}

#[derive(Debug, Clone)]
pub struct LogicalSource {
    pub source: LogicalSourceRef,
    pub reference_formulation: ReferenceFormulation,
    pub iterator: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LogicalSourceRef {
    File(PathBuf),
    Sql(SqlSourceRef),
}

/// A SQL `LogicalSource`: which database to connect to and which query to
/// run against it. See
/// [`docs/plans/RML_SQL_PLAN.md`](../../docs/plans/RML_SQL_PLAN.md) and
/// [#26](https://github.com/daghovland/rdf-datalog/issues/26).
#[derive(Debug, Clone, PartialEq)]
pub struct SqlSourceRef {
    pub connection: SqlConnection,
    pub query: SqlQuery,
}

/// Which database backend/file a SQL `LogicalSource` connects to.
/// See `RML_SQL_PLAN.md`'s phase 5 and
/// [#354](https://github.com/daghovland/rdf-datalog/issues/354).
#[derive(Debug, Clone, PartialEq)]
pub enum SqlConnection {
    /// `rml:source` holds a filesystem path to a SQLite database file,
    /// resolved relative to the mapping's base_dir the same way
    /// `LogicalSourceRef::File`'s path is.
    Sqlite(PathBuf),
    /// `rml:source` was an env-var reference (`"${VAR}"`) whose value is a
    /// PostgreSQL DSN. This variant holds only the **environment variable
    /// name**, never the resolved DSN — the DSN (and any credentials in it)
    /// is re-read from the process environment at connection time
    /// (`sources::sql::connect_postgres`), so it never appears in a
    /// `#[derive(Debug)]` dump of the AST/plan or in an error message. The
    /// loader (`loader.rs::resolve_sql_connection`) still validates at
    /// mapping-load time that the variable is set, erroring immediately if
    /// not, and rejects literal connection strings/credentials outright —
    /// see `docs/plans/RML_SQL_PLAN.md`'s "Credentials" section.
    Postgres(String),
    /// `rml:source` was an env-var reference (`"${VAR}"`) whose value is a
    /// SQL Server/Azure SQL ADO.NET-style connection string (SQL
    /// authentication). Holds only the environment variable **name**, never
    /// the resolved connection string -- same convention as
    /// `SqlConnection::Postgres` above (re-read from the process
    /// environment at connection time by
    /// `sources::sql::mssql::connect_and_stream`, never stored in the
    /// AST/plan or surfaced in a `Debug` dump or error message). The loader
    /// (`loader.rs::resolve_sql_connection`) validates at mapping-load time
    /// that the variable is set and rejects literal connection
    /// strings/credentials outright, same as `Postgres`.
    ///
    /// A bare `"${VAR}"` resolves to `Postgres` by default (unchanged,
    /// backward-compatible behaviour); an explicit `rml:sqlVersion "mssql"`
    /// sibling property on the `LogicalSource` node selects this variant
    /// instead -- see `docs/plans/RML_SQL_PLAN.md`'s "MS SQL Server"
    /// section. This keeps the discriminator independent of the env var's
    /// *value* (which the loader deliberately never inspects beyond
    /// existence), so it also extends cleanly to
    /// [#846](https://github.com/daghovland/rdf-datalog/issues/846)'s
    /// future federated-credential variant below, which has no connection
    /// string at all and so couldn't be sniffed from a DSN shape either.
    ///
    /// See [#845](https://github.com/daghovland/rdf-datalog/issues/845).
    /// Kept a plain, flat variant (not nested inside a backend-plus-auth-mode
    /// enum) deliberately: [#846](https://github.com/daghovland/rdf-datalog/issues/846)
    /// adds Azure AD Workload Identity Federation as a second way to
    /// connect to this same MS SQL Server backend, via a future
    /// `MsSqlWorkloadIdentity { server_env: String, database_env: String }`
    /// variant added alongside this one -- a flat sibling, not a
    /// restructuring of `MsSql` itself, so landing #846 later needs no
    /// reshaping here.
    MsSql(String),
}

/// The query a SQL `LogicalSource` runs: either a whole-table scan
/// (`rml:tableName`) or an arbitrary SELECT (`rml:sqlQuery`).
#[derive(Debug, Clone, PartialEq)]
pub enum SqlQuery {
    /// `rml:tableName "people"` — whole-table scan, `SELECT * FROM people`.
    Table(String),
    /// `rml:sqlQuery "SELECT id, name FROM people WHERE active = 1"`
    Query(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReferenceFormulation {
    Csv,
    JsonPath,
    XPath,
}

#[derive(Debug, Clone)]
pub struct SubjectMap {
    pub term_map: TermMap,
    pub term_type: TermType,
    pub classes: Vec<IriReference>,
    pub graph_maps: Vec<GraphMap>,
}

#[derive(Debug, Clone)]
pub struct PredicateObjectMap {
    pub predicate_maps: Vec<(TermMap, TermType)>,
    pub object_maps: Vec<ObjectMap>,
    pub graph_maps: Vec<GraphMap>,
}

#[derive(Debug, Clone)]
pub struct ObjectMap {
    pub term_map: TermMap,
    pub term_type: TermType,
    pub language: Option<String>,
    pub datatype: Option<IriReference>,
    pub parent_triples_map: Option<IriReference>,
    pub join_conditions: Vec<JoinConditionRef>,
}

/// A single `rml:joinCondition` (`rml:child`/`rml:parent`) pair on an `ObjectMap`
/// that has a `rml:parentTriplesMap`. Multiple conditions on the same object map
/// are combined with AND semantics.
#[derive(Debug, Clone, PartialEq)]
pub struct JoinConditionRef {
    pub child: String,
    pub parent: String,
}

#[derive(Debug, Clone)]
pub struct GraphMap {
    pub term_map: TermMap,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TermMap {
    Template(String),
    Constant(GraphElement),
    Reference(String),
    /// `fnml:functionValue [ ... ]` — invoke a named function against
    /// parameter values sourced from ordinary term maps. See
    /// [`docs/plans/RML_FNML_PLAN.md`](../../docs/plans/RML_FNML_PLAN.md) and
    /// [#27](https://github.com/daghovland/rdf-datalog/issues/27).
    FunctionCall(FunctionCall),
}

/// The parsed shape of an `fnml:functionValue [ ... ]` node: which function
/// to invoke (`fno:executes`) and its parameter bindings (every other
/// `rml:predicateObjectMap` inside the function-map node).
#[derive(Debug, Clone, PartialEq)]
pub struct FunctionCall {
    /// The `fno:executes` object — the function IRI, e.g. `grel:toUpperCase`.
    pub function_iri: IriReference,
    /// One entry per non-`fno:executes` `rml:predicateObjectMap`.
    pub parameters: Vec<FunctionParameter>,
}

/// A single named-parameter binding on a `FunctionCall`. `value_map` is
/// restricted to `Template`/`Reference`/`Constant` in this pass — nested
/// function composition is deferred, see the plan doc.
#[derive(Debug, Clone, PartialEq)]
pub struct FunctionParameter {
    pub param_iri: IriReference,
    pub value_map: TermMap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermType {
    Iri,
    BlankNode,
    Literal,
}
