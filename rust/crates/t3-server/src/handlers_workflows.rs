//! Wave 4B workflow RPCs and workflow-definition file storage.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures_util::StreamExt as _;
use serde_json::{Map, Value, json};
use t3_rpc::server::{RpcFailure, RpcRouter};

use crate::handlers::{ServerContext, ServerError, now_iso, rpc_defect};

const MAX_DEFINITION_BYTES: usize = 1024 * 1024;

fn workflow_error(message: impl Into<String>) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "WorkflowRequestError",
        "message": message.into(),
    }))
}

fn object<'a>(value: &'a Value, what: &str) -> Result<&'a Map<String, Value>, RpcFailure> {
    value
        .as_object()
        .ok_or_else(|| workflow_error(format!("{what} must be an object.")))
}

fn required_string<'a>(object: &'a Map<String, Value>, key: &str) -> Result<&'a str, RpcFailure> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| workflow_error(format!("Missing or invalid {key}.")))
}

fn json_column(row: &rusqlite::Row<'_>, index: usize) -> Result<Value, rusqlite::Error> {
    let raw = row.get::<_, Option<String>>(index)?;
    match raw {
        None => Ok(Value::Null),
        Some(raw) => serde_json::from_str(&raw).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                index,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        }),
    }
}

fn run_from_row(row: &rusqlite::Row<'_>, include_progress: bool) -> Result<Value, rusqlite::Error> {
    let tags_json: String = row.get(6)?;
    let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
    let subject = json_column(row, 7)?;
    let parent_run_id: Option<String> = row.get(12)?;
    let mut run = Map::new();
    run.insert("runId".to_owned(), Value::String(row.get::<_, String>(0)?));
    run.insert(
        "workflow".to_owned(),
        Value::String(row.get::<_, String>(1)?),
    );
    run.insert("version".to_owned(), json!(row.get::<_, i64>(2)?));
    run.insert("title".to_owned(), Value::String(row.get::<_, String>(3)?));
    run.insert("status".to_owned(), Value::String(row.get::<_, String>(4)?));
    run.insert(
        "detail".to_owned(),
        row.get::<_, Option<String>>(5)?
            .map_or(Value::Null, Value::String),
    );
    if !tags.is_empty() {
        run.insert("tags".to_owned(), json!(tags));
    }
    if !subject.is_null() {
        run.insert("subject".to_owned(), subject);
    }
    run.insert("result".to_owned(), json_column(row, 8)?);
    run.insert("pauses".to_owned(), json!(row.get::<_, i64>(9)?));
    run.insert("retired".to_owned(), Value::Bool(false));
    run.insert("resumesAt".to_owned(), Value::Null);
    run.insert(
        "parentRunId".to_owned(),
        parent_run_id.map_or(Value::Null, Value::String),
    );
    run.insert(
        "parentStep".to_owned(),
        row.get::<_, Option<String>>(13)?
            .map_or(Value::Null, Value::String),
    );
    run.insert(
        "startedAt".to_owned(),
        Value::String(row.get::<_, String>(14)?),
    );
    run.insert(
        "updatedAt".to_owned(),
        Value::String(row.get::<_, String>(15)?),
    );
    run.insert(
        "endedAt".to_owned(),
        row.get::<_, Option<String>>(16)?
            .map_or(Value::Null, Value::String),
    );
    let _ = include_progress;
    Ok(Value::Object(run))
}

const RUN_COLUMNS: &str = "run_id,workflow,version,title,status,detail,tags_json,subject_json,result_json,pauses,held,idempotency_key,parent_run_id,parent_wait,started_at,updated_at,ended_at";

async fn load_run(ctx: &Arc<ServerContext>, run_id: &str) -> Result<Option<Value>, ServerError> {
    let run_id = run_id.to_owned();
    ctx.pool
        .read(move |conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM workflow_runs WHERE run_id = ?1"
            ))?;
            let mut rows = statement.query_map([run_id], |row| run_from_row(row, false))?;
            Ok(rows.next().transpose()?)
        })
        .await
        .map_err(ServerError::Sqlite)
}

fn step_from_row(row: &rusqlite::Row<'_>) -> Result<Value, rusqlite::Error> {
    let mut step = Map::new();
    step.insert("name".to_owned(), Value::String(row.get::<_, String>(0)?));
    step.insert("kind".to_owned(), Value::String(row.get::<_, String>(1)?));
    step.insert("status".to_owned(), Value::String(row.get::<_, String>(2)?));
    step.insert("attempts".to_owned(), json!(row.get::<_, i64>(3)?));
    step.insert(
        "detail".to_owned(),
        row.get::<_, Option<String>>(4)?
            .map_or(Value::Null, Value::String),
    );
    step.insert(
        "threadId".to_owned(),
        row.get::<_, Option<String>>(5)?
            .map_or(Value::Null, Value::String),
    );
    step.insert(
        "environmentId".to_owned(),
        row.get::<_, Option<String>>(6)?
            .map_or(Value::Null, Value::String),
    );
    step.insert("result".to_owned(), json_column(row, 7)?);
    step.insert(
        "said".to_owned(),
        row.get::<_, Option<String>>(8)?
            .map_or(Value::Null, Value::String),
    );
    step.insert(
        "startedAt".to_owned(),
        Value::String(row.get::<_, String>(9)?),
    );
    step.insert(
        "endedAt".to_owned(),
        row.get::<_, Option<String>>(10)?
            .map_or(Value::Null, Value::String),
    );
    Ok(Value::Object(step))
}

fn question_from_row(row: &rusqlite::Row<'_>) -> Result<Value, rusqlite::Error> {
    let request = json_column(row, 2)?;
    let kind = request
        .get("kind")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut question = Map::new();
    question.insert("runId".to_owned(), Value::String(row.get::<_, String>(0)?));
    question.insert("name".to_owned(), Value::String(row.get::<_, String>(1)?));
    question.insert("request".to_owned(), request);
    if let Some(kind) = kind {
        question.insert("kind".to_owned(), Value::String(kind));
    }
    question.insert(
        "askedAt".to_owned(),
        Value::String(row.get::<_, String>(3)?),
    );
    let thread_id: Option<String> = row.get(4)?;
    let environment_id: Option<String> = row.get(5)?;
    question.insert(
        "thread".to_owned(),
        thread_id.map_or(
            Value::Null,
            |thread_id| json!({ "threadId": thread_id, "environmentId": environment_id }),
        ),
    );
    Ok(Value::Object(question))
}

async fn questions_of(
    ctx: &Arc<ServerContext>,
    run_id: Option<&str>,
) -> Result<Vec<Value>, ServerError> {
    let run_id = run_id.map(str::to_owned);
    ctx.pool
        .read(move |conn| {
            let sql = "SELECT w.run_id,w.name,w.request_json,w.opened_at,
                (SELECT s.thread_id FROM workflow_steps s WHERE s.run_id=w.run_id AND s.thread_id IS NOT NULL ORDER BY s.started_at DESC,s.rowid DESC LIMIT 1) AS thread_id,
                (SELECT s.environment_id FROM workflow_steps s WHERE s.run_id=w.run_id AND s.thread_id IS NOT NULL ORDER BY s.started_at DESC,s.rowid DESC LIMIT 1) AS environment_id
                FROM workflow_waits w WHERE w.request_json IS NOT NULL AND w.signalled_at IS NULL";
            if let Some(run_id) = run_id {
                let mut statement = conn.prepare(&format!("{sql} AND w.run_id = ?1 ORDER BY w.opened_at,w.run_id,w.name"))?;
                let rows = statement.query_map([run_id], question_from_row)?.collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            } else {
                let mut statement = conn.prepare(&format!("{sql} ORDER BY w.opened_at,w.run_id,w.name"))?;
                let rows = statement.query_map([], question_from_row)?.collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            }
        })
        .await
        .map_err(ServerError::Sqlite)
}

async fn list_runs(
    ctx: &Arc<ServerContext>,
    filter_sql: Option<(&str, String)>,
) -> Result<Vec<Value>, ServerError> {
    let filter = filter_sql.map(|(column, value)| (column.to_owned(), value));
    ctx.pool
        .read(move |conn| {
            let base = format!("SELECT {RUN_COLUMNS} FROM workflow_runs");
            let order = " ORDER BY started_at DESC,rowid DESC LIMIT 500";
            let mut runs = if let Some((column, value)) = filter {
                let mut statement = conn.prepare(&format!("{base} WHERE {column} = ?1{order}"))?;
                statement
                    .query_map([value], |row| run_from_row(row, true))?
                    .collect::<Result<Vec<_>, _>>()?
            } else {
                let mut statement = conn.prepare(&format!("{base}{order}"))?;
                statement
                    .query_map([], |row| run_from_row(row, true))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            for run in &mut runs {
                let Some(run_object) = run.as_object_mut() else {
                    continue;
                };
                if run_object.get("progress").is_some_and(Value::is_null) {
                    run_object.remove("progress");
                }
            }
            Ok(runs)
        })
        .await
        .map_err(ServerError::Sqlite)
}

async fn counts_value(ctx: &Arc<ServerContext>) -> Result<Value, ServerError> {
    ctx.pool
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT
                    (SELECT COUNT(*) FROM workflow_waits WHERE request_json IS NOT NULL AND signalled_at IS NULL) AS questions,
                    (SELECT COUNT(*) FROM workflow_runs WHERE status = 'paused') AS paused,
                    (SELECT COUNT(*) FROM workflow_runs WHERE ended_at IS NULL) AS active,
                    (SELECT COUNT(*) FROM workflow_runs) AS total",
            )?;
            let (questions, paused, active, total) = statement.query_row([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })?;
            Ok(json!({ "needsYou": questions + paused, "active": active, "total": total }))
        })
        .await
        .map_err(ServerError::Sqlite)
}

async fn snapshot(ctx: Arc<ServerContext>) -> Result<Value, RpcFailure> {
    let runs = list_runs(&ctx, None)
        .await
        .map_err(|error| rpc_defect(&error))?;
    let questions = questions_of(&ctx, None)
        .await
        .map_err(|error| rpc_defect(&error))?;
    Ok(json!({
        "workflows": [],
        "runs": runs,
        "questions": questions,
    }))
}

fn subscribe(
    ctx: Arc<ServerContext>,
) -> impl futures_util::Stream<Item = Result<Value, RpcFailure>> + Send {
    let first = futures_util::stream::once(async move { snapshot(ctx).await });
    first.chain(futures_util::stream::pending())
}

fn subscribe_counts(
    ctx: Arc<ServerContext>,
) -> impl futures_util::Stream<Item = Result<Value, RpcFailure>> + Send {
    let first = futures_util::stream::once(async move {
        counts_value(&ctx).await.map_err(|error| rpc_defect(&error))
    });
    first.chain(futures_util::stream::pending())
}

async fn get_run(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let input_object = object(&input, "input")?;
    let run_id = required_string(input_object, "runId")?.to_owned();
    let run = load_run(&ctx, &run_id)
        .await
        .map_err(|error| rpc_defect(&error))?
        .ok_or_else(|| workflow_error(format!("Workflow run {run_id} was not found.")))?;
    let run_id_db = run_id.clone();
    let steps = ctx
        .pool
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT name,kind,status,attempts,detail,thread_id,environment_id,result_json,said,started_at,ended_at
                 FROM workflow_steps WHERE run_id = ?1 ORDER BY started_at,rowid",
            )?;
            let rows = statement.query_map([run_id_db], step_from_row)?.collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
        .map_err(|error| rpc_defect(&ServerError::Sqlite(error)))?;
    let references = ctx
        .pool
        .read({
            let run_id = run_id.clone();
            move |conn| {
                let mut statement = conn.prepare(
                    "SELECT kind,key,address_json,title,url,state,steps_json,origin
                     FROM workflow_run_references WHERE run_id = ?1 ORDER BY noted_at,kind,key",
                )?;
                let rows = statement.query_map([run_id], |row| {
                    let address_raw: String = row.get(2)?;
                    let steps_raw: String = row.get(6)?;
                    Ok(json!({
                        "kind": row.get::<_, String>(0)?,
                        "key": row.get::<_, String>(1)?,
                        "address": serde_json::from_str::<Value>(&address_raw).unwrap_or(Value::Null),
                        "title": row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        "url": row.get::<_, Option<String>>(4)?,
                        "state": row.get::<_, Option<String>>(5)?,
                        "steps": serde_json::from_str::<Value>(&steps_raw).unwrap_or_else(|_| json!([])),
                        "origin": row.get::<_, String>(7)?,
                    }))
                })?.collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            }
        })
        .await
        .map_err(|error| rpc_defect(&ServerError::Sqlite(error)))?;
    let questions = questions_of(&ctx, Some(&run_id))
        .await
        .map_err(|error| rpc_defect(&error))?;
    Ok(json!({
        "run": run,
        "steps": steps,
        "references": references,
        "questions": questions,
    }))
}

async fn about(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let input_object = object(&input, "input")?;
    let subject = required_string(input_object, "subject")?.to_owned();
    let subject_key = subject.clone();
    let runs = ctx
        .pool
        .read(move |conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM workflow_runs
                 WHERE subject_key = ?1 OR subject_url = ?1 OR run_id IN (
                    SELECT run_id FROM workflow_run_references WHERE key = ?1 OR url = ?1
                 ) ORDER BY started_at DESC,rowid DESC LIMIT 500"
            ))?;
            let rows = statement
                .query_map([subject_key], |row| run_from_row(row, true))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
        .map_err(|error| rpc_defect(&ServerError::Sqlite(error)))?;
    let questions = questions_of(&ctx, None)
        .await
        .map_err(|error| rpc_defect(&error))?
        .into_iter()
        .filter(|question| {
            question
                .get("runId")
                .and_then(Value::as_str)
                .is_some_and(|run_id| {
                    runs.iter()
                        .any(|run| run.get("runId").and_then(Value::as_str) == Some(run_id))
                })
        })
        .collect::<Vec<_>>();
    Ok(json!({ "runs": runs, "questions": questions }))
}

async fn answer(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let input_object = object(&input, "input")?;
    let run_id = required_string(input_object, "runId")?.to_owned();
    let name = required_string(input_object, "name")?.to_owned();
    let choice = input_object.get("choice").cloned().unwrap_or(Value::Null);
    let answered_at = now_iso().map_err(|error| rpc_defect(&error))?;
    let value = json!({
        "choice": choice,
        "answeredAt": answered_at,
    });
    let value_json =
        serde_json::to_string(&value).map_err(|error| workflow_error(error.to_string()))?;
    let updated = ctx
        .pool
        .write(move |conn| {
            Ok(conn.execute(
                "UPDATE workflow_waits SET signalled_at = ?1,woke_json = ?2
                 WHERE run_id = ?3 AND name = ?4 AND request_json IS NOT NULL AND signalled_at IS NULL
                   AND EXISTS (SELECT 1 FROM workflow_runs r WHERE r.run_id = workflow_waits.run_id AND r.ended_at IS NULL AND r.status != 'cancelled')",
                rusqlite::params![answered_at, value_json, run_id, name],
            )?)
        })
        .await
        .map_err(|error| rpc_defect(&ServerError::Sqlite(error)))?;
    if updated == 0 {
        return Err(workflow_error("That question is not open."));
    }
    Ok(Value::Null)
}

async fn resume(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let input_object = object(&input, "input")?;
    let run_id = required_string(input_object, "runId")?.to_owned();
    let run = load_run(&ctx, &run_id)
        .await
        .map_err(|error| rpc_defect(&error))?
        .ok_or_else(|| workflow_error(format!("Workflow run {run_id} was not found.")))?;
    if run.get("endedAt").is_some_and(|value| !value.is_null()) {
        return Err(workflow_error("That workflow run has ended."));
    }
    let at = now_iso().map_err(|error| rpc_defect(&error))?;
    ctx.pool
        .write(move |conn| {
            Ok(conn.execute(
                "UPDATE workflow_runs SET status = 'running',detail = NULL,held = 0,updated_at = ?1
                 WHERE run_id = ?2 AND ended_at IS NULL AND status = 'paused'",
                rusqlite::params![at, run_id],
            )?)
        })
        .await
        .map_err(|error| rpc_defect(&ServerError::Sqlite(error)))?;
    Ok(Value::Null)
}

async fn cancel(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let input_object = object(&input, "input")?;
    let run_id = required_string(input_object, "runId")?.to_owned();
    let reason = input_object
        .get("reason")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let run = load_run(&ctx, &run_id)
        .await
        .map_err(|error| rpc_defect(&error))?
        .ok_or_else(|| workflow_error(format!("Workflow run {run_id} was not found.")))?;
    if run.get("endedAt").is_some_and(|value| !value.is_null()) {
        return Err(workflow_error("That workflow run has ended."));
    }
    let at = now_iso().map_err(|error| rpc_defect(&error))?;
    ctx.pool
        .write(move |conn| {
            let transaction = conn.transaction()?;
            transaction.execute(
                "UPDATE workflow_runs SET status = 'cancelled',detail = ?1,updated_at = ?2,ended_at = ?2
                 WHERE run_id = ?3 AND ended_at IS NULL",
                rusqlite::params![reason, at, run_id],
            )?;
            transaction.execute(
                "UPDATE workflow_steps SET status = 'failed',ended_at = ?1
                 WHERE run_id = ?2 AND status = 'running'",
                rusqlite::params![at, run_id],
            )?;
            transaction.execute(
                "DELETE FROM workflow_waits WHERE run_id = ?1 AND signalled_at IS NULL",
                [run_id],
            )?;
            transaction.commit()?;
            Ok(())
        })
        .await
        .map_err(|error| rpc_defect(&ServerError::Sqlite(error)))?;
    Ok(Value::Null)
}

fn valid_definition_name(name: &str) -> bool {
    let Some(stem) = name.split('.').next() else {
        return false;
    };
    if stem.is_empty()
        || !stem
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        return false;
    }
    if !name
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
    {
        return false;
    }
    matches!(
        std::path::Path::new(name)
            .extension()
            .and_then(|extension| extension.to_str()),
        Some("ts" | "mts" | "js" | "mjs")
    ) && !name.starts_with('.')
        && !name.contains('/')
        && !name.contains('\\')
}

fn workflows_dir(ctx: &ServerContext) -> PathBuf {
    if let Some(dir) = std::env::var_os("T3CODE_WORKFLOWS") {
        return PathBuf::from(dir);
    }
    ctx.paths
        .state_dir
        .parent()
        .unwrap_or_else(|| Path::new(&ctx.paths.state_dir))
        .join("workflows")
}

fn looks_like_single_file(path: &Path) -> bool {
    path.is_file()
        || (!path.exists()
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| matches!(extension, "ts" | "mts" | "js" | "mjs")))
}

/// The canonical directory plus the single configured file, when `T3CODE_WORKFLOWS` names one.
fn canonical_workflows_location(
    ctx: &ServerContext,
) -> Result<(PathBuf, Option<String>), RpcFailure> {
    let configured = workflows_dir(ctx);
    if looks_like_single_file(&configured) {
        let parent = configured.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)
            .and_then(|()| std::fs::canonicalize(parent))
            .map(|canonical| {
                (
                    canonical,
                    configured
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned()),
                )
            })
            .map_err(|error| {
                workflow_error(format!("Could not open the workflows file folder: {error}"))
            })
    } else {
        std::fs::create_dir_all(&configured)
            .and_then(|()| std::fs::canonicalize(&configured))
            .map(|canonical| (canonical, None))
            .map_err(|error| {
                workflow_error(format!("Could not open the workflows folder: {error}"))
            })
    }
}

fn definition_path(ctx: &ServerContext, name: &str) -> Result<PathBuf, RpcFailure> {
    if !valid_definition_name(name) {
        return Err(workflow_error(
            "Workflow file names start with a letter, number or underscore, use only letters, numbers, underscores, dashes and dots, and end in .ts, .mts, .js or .mjs.",
        ));
    }
    let (canonical, single) = canonical_workflows_location(ctx)?;
    if single.as_deref().is_some_and(|single| single != name) {
        return Err(workflow_error(
            "This server is configured with one workflow file; only that file may be changed.",
        ));
    }
    let path = canonical.join(name);
    if path.parent() != Some(canonical.as_path()) {
        return Err(workflow_error(
            "Workflow file names must stay in the workflows folder.",
        ));
    }
    Ok(path)
}

fn open_options_read() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    }
    options
}

fn read_definition_file(path: &Path) -> Result<String, String> {
    let mut file = open_options_read()
        .open(path)
        .map_err(|error| format!("Could not open {}: {error}", path.display()))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("Could not inspect {}: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("{} is not a regular file.", path.display()));
    }
    let mut bytes = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take((MAX_DEFINITION_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
    if bytes.len() > MAX_DEFINITION_BYTES {
        return Err(format!("{} is larger than 1 MiB.", path.display()));
    }
    String::from_utf8(bytes).map_err(|error| format!("{} is not UTF-8: {error}", path.display()))
}

fn get_definition_sync(ctx: &Arc<ServerContext>) -> Result<Value, RpcFailure> {
    let (canonical, single) = canonical_workflows_location(ctx)?;
    let mut files = Vec::new();
    let mut problems = Vec::new();
    if let Some(ref single) = single {
        let path = canonical.join(single);
        match read_definition_file(&path) {
            Ok(source) => files.push(json!({
                "name": single,
                "source": source,
                "workflows": [],
                "problems": [],
            })),
            Err(message) => problems.push(json!({ "message": message })),
        }
    } else {
        let entries = std::fs::read_dir(&canonical).map_err(|error| {
            workflow_error(format!("Could not read the workflows folder: {error}"))
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| workflow_error(error.to_string()))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !valid_definition_name(&name) {
                continue;
            }
            let metadata = entry
                .metadata()
                .map_err(|error| workflow_error(error.to_string()))?;
            if !metadata.is_file() {
                continue;
            }
            match read_definition_file(&entry.path()) {
                Ok(source) => files.push(json!({
                    "name": name,
                    "source": source,
                    "workflows": [],
                    "problems": [],
                })),
                Err(message) => problems.push(json!({ "message": message })),
            }
        }
    }
    files.sort_by(|left, right| {
        left.get("name")
            .and_then(Value::as_str)
            .cmp(&right.get("name").and_then(Value::as_str))
    });
    Ok(json!({
        "directory": canonical.to_string_lossy(),
        "single": single.is_some(),
        "files": files,
        "problems": problems,
        "revision": 0,
        "problem": Value::Null,
    }))
}

async fn get_definition(ctx: Arc<ServerContext>, _input: Value) -> Result<Value, RpcFailure> {
    tokio::task::spawn_blocking(move || get_definition_sync(&ctx))
        .await
        .map_err(|error| workflow_error(format!("Workflow definition read failed: {error}")))?
}

fn save_definition_sync(
    ctx: &Arc<ServerContext>,
    name: &str,
    source: &str,
) -> Result<Value, RpcFailure> {
    let path = definition_path(ctx, name)?;
    if path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        return Err(workflow_error(format!(
            "Workflow file {name} is a symlink and will not be overwritten."
        )));
    }
    let Some(directory) = path.parent().map(Path::to_path_buf) else {
        return Err(workflow_error("Workflow file has no parent folder."));
    };
    let temporary = directory.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("workflow"),
        std::process::id()
    ));
    let write_result = (|| -> Result<(), String> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(nix::libc::O_NOFOLLOW);
        }
        let mut file = options
            .open(&temporary)
            .map_err(|error| format!("Could not create a temporary workflow file: {error}"))?;
        file.write_all(source.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|error| format!("Could not write the temporary workflow file: {error}"))?;
        drop(file);
        if path
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(format!(
                "Workflow file {name} is a symlink and will not be overwritten."
            ));
        }
        std::fs::rename(&temporary, &path)
            .map_err(|error| format!("Could not replace {}: {error}", path.display()))
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    write_result
        .map_err(|error| workflow_error(format!("Could not write {}: {error}", path.display())))?;
    Ok(json!({ "changed": true, "problems": [] }))
}

/// TS `WorkflowRuntime.refusal`: the contract declares no error for a save or removal the folder
/// refuses, so a refused name, symlink or write is a `changed: false` result naming the problem.
fn refused(result: Result<Value, RpcFailure>) -> Result<Value, RpcFailure> {
    match result {
        Err(RpcFailure::Fail(error)) => Ok(json!({
            "changed": false,
            "problems": [{ "message": error.get("message").cloned().unwrap_or(Value::Null) }],
        })),
        other => other,
    }
}

async fn save_definition(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    refused(save_definition_checked(ctx, input).await)
}

async fn save_definition_checked(
    ctx: Arc<ServerContext>,
    input: Value,
) -> Result<Value, RpcFailure> {
    let input_object = object(&input, "input")?;
    let name = required_string(input_object, "name")?.to_owned();
    let source = input_object
        .get("source")
        .and_then(Value::as_str)
        .ok_or_else(|| workflow_error("Missing or invalid source."))?
        .to_owned();
    if source.len() > MAX_DEFINITION_BYTES {
        return Ok(json!({
            "changed": false,
            "problems": [{ "message": "Workflow definitions may be at most 1 MiB." }],
        }));
    }
    tokio::task::spawn_blocking(move || save_definition_sync(&ctx, &name, &source))
        .await
        .map_err(|error| {
            RpcFailure::Die(Value::String(format!(
                "Workflow definition write failed: {error}"
            )))
        })?
}

fn delete_definition_sync(ctx: &Arc<ServerContext>, name: &str) -> Result<Value, RpcFailure> {
    let path = definition_path(ctx, name)?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(json!({ "changed": true, "problems": [] })),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(json!({
            "changed": false,
            "problems": [{ "message": format!("Workflow file {name} does not exist.") }],
        })),
        Err(error) => Err(workflow_error(format!("Could not delete {name}: {error}"))),
    }
}

async fn delete_definition(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    refused(delete_definition_checked(ctx, input).await)
}

async fn delete_definition_checked(
    ctx: Arc<ServerContext>,
    input: Value,
) -> Result<Value, RpcFailure> {
    let input_object = object(&input, "input")?;
    let name = required_string(input_object, "name")?.to_owned();
    tokio::task::spawn_blocking(move || delete_definition_sync(&ctx, &name))
        .await
        .map_err(|error| {
            RpcFailure::Die(Value::String(format!(
                "Workflow definition delete failed: {error}"
            )))
        })?
}

pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let subscribe_ctx = Arc::clone(ctx);
    let counts_ctx = Arc::clone(ctx);
    let get_ctx = Arc::clone(ctx);
    let about_ctx = Arc::clone(ctx);
    let answer_ctx = Arc::clone(ctx);
    let resume_ctx = Arc::clone(ctx);
    let cancel_ctx = Arc::clone(ctx);
    let get_definition_ctx = Arc::clone(ctx);
    let save_definition_ctx = Arc::clone(ctx);
    let delete_definition_ctx = Arc::clone(ctx);
    router
        .typed_stream("workflows.subscribe", move |_context, _input: Value| {
            subscribe(Arc::clone(&subscribe_ctx))
        })
        .typed_stream("workflows.counts", move |_context, _input: Value| {
            subscribe_counts(Arc::clone(&counts_ctx))
        })
        .typed_unary("workflows.get", move |_context, input: Value| {
            let ctx = Arc::clone(&get_ctx);
            async move { get_run(ctx, input).await }
        })
        .typed_unary("workflows.about", move |_context, input: Value| {
            let ctx = Arc::clone(&about_ctx);
            async move { about(ctx, input).await }
        })
        .typed_unary("workflows.answer", move |_context, input: Value| {
            let ctx = Arc::clone(&answer_ctx);
            async move { answer(ctx, input).await }
        })
        .typed_unary("workflows.resume", move |_context, input: Value| {
            let ctx = Arc::clone(&resume_ctx);
            async move { resume(ctx, input).await }
        })
        .typed_unary("workflows.cancel", move |_context, input: Value| {
            let ctx = Arc::clone(&cancel_ctx);
            async move { cancel(ctx, input).await }
        })
        .typed_unary("workflows.getDefinition", move |_context, input: Value| {
            let ctx = Arc::clone(&get_definition_ctx);
            async move { get_definition(ctx, input).await }
        })
        .typed_unary("workflows.saveDefinition", move |_context, input: Value| {
            let ctx = Arc::clone(&save_definition_ctx);
            async move { save_definition(ctx, input).await }
        })
        .typed_unary(
            "workflows.deleteDefinition",
            move |_context, input: Value| {
                let ctx = Arc::clone(&delete_definition_ctx);
                async move { delete_definition(ctx, input).await }
            },
        )
}
