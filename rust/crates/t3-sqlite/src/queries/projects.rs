//! Reads over `projection_projects` (Wave 1B lane F1-08).

use serde_json::{Map, Value, json};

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

/// What a project command reads: the project's own row and the project that already owns the
/// command's workspace root.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectState {
    /// The `project.*` row, deleted or not.
    pub project: Option<Map<String, Value>>,
    /// The active project owning the workspace root, when another project does.
    pub workspace_owner: Option<Map<String, Value>>,
}

/// One `projection_projects` row as the `ProjectRow` JSON a project command reads and writes.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectRecord {
    /// The row's columns, keyed the way `ProjectStore`'s `ProjectRow` schema names them.
    pub row: Map<String, Value>,
    /// `has_custom_title`, already decoded as a bit.
    pub has_custom_title: bool,
}

/// Reads the aliased columns of one `projection_projects` row.
fn project_columns(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectRow> {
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
}

/// The `SELECT` every single-project read shares.
const PROJECT_COLUMNS_SQL: &str = "SELECT project_id, title, workspace_root, scripts_json, \
     created_at, updated_at, deleted_at, default_model_selection_json, \
     default_thread_env_mode, favicon_path, auto_pull, project_icon_json, pinned_at, \
     archived_at, has_custom_title, tracked_folders_json FROM projection_projects";

/// Turns one row into the `ProjectRow` JSON: `project.create` reads and writes these keys.
fn project_record(row: ProjectRow) -> Result<ProjectRecord, SqliteError> {
    let mut record = Map::new();
    record.insert("projectId".to_owned(), Value::String(row.project_id));
    record.insert("title".to_owned(), Value::String(row.title));
    record.insert(
        "hasCustomTitle".to_owned(),
        Value::Bool(bit("hasCustomTitle", row.has_custom_title)?),
    );
    record.insert(
        "workspaceRoot".to_owned(),
        Value::String(row.workspace_root),
    );
    record.insert(
        "defaultModelSelection".to_owned(),
        parse_optional_json(
            "default_model_selection_json",
            row.default_model_selection_json.as_deref(),
        )?,
    );
    record.insert(
        "defaultThreadEnvMode".to_owned(),
        row.default_thread_env_mode
            .map_or(Value::Null, Value::String),
    );
    record.insert(
        "autoPull".to_owned(),
        Value::Bool(bit("autoPull", row.auto_pull)?),
    );
    record.insert(
        "faviconPath".to_owned(),
        row.favicon_path.map_or(Value::Null, Value::String),
    );
    record.insert(
        "projectIcon".to_owned(),
        parse_optional_json("project_icon_json", row.project_icon_json.as_deref())?,
    );
    record.insert(
        "scripts".to_owned(),
        parse_json("scripts_json", &row.scripts_json)?,
    );
    record.insert(
        "trackedFolders".to_owned(),
        parse_json("tracked_folders_json", &row.tracked_folders_json)?,
    );
    record.insert(
        "pinnedAt".to_owned(),
        row.pinned_at.map_or(Value::Null, Value::String),
    );
    record.insert(
        "archivedAt".to_owned(),
        row.archived_at.map_or(Value::Null, Value::String),
    );
    record.insert("createdAt".to_owned(), Value::String(row.created_at));
    record.insert("updatedAt".to_owned(), Value::String(row.updated_at));
    record.insert(
        "deletedAt".to_owned(),
        row.deleted_at.map_or(Value::Null, Value::String),
    );
    Ok(ProjectRecord {
        has_custom_title: row.has_custom_title == 1,
        row: record,
    })
}

/// One project command's reads: the project's row (deleted or not) and the active project that
/// already owns the command's workspace root.
///
/// # Errors
/// A failed statement, or a column the contracts would reject.
pub fn read_project_state(
    conn: &rusqlite::Connection,
    project_id: &str,
    workspace_root: Option<&str>,
) -> Result<ProjectState, SqliteError> {
    let project = read_project_row(conn, project_id)?;
    let workspace_owner = match workspace_root {
        None => None,
        Some(root) => query_active_project(conn, root)?,
    };
    Ok(ProjectState {
        project,
        workspace_owner,
    })
}

/// What a committed project command produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectCommit {
    /// The event's `orchestration_events.sequence`.
    pub sequence: i64,
    /// False when the command id was already stored, so nothing was appended.
    pub committed: bool,
}

/// `EventSinkV2.commitProjectCommand`: one `project.*` event, its `projection_projects` row and
/// the command receipt, in one write transaction.
///
/// # Errors
/// A failed statement, a `payload_json` the store cannot read, or an event that is not the JSON
/// `decide_project` plans.
pub fn commit_project_event(
    conn: &mut rusqlite::Connection,
    event: &Value,
) -> Result<ProjectCommit, SqliteError> {
    let command_id = text_field(event, "commandId")?;
    let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let stored: Option<i64> = transaction
        .query_row(
            "SELECT result_sequence FROM orchestration_command_receipts WHERE command_id = ?1",
            [&command_id],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(SqliteError::Sqlite(other)),
        })?;
    if let Some(sequence) = stored {
        transaction.commit()?;
        return Ok(ProjectCommit {
            sequence,
            committed: false,
        });
    }
    let sequence = append_project_event(&transaction, event)?;
    apply_project_event(&transaction, event)?;
    let command_type = text_field(event, "type")?;
    transaction.execute(
        "INSERT INTO orchestration_command_receipts (
           command_id, aggregate_kind, aggregate_id, command_type, accepted_at,
           result_sequence, status, error
         )
         VALUES (?1, 'project', ?2, ?3, ?4, ?5, 'accepted', NULL)
         ON CONFLICT(command_id) DO UPDATE SET
           aggregate_kind = excluded.aggregate_kind,
           aggregate_id = excluded.aggregate_id,
           command_type = excluded.command_type,
           accepted_at = excluded.accepted_at,
           result_sequence = excluded.result_sequence,
           status = excluded.status,
           error = excluded.error",
        rusqlite::params![
            command_id,
            text_field(event, "aggregateId")?,
            command_type,
            text_field(event, "occurredAt")?,
            sequence,
        ],
    )?;
    transaction.commit()?;
    Ok(ProjectCommit {
        sequence,
        committed: true,
    })
}

/// Stores a rejected project command's receipt, so a replay reports the same answer.
///
/// # Errors
/// A failed statement, or an event that is not the JSON the reducer planned.
pub fn commit_rejected_project_event(
    conn: &mut rusqlite::Connection,
    event: &Value,
    error: &str,
    rejected_at: &str,
) -> Result<(), SqliteError> {
    let command_id = text_field(event, "commandId")?;
    let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    transaction.execute(
        "INSERT INTO orchestration_command_receipts (
           command_id, aggregate_kind, aggregate_id, command_type, accepted_at,
           result_sequence, status, error
         )
         VALUES (?1, 'project', ?2, ?3, ?4, 0, 'rejected', ?5)
         ON CONFLICT(command_id) DO NOTHING",
        rusqlite::params![
            command_id,
            text_field(event, "aggregateId")?,
            text_field(event, "type")?,
            rejected_at,
            error,
        ],
    )?;
    transaction.commit()?;
    Ok(())
}

/// The stored receipt of a project command: `(result_sequence, status)`, when there is one.
///
/// # Errors
/// A failed statement.
pub fn read_project_receipt(
    conn: &rusqlite::Connection,
    command_id: &str,
) -> Result<Option<(i64, String)>, SqliteError> {
    let receipt = conn
        .query_row(
            "SELECT result_sequence, status FROM orchestration_command_receipts \
             WHERE command_id = ?1 AND aggregate_kind = 'project'",
            [command_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(SqliteError::Sqlite(other)),
        })?;
    Ok(receipt)
}

/// One event's `payload` field, as a string.
fn text_field(event: &Value, key: &str) -> Result<String, SqliteError> {
    event
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| SqliteError::InvalidColumn {
            column: key.to_owned(),
            reason: "a project event must carry this field as a string".to_owned(),
        })
}

/// `OrchestrationEventStore.appendProjectEventRow`: the event row and its sequence.
fn append_project_event(
    transaction: &rusqlite::Transaction<'_>,
    event: &Value,
) -> Result<i64, SqliteError> {
    let aggregate_id = text_field(event, "aggregateId")?;
    let command_id = event.get("commandId").and_then(Value::as_str);
    let payload = event
        .get("payload")
        .ok_or_else(|| SqliteError::InvalidColumn {
            column: "payload".to_owned(),
            reason: "a project event must carry its payload".to_owned(),
        })?;
    let metadata = event.get("metadata").cloned().unwrap_or_else(|| json!({}));
    let sequence = transaction.query_row(
        "INSERT INTO orchestration_events (
           event_id, aggregate_kind, stream_id, stream_version, event_type, occurred_at,
           command_id, causation_event_id, correlation_id, actor_kind, payload_json,
           metadata_json, application_event_version
         )
         VALUES (
           ?1, 'project', ?2,
           COALESCE(\
             (SELECT stream_version + 1 FROM orchestration_events \
              WHERE aggregate_kind = 'project' AND stream_id = ?2 \
              ORDER BY stream_version DESC LIMIT 1), 0\
           ),
           ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 2
         )
         RETURNING sequence",
        rusqlite::params![
            text_field(event, "eventId")?,
            aggregate_id,
            text_field(event, "type")?,
            text_field(event, "occurredAt")?,
            command_id,
            event.get("causationEventId").and_then(Value::as_str),
            event.get("correlationId").and_then(Value::as_str),
            actor_kind(command_id),
            json_text(Some(payload))?,
            json_text(Some(&metadata))?,
        ],
        |row| row.get::<_, i64>(0),
    )?;
    Ok(sequence)
}

/// One optional JSON column, encoded or null.
fn json_text(value: Option<&Value>) -> Result<Option<String>, SqliteError> {
    match value {
        None => Ok(None),
        Some(value) => {
            serde_json::to_string(value)
                .map(Some)
                .map_err(|source| SqliteError::InvalidJson {
                    column: "metadata_json".to_owned(),
                    source,
                })
        }
    }
}

/// `inferActorKind`: the command id's prefix names the actor, and a null command id is the server.
fn actor_kind(command_id: Option<&str>) -> &'static str {
    match command_id {
        None => "server",
        Some(id) if id.starts_with("provider:") => "provider",
        Some(id) if id.starts_with("server:") => "server",
        Some(_) => "client",
    }
}

/// `ProjectStore.apply`: the projection row a `project.*` event leaves behind.
// reason: one arm per project event, each building the row the upsert writes.
#[allow(clippy::too_many_lines)]
/// `ProjectStore.apply`'s `project.created` row: the event's payload under the stored column shape.
fn created_row(payload: &Value, project_id: &str) -> Result<Map<String, Value>, SqliteError> {
    let mut row = Map::new();
    row.insert("projectId".to_owned(), Value::String(project_id.to_owned()));
    row.insert("title".to_owned(), required(payload, "title")?);
    row.insert("hasCustomTitle".to_owned(), Value::Bool(false));
    row.insert(
        "workspaceRoot".to_owned(),
        required(payload, "workspaceRoot")?,
    );
    row.insert(
        "defaultModelSelection".to_owned(),
        optional(payload, "defaultModelSelection"),
    );
    row.insert(
        "defaultThreadEnvMode".to_owned(),
        optional(payload, "defaultThreadEnvMode"),
    );
    row.insert("autoPull".to_owned(), Value::Bool(false));
    row.insert("faviconPath".to_owned(), optional(payload, "faviconPath"));
    row.insert("projectIcon".to_owned(), optional(payload, "projectIcon"));
    row.insert("scripts".to_owned(), required(payload, "scripts")?);
    // `ProjectStore.apply` stores an empty list when the event names no folders.
    row.insert(
        "trackedFolders".to_owned(),
        payload
            .get("trackedFolders")
            .filter(|folders| !folders.is_null())
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    row.insert("pinnedAt".to_owned(), Value::Null);
    row.insert("archivedAt".to_owned(), Value::Null);
    row.insert("createdAt".to_owned(), required(payload, "createdAt")?);
    row.insert("updatedAt".to_owned(), required(payload, "updatedAt")?);
    row.insert("deletedAt".to_owned(), Value::Null);
    Ok(row)
}

fn apply_project_event(
    transaction: &rusqlite::Transaction<'_>,
    event: &Value,
) -> Result<(), SqliteError> {
    let project_id = match event
        .get("payload")
        .and_then(|payload| payload.get("projectId"))
    {
        Some(Value::String(id)) => id.clone(),
        _ => {
            return Err(SqliteError::InvalidColumn {
                column: "payload.projectId".to_owned(),
                reason: "a project event must name its project".to_owned(),
            });
        }
    };
    let existing = read_project_row(transaction, &project_id)?;
    let payload = event.get("payload").cloned().unwrap_or_else(|| json!({}));
    // Only an edit or a delete of a missing row commits nothing: `ProjectStore.apply` returns when
    // its `get()` finds no row, while `project.created` upserts whatever it is given.
    let Some(row) = existing else {
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if kind != "project.created" {
            return Ok(());
        }
        return upsert_project_row(transaction, &created_row(&payload, &project_id)?);
    };
    let mut row = row;
    match event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "project.created" => {
            row = created_row(&payload, &project_id)?;
        }
        "project.deleted" => {
            let deleted_at = required(&payload, "deletedAt")?;
            row.insert("updatedAt".to_owned(), deleted_at.clone());
            row.insert("deletedAt".to_owned(), deleted_at);
        }
        _ => {
            // A key the payload carries replaces the stored value; a `title` also marks the title
            // as custom, which the upsert then never overwrites with a generated one.
            let mut custom_title = row
                .get("hasCustomTitle")
                .and_then(Value::as_bool)
                .is_some_and(|stored| stored);
            for key in [
                "title",
                "workspaceRoot",
                "defaultModelSelection",
                "defaultThreadEnvMode",
                "autoPull",
                "faviconPath",
                "projectIcon",
                "scripts",
                "trackedFolders",
                "pinnedAt",
                "archivedAt",
            ] {
                if let Some(value) = payload.get(key) {
                    row.insert(key.to_owned(), value.clone());
                    if key == "title" {
                        custom_title = true;
                    }
                }
            }
            row.insert("hasCustomTitle".to_owned(), Value::Bool(custom_title));
            row.insert("updatedAt".to_owned(), required(&payload, "updatedAt")?);
        }
    }
    upsert_project_row(transaction, &row)
}

/// One project's row, deleted or not, as the `ProjectRow` JSON a project command reads.
///
/// # Errors
/// A failed statement, or a column the contracts would reject.
pub fn read_project_row(
    conn: &rusqlite::Connection,
    project_id: &str,
) -> Result<Option<Map<String, Value>>, SqliteError> {
    let sql = format!("{PROJECT_COLUMNS_SQL} WHERE project_id = ?1");
    match conn.query_row(&sql, [project_id], project_columns) {
        Ok(row) => project_record(row).map(|record| record.row).map(Some),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(other) => Err(SqliteError::Sqlite(other)),
    }
}

/// The active project that already owns a workspace root, if another project does.
///
/// # Errors
/// A failed statement, or a column the contracts would reject.
pub fn query_active_project(
    conn: &rusqlite::Connection,
    workspace_root: &str,
) -> Result<Option<Map<String, Value>>, SqliteError> {
    let sql = format!("{PROJECT_COLUMNS_SQL} WHERE workspace_root = ?1 AND deleted_at IS NULL");
    match conn.query_row(&sql, [workspace_root], project_columns) {
        Ok(row) => project_record(row).map(|record| record.row).map(Some),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(other) => Err(SqliteError::Sqlite(other)),
    }
}

/// A payload field every `project.*` event carries.
fn required(payload: &Value, key: &str) -> Result<Value, SqliteError> {
    payload
        .get(key)
        .cloned()
        .ok_or_else(|| SqliteError::InvalidColumn {
            column: format!("payload.{key}"),
            reason: "a project event must carry this field".to_owned(),
        })
}

/// A payload field a `project.created` event may leave out.
fn optional(payload: &Value, key: &str) -> Value {
    match payload.get(key) {
        Some(value) if !value.is_null() => value.clone(),
        _ => {
            if key == "trackedFolders" {
                json!([])
            } else {
                Value::Null
            }
        }
    }
}

/// A row's id field, as a string.
fn text_field_object(row: &Map<String, Value>, key: &str) -> Result<String, SqliteError> {
    match row.get(key) {
        Some(Value::String(text)) => Ok(text.clone()),
        _ => Err(SqliteError::InvalidColumn {
            column: key.to_owned(),
            reason: "a project row must name its project as text".to_owned(),
        }),
    }
}

/// `ProjectStore.upsertRow`: the row's columns, with a stored custom title kept over a new one.
fn upsert_project_row(
    transaction: &rusqlite::Transaction<'_>,
    row: &Map<String, Value>,
) -> Result<(), SqliteError> {
    let field = |key: &str| -> Result<Value, SqliteError> {
        row.get(key)
            .cloned()
            .ok_or_else(|| SqliteError::InvalidColumn {
                column: key.to_owned(),
                reason: "a project row must carry this field".to_owned(),
            })
    };
    let json_column = |key: &str| -> Result<String, SqliteError> {
        serde_json::to_string(&field(key)?).map_err(|source| SqliteError::InvalidJson {
            column: key.to_owned(),
            source,
        })
    };
    let bool_column = |key: &str| -> Result<i64, SqliteError> {
        let value = field(key)?;
        match value.as_bool() {
            Some(true) => Ok(1),
            Some(false) => Ok(0),
            None => Err(SqliteError::InvalidColumn {
                column: key.to_owned(),
                reason: "expected a boolean".to_owned(),
            }),
        }
    };
    let text_column = |key: &str| -> Result<Option<String>, SqliteError> {
        match field(key)? {
            Value::Null => Ok(None),
            Value::String(text) => Ok(Some(text)),
            other => Err(SqliteError::InvalidColumn {
                column: key.to_owned(),
                reason: format!("expected text or null, got {other}"),
            }),
        }
    };
    transaction.execute(
        "INSERT INTO projection_projects (
           project_id, title, has_custom_title, workspace_root, default_model_selection_json,
           default_thread_env_mode, auto_pull, favicon_path, project_icon_json, scripts_json,
           tracked_folders_json, pinned_at, archived_at, created_at, updated_at, deleted_at
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
         ON CONFLICT (project_id)
         DO UPDATE SET
           title = CASE
             WHEN projection_projects.has_custom_title = 1 AND excluded.has_custom_title = 0
               THEN projection_projects.title
             ELSE excluded.title
           END,
           has_custom_title = MAX(projection_projects.has_custom_title, excluded.has_custom_title),
           workspace_root = excluded.workspace_root,
           default_model_selection_json = excluded.default_model_selection_json,
           default_thread_env_mode = excluded.default_thread_env_mode,
           auto_pull = excluded.auto_pull,
           favicon_path = excluded.favicon_path,
           project_icon_json = excluded.project_icon_json,
           scripts_json = excluded.scripts_json,
           tracked_folders_json = excluded.tracked_folders_json,
           pinned_at = excluded.pinned_at,
           archived_at = excluded.archived_at,
           created_at = excluded.created_at,
           updated_at = excluded.updated_at,
           deleted_at = excluded.deleted_at",
        rusqlite::params![
            text_field_object(row, "projectId")?,
            text_column("title")?.unwrap_or_default(),
            bool_column("hasCustomTitle")?,
            text_column("workspaceRoot")?.unwrap_or_default(),
            json_column("defaultModelSelection")?,
            text_column("defaultThreadEnvMode")?,
            bool_column("autoPull")?,
            text_column("faviconPath")?,
            json_column("projectIcon")?,
            json_column("scripts")?,
            json_column("trackedFolders")?,
            text_column("pinnedAt")?,
            text_column("archivedAt")?,
            text_column("createdAt")?.unwrap_or_default(),
            text_column("updatedAt")?.unwrap_or_default(),
            text_column("deletedAt")?,
        ],
    )?;
    Ok(())
}

#[cfg(test)]
// reason: a fixture read is allowed to fail loudly; a broken golden is a test failure, not a panic.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// A migrated empty database.
    fn migrated() -> (tempfile::TempDir, rusqlite::Connection) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("state.sqlite");
        let mut conn = rusqlite::Connection::open(&path).expect("open a fresh database");
        crate::migrations::run_all(&mut conn).expect("migrate the database");
        (dir, conn)
    }

    /// A `project.created` event: `causationEventId` absent, `correlationId` set.
    fn created_event(command_id: &str) -> Value {
        json!({
            "eventId": "event-1",
            "aggregateKind": "project",
            "aggregateId": "project-1",
            "occurredAt": "2026-01-01T00:00:00.000Z",
            "commandId": command_id,
            "causationEventId": null,
            "correlationId": "cmd-1",
            "metadata": {},
            "type": "project.created",
            "payload": {
                "projectId": "project-1",
                "title": "First title",
                "workspaceRoot": "/tmp/project-1",
                "scripts": [],
                "createdAt": "2026-01-01T00:00:00.000Z",
                "updatedAt": "2026-01-01T00:00:00.000Z",
            },
        })
    }

    #[test]
    fn a_project_event_stores_its_correlation_id_as_plain_text_and_null() {
        let (_dir, mut conn) = migrated();
        let commit = commit_project_event(&mut conn, &created_event("command-1")).expect("commit");
        assert!(commit.committed, "case a fresh command id commits");
        let row: (Option<String>, Option<String>, String) = conn
            .query_row(
                "SELECT correlation_id, causation_event_id, typeof(causation_event_id) \
                 FROM orchestration_events WHERE event_id = 'event-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("read the stored columns");
        assert_eq!(
            row.0.as_deref(),
            Some("cmd-1"),
            "case the correlation id travels as raw text, got {:?}",
            row.0
        );
        assert_eq!(row.1, None, "case an absent causation id stores SQL NULL");
        assert_eq!(
            row.2, "null",
            "case the causation column is SQL NULL, got {0}",
            row.2
        );
    }
}
