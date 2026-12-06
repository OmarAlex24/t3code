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

/// True when an object with `name` exists in `sqlite_master`.
pub fn table_exists(conn: &rusqlite::Connection, name: &str) -> Result<bool, SqliteError> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE name = ?1",
            [name],
            |row| row.get(0),
        )
        .ok();
    Ok(found.is_some())
}
