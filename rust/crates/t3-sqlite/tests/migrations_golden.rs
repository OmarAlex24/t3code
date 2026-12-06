// reason: tests may panic on unexpected fixture or SQLite failures.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use t3_sqlite::migrations::{FIRST_V2_MIGRATION_ID, MIGRATIONS, run_all};
use t3_sqlite::migrator::{self, RecordedMigration};
use t3_sqlite::schema::{self, SchemaObject};

fn fixture() -> serde_json::Value {
    t3_parity_harness::load_golden_json("sqlite/schema_reference.json")
}

fn copy_reference(dir: &std::path::Path) -> PathBuf {
    let source = t3_parity_harness::golden_path("sqlite/reference_statev2.sqlite");
    let target = dir.join("reference_statev2.sqlite");
    std::fs::copy(&source, &target).unwrap();
    target
}

fn fresh_database(dir: &std::path::Path) -> rusqlite::Connection {
    rusqlite::Connection::open(dir.join("fresh.sqlite")).unwrap()
}

#[test]
fn run_all_reproduces_the_reference_schema() {
    let fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let mut conn = fresh_database(dir.path());

    let ran = run_all(&mut conn).unwrap();
    assert_eq!(ran.len(), 131, "migration count");

    let expected_schema: Vec<SchemaObject> =
        serde_json::from_value(fixture["schema"].clone()).unwrap();
    assert!(!expected_schema.is_empty(), "fixture schema is empty");
    let actual_schema = schema::sqlite_master(&conn).unwrap();
    assert_eq!(
        actual_schema.len(),
        expected_schema.len(),
        "sqlite_master row count"
    );
    for (actual, expected) in actual_schema.iter().zip(&expected_schema) {
        assert_eq!(actual, expected, "sqlite_master row {}", actual.name);
    }
    assert_eq!(
        serde_json::to_value(&actual_schema).unwrap(),
        fixture["schema"],
        "sqlite_master serialized"
    );

    let expected_ledger: Vec<RecordedMigration> =
        serde_json::from_value(fixture["migrations"].clone()).unwrap();
    assert!(!expected_ledger.is_empty(), "fixture ledger is empty");
    let ledger = migrator::recorded_migrations(&conn).unwrap();
    assert_eq!(ledger, expected_ledger, "ledger rows");
}

#[test]
fn run_all_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = fresh_database(dir.path());
    let first = run_all(&mut conn).unwrap();
    assert_eq!(first.len(), 131, "first run");
    let second = run_all(&mut conn).unwrap();
    assert!(second.is_empty(), "second run is a no-op");
    assert_eq!(
        migrator::recorded_migrations(&conn).unwrap().len(),
        131,
        "ledger unchanged"
    );
}

#[test]
fn reference_database_needs_no_migration() {
    let fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let mut conn = rusqlite::Connection::open(copy_reference(dir.path())).unwrap();
    let before = schema::sqlite_master(&conn).unwrap();
    let ran = run_all(&mut conn).unwrap();
    assert!(ran.is_empty(), "reference database is fully migrated");
    assert_eq!(
        schema::sqlite_master(&conn).unwrap(),
        before,
        "schema unchanged"
    );

    let expected_schema: Vec<serde_json::Value> =
        serde_json::from_value(fixture["schema"].clone()).unwrap();
    assert_eq!(expected_schema.len(), before.len(), "fixture row count");
}

#[test]
fn manifest_ids_and_names_match_the_fixture() {
    let fixture = fixture();
    let expected: Vec<serde_json::Value> =
        serde_json::from_value(fixture["migrations"].clone()).unwrap();
    assert_eq!(expected.len(), MIGRATIONS.len(), "manifest length");
    assert_eq!(FIRST_V2_MIGRATION_ID, 55, "first v2 id");
    for (entry, migration) in expected.iter().zip(MIGRATIONS.iter()) {
        let id = entry["id"].as_i64().unwrap();
        let name = entry["name"].as_str().unwrap();
        assert_eq!(migration.id, id, "migration {name} id");
        assert_eq!(migration.name, name, "migration {name} name");
    }
    for (index, migration) in MIGRATIONS.iter().enumerate() {
        assert_eq!(
            migration.id,
            i64::try_from(index).unwrap() + 1,
            "ascending ids"
        );
    }
}
