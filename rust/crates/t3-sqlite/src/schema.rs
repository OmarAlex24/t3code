use crate::error::SqliteError;

/// One row of `sqlite_master` with internal `sqlite_%` objects excluded.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaObject {
    /// The object type (`table`, `index`, `trigger`, ...).
    #[serde(rename = "type")]
    pub kind: String,
    /// The object name.
    pub name: String,
    /// The table the object belongs to.
    pub tbl_name: String,
    /// The originating SQL text, when SQLite keeps one.
    pub sql: Option<String>,
}

/// `SELECT type, name, tbl_name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name`.
pub fn sqlite_master(conn: &rusqlite::Connection) -> Result<Vec<SchemaObject>, SqliteError> {
    let mut stmt = conn.prepare(
        "SELECT type, name, tbl_name, sql FROM sqlite_master \
         WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok(SchemaObject {
                kind: row.get(0)?,
                name: row.get(1)?,
                tbl_name: row.get(2)?,
                sql: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// True when a table with `name` exists in `sqlite_master`.
pub fn table_exists(conn: &rusqlite::Connection, name: &str) -> Result<bool, SqliteError> {
    use rusqlite::OptionalExtension;
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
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
        let result = table_exists(&conn, "x");
        assert!(
            result.is_err(),
            "expected Err for corrupt file, got {result:?}"
        );
    }

    #[test]
    fn index_is_not_a_table() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t(a); CREATE INDEX effect_sql_migrations ON t(a);")
            .unwrap();
        assert!(!table_exists(&conn, "effect_sql_migrations").unwrap());
        assert!(table_exists(&conn, "t").unwrap());
    }
}
