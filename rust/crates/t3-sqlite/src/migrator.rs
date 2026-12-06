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

/// True when the ledger is missing, its highest recorded id is below the manifest head, or a
/// V2-preview row still carries the `OrchestrationV2` name at id 53 or 54.
pub fn has_pending_migrations(
    conn: &rusqlite::Connection,
    migrations: &[Migration],
) -> Result<bool, SqliteError> {
    if !table_exists(conn, MIGRATIONS_TABLE)? {
        return Ok(true);
    }
    let row: (Option<i64>, i64) = conn.query_row(
        "SELECT MAX(migration_id), COALESCE(SUM(name = 'OrchestrationV2' AND migration_id IN (53, 54)), 0) FROM effect_sql_migrations",
        (),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let head = migrations.iter().map(|m| m.id).max().unwrap_or(0);
    Ok(row.0.unwrap_or(0) < head || row.1 > 0)
}

/// The recorded V2 preview state: no preview row, an unrecoverable one, or the preview's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum V2PreviewId {
    /// No `OrchestrationV2` row at id 53 or 54.
    None,
    /// Later migrations do not match the shapes the preview reconciliation can repair.
    Invalid,
    /// The preview recorded `OrchestrationV2` at this id.
    Id(i64),
}

/// Previews used V2 ids 53/54; preserve their schema and import progress while reserving main's ids.
fn v2_preview_id(history: &[RecordedMigration]) -> V2PreviewId {
    let later: Vec<&RecordedMigration> = history.iter().filter(|row| row.id >= 53).collect();
    let legacy = later
        .iter()
        .find(|row| row.name == "OrchestrationV2" && (row.id == 53 || row.id == 54));
    let Some(legacy) = legacy else {
        return V2PreviewId::None;
    };
    let valid = later.iter().all(|row| {
        *row == *legacy
            || (legacy.id == 54
                && ((row.id == 53 && row.name == "PullRequestFilesViewed")
                    || (row.id == 55 && row.name == "RemoveRedundantProjectionIndexes")))
    });
    if valid {
        V2PreviewId::Id(legacy.id)
    } else {
        V2PreviewId::Invalid
    }
}

/// The history as startup's preview reconciliation leaves it, or `None` when startup rejects it.
pub fn reconciled_v2_preview_history(
    history: &[RecordedMigration],
) -> Option<Vec<RecordedMigration>> {
    let recorded = |id: i64, name: &'static str| RecordedMigration {
        id,
        name: name.to_string(),
    };
    match v2_preview_id(history) {
        V2PreviewId::None => Some(history.to_vec()),
        V2PreviewId::Invalid => None,
        V2PreviewId::Id(_) => {
            let mut reconciled: Vec<RecordedMigration> =
                history.iter().filter(|row| row.id < 53).cloned().collect();
            reconciled.push(recorded(53, "PullRequestFilesViewed"));
            reconciled.push(recorded(54, "ProjectionThreadsAutoSettleDisabledAt"));
            reconciled.push(recorded(55, "OrchestrationV2"));
            if history.iter().any(|row| row.id == 55) {
                reconciled.push(recorded(56, "RemoveRedundantProjectionIndexes"));
            }
            Some(reconciled)
        }
    }
}

/// Runs the V2 preview reconciliation for a preview database; empty when there is nothing to fix.
pub fn reconcile_v2_preview_migration(
    conn: &mut rusqlite::Connection,
    migrations: &[Migration],
) -> Result<Vec<RecordedMigration>, SqliteError> {
    let manifest_entry = |id: i64| migrations.iter().find(|m| m.id == id).copied();
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !table_exists(&tx, MIGRATIONS_TABLE)? {
        return Ok(Vec::new());
    }
    let history = {
        let mut stmt = tx.prepare(
            "SELECT migration_id, name FROM effect_sql_migrations WHERE migration_id >= 53",
        )?;
        stmt.query_map([], |row| {
            Ok(RecordedMigration {
                id: row.get(0)?,
                name: row.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let preview_id = match v2_preview_id(&history) {
        V2PreviewId::None => return Ok(Vec::new()),
        V2PreviewId::Invalid => {
            return Err(SqliteError::BadMigrationState(
                "Cannot upgrade V2 preview with unexpected later migrations.".into(),
            ));
        }
        V2PreviewId::Id(id) => id,
    };
    let mut executed: Vec<RecordedMigration> = Vec::new();
    if preview_id == 53 {
        let entry = manifest_entry(53).ok_or_else(|| {
            SqliteError::BadMigrationState("manifest is missing migration 53".into())
        })?;
        (entry.run)(&tx).map_err(|source| SqliteError::MigrationFailed {
            id: entry.id,
            name: entry.name.to_string(),
            source,
        })?;
        executed.push(RecordedMigration {
            id: 53,
            name: entry.name.to_string(),
        });
    }
    let entry = manifest_entry(54)
        .ok_or_else(|| SqliteError::BadMigrationState("manifest is missing migration 54".into()))?;
    (entry.run)(&tx).map_err(|source| SqliteError::MigrationFailed {
        id: entry.id,
        name: entry.name.to_string(),
        source,
    })?;
    executed.push(RecordedMigration {
        id: 54,
        name: entry.name.to_string(),
    });
    // Move the later entry first to avoid a primary-key collision.
    tx.execute(
        "UPDATE effect_sql_migrations SET migration_id = 56 WHERE migration_id = 55 AND name = 'RemoveRedundantProjectionIndexes'",
        (),
    )?;
    tx.execute(
        "UPDATE effect_sql_migrations SET migration_id = 55 WHERE migration_id = ?1 AND name = 'OrchestrationV2'",
        [preview_id],
    )?;
    if preview_id == 53 {
        tx.execute(
            "INSERT INTO effect_sql_migrations (migration_id, name) VALUES (53, 'PullRequestFilesViewed')",
            (),
        )?;
    }
    tx.execute(
        "INSERT INTO effect_sql_migrations (migration_id, name) VALUES (54, 'ProjectionThreadsAutoSettleDisabledAt')",
        (),
    )?;
    tx.commit()?;
    Ok(executed)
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
    let mut ran: Vec<RecordedMigration> = Vec::new();
    if has_pending_migrations(conn, migrations)? {
        ran.extend(reconcile_v2_preview_migration(conn, migrations)?);
    }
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
    let mut new_ran = Vec::with_capacity(pending.len());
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
        new_ran.push(RecordedMigration {
            id: m.id,
            name: m.name.to_string(),
        });
    }
    ran.extend(new_ran);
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

    fn pull_request_files_viewed(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS pull_request_files_viewed (
              provider TEXT NOT NULL,
              host TEXT NOT NULL,
              repository TEXT NOT NULL,
              number INTEGER NOT NULL,
              viewer TEXT NOT NULL,
              path TEXT NOT NULL,
              revision TEXT,
              viewed_at TEXT NOT NULL,
              PRIMARY KEY (provider, host, repository, number, viewer, path)
            ) WITHOUT ROWID",
        )
    }

    fn auto_settle_disabled_at(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
        let columns: Vec<String> = tx
            .prepare("PRAGMA table_info(projection_threads)")?
            .query_map([], |row| row.get(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !columns.iter().any(|name| name == "auto_settle_disabled_at") {
            tx.execute_batch(
                "ALTER TABLE projection_threads ADD COLUMN auto_settle_disabled_at TEXT",
            )?;
        }
        Ok(())
    }

    fn v2_manifest() -> Vec<Migration> {
        let mut manifest: Vec<Migration> = (1..=52)
            .map(|id| Migration {
                id,
                name: "Earlier",
                run: noop,
            })
            .collect();
        manifest.push(Migration {
            id: 53,
            name: "PullRequestFilesViewed",
            run: pull_request_files_viewed,
        });
        manifest.push(Migration {
            id: 54,
            name: "ProjectionThreadsAutoSettleDisabledAt",
            run: auto_settle_disabled_at,
        });
        manifest.push(Migration {
            id: 55,
            name: "OrchestrationV2",
            run: noop,
        });
        manifest.push(Migration {
            id: 56,
            name: "RemoveRedundantProjectionIndexes",
            run: noop,
        });
        manifest
    }

    fn row(id: i64, name: &str) -> RecordedMigration {
        RecordedMigration {
            id,
            name: name.to_string(),
        }
    }

    fn ledger_rows(conn: &rusqlite::Connection) -> Vec<RecordedMigration> {
        let mut stmt = conn
            .prepare("SELECT migration_id, name FROM effect_sql_migrations ORDER BY migration_id")
            .unwrap();
        stmt.query_map([], |row| {
            Ok(RecordedMigration {
                id: row.get(0)?,
                name: row.get(1)?,
            })
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    }

    fn expected_history(end_id: i64) -> Vec<RecordedMigration> {
        let mut history: Vec<RecordedMigration> = (1..=52).map(|id| row(id, "Earlier")).collect();
        history.push(row(53, "PullRequestFilesViewed"));
        history.push(row(54, "ProjectionThreadsAutoSettleDisabledAt"));
        history.push(row(55, "OrchestrationV2"));
        if end_id >= 56 {
            history.push(row(56, "RemoveRedundantProjectionIndexes"));
        }
        history
    }

    fn preview_db(rows: &[(i64, &str)]) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE projection_threads (id TEXT);
             CREATE TABLE effect_sql_migrations (
               migration_id integer PRIMARY KEY NOT NULL,
               created_at datetime NOT NULL DEFAULT current_timestamp,
               name VARCHAR(255) NOT NULL
             );",
        )
        .unwrap();
        let mut all: Vec<(i64, &str)> = (1..=52).map(|id| (id, "Earlier")).collect();
        all.extend_from_slice(rows);
        for (id, name) in all {
            conn.execute(
                "INSERT INTO effect_sql_migrations (migration_id, name) VALUES (?1, ?2)",
                (id, name),
            )
            .unwrap();
        }
        conn
    }

    #[test]
    fn reconciled_history_matches_each_preview_shape() {
        let preview_53: Vec<RecordedMigration> = (1..=52)
            .map(|id| row(id, "Earlier"))
            .chain([row(53, "OrchestrationV2")])
            .collect();
        assert_eq!(
            reconciled_v2_preview_history(&preview_53),
            Some(expected_history(55)),
            "preview 53"
        );

        let mut preview_54: Vec<RecordedMigration> =
            (1..=52).map(|id| row(id, "Earlier")).collect();
        preview_54.push(row(53, "PullRequestFilesViewed"));
        preview_54.push(row(54, "OrchestrationV2"));
        preview_54.push(row(55, "RemoveRedundantProjectionIndexes"));
        assert_eq!(
            reconciled_v2_preview_history(&preview_54),
            Some(expected_history(56)),
            "preview 54"
        );

        let invalid = vec![row(53, "OrchestrationV2"), row(54, "Something")];
        assert_eq!(
            reconciled_v2_preview_history(&invalid),
            None,
            "invalid preview"
        );

        let no_preview: Vec<RecordedMigration> = (1..=52).map(|id| row(id, "Earlier")).collect();
        assert_eq!(
            reconciled_v2_preview_history(&no_preview),
            Some(no_preview.clone()),
            "no preview row"
        );
    }

    #[test]
    fn run_migrations_repairs_preview_53() {
        let mut conn = preview_db(&[(53, "OrchestrationV2")]);
        let manifest = v2_manifest();
        assert!(
            has_pending_migrations(&conn, &manifest).unwrap(),
            "preview 53 is pending"
        );
        let head_53: Vec<Migration> = manifest.iter().take(53).copied().collect();
        assert!(
            has_pending_migrations(&conn, &head_53).unwrap(),
            "preview 53 is pending even with head 53"
        );
        let ran = run_migrations(&mut conn, &manifest, 55).unwrap();
        assert_eq!(
            ran,
            vec![
                row(53, "PullRequestFilesViewed"),
                row(54, "ProjectionThreadsAutoSettleDisabledAt"),
                row(56, "RemoveRedundantProjectionIndexes"),
            ],
            "preview 53 ran"
        );
        assert_eq!(
            ledger_rows(&conn),
            expected_history(56),
            "ledger after repair"
        );
        assert!(
            crate::schema::table_exists(&conn, "pull_request_files_viewed").unwrap(),
            "pull_request_files_viewed exists"
        );
        let columns: Vec<String> = {
            let mut stmt = conn
                .prepare("PRAGMA table_info(projection_threads)")
                .unwrap();
            stmt.query_map([], |row| row.get(1))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        assert!(
            columns.iter().any(|name| name == "auto_settle_disabled_at"),
            "auto_settle_disabled_at exists"
        );
    }

    #[test]
    fn run_migrations_repairs_preview_54_without_rerunning_56() {
        let mut conn = preview_db(&[
            (53, "PullRequestFilesViewed"),
            (54, "OrchestrationV2"),
            (55, "RemoveRedundantProjectionIndexes"),
        ]);
        let manifest = v2_manifest();
        let ran = run_migrations(&mut conn, &manifest, 55).unwrap();
        assert_eq!(
            ran,
            vec![row(54, "ProjectionThreadsAutoSettleDisabledAt")],
            "only the reconcile row ran"
        );
        assert_eq!(
            ledger_rows(&conn),
            expected_history(56),
            "ledger after repair"
        );
    }

    #[test]
    fn run_migrations_rejects_invalid_preview() {
        let mut conn = preview_db(&[(53, "OrchestrationV2"), (54, "Something")]);
        let manifest = v2_manifest();
        let error = run_migrations(&mut conn, &manifest, 55).unwrap_err();
        assert!(
            matches!(
                &error,
                SqliteError::BadMigrationState(message)
                    if message == "Cannot upgrade V2 preview with unexpected later migrations."
            ),
            "expected BadMigrationState, got {error:?}"
        );
    }
}
