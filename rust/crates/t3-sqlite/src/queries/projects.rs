//! Reads over `projection_projects` (Wave 1B lane F1-08).

use serde_json::{Map, Value};

use crate::error::SqliteError;

/// One `projection_projects` row, column names as `serde_json` keys.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProjectRow {
    /// `project_id`.
    pub project_id: String,
    /// `title`.
    pub title: String,
    /// `workspace_root`.
    pub workspace_root: String,
    /// `scripts_json`.
    pub scripts_json: String,
    /// `created_at`.
    pub created_at: String,
    /// `updated_at`.
    pub updated_at: String,
    /// `deleted_at`.
    pub deleted_at: Option<String>,
    /// `default_model_selection_json`.
    pub default_model_selection_json: Option<String>,
    /// `default_thread_env_mode`.
    pub default_thread_env_mode: Option<String>,
    /// `favicon_path`.
    pub favicon_path: Option<String>,
    /// `auto_pull`.
    pub auto_pull: i64,
    /// `project_icon_json`.
    pub project_icon_json: Option<String>,
    /// `pinned_at`.
    pub pinned_at: Option<String>,
    /// `archived_at`.
    pub archived_at: Option<String>,
    /// `has_custom_title`.
    pub has_custom_title: i64,
    /// `tracked_folders_json`.
    pub tracked_folders_json: String,
}

/// Decodes a `Schema.BooleanFromBit` column: only the bit literals `0` or `1` are valid.
fn bit(column: &str, value: i64) -> Result<bool, SqliteError> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(SqliteError::InvalidColumn {
            column: column.to_string(),
            reason: format!("expected bit 0 or 1, got {other}"),
        }),
    }
}

/// Parses a JSON column that is always stored as text.
fn parse_json(column: &str, text: &str) -> Result<Value, SqliteError> {
    serde_json::from_str(text).map_err(|source| SqliteError::InvalidJson {
        column: column.to_string(),
        source,
    })
}

/// Parses a JSON column that may be `NULL`.
fn parse_optional_json(column: &str, text: Option<&str>) -> Result<Value, SqliteError> {
    match text {
        Some(text) => parse_json(column, text),
        None => Ok(Value::Null),
    }
}

/// Every `projection_projects` row, ordered by `project_id`.
pub fn list_project_rows(conn: &rusqlite::Connection) -> Result<Vec<ProjectRow>, SqliteError> {
    let mut stmt = conn.prepare(
        "SELECT project_id, title, workspace_root, scripts_json, created_at, updated_at, \
         deleted_at, default_model_selection_json, default_thread_env_mode, favicon_path, \
         auto_pull, project_icon_json, pinned_at, archived_at, has_custom_title, \
         tracked_folders_json \
         FROM projection_projects ORDER BY project_id",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok(ProjectRow {
                project_id: row.get(0)?,
                title: row.get(1)?,
                workspace_root: row.get(2)?,
                scripts_json: row.get(3)?,
                created_at: row.get(4)?,
                updated_at: row.get(5)?,
                deleted_at: row.get(6)?,
                default_model_selection_json: row.get(7)?,
                default_thread_env_mode: row.get(8)?,
                favicon_path: row.get(9)?,
                auto_pull: row.get(10)?,
                project_icon_json: row.get(11)?,
                pinned_at: row.get(12)?,
                archived_at: row.get(13)?,
                has_custom_title: row.get(14)?,
                tracked_folders_json: row.get(15)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// `ProjectStore.listShells()` with no filters: live projects as shells, `toShell` key order.
pub fn list_project_shells(
    conn: &rusqlite::Connection,
) -> Result<Vec<Map<String, Value>>, SqliteError> {
    let mut stmt = conn.prepare(
        "SELECT\n        project_id AS \"projectId\",\n        title,\n        has_custom_title AS \"hasCustomTitle\",\n        workspace_root AS \"workspaceRoot\",\n        default_model_selection_json AS \"defaultModelSelection\",\n        default_thread_env_mode AS \"defaultThreadEnvMode\",\n        auto_pull AS \"autoPull\",\n        favicon_path AS \"faviconPath\",\n        project_icon_json AS \"projectIcon\",\n        scripts_json AS \"scripts\",\n        tracked_folders_json AS \"trackedFolders\",\n        pinned_at AS \"pinnedAt\",\n        archived_at AS \"archivedAt\",\n        created_at AS \"createdAt\",\n        updated_at AS \"updatedAt\",\n        deleted_at AS \"deletedAt\"\n      FROM projection_projects\n      WHERE deleted_at IS NULL\n      ORDER BY created_at ASC, project_id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok(ShellColumns {
                project_id: row.get::<_, String>(0)?,
                title: row.get::<_, String>(1)?,
                has_custom_title: row.get::<_, i64>(2)?,
                workspace_root: row.get::<_, String>(3)?,
                default_model_selection_json: row.get::<_, Option<String>>(4)?,
                default_thread_env_mode: row.get::<_, Option<String>>(5)?,
                auto_pull: row.get::<_, i64>(6)?,
                favicon_path: row.get::<_, Option<String>>(7)?,
                project_icon_json: row.get::<_, Option<String>>(8)?,
                scripts_json: row.get::<_, String>(9)?,
                tracked_folders_json: row.get::<_, String>(10)?,
                pinned_at: row.get::<_, Option<String>>(11)?,
                archived_at: row.get::<_, Option<String>>(12)?,
                created_at: row.get::<_, String>(13)?,
                updated_at: row.get::<_, String>(14)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut shells: Vec<Map<String, Value>> = Vec::with_capacity(rows.len());
    for row in rows {
        let mut shell = Map::new();
        shell.insert("id".to_string(), Value::String(row.project_id));
        shell.insert("title".to_string(), Value::String(row.title));
        shell.insert(
            "hasCustomTitle".to_string(),
            Value::Bool(bit("hasCustomTitle", row.has_custom_title)?),
        );
        shell.insert(
            "workspaceRoot".to_string(),
            Value::String(row.workspace_root),
        );
        // toShell always reports no repository identity: the V2 projection does not carry one.
        shell.insert("repositoryIdentity".to_string(), Value::Null);
        shell.insert(
            "defaultModelSelection".to_string(),
            parse_optional_json(
                "default_model_selection_json",
                row.default_model_selection_json.as_deref(),
            )?,
        );
        shell.insert(
            "defaultThreadEnvMode".to_string(),
            row.default_thread_env_mode
                .map_or(Value::Null, Value::String),
        );
        shell.insert(
            "autoPull".to_string(),
            Value::Bool(bit("autoPull", row.auto_pull)?),
        );
        shell.insert(
            "faviconPath".to_string(),
            row.favicon_path.map_or(Value::Null, Value::String),
        );
        shell.insert(
            "projectIcon".to_string(),
            parse_optional_json("project_icon_json", row.project_icon_json.as_deref())?,
        );
        shell.insert(
            "scripts".to_string(),
            parse_json("scripts_json", &row.scripts_json)?,
        );
        shell.insert(
            "trackedFolders".to_string(),
            parse_json("tracked_folders_json", &row.tracked_folders_json)?,
        );
        shell.insert(
            "pinnedAt".to_string(),
            row.pinned_at.map_or(Value::Null, Value::String),
        );
        shell.insert(
            "archivedAt".to_string(),
            row.archived_at.map_or(Value::Null, Value::String),
        );
        shell.insert("createdAt".to_string(), Value::String(row.created_at));
        shell.insert("updatedAt".to_string(), Value::String(row.updated_at));
        shells.push(shell);
    }
    Ok(shells)
}

/// The aliased columns of the `ProjectStore.listShells()` SELECT.
struct ShellColumns {
    project_id: String,
    title: String,
    has_custom_title: i64,
    workspace_root: String,
    default_model_selection_json: Option<String>,
    default_thread_env_mode: Option<String>,
    auto_pull: i64,
    favicon_path: Option<String>,
    project_icon_json: Option<String>,
    scripts_json: String,
    tracked_folders_json: String,
    pinned_at: Option<String>,
    archived_at: Option<String>,
    created_at: String,
    updated_at: String,
}
