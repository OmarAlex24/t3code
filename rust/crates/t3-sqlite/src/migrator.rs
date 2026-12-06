use crate::error::SqliteError;
use crate::schema::table_exists;

/// Name of the migration ledger table effect's Migrator writes.
pub const MIGRATIONS_TABLE: &str = "effect_sql_migrations";

// Byte-identical to the fixture `migrationLedger.sql`; effect's Migrator stores the text verbatim.
const LEDGER_SQL: &str = "CREATE TABLE \"effect_sql_migrations\" (\n  migration_id integer PRIMARY KEY NOT NULL,\n  created_at datetime NOT NULL DEFAULT current_timestamp,\n  name VARCHAR(255) NOT NULL\n)";

/// One migration step: its id, manifest name, and body.
pub type MigrationFn = fn(&rusqlite::Transaction<'_>) -> rusqlite::Result<()>;

/// A migration in the manifest.
#[derive(Clone, Copy)]
pub struct Migration {
    /// Migration id; migrations run in ascending id order.
    pub id: i64,
    /// Manifest name; recorded rows must match it.
    pub name: &'static str,
    /// The migration body, run inside an IMMEDIATE transaction.
    pub run: MigrationFn,
}

/// A row of the migration ledger.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RecordedMigration {
    /// Recorded `migration_id`.
    pub id: i64,
    /// Recorded `name`.
    pub name: String,
}

/// Creates the ledger exactly like effect's Migrator (fixture `migrationLedger.sql`) when missing.
pub fn ensure_ledger(conn: &rusqlite::Connection) -> Result<(), SqliteError> {
    if table_exists(conn, MIGRATIONS_TABLE)? {
        return Ok(());
    }
    conn.execute(LEDGER_SQL, ())?;
    Ok(())
}

/// Empty when the ledger table does not exist; ordered by id.
pub fn recorded_migrations(
    conn: &rusqlite::Connection,
) -> Result<Vec<RecordedMigration>, SqliteError> {
    if !table_exists(conn, MIGRATIONS_TABLE)? {
        return Ok(Vec::new());
    }
    let mut stmt =
        conn.prepare("SELECT migration_id, name FROM effect_sql_migrations ORDER BY migration_id")?;
    let rows = stmt
        .query_map([], |row| {
            Ok(RecordedMigration {
                id: row.get(0)?,
                name: row.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// True when the ledger is missing or its highest recorded id is below the manifest head.
pub fn has_pending_migrations(
    conn: &rusqlite::Connection,
    migrations: &[Migration],
) -> Result<bool, SqliteError> {
    if !table_exists(conn, MIGRATIONS_TABLE)? {
        return Ok(true);
    }
    let latest: Option<i64> = conn.query_row(
        "SELECT MAX(migration_id) FROM effect_sql_migrations",
        (),
        |row| row.get(0),
    )?;
    let head = migrations.iter().map(|m| m.id).max().unwrap_or(0);
    Ok(latest.unwrap_or(0) < head)
}

/// Recorded ids at or below the highest recorded id whose recorded name differs from (or is
/// missing for) a manifest entry with id >= `first_checked_id`; formatted
/// `"{id}_{name} (recorded: {recorded or nothing})"` like skippedV2Migrations.
pub fn skipped_migrations(
    recorded: &[RecordedMigration],
    migrations: &[Migration],
    first_checked_id: i64,
) -> Vec<String> {
    let latest_recorded_id = recorded.iter().map(|row| row.id).max().unwrap_or(0);
    migrations
        .iter()
        .filter(|m| m.id >= first_checked_id && m.id <= latest_recorded_id)
        .filter_map(|m| {
            let recorded_name = recorded
                .iter()
                .find(|row| row.id == m.id)
                .map(|row| row.name.as_str());
            match recorded_name {
                Some(name) if name == m.name => None,
                _ => Some(format!(
                    "{}_{} (recorded: {})",
                    m.id,
                    m.name,
                    recorded_name.unwrap_or("nothing")
                )),
            }
        })
        .collect()
}

/// Runs every migration with id > MAX(recorded id), ascending, each in its own IMMEDIATE
/// transaction that also inserts `(migration_id, name)` into the ledger. Returns the ones it ran.
pub fn run_migrations(
    conn: &mut rusqlite::Connection,
    migrations: &[Migration],
    first_checked_id: i64,
) -> Result<Vec<RecordedMigration>, SqliteError> {
    ensure_ledger(conn)?;
    let recorded = recorded_migrations(conn)?;
    let skipped = skipped_migrations(&recorded, migrations, first_checked_id);
    if !skipped.is_empty() {
        return Err(SqliteError::BadMigrationState(skipped.join(", ")));
    }
    let latest_recorded_id = recorded.iter().map(|row| row.id).max().unwrap_or(0);
    let mut pending: Vec<&Migration> = migrations
        .iter()
        .filter(|m| m.id > latest_recorded_id)
        .collect();
    pending.sort_by_key(|m| m.id);
    let mut ran = Vec::with_capacity(pending.len());
    for m in pending {
        // One transaction per migration: a restart resumes after the last finished migration.
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        (m.run)(&tx).map_err(|source| SqliteError::MigrationFailed {
            id: m.id,
            name: m.name.to_string(),
            source,
        })?;
        tx.execute(
            "INSERT INTO effect_sql_migrations (migration_id, name) VALUES (?1, ?2)",
            (m.id, m.name),
        )?;
        tx.commit()?;
        ran.push(RecordedMigration {
            id: m.id,
            name: m.name.to_string(),
        });
    }
    Ok(ran)
}

#[cfg(test)]
mod tests {
    use super::*;

    // reason: must match MigrationFn's signature.
    #[allow(clippy::unnecessary_wraps)]
    fn noop(_tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
        Ok(())
    }

    #[test]
    fn skipped_lists_divergent_names() {
        let recorded = vec![
            RecordedMigration {
                id: 1,
                name: "One".to_string(),
            },
            RecordedMigration {
                id: 2,
                name: "Other".to_string(),
            },
        ];
        let migrations = vec![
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
            Migration {
                id: 3,
                name: "Three",
                run: noop,
            },
        ];
        assert_eq!(
            skipped_migrations(&recorded, &migrations, 1),
            vec!["2_Two (recorded: Other)"]
        );
    }

    #[test]
    fn skipped_reports_missing_recordings() {
        let recorded = vec![RecordedMigration {
            id: 2,
            name: "Two".to_string(),
        }];
        let migrations = vec![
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
        assert_eq!(
            skipped_migrations(&recorded, &migrations, 1),
            vec!["1_One (recorded: nothing)"]
        );
        assert!(skipped_migrations(&recorded, &migrations, 2).is_empty());
    }
}
