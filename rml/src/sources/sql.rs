use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};

use super::RawRow;
use crate::RmlError;
use crate::ast::{SqlConnection, SqlQuery};
use crate::plan::JoinCondition;

/// A SQL `LogicalSource` scan: connect to a database and run one query
/// (whole-table or arbitrary SELECT), yielding rows in the same
/// column-name -> String shape CSV rows use. See
/// [`docs/plans/RML_SQL_PLAN.md`](../../../docs/plans/RML_SQL_PLAN.md) and
/// [#26](https://github.com/daghovland/rdf-datalog/issues/26).
pub struct SqlSource {
    pub connection: SqlConnection,
    pub query: SqlQuery,
    /// Override for the default MAX_SOURCE_ROWS limit (used in tests).
    pub row_limit: Option<usize>,
}

impl SqlSource {
    pub fn new(connection: SqlConnection, query: SqlQuery) -> Self {
        SqlSource {
            connection,
            query,
            row_limit: None,
        }
    }

    pub fn with_row_limit(mut self, rows: usize) -> Self {
        self.row_limit = Some(rows);
        self
    }

    /// `self.connection`'s path must already be sandbox-confined — callers
    /// resolve `SqlConnection::Sqlite`'s relative path against `base_dir`
    /// via `confine_path` before constructing a `SqlSource` (see
    /// `engine.rs::scan_rows`), so this connects to it directly rather than
    /// re-deriving or re-checking the path.
    pub fn rows(&self) -> Box<dyn Iterator<Item = Result<RawRow, RmlError>> + '_> {
        // `MsSql` streams lazily (see `mssql::MssqlRowIter`'s doc comment)
        // rather than going through `collect_rows`'s `Vec`-materializing
        // path the other two backends use — see #845.
        if let SqlConnection::MsSql(var_name) = &self.connection {
            let sql = base_query_sql(&self.query, SqlDialect::TSql);
            let row_limit = self.row_limit.unwrap_or(crate::MAX_SOURCE_ROWS);
            return Box::new(mssql::MssqlRowIter::new(var_name.clone(), sql, row_limit));
        }
        match self.collect_rows() {
            Ok(rows) => Box::new(rows.into_iter().map(Ok)),
            Err(e) => Box::new(std::iter::once(Err(e))),
        }
    }

    fn collect_rows(&self) -> Result<Vec<RawRow>, RmlError> {
        let sql = base_query_sql(&self.query, SqlDialect::of(&self.connection));
        let row_limit = self.row_limit.unwrap_or(crate::MAX_SOURCE_ROWS);
        match &self.connection {
            SqlConnection::Sqlite(db_path) => {
                let conn = open_readonly(db_path)?;
                run_query(&conn, &sql, row_limit)
            }
            SqlConnection::Postgres(var_name) => {
                let mut client = connect_postgres(var_name)?;
                run_query_postgres(&mut client, &sql, row_limit)
            }
            // `rows()` never calls `collect_rows` for `MsSql` — it streams
            // directly via `mssql::MssqlRowIter` instead, precisely to
            // avoid materializing the whole resultset into a `Vec` the way
            // this function does for the other two backends. This arm
            // exists only so the match stays exhaustive.
            SqlConnection::MsSql(_) => unreachable!(
                "SqlSource::rows() dispatches SqlConnection::MsSql directly, bypassing collect_rows"
            ),
        }
    }
}

/// One open connection to any backend, abstracting over the differing
/// rusqlite/postgres/tiberius APIs enough for join-pushdown's shared
/// operations: column-introspection and running a SELECT to completion. See
/// `engine.rs::execute_sql_pushdown_join`. Phase 5 —
/// [#354](https://github.com/daghovland/rdf-datalog/issues/354).
pub enum SqlConn {
    Sqlite(Connection),
    Postgres(postgres::Client),
    /// Holds only the environment-variable name, not an open connection:
    /// each `discover_columns`/`run_query` call connects on its own bridge
    /// thread (see the `mssql` module's doc comment for why `tiberius` work
    /// runs on a thread this module spawns), re-reading the DSN each time.
    /// See [#850](https://github.com/daghovland/rdf-datalog/issues/850).
    MsSql(String),
}

impl SqlConn {
    /// Open the connection a `SqlPushdown` join needs. `Sqlite` resolves and
    /// sandbox-confines its relative path against `base_dir` first —
    /// pushdown bypasses `engine.rs::scan_rows`'s per-side confinement
    /// entirely, so this does it once here instead. `Postgres` has no path
    /// to confine; it just connects. `MsSql` connects lazily, per query.
    pub fn open_for_join(
        connection: &SqlConnection,
        base_dir: &std::path::Path,
    ) -> Result<Self, RmlError> {
        match connection {
            SqlConnection::Sqlite(rel_path) => {
                let path = crate::sandbox::confine_path(base_dir, rel_path)?;
                Ok(SqlConn::Sqlite(open_readonly(&path)?))
            }
            SqlConnection::Postgres(var_name) => Ok(SqlConn::Postgres(connect_postgres(var_name)?)),
            SqlConnection::MsSql(var_name) => Ok(SqlConn::MsSql(var_name.clone())),
        }
    }

    /// The dialect this connection's query text must be written in.
    pub fn dialect(&self) -> SqlDialect {
        match self {
            SqlConn::Sqlite(_) | SqlConn::Postgres(_) => SqlDialect::Ansi,
            SqlConn::MsSql(_) => SqlDialect::TSql,
        }
    }

    pub fn discover_columns(&mut self, base_sql: &str) -> Result<Vec<String>, RmlError> {
        match self {
            SqlConn::Sqlite(conn) => discover_columns(conn, base_sql),
            SqlConn::Postgres(client) => discover_columns_postgres(client, base_sql),
            SqlConn::MsSql(var_name) => mssql::discover_columns(
                var_name.clone(),
                column_discovery_sql(SqlDialect::TSql, base_sql),
            ),
        }
    }

    pub fn run_query(&mut self, sql: &str, row_limit: usize) -> Result<Vec<RawRow>, RmlError> {
        match self {
            SqlConn::Sqlite(conn) => run_query(conn, sql, row_limit),
            SqlConn::Postgres(client) => run_query_postgres(client, sql, row_limit),
            SqlConn::MsSql(var_name) => {
                mssql::MssqlRowIter::new(var_name.clone(), sql.to_string(), row_limit).collect()
            }
        }
    }
}

/// Connect to PostgreSQL, re-reading `var_name` from the process environment
/// (never storing the resolved DSN anywhere — see
/// `ast::SqlConnection::Postgres`'s doc comment). The loader already
/// validated at mapping-load time that `var_name` is set
/// (`loader::resolve_sql_connection`), but re-checks here rather than
/// trusting that nothing changed between load and execution.
fn connect_postgres(var_name: &str) -> Result<postgres::Client, RmlError> {
    let dsn = std::env::var(var_name).map_err(|_| RmlError::MissingEnvVar(var_name.to_string()))?;
    postgres::Client::connect(&dsn, postgres::NoTls).map_err(|e| RmlError::Postgres {
        context: format!("${{{var_name}}}"),
        source: e,
    })
}

/// Column names a base query yields, via `Client::prepare` (which parses
/// and plans but does not execute) rather than SQLite's `LIMIT 0` trick —
/// `postgres::Statement` exposes column metadata directly from the prepared
/// statement.
fn discover_columns_postgres(
    client: &mut postgres::Client,
    base_sql: &str,
) -> Result<Vec<String>, RmlError> {
    let sql = format!("SELECT * FROM ({base_sql}) AS t");
    let stmt = client.prepare(&sql).map_err(|e| RmlError::Postgres {
        context: sql.clone(),
        source: e,
    })?;
    Ok(stmt
        .columns()
        .iter()
        .map(|c| c.name().to_string())
        .collect())
}

/// Run `sql` against an open PostgreSQL client, mapping every row into a
/// `RawRow` the same way `run_query` does for SQLite.
fn run_query_postgres(
    client: &mut postgres::Client,
    sql: &str,
    row_limit: usize,
) -> Result<Vec<RawRow>, RmlError> {
    let rows = client.query(sql, &[]).map_err(|e| RmlError::Postgres {
        context: sql.to_string(),
        source: e,
    })?;
    if rows.len() > row_limit {
        return Err(RmlError::SourceTooLarge {
            limit: row_limit as u64,
            actual: rows.len() as u64,
        });
    }
    let mut result = Vec::with_capacity(rows.len());
    for row in &rows {
        let mut raw = RawRow::new();
        for (idx, col) in row.columns().iter().enumerate() {
            if let Some(lexical) = postgres_value_to_string(row, idx) {
                raw.insert(col.name().to_string(), lexical);
            }
        }
        result.push(raw);
    }
    Ok(result)
}

/// Render a PostgreSQL value as its string lexical form, or `None` for
/// `NULL` — same "no value" convention `sql_value_to_string` uses for
/// SQLite. Tries the common scalar types in turn (`postgres::Row::try_get`
/// fails cleanly on a type mismatch rather than panicking, unlike `get`).
fn postgres_value_to_string(row: &postgres::Row, idx: usize) -> Option<String> {
    if let Ok(v) = row.try_get::<_, Option<String>>(idx) {
        return v;
    }
    if let Ok(v) = row.try_get::<_, Option<i64>>(idx) {
        return v.map(|n| n.to_string());
    }
    if let Ok(v) = row.try_get::<_, Option<i32>>(idx) {
        return v.map(|n| n.to_string());
    }
    if let Ok(v) = row.try_get::<_, Option<f64>>(idx) {
        return v.map(|n| n.to_string());
    }
    if let Ok(v) = row.try_get::<_, Option<bool>>(idx) {
        return v.map(|b| b.to_string());
    }
    log::warn!("Postgres source: unsupported column type at index {idx}, value skipped");
    None
}

/// Open a read-only connection to a SQLite database file. Shared by plain
/// scans (`SqlSource::collect_rows`) and the SQL-pushdown join path
/// (`engine.rs::execute_sql_pushdown_join`), which opens one connection and
/// runs both introspection and the synthesized join query against it.
pub fn open_readonly(db_path: &std::path::Path) -> Result<Connection, RmlError> {
    Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| RmlError::Sql {
        context: db_path.display().to_string(),
        source: e,
    })
}

/// The base `SELECT` text for a `SqlQuery` in `dialect`, without any
/// pushdown wrapping.
/// `SqlQuery::Query` text is trimmed of trailing whitespace and a trailing
/// `;` so it composes safely as a subquery (`FROM (<text>) AS c`) — a bare
/// `SELECT ...;` would otherwise break that wrapping.
pub fn base_query_sql(query: &SqlQuery, dialect: SqlDialect) -> String {
    match query {
        SqlQuery::Table(name) => format!("SELECT * FROM {}", dialect.quote_table(name)),
        SqlQuery::Query(query) => query.trim().trim_end_matches(';').trim().to_string(),
    }
}

/// The SQL dialect the generated query text (identifier quoting, column
/// discovery, pushdown-join guards) targets. SQLite and PostgreSQL share the
/// standard double-quote identifier syntax; MS SQL Server needs `[bracket]`
/// quoting, `TOP 0` instead of `LIMIT 0`, and a different empty-string
/// guard — see [#850](https://github.com/daghovland/rdf-datalog/issues/850).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlDialect {
    /// SQLite and PostgreSQL.
    Ansi,
    /// MS SQL Server.
    TSql,
}

impl SqlDialect {
    pub fn of(connection: &SqlConnection) -> Self {
        match connection {
            SqlConnection::Sqlite(_) | SqlConnection::Postgres(_) => SqlDialect::Ansi,
            SqlConnection::MsSql(_) => SqlDialect::TSql,
        }
    }

    /// Quote a table name: `quote_identifier` for `Ansi` (unchanged from
    /// before #850, no schema splitting), `quote_mssql_identifier` for
    /// `TSql` (schema-qualified `[dbo].[t]`).
    fn quote_table(self, name: &str) -> String {
        match self {
            SqlDialect::Ansi => quote_identifier(name),
            SqlDialect::TSql => quote_mssql_identifier(name),
        }
    }

    /// Quote a single column name or alias (never split on `.`).
    fn quote_column(self, name: &str) -> String {
        match self {
            SqlDialect::Ansi => quote_identifier(name),
            SqlDialect::TSql => quote_mssql_column(name),
        }
    }

    /// `true` when the (already quoted) column expression holds a non-empty
    /// value. See `build_pushdown_query`'s doc comment for why `TSql` can't
    /// use `<> ''`.
    fn non_empty_guard(self, column_expr: &str) -> String {
        match self {
            SqlDialect::Ansi => format!("{column_expr} <> ''"),
            SqlDialect::TSql => format!("DATALENGTH({column_expr}) > 0"),
        }
    }
}

/// A query returning `base_sql`'s columns but no rows, for column discovery
/// (`SqlConn::discover_columns`). T-SQL has no `LIMIT` and requires every
/// derived table to carry an alias, hence `TOP 0 ... AS t`.
fn column_discovery_sql(dialect: SqlDialect, base_sql: &str) -> String {
    match dialect {
        SqlDialect::Ansi => format!("SELECT * FROM ({base_sql}) LIMIT 0"),
        SqlDialect::TSql => format!("SELECT TOP 0 * FROM ({base_sql}) AS t"),
    }
}

/// Run `sql` (no bound parameters) against `conn`, mapping every row into a
/// `RawRow`, subject to `row_limit`. Shared by plain SQL scans and the
/// SQL-pushdown join's synthesized query — both just need "run this SELECT
/// text, get column-keyed rows back".
pub fn run_query(conn: &Connection, sql: &str, row_limit: usize) -> Result<Vec<RawRow>, RmlError> {
    let mut stmt = conn.prepare(sql).map_err(|e| RmlError::Sql {
        context: sql.to_string(),
        source: e,
    })?;

    let column_names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();

    let mut rows = Vec::new();
    let mut sql_rows = stmt.query([]).map_err(|e| RmlError::Sql {
        context: sql.to_string(),
        source: e,
    })?;

    while let Some(sql_row) = sql_rows.next().map_err(|e| RmlError::Sql {
        context: sql.to_string(),
        source: e,
    })? {
        if rows.len() >= row_limit {
            return Err(RmlError::SourceTooLarge {
                limit: row_limit as u64,
                actual: rows.len() as u64 + 1,
            });
        }
        let mut row = RawRow::new();
        for (idx, col) in column_names.iter().enumerate() {
            let value_ref = sql_row.get_ref(idx).map_err(|e| RmlError::Sql {
                context: sql.to_string(),
                source: e,
            })?;
            // NULL columns are omitted entirely, matching CsvRow::get_str's
            // treatment of missing/empty values as "no value" — a NULL and
            // an absent column mean the same thing to the rest of the
            // pipeline (the triple/attribute referencing it is skipped).
            if let Some(lexical) = sql_value_to_string(value_ref) {
                row.insert(col.clone(), lexical);
            }
        }
        rows.push(row);
    }

    Ok(rows)
}

/// Discover the column names a base query (whole-table or arbitrary SELECT)
/// yields, without fetching any rows (`LIMIT 0`). Used to build the
/// column-prefixed `SELECT` list for SQL-pushdown joins — the synthesized
/// query's shape depends on the parent/child columns, which aren't known
/// statically for `rml:tableName`/`rml:sqlQuery` sources.
pub fn discover_columns(conn: &Connection, base_sql: &str) -> Result<Vec<String>, RmlError> {
    let sql = column_discovery_sql(SqlDialect::Ansi, base_sql);
    let stmt = conn.prepare(&sql).map_err(|e| RmlError::Sql {
        context: sql.clone(),
        source: e,
    })?;
    Ok(stmt.column_names().map(|s| s.to_string()).collect())
}

/// Synthesize the single SQL query that performs a same-connection SQL/SQL
/// join in the database (`RML_SQL_PLAN.md`'s "Efficient joins", tier 1). Pure
/// string-building — no database access — so it's directly unit-testable
/// (proving pushdown actually happened, not just that results are correct).
///
/// Every selected column is aliased `child_<col>`/`parent_<col>`, which
/// disambiguates child/parent columns of the same name (the exact
/// correctness hazard `RML_JOIN_PLAN.md` flags for the hash-join tier) —
/// `engine.rs`'s pushdown execution reads `child_<col>` for child-side
/// attributes and `parent_<col>` for the join `Object`'s term-map logic.
///
/// Each join condition also gets an `AND c.<col> <> '' AND p.<col> <> ''`
/// guard. Without it, SQL's `''= ''` would match empty-string join keys,
/// while the hash-join tier's `SourceRow::get_str` treats an empty string as
/// "no value" and never builds a key for it (same treatment as SQL `NULL`) —
/// so an unguarded `ON` clause would make the two tiers observably
/// non-equivalent on empty-string join columns. `NULL` needs no separate
/// guard: SQL's `NULL = NULL` is already `NULL` (never true), matching the
/// hash join's "no key, no match" behaviour for missing columns.
///
/// For `SqlDialect::TSql` the guard is `DATALENGTH(col) > 0` instead:
/// SQL Server implicitly converts `''` to the column's type, so
/// `int_col <> ''` would mean `int_col <> 0` (silently dropping join key
/// `0`, which the hash join keeps) and a `uniqueidentifier` column would
/// fail to convert at all. `DATALENGTH` is `0` only for an empty string
/// (or binary), and `NULL` for `NULL`.
pub fn build_pushdown_query(
    dialect: SqlDialect,
    child_base: &str,
    parent_base: &str,
    child_cols: &[String],
    parent_cols: &[String],
    conditions: &[JoinCondition],
) -> String {
    let select_list: Vec<String> = child_cols
        .iter()
        .map(|c| {
            format!(
                "c.{} AS {}",
                dialect.quote_column(c),
                dialect.quote_column(&format!("child_{c}"))
            )
        })
        .chain(parent_cols.iter().map(|c| {
            format!(
                "p.{} AS {}",
                dialect.quote_column(c),
                dialect.quote_column(&format!("parent_{c}"))
            )
        }))
        .collect();

    let on_clause: Vec<String> = conditions
        .iter()
        .map(|jc| {
            let c_col = format!("c.{}", dialect.quote_column(&jc.left_column));
            let p_col = format!("p.{}", dialect.quote_column(&jc.right_column));
            format!(
                "({c_col} = {p_col} AND {} AND {})",
                dialect.non_empty_guard(&c_col),
                dialect.non_empty_guard(&p_col)
            )
        })
        .collect();

    format!(
        "SELECT {} FROM ({child_base}) AS c JOIN ({parent_base}) AS p ON {}",
        select_list.join(", "),
        on_clause.join(" AND "),
    )
}

/// Render a SQL value as its string lexical form, or `None` for `NULL`
/// (and, by the same "no value" convention, for `BLOB` — RML has no binary
/// term type to map a BLOB onto, so rather than corrupting it into a lossy
/// "String" form, the column is treated as absent, same as NULL, and
/// logged so a mapping author can see why an expected column vanished).
fn sql_value_to_string(value: ValueRef<'_>) -> Option<String> {
    match value {
        ValueRef::Null => None,
        ValueRef::Integer(i) => Some(i.to_string()),
        ValueRef::Real(f) => Some(f.to_string()),
        ValueRef::Text(t) => Some(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(_) => {
            log::warn!("SQL source: BLOB column value skipped (no RML binary term type)");
            None
        }
    }
}

/// Quote a SQL identifier (table name or column alias) for safe
/// interpolation — identifiers can't be bound as query parameters in
/// `rusqlite`/SQLite, so this doubles any embedded `"` the same way
/// standard SQL identifier-quoting does.
fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Quote a (possibly schema-qualified) MS SQL Server identifier for safe
/// interpolation, SQL Server's bracket-quoting convention (`[name]`), not
/// the double-quote convention `quote_identifier` above uses for
/// SQLite/Postgres. `name` is split on the first unescaped `.` so
/// `"dbo.MyView"` becomes `[dbo].[MyView]`, not a single bracket-quoted
/// `[dbo.MyView]` (which SQL Server would try to resolve as one literal
/// object name rather than a schema-qualified reference) — see
/// [#845](https://github.com/daghovland/rdf-datalog/issues/845). An
/// embedded `]` is escaped by doubling it (`]` → `]]`), SQL Server's own
/// bracket-escaping convention.
fn quote_mssql_identifier(name: &str) -> String {
    match name.split_once('.') {
        Some((schema, rest)) => {
            format!(
                "{}.{}",
                quote_mssql_column(schema),
                quote_mssql_column(rest)
            )
        }
        None => quote_mssql_column(name),
    }
}

/// Bracket-quote a single MS SQL Server column name or alias, doubling any
/// embedded `]`. Unlike `quote_mssql_identifier` it never splits on `.`: a
/// column named `a.b` is one identifier, `[a.b]`.
fn quote_mssql_column(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

/// `tiberius`-backed MS SQL Server connectivity, bridged into this crate's
/// sync `Iterator`-based `SqlSource::rows()` surface. See
/// [#845](https://github.com/daghovland/rdf-datalog/issues/845) and
/// `docs/plans/RML_SQL_PLAN.md`'s "MS SQL Server" section for the
/// background on why this stays a local bridge rather than an async
/// refactor of the whole `rml` crate.
///
/// ## Streaming, not buffering
///
/// `tiberius::QueryStream::into_row_stream()` gives a `Stream<Item =
/// Result<Row>>` that decodes rows off the wire lazily — but it borrows
/// `&mut Client` for its lifetime, so one struct can't hold both the
/// `Client` and its row stream across `block_on` calls (a classic
/// self-referential-struct shape Rust's borrow checker won't allow). Rather
/// than work around that with unsafe code or `ouroboros`-style
/// self-referential types, `MssqlRowIter` (below) spawns a dedicated OS thread
/// that owns a `current_thread` `tokio::runtime::Runtime`, the `Client`,
/// and the row stream for its entire lifetime, driving `into_row_stream()`
/// via `block_on` one row at a time and forwarding each row through a
/// `std::sync::mpsc::sync_channel` of bound 1. The consuming `Iterator`
/// side just calls `recv()`.
///
/// This keeps the bridge genuinely pull-based and bounded-memory: the
/// producer thread blocks in `send` until the consumer calls `next()`
/// again, so at most ~2 rows (one in flight, one buffered in the channel)
/// are ever materialized regardless of table size — unlike
/// `QueryStream::into_first_result()`/`into_results()`, which collect the
/// whole resultset into a `Vec` before returning (the exact convenience-API
/// trap #845's issue body calls out).
///
/// It also sidesteps a correctness hazard noted during this issue's
/// implementation: `tokio::runtime::Handle::block_on` panics if called on a
/// thread that's already driving another Tokio runtime (`sparql_endpoint`'s
/// axum/tokio HTTP handlers, which eventually call into this crate, run on
/// exactly such a thread). Running the bridge's `block_on` on a thread this
/// module spawns itself, rather than whatever thread `SqlSource::rows()`
/// happened to be called from, means that panic can never trigger here no
/// matter what runtime (if any) the caller is already inside.
mod mssql {
    use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

    use futures_util::StreamExt;
    use tokio::net::TcpStream;
    use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

    use super::RawRow;
    use crate::RmlError;

    /// One message sent from the producer thread to the consuming
    /// [`MssqlRowIter`]. `Done`/`Err` are both terminal — exactly one of
    /// them is always the last message sent.
    enum Message {
        Row(RawRow),
        Err(RmlError),
        Done,
    }

    /// Pull-based MS SQL Server row iterator — see this module's doc
    /// comment for the producer-thread/bounded-channel shape and why it's
    /// needed.
    pub(super) struct MssqlRowIter {
        receiver: Receiver<Message>,
        done: bool,
        // Never read; keeping the `JoinHandle` here just ties the thread's
        // lifetime to this struct's (dropping it detaches rather than
        // joins, which is fine — the thread notices the receiver is gone
        // the next time it tries to `send` and exits on its own).
        _handle: std::thread::JoinHandle<()>,
    }

    impl MssqlRowIter {
        pub(super) fn new(var_name: String, sql: String, row_limit: usize) -> Self {
            let (tx, rx) = sync_channel::<Message>(1);
            let handle = std::thread::spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = tx.send(Message::Err(RmlError::from(e)));
                        return;
                    }
                };
                rt.block_on(run_query(&var_name, &sql, row_limit, &tx));
            });
            MssqlRowIter {
                receiver: rx,
                done: false,
                _handle: handle,
            }
        }
    }

    impl Iterator for MssqlRowIter {
        type Item = Result<RawRow, RmlError>;

        fn next(&mut self) -> Option<Self::Item> {
            if self.done {
                return None;
            }
            match self.receiver.recv() {
                Ok(Message::Row(row)) => Some(Ok(row)),
                Ok(Message::Err(e)) => {
                    self.done = true;
                    Some(Err(e))
                }
                // `Done`, or the producer thread's sender was dropped
                // without a final message (it panicked, say) — either way
                // there's nothing more to yield.
                Ok(Message::Done) | Err(_) => {
                    self.done = true;
                    None
                }
            }
        }
    }

    /// Runs on the producer thread's single-threaded runtime: connects,
    /// runs `sql`, and streams every row to `tx` as it's decoded, enforcing
    /// `row_limit` as it goes (since nothing here ever holds the whole
    /// resultset at once to check its length against the limit the way
    /// `run_query`/`run_query_postgres` do). Always ends by sending exactly
    /// one of `Message::Err`/`Message::Done`.
    async fn run_query(var_name: &str, sql: &str, row_limit: usize, tx: &SyncSender<Message>) {
        match stream_query(var_name, sql, row_limit, tx).await {
            Ok(()) => {
                let _ = tx.send(Message::Done);
            }
            Err(e) => {
                let _ = tx.send(Message::Err(e));
            }
        }
    }

    /// Run `discovery_sql` (a `TOP 0` query from `column_discovery_sql`) and
    /// return its result-set column names. A `TOP 0` query yields no rows,
    /// so the names come from the column metadata `tiberius` receives before
    /// any rows (`QueryStream::columns`). Runs on its own thread for the
    /// same nested-runtime reason `MssqlRowIter` does (see the module doc
    /// comment). See [#850](https://github.com/daghovland/rdf-datalog/issues/850).
    pub(super) fn discover_columns(
        var_name: String,
        discovery_sql: String,
    ) -> Result<Vec<String>, RmlError> {
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            rt.block_on(async {
                let (mut client, context) = connect(&var_name).await?;
                let mut stream =
                    client
                        .query(&discovery_sql, &[])
                        .await
                        .map_err(|e| RmlError::MsSql {
                            context: context.clone(),
                            source: e,
                        })?;
                let columns = stream.columns().await.map_err(|e| RmlError::MsSql {
                    context: context.clone(),
                    source: e,
                })?;
                Ok(columns
                    .unwrap_or_default()
                    .iter()
                    .map(|c| c.name().to_string())
                    .collect())
            })
        })
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }

    /// Connect to the server named by `var_name`'s connection string,
    /// returning the client and the `${VAR}` context string used in errors.
    async fn connect(
        var_name: &str,
    ) -> Result<(tiberius::Client<Compat<TcpStream>>, String), RmlError> {
        // Re-read the env var at connection time, never storing the
        // resolved connection string anywhere — same convention as
        // `connect_postgres` above and `ast::SqlConnection::MsSql`'s doc
        // comment. The loader already validated at mapping-load time that
        // `var_name` is set; re-checked here rather than trusting nothing
        // changed between load and execution.
        let context = format!("${{{var_name}}}");
        let dsn =
            std::env::var(var_name).map_err(|_| RmlError::MissingEnvVar(var_name.to_string()))?;

        let mut config = tiberius::Config::from_ado_string(&dsn).map_err(|e| RmlError::MsSql {
            context: context.clone(),
            source: e,
        })?;
        // Enforce TLS regardless of what the ADO string says, and never
        // expose a `trust_cert()` escape hatch — see #845's "TLS" section.
        // `EncryptionLevel::Required` is only real because this crate's
        // `tiberius` dependency enables the `rustls` feature (see
        // `Cargo.toml`'s comment); without a TLS backend feature enabled,
        // `tiberius` would fail to actually negotiate TLS here rather than
        // silently downgrading, but it's still worth being explicit that
        // this line is the enforcement point.
        config.encryption(tiberius::EncryptionLevel::Required);

        let tcp = TcpStream::connect(config.get_addr())
            .await
            .map_err(RmlError::from)?;
        tcp.set_nodelay(true).map_err(RmlError::from)?;

        let client = tiberius::Client::connect(config, tcp.compat_write())
            .await
            .map_err(|e| RmlError::MsSql {
                context: context.clone(),
                source: e,
            })?;
        Ok((client, context))
    }

    async fn stream_query(
        var_name: &str,
        sql: &str,
        row_limit: usize,
        tx: &SyncSender<Message>,
    ) -> Result<(), RmlError> {
        let (mut client, context) = connect(var_name).await?;
        let stream = client.query(sql, &[]).await.map_err(|e| RmlError::MsSql {
            context: context.clone(),
            source: e,
        })?;

        let mut row_stream = stream.into_row_stream();
        let mut count: u64 = 0;
        while let Some(row_result) = row_stream.next().await {
            let row = row_result.map_err(|e| RmlError::MsSql {
                context: context.clone(),
                source: e,
            })?;
            if count >= row_limit as u64 {
                return Err(RmlError::SourceTooLarge {
                    limit: row_limit as u64,
                    actual: count + 1,
                });
            }
            count += 1;
            let raw = row_to_raw_row(&row);
            // The receiver side dropped (consumer stopped iterating early,
            // e.g. hit its own limit upstream) — stop pulling more rows
            // from the server rather than continuing to decode into a void.
            if tx.send(Message::Row(raw)).is_err() {
                return Ok(());
            }
        }
        Ok(())
    }

    fn row_to_raw_row(row: &tiberius::Row) -> RawRow {
        let mut raw = RawRow::new();
        for (col, data) in row.cells() {
            if let Some(lexical) = mssql_value_to_string(data) {
                raw.insert(col.name().to_string(), lexical);
            }
        }
        raw
    }

    /// Render a MS SQL Server value as its string lexical form, or `None`
    /// for `NULL` — same "no value" convention `sql_value_to_string`
    /// (SQLite) and `postgres_value_to_string` use.
    ///
    /// Exhaustively matched (no `_ =>` catch-all arm): an unhandled variant
    /// must be an explicit, logged skip, never a silent one — the lesson
    /// from [#806](https://github.com/daghovland/rdf-datalog/issues/806)'s
    /// directional-RDF-1.2-literal silent-drop bug, which this crate's own
    /// `BLOB`/`XML`/legacy-datetime handling below follows deliberately.
    pub(super) fn mssql_value_to_string(data: &tiberius::ColumnData<'static>) -> Option<String> {
        use tiberius::ColumnData;

        match data {
            ColumnData::U8(v) => v.map(|n| n.to_string()),
            ColumnData::I16(v) => v.map(|n| n.to_string()),
            ColumnData::I32(v) => v.map(|n| n.to_string()),
            ColumnData::I64(v) => v.map(|n| n.to_string()),
            ColumnData::F32(v) => v.map(|n| n.to_string()),
            ColumnData::F64(v) => v.map(|n| n.to_string()),
            // BIT -> "true"/"false", matching postgres_value_to_string's
            // bool branch for cross-backend consistency.
            ColumnData::Bit(v) => v.map(|b| b.to_string()),
            // NVARCHAR/NCHAR (and plain VARCHAR/CHAR) all decode to this
            // one variant, already as a proper Rust `String` -- `tiberius`
            // UTF-16-decodes the N-prefixed Unicode types internally before
            // a `ColumnData::String` ever reaches this function, so there's
            // nothing extra to do for Unicode text here (confirmed by
            // reading `tiberius`'s own column-decoding source during this
            // issue's implementation, not assumed).
            ColumnData::String(v) => v.as_ref().map(|s| s.to_string()),
            ColumnData::Guid(v) => v.map(|g| g.to_string()),
            ColumnData::Numeric(v) => v.map(|n| n.to_string()),
            // DATETIMEOFFSET: rendered as RFC 3339 with the offset
            // preserved, e.g. "2026-12-20T10:00:00+02:00". `AutoSi` keeps a
            // variable number of fractional-second digits (SQL Server's
            // datetimeoffset carries up to 100ns precision); `use_z: false`
            // always renders the offset explicitly (e.g. "+00:00"), never
            // collapsing a zero offset to "Z" -- the #806 lesson this doc
            // comment and `sql_value_to_string`'s BLOB-skip branch both
            // point at: a reader must not be able to mistake "the offset
            // happened to be zero" for "the offset was silently dropped".
            ColumnData::DateTimeOffset(_) => {
                match <chrono::DateTime<chrono::FixedOffset> as tiberius::FromSql>::from_sql(data) {
                    Ok(Some(dt)) => Some(dt.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false)),
                    Ok(None) => None,
                    Err(e) => {
                        log::warn!("MS SQL source: DATETIMEOFFSET conversion failed: {e}");
                        None
                    }
                }
            }
            // Legacy DATETIME/SMALLDATETIME and the newer DATE/TIME/
            // DATETIME2 types have no mapping fixture exercising them yet
            // -- logged and skipped rather than guessing a lexical form,
            // same "no silent guess" policy as DATETIMEOFFSET above. Lexical
            // forms (and join-tier agreement on these columns) are tracked
            // in [#875](https://github.com/daghovland/rdf-datalog/issues/875).
            ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) => {
                log::warn!(
                    "MS SQL source: DATETIME/SMALLDATETIME column value skipped (lexical form not yet implemented, see #875)"
                );
                None
            }
            ColumnData::Date(_) | ColumnData::Time(_) | ColumnData::DateTime2(_) => {
                log::warn!(
                    "MS SQL source: DATE/TIME/DATETIME2 column value skipped (lexical form not yet implemented, see #875)"
                );
                None
            }
            ColumnData::Binary(_) => {
                log::warn!(
                    "MS SQL source: VARBINARY/IMAGE column value skipped (no RML binary term type)"
                );
                None
            }
            ColumnData::Xml(_) => {
                log::warn!(
                    "MS SQL source: XML column value skipped (lexical form not yet implemented, see #875)"
                );
                None
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use chrono::TimeZone;

        #[test]
        fn bit_renders_as_true_false_matching_postgres_convention() {
            assert_eq!(
                mssql_value_to_string(&tiberius::ColumnData::Bit(Some(true))),
                Some("true".to_string())
            );
            assert_eq!(
                mssql_value_to_string(&tiberius::ColumnData::Bit(Some(false))),
                Some("false".to_string())
            );
        }

        #[test]
        fn null_is_omitted_for_every_scalar_kind() {
            assert_eq!(
                mssql_value_to_string(&tiberius::ColumnData::I32(None)),
                None
            );
            assert_eq!(
                mssql_value_to_string(&tiberius::ColumnData::String(None)),
                None
            );
            assert_eq!(
                mssql_value_to_string(&tiberius::ColumnData::Bit(None)),
                None
            );
            assert_eq!(
                mssql_value_to_string(&tiberius::ColumnData::DateTimeOffset(None)),
                None
            );
        }

        #[test]
        fn nvarchar_text_round_trips_as_a_plain_string() {
            // tiberius's `ColumnData::String` is used for NVARCHAR/NCHAR
            // exactly as it is for plain VARCHAR/CHAR -- confirming (per
            // this function's doc comment) that no extra Unicode handling
            // is needed: a `ColumnData::String(Some(Cow::Borrowed(..)))`
            // holding non-ASCII text decodes to the same `String` either
            // way.
            let unicode = "caf\u{e9} \u{6771}\u{4eac}"; // "café 東京"
            let data =
                tiberius::ColumnData::String(Some(std::borrow::Cow::Owned(unicode.to_string())));
            assert_eq!(mssql_value_to_string(&data), Some(unicode.to_string()));
        }

        #[test]
        fn integer_and_float_kinds_render_their_plain_decimal_form() {
            assert_eq!(
                mssql_value_to_string(&tiberius::ColumnData::I64(Some(42))),
                Some("42".to_string())
            );
            assert_eq!(
                mssql_value_to_string(&tiberius::ColumnData::F64(Some(1.5))),
                Some("1.5".to_string())
            );
        }

        #[test]
        fn binary_is_skipped_like_blob_not_silently_coerced() {
            assert_eq!(
                mssql_value_to_string(&tiberius::ColumnData::Binary(Some(
                    std::borrow::Cow::Owned(vec![1, 2, 3])
                ))),
                None
            );
        }

        /// `DATETIMEOFFSET` round-trip: build a `ColumnData` the same way
        /// `tiberius`'s wire decoder would (via the `chrono`-feature
        /// `IntoSql` impl for `chrono::DateTime<FixedOffset>`, confirmed by
        /// reading `tiberius::tds::time::chrono`'s source during this
        /// issue's implementation), then confirm the rendered lexical form
        /// preserves the non-UTC offset instead of collapsing it.
        #[test]
        fn datetimeoffset_renders_rfc3339_preserving_a_non_utc_offset() {
            use tiberius::IntoSql;

            let offset = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
            let dt = offset
                .from_local_datetime(
                    &chrono::NaiveDate::from_ymd_opt(2026, 12, 20)
                        .unwrap()
                        .and_hms_opt(10, 0, 0)
                        .unwrap(),
                )
                .unwrap();
            let data: tiberius::ColumnData<'static> = dt.into_sql();

            assert_eq!(
                mssql_value_to_string(&data),
                Some("2026-12-20T10:00:00+02:00".to_string())
            );
        }

        #[test]
        fn datetimeoffset_preserves_a_zero_offset_rather_than_collapsing_to_z() {
            use tiberius::IntoSql;

            let dt = chrono::Utc
                .with_ymd_and_hms(2026, 12, 20, 10, 0, 0)
                .unwrap()
                .fixed_offset();
            let data: tiberius::ColumnData<'static> = dt.into_sql();

            // Must render "+00:00", never "Z" -- the #806 silent-offset-drop
            // lesson this function's doc comment calls out.
            assert_eq!(
                mssql_value_to_string(&data),
                Some("2026-12-20T10:00:00+00:00".to_string())
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::JoinCondition;

    #[test]
    fn build_pushdown_query_prefixes_and_aliases_every_column() {
        let sql = build_pushdown_query(
            SqlDialect::Ansi,
            "SELECT * FROM \"student\"",
            "SELECT * FROM \"sport\"",
            &["id".to_string(), "sport_id".to_string()],
            &["id".to_string(), "name".to_string()],
            &[JoinCondition {
                left_column: "sport_id".to_string(),
                right_column: "id".to_string(),
            }],
        );
        assert_eq!(
            sql,
            "SELECT c.\"id\" AS \"child_id\", c.\"sport_id\" AS \"child_sport_id\", \
             p.\"id\" AS \"parent_id\", p.\"name\" AS \"parent_name\" \
             FROM (SELECT * FROM \"student\") AS c JOIN (SELECT * FROM \"sport\") AS p \
             ON (c.\"sport_id\" = p.\"id\" AND c.\"sport_id\" <> '' AND p.\"id\" <> '')"
        );
    }

    #[test]
    fn build_pushdown_query_ands_multiple_conditions() {
        let sql = build_pushdown_query(
            SqlDialect::Ansi,
            "SELECT * FROM \"a\"",
            "SELECT * FROM \"b\"",
            &["x".to_string()],
            &["y".to_string()],
            &[
                JoinCondition {
                    left_column: "x".to_string(),
                    right_column: "y".to_string(),
                },
                JoinCondition {
                    left_column: "z".to_string(),
                    right_column: "w".to_string(),
                },
            ],
        );
        assert!(sql.contains(
            "ON (c.\"x\" = p.\"y\" AND c.\"x\" <> '' AND p.\"y\" <> '') AND (c.\"z\" = p.\"w\" AND c.\"z\" <> '' AND p.\"w\" <> '')"
        ));
    }

    #[test]
    fn quote_identifier_doubles_embedded_quotes() {
        assert_eq!(quote_identifier("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn quote_mssql_identifier_with_no_schema() {
        assert_eq!(quote_mssql_identifier("MyView"), "[MyView]");
    }

    #[test]
    fn quote_mssql_identifier_is_schema_qualified() {
        assert_eq!(quote_mssql_identifier("dbo.MyView"), "[dbo].[MyView]");
    }

    #[test]
    fn quote_mssql_identifier_doubles_embedded_closing_brackets() {
        assert_eq!(quote_mssql_identifier("a]b"), "[a]]b]");
        assert_eq!(quote_mssql_identifier("dbo.a]b"), "[dbo].[a]]b]");
    }

    // ── T-SQL dialect (MS SQL Server pushdown, #850) ──

    #[test]
    fn dialect_of_connection() {
        assert_eq!(
            SqlDialect::of(&SqlConnection::Sqlite("x.sqlite".into())),
            SqlDialect::Ansi
        );
        assert_eq!(
            SqlDialect::of(&SqlConnection::Postgres("PG".to_string())),
            SqlDialect::Ansi
        );
        assert_eq!(
            SqlDialect::of(&SqlConnection::MsSql("MSSQL".to_string())),
            SqlDialect::TSql
        );
    }

    #[test]
    fn quote_mssql_column_doubles_embedded_closing_brackets() {
        assert_eq!(quote_mssql_column("a]b"), "[a]]b]");
    }

    #[test]
    fn quote_mssql_column_does_not_split_on_dots() {
        // Unlike table names, a column (or `child_`/`parent_` alias) is a
        // single identifier: `a.b` must stay one bracket-quoted name.
        assert_eq!(quote_mssql_column("a.b"), "[a.b]");
    }

    #[test]
    fn base_query_sql_tsql_table_is_bracket_quoted_and_schema_split() {
        assert_eq!(
            base_query_sql(
                &SqlQuery::Table("dbo.Student".to_string()),
                SqlDialect::TSql
            ),
            "SELECT * FROM [dbo].[Student]"
        );
    }

    #[test]
    fn base_query_sql_ansi_table_is_double_quoted() {
        assert_eq!(
            base_query_sql(&SqlQuery::Table("student".to_string()), SqlDialect::Ansi),
            "SELECT * FROM \"student\""
        );
    }

    #[test]
    fn base_query_sql_trims_trailing_semicolon_in_both_dialects() {
        for dialect in [SqlDialect::Ansi, SqlDialect::TSql] {
            assert_eq!(
                base_query_sql(&SqlQuery::Query("SELECT 1 ; ".to_string()), dialect),
                "SELECT 1"
            );
        }
    }

    #[test]
    fn column_discovery_sql_ansi_uses_limit_0() {
        assert_eq!(
            column_discovery_sql(SqlDialect::Ansi, "SELECT * FROM \"t\""),
            "SELECT * FROM (SELECT * FROM \"t\") LIMIT 0"
        );
    }

    #[test]
    fn column_discovery_sql_tsql_uses_top_0_and_names_the_derived_table() {
        // T-SQL has no `LIMIT`, and requires every derived table to be aliased.
        assert_eq!(
            column_discovery_sql(SqlDialect::TSql, "SELECT * FROM [t]"),
            "SELECT TOP 0 * FROM (SELECT * FROM [t]) AS t"
        );
    }

    #[test]
    fn build_pushdown_query_tsql_brackets_prefixes_and_aliases_every_column() {
        let sql = build_pushdown_query(
            SqlDialect::TSql,
            "SELECT * FROM [student]",
            "SELECT * FROM [sport]",
            &["id".to_string(), "sport_id".to_string()],
            &["id".to_string(), "na]me".to_string()],
            &[JoinCondition {
                left_column: "sport_id".to_string(),
                right_column: "id".to_string(),
            }],
        );
        // The empty-string guard is `DATALENGTH(..) > 0`, not `<> ''`: T-SQL
        // implicitly converts `''` to the column's type, so `int_col <> ''`
        // would mean `int_col <> 0` (silently dropping key 0) and a
        // `uniqueidentifier` key would fail to convert.
        assert_eq!(
            sql,
            "SELECT c.[id] AS [child_id], c.[sport_id] AS [child_sport_id], \
             p.[id] AS [parent_id], p.[na]]me] AS [parent_na]]me] \
             FROM (SELECT * FROM [student]) AS c JOIN (SELECT * FROM [sport]) AS p \
             ON (c.[sport_id] = p.[id] AND DATALENGTH(c.[sport_id]) > 0 AND DATALENGTH(p.[id]) > 0)"
        );
    }

    #[test]
    fn build_pushdown_query_tsql_ands_multiple_conditions() {
        let sql = build_pushdown_query(
            SqlDialect::TSql,
            "SELECT * FROM [a]",
            "SELECT * FROM [b]",
            &["x".to_string()],
            &["y".to_string()],
            &[
                JoinCondition {
                    left_column: "x".to_string(),
                    right_column: "y".to_string(),
                },
                JoinCondition {
                    left_column: "z".to_string(),
                    right_column: "w".to_string(),
                },
            ],
        );
        assert!(sql.ends_with(
            "ON (c.[x] = p.[y] AND DATALENGTH(c.[x]) > 0 AND DATALENGTH(p.[y]) > 0) \
             AND (c.[z] = p.[w] AND DATALENGTH(c.[z]) > 0 AND DATALENGTH(p.[w]) > 0)"
        ));
    }
}
