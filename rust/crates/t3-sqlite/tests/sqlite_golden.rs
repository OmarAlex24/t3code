// reason: tests may panic on unexpected fixture or SQLite failures.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use t3_sqlite::error::SqliteError;
use t3_sqlite::migrator::{
    self, Migration, RecordedMigration, has_pending_migrations, run_migrations,
};
use t3_sqlite::pool::{OpenOptions, SqliteWorker};
use t3_sqlite::pragmas::{
    WAL_SIZE_LIMIT_BYTES, apply_connection_pragmas, read_pragmas, setup_statements,
};
use t3_sqlite::schema::{self, SchemaObject};

fn copy_reference(dir: &Path) -> PathBuf {
    let source = t3_parity_harness::golden_path("sqlite/reference_statev2.sqlite");
    let target = dir.join("reference_statev2.sqlite");
    std::fs::copy(&source, &target).unwrap();
    target
}

fn fixture() -> serde_json::Value {
    t3_parity_harness::load_golden_json("sqlite/schema_reference.json")
}

fn fresh_connection(dir: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(dir.join("fresh.sqlite")).unwrap()
}

// reason: must match MigrationFn's signature.
#[allow(clippy::unnecessary_wraps)]
fn noop(_tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    Ok(())
}

fn create_table_a(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute("CREATE TABLE a (id integer PRIMARY KEY)", [])?;
    Ok(())
}

fn create_table_b(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute("CREATE TABLE b (id integer PRIMARY KEY)", [])?;
    Ok(())
}

fn insert_into_a(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute("INSERT INTO a (id) VALUES (1)", [])?;
    Ok(())
}

fn failing(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute("CREATE TABLE (((", [])?;
    Ok(())
}

fn manifest() -> Vec<Migration> {
    vec![
        Migration {
            id: 1,
            name: "CreateA",
            run: create_table_a,
        },
        Migration {
            id: 2,
            name: "CreateB",
            run: create_table_b,
        },
        Migration {
            id: 3,
            name: "InsertA",
            run: insert_into_a,
        },
    ]
}

#[test]
fn schema_and_migrations_match_golden() {
    let fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let conn = rusqlite::Connection::open(copy_reference(dir.path())).unwrap();

    let objects = schema::sqlite_master(&conn).unwrap();
    let expected: Vec<SchemaObject> = serde_json::from_value(fixture["schema"].clone()).unwrap();
    assert!(!expected.is_empty());
    assert_eq!(objects, expected, "sqlite_master rows");
    assert_eq!(
        serde_json::to_value(&objects).unwrap(),
        fixture["schema"],
        "sqlite_master serialized"
    );

    let ledger: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name = 'effect_sql_migrations'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        ledger,
        fixture["migrationLedger"]["sql"].as_str().unwrap(),
        "ledger SQL"
    );

    let recorded = migrator::recorded_migrations(&conn).unwrap();
    assert_eq!(recorded.len(), 131, "recorded migration count");
    let expected_recorded: Vec<RecordedMigration> =
        serde_json::from_value(fixture["migrations"].clone()).unwrap();
    assert_eq!(recorded, expected_recorded, "recorded migrations");
    assert_eq!(
        serde_json::to_value(&recorded).unwrap(),
        fixture["migrations"],
        "recorded migrations serialized"
    );
}

#[test]
fn pragmas_match_golden() {
    let fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let conn = rusqlite::Connection::open(copy_reference(dir.path())).unwrap();

    apply_connection_pragmas(&conn).unwrap();
    let snapshot = read_pragmas(&conn).unwrap();
    assert_eq!(
        serde_json::to_value(&snapshot).unwrap(),
        fixture["pragmas"]["readBack"],
        "pragmas readBack"
    );

    let statements = setup_statements();
    let expected_statements: Vec<String> =
        serde_json::from_value(fixture["pragmas"]["statements"].clone()).unwrap();
    assert!(!expected_statements.is_empty());
    assert_eq!(statements, expected_statements, "setup statements");
    assert_eq!(
        fixture["pragmas"]["walSizeLimitBytes"].as_i64().unwrap(),
        WAL_SIZE_LIMIT_BYTES,
        "wal size limit"
    );
}

#[test]
fn auto_vacuum_only_on_fresh_database() {
    let dir = tempfile::tempdir().unwrap();
    let conn = fresh_connection(dir.path());
    apply_connection_pragmas(&conn).unwrap();
    let snapshot = read_pragmas(&conn).unwrap();
    assert_eq!(snapshot.auto_vacuum, 2, "fresh database auto_vacuum");

    let dir = tempfile::tempdir().unwrap();
    let conn = fresh_connection(dir.path());
    conn.execute("CREATE TABLE existing (id integer)", [])
        .unwrap();
    apply_connection_pragmas(&conn).unwrap();
    let snapshot = read_pragmas(&conn).unwrap();
    assert_eq!(snapshot.auto_vacuum, 0, "existing database auto_vacuum");
}

#[test]
fn migrator_runs_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = fresh_connection(dir.path());
    let manifest = manifest();

    let ran = run_migrations(&mut conn, &manifest, 1).unwrap();
    assert_eq!(
        ran,
        vec![
            RecordedMigration {
                id: 1,
                name: "CreateA".to_string()
            },
            RecordedMigration {
                id: 2,
                name: "CreateB".to_string()
            },
            RecordedMigration {
                id: 3,
                name: "InsertA".to_string()
            },
        ],
        "first run"
    );

    let rerun = run_migrations(&mut conn, &manifest, 1).unwrap();
    assert!(rerun.is_empty(), "second run is a no-op");
    assert!(
        !has_pending_migrations(&conn, &manifest).unwrap(),
        "nothing pending"
    );
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM a", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1, "migration 3 inserted");
}

#[test]
fn ensure_ledger_matches_golden_sql() {
    let fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let conn = fresh_connection(dir.path());
    migrator::ensure_ledger(&conn).unwrap();
    let sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name = 'effect_sql_migrations'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        sql,
        fixture["migrationLedger"]["sql"].as_str().unwrap(),
        "ledger SQL on fresh database"
    );
}

#[test]
fn failing_migration_rolls_back_itself_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = fresh_connection(dir.path());
    let manifest = vec![
        Migration {
            id: 1,
            name: "CreateA",
            run: create_table_a,
        },
        Migration {
            id: 2,
            name: "Fails",
            run: failing,
        },
    ];
    let error = run_migrations(&mut conn, &manifest, 1).unwrap_err();
    assert!(
        matches!(
            &error,
            SqliteError::MigrationFailed { id: 2, name, .. } if name == "Fails"
        ),
        "expected MigrationFailed, got {error:?}"
    );
    let recorded = migrator::recorded_migrations(&conn).unwrap();
    assert_eq!(recorded.len(), 1, "only migration 1 recorded");
    assert_eq!(recorded[0].id, 1);
    let table_b = schema::table_exists(&conn, "b").unwrap();
    assert!(!table_b, "table b absent after rollback");
}

#[test]
fn divergent_history_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = fresh_connection(dir.path());
    let divergent = vec![
        Migration {
            id: 1,
            name: "One",
            run: noop,
        },
        Migration {
            id: 2,
            name: "Other",
            run: noop,
        },
    ];
    run_migrations(&mut conn, &divergent, 1).unwrap();

    let renamed = vec![
        Migration {
            id: 1,
            name: "One",
            run: noop,
        },
        Migration {
            id: 2,
            name: "Two",
            run: noop,
        },
    ];
    let error = run_migrations(&mut conn, &renamed, 1).unwrap_err();
    assert!(
        matches!(
            &error,
            SqliteError::BadMigrationState(message)
                if message == "2_Two (recorded: Other)"
        ),
        "expected BadMigrationState, got {error:?}"
    );
}

#[test]
fn reference_database_has_no_pending_migrations() {
    let fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let conn = rusqlite::Connection::open(copy_reference(dir.path())).unwrap();
    let expected: Vec<serde_json::Value> =
        serde_json::from_value(fixture["migrations"].clone()).unwrap();
    let manifest: Vec<Migration> = expected
        .iter()
        .map(|entry| Migration {
            id: entry["id"].as_i64().unwrap(),
            name: "",
            run: noop,
        })
        .collect();
    assert!(!manifest.is_empty(), "fixture manifest is empty");
    assert!(
        !has_pending_migrations(&conn, &manifest).unwrap(),
        "reference database is fully migrated"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn worker_runs_jobs_on_its_thread() {
    let dir = tempfile::tempdir().unwrap();
    let worker = SqliteWorker::open(OpenOptions {
        path: dir.path().join("worker.sqlite"),
        apply_pragmas: true,
        read_only: false,
    })
    .unwrap();

    let journal_mode: String = worker
        .run(|conn| {
            let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
            Ok(mode)
        })
        .await
        .unwrap();
    assert_eq!(journal_mode, "wal", "worker applied pragmas");

    for index in 0..20_i64 {
        worker
            .run(move |conn| {
                conn.execute("CREATE TABLE IF NOT EXISTS rows (id integer)", [])?;
                conn.execute("INSERT INTO rows (id) VALUES (?1)", [index])?;
                Ok(())
            })
            .await
            .unwrap();
    }
    let count: i64 = worker
        .run(|conn| {
            conn.query_row("SELECT COUNT(*) FROM rows", [], |row| row.get(0))
                .map_err(SqliteError::Sqlite)
        })
        .await
        .unwrap();
    assert_eq!(count, 20, "job rows");

    drop(worker);
}
