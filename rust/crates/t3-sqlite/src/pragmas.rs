use crate::error::SqliteError;

/// Peak WAL size in bytes Sqlite.ts configures (`WAL_SIZE_LIMIT_BYTES`).
pub const WAL_SIZE_LIMIT_BYTES: i64 = 128 * 1024 * 1024;

/// The setup statements in the order Sqlite.ts runs them (auto_vacuum included).
pub fn setup_statements() -> Vec<String> {
    vec![
        "PRAGMA busy_timeout = 5000;".to_string(),
        "PRAGMA foreign_keys = ON;".to_string(),
        "PRAGMA auto_vacuum = INCREMENTAL;".to_string(),
        "PRAGMA journal_mode = WAL;".to_string(),
        "PRAGMA synchronous = NORMAL;".to_string(),
        "PRAGMA checkpoint_fullfsync = ON;".to_string(),
        "PRAGMA temp_store = MEMORY;".to_string(),
        format!("PRAGMA journal_size_limit = {WAL_SIZE_LIMIT_BYTES};"),
    ]
}

/// Runs Sqlite.ts makeLayerSetup's PRAGMAs; `auto_vacuum = INCREMENTAL` only when `sqlite_schema` has zero tables.
pub fn apply_connection_pragmas(conn: &rusqlite::Connection) -> Result<(), SqliteError> {
    // busy_timeout and journal_size_limit return a row when set, so they need query_row.
    conn.query_row("PRAGMA busy_timeout = 5000;", (), |row| {
        row.get::<_, i64>(0)
    })
    .map(|_| ())?;
    conn.execute("PRAGMA foreign_keys = ON;", ())?;
    // Existing databases need doctor's offline VACUUM to add pointer maps for this mode.
    let tables: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'table'",
        (),
        |row| row.get(0),
    )?;
    if tables == 0 {
        conn.execute("PRAGMA auto_vacuum = INCREMENTAL;", ())?;
    }
    // journal_mode returns the new mode, so it needs query_row rather than execute.
    conn.query_row("PRAGMA journal_mode = WAL;", (), |row| {
        row.get::<_, String>(0)
    })
    .map(|_| ())?;
    conn.execute("PRAGMA synchronous = NORMAL;", ())?;
    conn.execute("PRAGMA checkpoint_fullfsync = ON;", ())?;
    conn.execute("PRAGMA temp_store = MEMORY;", ())?;
    conn.query_row(
        &format!("PRAGMA journal_size_limit = {WAL_SIZE_LIMIT_BYTES};"),
        (),
        |row| row.get::<_, i64>(0),
    )
    .map(|_| ())?;
    Ok(())
}

/// Sqlite.ts runs this after migrating: when `sqlite_stat1` exists, `DELETE FROM sqlite_stat1; ANALYZE sqlite_schema;`.
pub fn refresh_stat1(conn: &rusqlite::Connection) -> Result<(), SqliteError> {
    use rusqlite::OptionalExtension;
    let stat_table: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'sqlite_stat1'",
            (),
            |row| row.get(0),
        )
        .optional()?;
    if stat_table.is_some() {
        conn.execute("DELETE FROM sqlite_stat1;", ())?;
        conn.execute("ANALYZE sqlite_schema;", ())?;
    }
    Ok(())
}

/// Connection-level pragma values, matching the keys of the fixture `pragmas.readBack`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PragmaSnapshot {
    /// Value of `PRAGMA busy_timeout`.
    pub busy_timeout: i64,
    /// Value of `PRAGMA foreign_keys`.
    pub foreign_keys: i64,
    /// Value of `PRAGMA auto_vacuum`.
    pub auto_vacuum: i64,
    /// Value of `PRAGMA journal_mode`.
    pub journal_mode: String,
    /// Value of `PRAGMA synchronous`.
    pub synchronous: i64,
    /// Value of `PRAGMA checkpoint_fullfsync`.
    pub checkpoint_fullfsync: i64,
    /// Value of `PRAGMA temp_store`.
    pub temp_store: i64,
    /// Value of `PRAGMA journal_size_limit`.
    pub journal_size_limit: i64,
}

/// Reads back the PRAGMAs Sqlite.ts configures on an open connection.
pub fn read_pragmas(conn: &rusqlite::Connection) -> Result<PragmaSnapshot, SqliteError> {
    let pragma = |name: &str| -> Result<i64, SqliteError> {
        conn.query_row(&format!("PRAGMA {name}"), (), |row| row.get(0))
            .map_err(SqliteError::Sqlite)
    };
    Ok(PragmaSnapshot {
        busy_timeout: pragma("busy_timeout")?,
        foreign_keys: pragma("foreign_keys")?,
        auto_vacuum: pragma("auto_vacuum")?,
        journal_mode: conn.query_row("PRAGMA journal_mode", (), |row| row.get(0))?,
        synchronous: pragma("synchronous")?,
        checkpoint_fullfsync: pragma("checkpoint_fullfsync")?,
        temp_store: pragma("temp_store")?,
        journal_size_limit: pragma("journal_size_limit")?,
    })
}

#[cfg(test)]
mod tests {
    // reason: tests may panic on unexpected SQLite failures.
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn corrupt_file_reports_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("corrupt.sqlite");
        let junk = b"not a sqlite db";
        let mut bytes = Vec::new();
        while bytes.len() < 4096 {
            bytes.extend_from_slice(junk);
        }
        bytes.truncate(4096);
        std::fs::write(&path, bytes).unwrap();
        let conn = rusqlite::Connection::open(&path).unwrap();
        let result = refresh_stat1(&conn);
        assert!(
            result.is_err(),
            "expected Err for corrupt file, got {result:?}"
        );
    }
}
