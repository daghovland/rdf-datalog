/// Unit tests for MS SQL Server DSN resolution (`loader::resolve_sql_connection`,
/// private — exercised here through `load_mapping_from_str`) and its
/// credential-safety requirement: `rml:source` must be a `"${VAR}"`
/// environment-variable reference, never a literal connection string. See
/// `docs/plans/RML_SQL_PLAN.md`'s "MS SQL Server" section and
/// [#845](https://github.com/daghovland/rdf-datalog/issues/845).
///
/// Mirrors `rml/tests/postgres_dsn_tests.rs` closely — see that file's own
/// doc comment for why no live server is required or used here. The one
/// addition specific to MS SQL Server is `rml:sqlVersion "mssql"`, the
/// discriminator a `LogicalSource` uses to select `SqlConnection::MsSql`
/// over the default `Postgres` for a bare `"${VAR}"` reference.
use rml::RmlError;
use rml::ast::{LogicalSourceRef, SqlConnection};
use rml::loader::load_mapping_from_str;

fn mapping_with_source_and_version(source: &str, sql_version: Option<&str>) -> String {
    let sql_version_triple = match sql_version {
        Some(v) => format!("rml:sqlVersion \"{v}\" ;"),
        None => String::new(),
    };
    format!(
        r#"
@prefix rml: <http://w3id.org/rml/> .
@prefix ex: <http://example.com/> .

<http://example.com/TM>
    a rml:TriplesMap ;
    rml:logicalSource [
        rml:source "{source}" ;
        {sql_version_triple}
        rml:tableName "student"
    ] ;
    rml:subjectMap [ rml:template "http://example.com/Student/{{id}}" ] .
"#
    )
}

fn mapping_with_mssql_source(source: &str) -> String {
    mapping_with_source_and_version(source, Some("mssql"))
}

#[test]
fn env_var_reference_resolves_to_mssql_connection_holding_only_the_var_name() {
    // SAFETY: unique var name, not shared with other tests running in
    // parallel in this binary.
    unsafe {
        std::env::set_var(
            "RML_TEST_MSSQL_DSN_OK",
            "Server=tcp:db.example.com,1433;Database=students;User ID=sa;Password=hunter2;",
        );
    }
    let mapping =
        load_mapping_from_str(&mapping_with_mssql_source("${RML_TEST_MSSQL_DSN_OK}")).unwrap();
    let source = &mapping.triples_maps[0].logical_source.source;
    match source {
        LogicalSourceRef::Sql(sql_ref) => {
            assert_eq!(
                sql_ref.connection,
                SqlConnection::MsSql("RML_TEST_MSSQL_DSN_OK".to_string()),
                "SqlConnection::MsSql must hold the variable name, not the resolved connection string"
            );
        }
        other => panic!("expected LogicalSourceRef::Sql, got {other:?}"),
    }
    unsafe {
        std::env::remove_var("RML_TEST_MSSQL_DSN_OK");
    }
}

#[test]
fn sqlversion_is_case_insensitive_and_accepts_sqlserver_alias() {
    unsafe {
        std::env::set_var("RML_TEST_MSSQL_DSN_ALIAS", "Server=tcp:localhost,1433;");
    }
    for version in ["MSSQL", "MsSql", "sqlserver", "SqlServer"] {
        let mapping = load_mapping_from_str(&mapping_with_source_and_version(
            "${RML_TEST_MSSQL_DSN_ALIAS}",
            Some(version),
        ))
        .unwrap();
        match &mapping.triples_maps[0].logical_source.source {
            LogicalSourceRef::Sql(sql_ref) => {
                assert_eq!(
                    sql_ref.connection,
                    SqlConnection::MsSql("RML_TEST_MSSQL_DSN_ALIAS".to_string()),
                    "rml:sqlVersion {version:?} must select SqlConnection::MsSql"
                );
            }
            other => panic!("expected LogicalSourceRef::Sql, got {other:?}"),
        }
    }
    unsafe {
        std::env::remove_var("RML_TEST_MSSQL_DSN_ALIAS");
    }
}

#[test]
fn bare_env_var_reference_without_sqlversion_still_resolves_to_postgres() {
    // Backward compatibility: existing Postgres mappings have no
    // rml:sqlVersion at all, and must keep resolving the same way they did
    // before #845 introduced the discriminator.
    unsafe {
        std::env::set_var(
            "RML_TEST_NO_SQLVERSION",
            "postgres://user:hunter2@localhost/db",
        );
    }
    let mapping = load_mapping_from_str(&mapping_with_source_and_version(
        "${RML_TEST_NO_SQLVERSION}",
        None,
    ))
    .unwrap();
    match &mapping.triples_maps[0].logical_source.source {
        LogicalSourceRef::Sql(sql_ref) => {
            assert_eq!(
                sql_ref.connection,
                SqlConnection::Postgres("RML_TEST_NO_SQLVERSION".to_string())
            );
        }
        other => panic!("expected LogicalSourceRef::Sql, got {other:?}"),
    }
    unsafe {
        std::env::remove_var("RML_TEST_NO_SQLVERSION");
    }
}

#[test]
fn missing_env_var_is_rejected_at_load_time() {
    // Deliberately not set.
    unsafe {
        std::env::remove_var("RML_TEST_MSSQL_DSN_MISSING");
    }
    let err = load_mapping_from_str(&mapping_with_mssql_source("${RML_TEST_MSSQL_DSN_MISSING}"))
        .unwrap_err();
    match err {
        RmlError::MissingEnvVar(var) => assert_eq!(var, "RML_TEST_MSSQL_DSN_MISSING"),
        other => panic!("expected RmlError::MissingEnvVar, got {other:?}"),
    }
}

#[test]
fn literal_ado_net_connection_string_is_rejected_not_treated_as_sqlite_path() {
    let err = load_mapping_from_str(&mapping_with_mssql_source(
        "Server=tcp:db.example.com,1433;Database=students;User ID=sa;Password=hunter2;",
    ))
    .unwrap_err();
    match err {
        RmlError::InsecureSqlSource { property } => {
            assert_eq!(property, "rml:source");
        }
        other => panic!("expected RmlError::InsecureSqlSource, got {other:?}"),
    }
}

#[test]
fn literal_ado_net_connection_string_is_rejected_case_insensitively() {
    // ADO.NET keys are conventionally capitalized ("Server=", "Password="),
    // unlike libpq's lowercase-only "key=value" form — the rejection check
    // must not be fooled by casing alone.
    let err = load_mapping_from_str(&mapping_with_mssql_source(
        "server=tcp:db.example.com,1433;database=students;pwd=hunter2;",
    ))
    .unwrap_err();
    match err {
        RmlError::InsecureSqlSource { property } => {
            assert_eq!(property, "rml:source");
        }
        other => panic!("expected RmlError::InsecureSqlSource, got {other:?}"),
    }
}

#[test]
fn literal_data_source_form_is_rejected() {
    let err = load_mapping_from_str(&mapping_with_mssql_source(
        "Data Source=db.example.com;Initial Catalog=students;User ID=sa;Password=hunter2;",
    ))
    .unwrap_err();
    match err {
        RmlError::InsecureSqlSource { property } => {
            assert_eq!(property, "rml:source");
        }
        other => panic!("expected RmlError::InsecureSqlSource, got {other:?}"),
    }
}

#[test]
fn error_message_never_echoes_the_rejected_literal_credential() {
    let secret_dsn =
        "Server=tcp:db.example.com,1433;Database=students;User ID=sa;Password=supersecretpassword;";
    let err = load_mapping_from_str(&mapping_with_mssql_source(secret_dsn)).unwrap_err();
    let message = err.to_string();
    assert!(
        !message.contains("supersecretpassword"),
        "error message must not echo the rejected literal credential, got: {message}"
    );
}

#[test]
fn plain_sqlite_file_path_is_unaffected_by_mssql_dsn_resolution() {
    // No rml:sqlVersion and no "${VAR}" shape — unaffected either way.
    let mapping =
        load_mapping_from_str(&mapping_with_source_and_version("students.sqlite", None)).unwrap();
    match &mapping.triples_maps[0].logical_source.source {
        LogicalSourceRef::Sql(sql_ref) => {
            assert_eq!(
                sql_ref.connection,
                SqlConnection::Sqlite("students.sqlite".into())
            );
        }
        other => panic!("expected LogicalSourceRef::Sql, got {other:?}"),
    }
}

/// No live MS SQL Server is reachable in this repo's CI (see
/// [#847](https://github.com/daghovland/rdf-datalog/issues/847) for that) —
/// but connecting to a deliberately-unreachable address still exercises two
/// things worth covering without one:
///
/// 1. The `tokio::runtime::Builder::new_current_thread` bridge
///    (`sources::sql::mssql`) must not panic when driven from a thread
///    that's already running inside another async context. This test's own
///    process isn't one, so it can't directly reproduce the
///    `sparql_endpoint` axum/tokio scenario the module doc comment
///    describes, but it does confirm the connect-failure path returns a
///    plain `Err` rather than panicking for any other reason (a `block_on`
///    nested inside `block_on` on the *same* thread is the specific panic
///    shape avoided by spawning a dedicated OS thread — see that module's
///    doc comment).
/// 2. The resulting error must not echo the credential embedded in the
///    connection string — the same credential-safety property
///    `error_message_never_echoes_the_rejected_literal_credential` checks
///    at the loader/rejection layer, checked here at the actual connect
///    layer instead.
#[test]
fn connecting_to_an_unreachable_server_errors_cleanly_without_leaking_the_password() {
    unsafe {
        std::env::set_var(
            "RML_TEST_MSSQL_UNREACHABLE",
            // Port 1 is never a SQL Server listener; this fails fast
            // (connection refused) rather than hanging on a firewall
            // black-hole, keeping the test itself fast.
            "Server=tcp:127.0.0.1,1;Database=students;User ID=sa;Password=hunter2;TrustServerCertificate=true;",
        );
    }

    let mapping =
        load_mapping_from_str(&mapping_with_mssql_source("${RML_TEST_MSSQL_UNREACHABLE}"))
            .expect("loader only validates the env var is set, not that the server is reachable");

    let sql_ref = match &mapping.triples_maps[0].logical_source.source {
        LogicalSourceRef::Sql(sql_ref) => sql_ref.clone(),
        other => panic!("expected LogicalSourceRef::Sql, got {other:?}"),
    };
    let source = rml::sources::sql::SqlSource::new(sql_ref.connection, sql_ref.query);

    // SqlSource::rows() must return rather than panic, even though the
    // underlying connect attempt fails.
    let mut rows = source.rows();
    let first = rows
        .next()
        .expect("a connection failure yields exactly one Err item, not an empty iterator");
    let err = first.expect_err("connecting to an unreachable address must not succeed");
    let message = err.to_string();
    assert!(
        !message.contains("hunter2"),
        "connect-failure error message must not echo the DSN's password, got: {message}"
    );

    unsafe {
        std::env::remove_var("RML_TEST_MSSQL_UNREACHABLE");
    }
}
