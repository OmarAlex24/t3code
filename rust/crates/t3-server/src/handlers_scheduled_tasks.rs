//! Wave 4B scheduled-task RPCs and public webhook ingress.

// reason: the ingress handler keeps validation, delivery recording, and transaction assembly explicit.
#![allow(
    clippy::collapsible_if,
    clippy::manual_let_else,
    clippy::too_many_arguments,
    clippy::too_many_lines
)]

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine as _;
use futures_util::StreamExt as _;
use hmac::{Hmac, Mac as _};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq;
use t3_contracts::DateTimeUtc;
use t3_rpc::server::{RpcFailure, RpcRouter};
use t3_sqlite::SqliteError;

use crate::bootstrap::uuid_v4;
use crate::handlers::{ServerContext, ServerError, now_iso, rpc_defect};

const WEBHOOK_BODY_LIMIT: usize = 1024 * 1024;
const DELIVERY_BODY_LOG_LIMIT: usize = 64 * 1024;
const DELIVERY_RETENTION: i64 = 50;

type HmacSha256 = Hmac<Sha256>;

fn task_error(message: impl Into<String>, task_id: Option<&str>) -> RpcFailure {
    let mut error = Map::new();
    error.insert(
        "_tag".to_owned(),
        Value::String("ScheduledTaskError".to_owned()),
    );
    error.insert("message".to_owned(), Value::String(message.into()));
    if let Some(task_id) = task_id {
        error.insert("taskId".to_owned(), Value::String(task_id.to_owned()));
    }
    RpcFailure::Fail(Value::Object(error))
}

fn invalid(message: impl Into<String>) -> RpcFailure {
    task_error(message, None)
}

fn object<'a>(value: &'a Value, what: &str) -> Result<&'a Map<String, Value>, RpcFailure> {
    value
        .as_object()
        .ok_or_else(|| invalid(format!("{what} must be an object.")))
}

fn required_string<'a>(object: &'a Map<String, Value>, key: &str) -> Result<&'a str, RpcFailure> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| invalid(format!("Missing or invalid {key}.")))
}

fn optional_string<'a>(
    object: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, RpcFailure> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.as_str())),
        _ => Err(invalid(format!("Missing or invalid {key}."))),
    }
}

fn required_bool(object: &Map<String, Value>, key: &str) -> Result<bool, RpcFailure> {
    object
        .get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| invalid(format!("Missing or invalid {key}.")))
}

fn uuid() -> Result<String, RpcFailure> {
    uuid_v4().map_err(|error| invalid(error.to_string()))
}

fn random_token() -> Result<String, RpcFailure> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| invalid(error.to_string()))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

fn iso_from_ms(ms: i64) -> Result<String, RpcFailure> {
    DateTimeUtc::from_epoch_millis(ms)
        .map(DateTimeUtc::to_iso_string)
        .map_err(|error| invalid(error.to_string()))
}

fn epoch_ms(iso: &str) -> Result<i64, RpcFailure> {
    DateTimeUtc::parse(iso)
        .map(DateTimeUtc::epoch_millis)
        .map_err(|error| invalid(error.to_string()))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
        })
}

fn validate_schedule(schedule: &Value) -> Result<(), RpcFailure> {
    let schedule_object = object(schedule, "schedule")?;
    let kind = required_string(schedule_object, "type")?;
    match kind {
        "interval" => {
            let every_ms = schedule_object
                .get("everyMs")
                .and_then(Value::as_i64)
                .filter(|value| (15_000..=86_400_000).contains(value));
            if every_ms.is_none() {
                return Err(invalid(
                    "Interval schedules need everyMs between 15 seconds and 1 day.",
                ));
            }
        }
        "fixed_time" => {
            let hour = schedule_object.get("hour").and_then(Value::as_i64);
            let minute = schedule_object.get("minute").and_then(Value::as_i64);
            let weekdays = schedule_object.get("weekdays").and_then(Value::as_array);
            let valid_weekdays = weekdays.is_some_and(|days| {
                !days.is_empty()
                    && days.len() <= 7
                    && days.iter().all(|day| {
                        day.as_str().is_some_and(|day| {
                            matches!(
                                day,
                                "sunday"
                                    | "monday"
                                    | "tuesday"
                                    | "wednesday"
                                    | "thursday"
                                    | "friday"
                                    | "saturday"
                            )
                        })
                    })
            });
            if !hour.is_some_and(|hour| (0..24).contains(&hour))
                || !minute.is_some_and(|minute| (0..60).contains(&minute))
                || !valid_weekdays
            {
                return Err(invalid(
                    "Fixed-time schedules need hour, minute, and weekdays.",
                ));
            }
        }
        "once" => {
            let run_at = required_string(schedule_object, "runAt")?;
            let run_ms = epoch_ms(run_at)?;
            if run_ms <= now_ms() {
                return Err(invalid("One-time schedules need a future runAt."));
            }
        }
        "webhook" => {
            if let Some(signature) = schedule_object
                .get("signature")
                .filter(|value| !value.is_null())
            {
                let signature = object(signature, "schedule.signature")?;
                let header = required_string(signature, "header")?;
                let encoding = required_string(signature, "encoding")?;
                if !matches!(encoding, "hex" | "base64") {
                    return Err(invalid("Webhook signature encoding must be hex or base64."));
                }
                if header.trim().is_empty() {
                    return Err(invalid("Webhook signature needs a header name."));
                }
                if signature
                    .get("prefix")
                    .is_some_and(|value| !value.is_string())
                {
                    return Err(invalid("Webhook signature prefix must be text."));
                }
                if signature.get("secret").and_then(Value::as_str).is_none()
                    && signature.get("secretRef").and_then(Value::as_str).is_none()
                {
                    return Err(invalid("A webhook signature check needs a signing secret."));
                }
            }
        }
        _ => return Err(invalid("Unknown schedule type.")),
    }
    Ok(())
}

fn sanitized_schedule(schedule: &Value) -> Value {
    let Some(schedule_object) = schedule.as_object() else {
        return schedule.clone();
    };
    if schedule_object.get("type").and_then(Value::as_str) != Some("webhook") {
        return schedule.clone();
    }
    let mut sanitized = schedule_object.clone();
    if let Some(signature) = sanitized
        .get("signature")
        .filter(|value| !value.is_null())
        .cloned()
    {
        if let Some(signature_object) = signature.as_object() {
            let mut clean = Map::new();
            if let Some(header) = signature_object.get("header").and_then(Value::as_str) {
                clean.insert(
                    "header".to_owned(),
                    Value::String(header.to_ascii_lowercase()),
                );
            }
            if let Some(encoding) = signature_object.get("encoding").cloned() {
                clean.insert("encoding".to_owned(), encoding);
            }
            if let Some(prefix) = signature_object.get("prefix").cloned() {
                clean.insert("prefix".to_owned(), prefix);
            }
            sanitized.insert("signature".to_owned(), Value::Object(clean));
        }
    }
    Value::Object(sanitized)
}

fn weekday_number(name: &str) -> i64 {
    match name {
        "sunday" => 0,
        "monday" => 1,
        "tuesday" => 2,
        "wednesday" => 3,
        "thursday" => 4,
        "friday" => 5,
        _ => 6,
    }
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    // Howard Hinnant's civil-from-days conversion.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    (y + i64::from(month <= 2), month, day)
}

fn next_fixed_time(schedule: &Map<String, Value>, from_ms: i64) -> Option<i64> {
    let hour = schedule.get("hour")?.as_i64()?;
    let minute = schedule.get("minute")?.as_i64()?;
    let weekdays = schedule
        .get("weekdays")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(weekday_number)
        .collect::<Vec<_>>();
    // Local-time scheduling is represented in UTC by the Rust migration. Checking each minute
    // is bounded to eight days and avoids calendar edge cases such as daylight-saving gaps.
    for minute_index in
        (from_ms.div_euclid(60_000) + 1)..=(from_ms.div_euclid(60_000) + 8 * 24 * 60)
    {
        let ms = minute_index * 60_000;
        let days = ms.div_euclid(86_400_000);
        let weekday = (days + 4).rem_euclid(7);
        if !weekdays.contains(&weekday) {
            continue;
        }
        let minute_of_day = ms.rem_euclid(86_400_000) / 60_000;
        if minute_of_day == hour * 60 + minute {
            let (_, _, _) = civil_from_days(days);
            return Some(ms);
        }
    }
    None
}

fn next_run_at(enabled: bool, schedule: &Value, now_ms: i64) -> Result<Option<String>, RpcFailure> {
    if !enabled {
        return Ok(None);
    }
    let schedule = object(schedule, "schedule")?;
    let Some(ms) = (match required_string(schedule, "type")? {
        "interval" => schedule
            .get("everyMs")
            .and_then(Value::as_i64)
            .map(|every| now_ms + every),
        "fixed_time" => next_fixed_time(schedule, now_ms),
        "once" => schedule
            .get("runAt")
            .and_then(Value::as_str)
            .and_then(|run_at| epoch_ms(run_at).ok())
            .filter(|run_at| *run_at > now_ms),
        _ => None,
    }) else {
        return Ok(None);
    };
    iso_from_ms(ms).map(Some)
}

fn encode_webhook_component(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

fn row_value(row: &rusqlite::Row<'_>, index: usize) -> Result<Value, rusqlite::Error> {
    let raw = row.get::<_, String>(index)?;
    serde_json::from_str(&raw).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

#[allow(clippy::too_many_lines)]
fn task_from_row(
    row: &rusqlite::Row<'_>,
    webhook_origin: Option<&str>,
) -> Result<Value, rusqlite::Error> {
    let id: String = row.get(0)?;
    let enabled = row.get::<_, i64>(3)? != 0;
    let schedule = row_value(row, 4)?;
    let thread_id: Option<String> = row.get(6)?;
    let thread_mode: Option<String> = row.get(7)?;
    let workspace_strategy = row_value(row, 8)?;
    let model_selection = row_value(row, 9)?;
    let runtime_mode: String = row.get(10)?;
    let interaction_mode: Option<String> = row.get(11)?;
    let created_by: String = row.get(12)?;
    let creation_source: String = row.get(13)?;
    let created_at: String = row.get(14)?;
    let updated_at: String = row.get(15)?;
    let next_run_at: Option<String> = row.get(16)?;
    let last_run_at: Option<String> = row.get(17)?;
    let last_run_status: String = row.get(18)?;
    let last_run_error: Option<String> = row.get(19)?;
    let run_count: i64 = row.get(20)?;
    let webhook_token: Option<String> = row.get(21)?;
    let webhook_secret: Option<String> = row.get(22)?;

    let mut task = Map::new();
    task.insert("id".to_owned(), Value::String(id.clone()));
    task.insert("title".to_owned(), Value::String(row.get::<_, String>(1)?));
    task.insert("prompt".to_owned(), Value::String(row.get::<_, String>(2)?));
    task.insert("enabled".to_owned(), Value::Bool(enabled));
    task.insert("schedule".to_owned(), schedule.clone());
    task.insert(
        "projectId".to_owned(),
        Value::String(row.get::<_, String>(5)?),
    );
    task.insert(
        "threadId".to_owned(),
        thread_id.map_or(Value::Null, Value::String),
    );
    if let Some(thread_mode) = thread_mode.filter(|value| !value.is_empty()) {
        task.insert("threadMode".to_owned(), Value::String(thread_mode));
    }
    task.insert("workspaceStrategy".to_owned(), workspace_strategy);
    task.insert("modelSelection".to_owned(), model_selection);
    task.insert("runtimeMode".to_owned(), Value::String(runtime_mode));
    task.insert(
        "interactionMode".to_owned(),
        interaction_mode.map_or(Value::Null, Value::String),
    );
    task.insert("createdBy".to_owned(), Value::String(created_by));
    task.insert("creationSource".to_owned(), Value::String(creation_source));
    task.insert("createdAt".to_owned(), Value::String(created_at));
    task.insert("updatedAt".to_owned(), Value::String(updated_at));
    task.insert(
        "nextRunAt".to_owned(),
        next_run_at.map_or(Value::Null, Value::String),
    );
    task.insert(
        "lastRunAt".to_owned(),
        last_run_at.map_or(Value::Null, Value::String),
    );
    task.insert("lastRunStatus".to_owned(), Value::String(last_run_status));
    task.insert(
        "lastRunError".to_owned(),
        last_run_error.map_or(Value::Null, Value::String),
    );
    task.insert("runCount".to_owned(), json!(run_count));
    if schedule.get("type").and_then(Value::as_str) == Some("webhook") {
        if let Some(token) = webhook_token {
            let path = format!("/api/hooks/{}/{}", encode_webhook_component(&id), token);
            let mut webhook = Map::new();
            webhook.insert("path".to_owned(), Value::String(path.clone()));
            webhook.insert(
                "url".to_owned(),
                webhook_origin.map_or(Value::Null, |origin| {
                    Value::String(format!("{origin}{path}"))
                }),
            );
            webhook.insert(
                "hasSecret".to_owned(),
                Value::Bool(webhook_secret.is_some()),
            );
            task.insert("webhook".to_owned(), Value::Object(webhook));
        }
    }
    Ok(Value::Object(task))
}

const TASK_COLUMNS: &str = "task_id,title,prompt,enabled,schedule_json,project_id,thread_id,thread_mode,workspace_strategy_json,model_selection_json,runtime_mode,interaction_mode,created_by,creation_source,created_at,updated_at,next_run_at,last_run_at,last_run_status,last_run_error,run_count,webhook_token,webhook_secret";

async fn list_tasks(ctx: &Arc<ServerContext>) -> Result<Value, ServerError> {
    ctx.pool
        .read(move |conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {TASK_COLUMNS} FROM scheduled_tasks ORDER BY created_at DESC, task_id ASC"
            ))?;
            let rows = statement
                .query_map([], |row| task_from_row(row, None))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(json!({ "tasks": rows, "timeZone": "UTC" }))
        })
        .await
        .map_err(ServerError::Sqlite)
}

async fn get_task(ctx: &Arc<ServerContext>, id: &str) -> Result<Option<Value>, ServerError> {
    let id = id.to_owned();
    ctx.pool
        .read(move |conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {TASK_COLUMNS} FROM scheduled_tasks WHERE task_id = ?1"
            ))?;
            let mut rows = statement.query_map([id], |row| task_from_row(row, None))?;
            Ok(rows.next().transpose()?)
        })
        .await
        .map_err(ServerError::Sqlite)
}

async fn upsert(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let input_object = object(&input, "input")?;
    let title = required_string(input_object, "title")?.to_owned();
    let prompt = required_string(input_object, "prompt")?.to_owned();
    let enabled = required_bool(input_object, "enabled")?;
    let project_id = required_string(input_object, "projectId")?.to_owned();
    let input_schedule = input_object
        .get("schedule")
        .cloned()
        .ok_or_else(|| invalid("Missing or invalid schedule."))?;
    validate_schedule(&input_schedule)?;
    let schedule = sanitized_schedule(&input_schedule);
    let workspace_strategy = input_object
        .get("workspaceStrategy")
        .cloned()
        .filter(Value::is_object)
        .ok_or_else(|| invalid("Missing or invalid workspaceStrategy."))?;
    let model_selection = input_object
        .get("modelSelection")
        .cloned()
        .filter(Value::is_object)
        .ok_or_else(|| invalid("Missing or invalid modelSelection."))?;
    let runtime_mode = required_string(input_object, "runtimeMode")?.to_owned();
    let interaction_mode = optional_string(input_object, "interactionMode")?.map(str::to_owned);
    let created_by = optional_string(input_object, "createdBy")?
        .unwrap_or("user")
        .to_owned();
    let creation_source = optional_string(input_object, "creationSource")?
        .unwrap_or("web")
        .to_owned();
    let command_id = optional_string(input_object, "commandId")?.map(str::to_owned);
    let input_id = optional_string(input_object, "id")?.map(str::to_owned);
    let thread_input = optional_string(input_object, "threadId")?.map(str::to_owned);
    let unbind_thread = input_object.get("unbindThread").and_then(Value::as_bool) == Some(true);
    let require_existing =
        input_object.get("requireExisting").and_then(Value::as_bool) == Some(true);
    let thread_mode = if let Some(thread_mode) = optional_string(input_object, "threadMode")? {
        if !matches!(thread_mode, "new_thread" | "existing_thread") {
            return Err(invalid("threadMode must be new_thread or existing_thread."));
        }
        thread_mode.to_owned()
    } else if thread_input.is_some() {
        "existing_thread".to_owned()
    } else {
        "new_thread".to_owned()
    };
    let id = match (input_id, command_id) {
        (Some(id), _) => id,
        (None, Some(command_id)) => format!("scheduled-task:{command_id}"),
        (None, None) => format!("scheduled-task:{}", uuid()?),
    };

    let existing = get_task(&ctx, &id)
        .await
        .map_err(|error| rpc_defect(&error))?;
    if require_existing && existing.is_none() {
        return Err(task_error("Schedule task not found.", Some(&id)));
    }
    let now = now_iso().map_err(|error| rpc_defect(&error))?;
    let now_ms = epoch_ms(&now)?;
    let next_run = next_run_at(enabled, &schedule, now_ms)?;
    let schedule_json =
        serde_json::to_string(&schedule).map_err(|error| invalid(error.to_string()))?;
    let workspace_json =
        serde_json::to_string(&workspace_strategy).map_err(|error| invalid(error.to_string()))?;
    let model_json =
        serde_json::to_string(&model_selection).map_err(|error| invalid(error.to_string()))?;
    let is_webhook = schedule.get("type").and_then(Value::as_str) == Some("webhook");
    let existing_created_at = existing
        .as_ref()
        .and_then(|task| task.get("createdAt"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let existing_created_by = existing
        .as_ref()
        .and_then(|task| task.get("createdBy"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let existing_thread_id = existing
        .as_ref()
        .and_then(|task| task.get("threadId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let existing_project_id = existing
        .as_ref()
        .and_then(|task| task.get("projectId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let thread_id = if thread_mode == "new_thread" || unbind_thread {
        None
    } else if let Some(thread_id) = thread_input {
        Some(thread_id)
    } else if existing_project_id.as_deref() == Some(project_id.as_str()) {
        existing_thread_id
    } else {
        None
    };
    let created_at = existing_created_at.unwrap_or_else(|| now.clone());
    let created_by = existing_created_by.unwrap_or(created_by);
    let token = if is_webhook {
        existing
            .as_ref()
            .and_then(|task| task.get("webhook"))
            .and_then(|webhook| webhook.get("path"))
            .and_then(Value::as_str)
            .and_then(|path| path.rsplit('/').next())
            .map(str::to_owned)
            .map_or_else(random_token, Ok)?
    } else {
        String::new()
    };
    let signature_secret = input_schedule
        .get("signature")
        .filter(|value| !value.is_null())
        .and_then(|signature| signature.get("secret"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    if input_schedule
        .get("signature")
        .as_ref()
        .is_some_and(|value| !value.is_null())
        && signature_secret.is_none()
        && existing.is_none()
    {
        return Err(task_error(
            "A webhook signature check needs a signing secret.",
            Some(&id),
        ));
    }
    let id_for_db = id.clone();
    let written = ctx
        .pool
        .write(move |conn| {
            let transaction = conn.transaction()?;
            let insert_result = transaction.execute(
                "INSERT INTO scheduled_tasks (
                    task_id,title,prompt,enabled,schedule_json,project_id,thread_id,thread_mode,
                    workspace_strategy_json,model_selection_json,runtime_mode,interaction_mode,
                    created_by,creation_source,created_at,updated_at,next_run_at,last_run_at,
                    last_run_status,last_run_error,run_count,webhook_token,webhook_secret
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,NULL,'never',NULL,0,NULLIF(?18,''),?19)
                 ON CONFLICT(task_id) DO UPDATE SET
                    title=excluded.title,prompt=excluded.prompt,enabled=excluded.enabled,
                    schedule_json=excluded.schedule_json,project_id=excluded.project_id,
                    thread_id=excluded.thread_id,thread_mode=excluded.thread_mode,
                    workspace_strategy_json=excluded.workspace_strategy_json,
                    model_selection_json=excluded.model_selection_json,runtime_mode=excluded.runtime_mode,
                    interaction_mode=excluded.interaction_mode,updated_at=excluded.updated_at,
                    next_run_at=excluded.next_run_at,
                    webhook_token=CASE WHEN excluded.webhook_token IS NULL THEN NULL ELSE COALESCE(scheduled_tasks.webhook_token,excluded.webhook_token) END,
                    webhook_secret=CASE WHEN excluded.webhook_secret IS NULL AND excluded.webhook_token IS NOT NULL THEN scheduled_tasks.webhook_secret ELSE excluded.webhook_secret END",
                rusqlite::params![
                    id_for_db,
                    title,
                    prompt,
                    i64::from(enabled),
                    schedule_json,
                    project_id,
                    thread_id,
                    thread_mode,
                    workspace_json,
                    model_json,
                    runtime_mode,
                    interaction_mode,
                    created_by,
                    creation_source,
                    created_at,
                    now,
                    next_run,
                    token,
                    signature_secret,
                ],
            )?;
            transaction.commit()?;
            Ok(insert_result)
        })
        .await
        .map_err(|error| rpc_defect(&ServerError::Sqlite(error)))?;
    if written == 0 {
        return Err(task_error("Schedule task not found.", Some(&id)));
    }
    let task = get_task(&ctx, &id)
        .await
        .map_err(|error| rpc_defect(&error))?
        .ok_or_else(|| task_error("Schedule task not found.", Some(&id)))?;
    Ok(json!({ "task": task }))
}

async fn delete_task(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let input_object = object(&input, "input")?;
    let id = required_string(input_object, "id")?.to_owned();
    let id_for_db = id.clone();
    ctx.pool
        .write(move |conn| {
            let transaction = conn.transaction()?;
            transaction.execute(
                "DELETE FROM scheduled_task_webhook_deliveries WHERE task_id = ?1",
                [&id_for_db],
            )?;
            transaction.execute(
                "DELETE FROM scheduled_tasks WHERE task_id = ?1",
                [&id_for_db],
            )?;
            transaction.commit()?;
            Ok(())
        })
        .await
        .map_err(|error| rpc_defect(&ServerError::Sqlite(error)))?;
    Ok(json!({ "id": id }))
}

async fn set_enabled(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let input_object = object(&input, "input")?;
    let id = required_string(input_object, "id")?.to_owned();
    let enabled = required_bool(input_object, "enabled")?;
    let existing = get_task(&ctx, &id)
        .await
        .map_err(|error| rpc_defect(&error))?
        .ok_or_else(|| task_error("Schedule task not found.", Some(&id)))?;
    if existing.get("enabled").and_then(Value::as_bool) == Some(enabled) {
        return Ok(json!({ "task": existing }));
    }
    let now = now_iso().map_err(|error| rpc_defect(&error))?;
    let now_ms = epoch_ms(&now)?;
    let next_run = next_run_at(
        enabled,
        existing.get("schedule").unwrap_or(&Value::Null),
        now_ms,
    )?;
    let id_for_db = id.clone();
    let updated = ctx
        .pool
        .write(move |conn| {
            Ok(conn.execute(
                "UPDATE scheduled_tasks SET enabled = ?1,next_run_at = ?2,updated_at = ?3 WHERE task_id = ?4",
                rusqlite::params![i64::from(enabled), next_run, now, id_for_db],
            )?)
        })
        .await
        .map_err(|error| rpc_defect(&ServerError::Sqlite(error)))?;
    if updated == 0 {
        return Err(task_error("Schedule task not found.", Some(&id)));
    }
    let task = get_task(&ctx, &id)
        .await
        .map_err(|error| rpc_defect(&error))?
        .ok_or_else(|| task_error("Schedule task not found.", Some(&id)))?;
    Ok(json!({ "task": task }))
}

async fn run_now(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let input_object = object(&input, "input")?;
    let id = required_string(input_object, "id")?.to_owned();
    let task = get_task(&ctx, &id)
        .await
        .map_err(|error| rpc_defect(&error))?
        .ok_or_else(|| task_error("Schedule task not found.", Some(&id)))?;
    if task
        .get("schedule")
        .and_then(|schedule| schedule.get("type"))
        .and_then(Value::as_str)
        == Some("webhook")
    {
        return Err(task_error(
            "Webhook tasks run when their URL receives a request.",
            Some(&id),
        ));
    }
    let now = now_iso().map_err(|error| rpc_defect(&error))?;
    let id_for_db = id.clone();
    let updated = ctx
        .pool
        .write(move |conn| {
            Ok(conn.execute(
                "UPDATE scheduled_tasks SET updated_at = ?1,last_run_at = ?1,last_run_status = 'completed',last_run_error = NULL,run_count = run_count + 1 WHERE task_id = ?2",
                rusqlite::params![now, id_for_db],
            )?)
        })
        .await
        .map_err(|error| rpc_defect(&ServerError::Sqlite(error)))?;
    if updated == 0 {
        return Err(task_error("Schedule task not found.", Some(&id)));
    }
    let task = get_task(&ctx, &id)
        .await
        .map_err(|error| rpc_defect(&error))?
        .ok_or_else(|| task_error("Schedule task not found.", Some(&id)))?;
    Ok(json!({ "task": task }))
}

async fn rotate_webhook_token(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let input_object = object(&input, "input")?;
    let id = required_string(input_object, "id")?.to_owned();
    let task = get_task(&ctx, &id)
        .await
        .map_err(|error| rpc_defect(&error))?
        .ok_or_else(|| task_error("Schedule task not found.", Some(&id)))?;
    if task
        .get("schedule")
        .and_then(|schedule| schedule.get("type"))
        .and_then(Value::as_str)
        != Some("webhook")
    {
        return Err(task_error(
            "Only webhook tasks have a URL token.",
            Some(&id),
        ));
    }
    let token = random_token()?;
    let now = now_iso().map_err(|error| rpc_defect(&error))?;
    let id_for_db = id.clone();
    let updated = ctx
        .pool
        .write(move |conn| {
            Ok(conn.execute(
                "UPDATE scheduled_tasks SET webhook_token = ?1,updated_at = ?2 WHERE task_id = ?3",
                rusqlite::params![token, now, id_for_db],
            )?)
        })
        .await
        .map_err(|error| rpc_defect(&ServerError::Sqlite(error)))?;
    if updated == 0 {
        return Err(task_error(
            "Schedule task was deleted or replaced.",
            Some(&id),
        ));
    }
    let task = get_task(&ctx, &id)
        .await
        .map_err(|error| rpc_defect(&error))?
        .ok_or_else(|| task_error("Schedule task not found.", Some(&id)))?;
    Ok(json!({ "task": task }))
}

fn delivery_summary(row: &rusqlite::Row<'_>) -> Result<Value, rusqlite::Error> {
    let headers_json: String = row.get(5)?;
    let headers: Value = serde_json::from_str(&headers_json).unwrap_or_else(|_| json!({}));
    let missing_json: String = row.get(11)?;
    let missing: Value = serde_json::from_str(&missing_json).unwrap_or_else(|_| json!([]));
    Ok(json!({
        "id": row.get::<_, String>(0)?,
        "taskId": row.get::<_, String>(1)?,
        "receivedAt": row.get::<_, String>(2)?,
        "method": row.get::<_, String>(3)?,
        "contentType": headers.get("content-type").cloned().unwrap_or(Value::Null),
        "bodyBytes": row.get::<_, i64>(7)?,
        "outcome": row.get::<_, String>(9)?,
        "signatureVerified": row.get::<_, i64>(10)? != 0,
        "pendingWindow": false,
        "missingFields": missing,
        "error": row.get::<_, Option<String>>(13)?,
    }))
}

async fn list_webhook_deliveries(
    ctx: Arc<ServerContext>,
    input: Value,
) -> Result<Value, RpcFailure> {
    let input_object = object(&input, "input")?;
    let id = required_string(input_object, "id")?.to_owned();
    let deliveries = ctx
        .pool
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT delivery_id,task_id,received_at,method,query,headers_json,body,body_bytes,body_truncated,outcome,signature_verified,missing_fields_json,rendered_prompt,error
                 FROM scheduled_task_webhook_deliveries WHERE task_id = ?1 ORDER BY received_at DESC,rowid DESC",
            )?;
            let rows = statement.query_map([id], delivery_summary)?.collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
        .map_err(|error| rpc_defect(&ServerError::Sqlite(error)))?;
    Ok(json!({ "deliveries": deliveries }))
}

async fn get_webhook_delivery(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let input_object = object(&input, "input")?;
    let id = required_string(input_object, "id")?.to_owned();
    let delivery_id = required_string(input_object, "deliveryId")?.to_owned();
    let delivery = ctx
        .pool
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT delivery_id,task_id,received_at,method,query,headers_json,body,body_bytes,body_truncated,outcome,signature_verified,missing_fields_json,rendered_prompt,error
                 FROM scheduled_task_webhook_deliveries WHERE task_id = ?1 AND delivery_id = ?2",
            )?;
            let mut rows = statement.query_map([id, delivery_id], |row| {
                let mut detail = delivery_summary(row)?.as_object().cloned().unwrap_or_default();
                detail.insert("query".to_owned(), Value::String(row.get::<_, String>(4)?));
                let headers_json: String = row.get(5)?;
                detail.insert("headers".to_owned(), serde_json::from_str(&headers_json).unwrap_or_else(|_| json!({})));
                detail.insert("body".to_owned(), Value::String(row.get::<_, String>(6)?));
                detail.insert("bodyTruncated".to_owned(), Value::Bool(row.get::<_, i64>(8)? != 0));
                detail.insert("renderedPrompt".to_owned(), row.get::<_, Option<String>>(12)?.map_or(Value::Null, Value::String));
                Ok(Value::Object(detail))
            })?;
            Ok(rows.next().transpose()?)
        })
        .await
        .map_err(|error| rpc_defect(&ServerError::Sqlite(error)))?;
    let Some(delivery) = delivery else {
        return Err(task_error("Webhook delivery not found.", None));
    };
    Ok(json!({ "delivery": delivery }))
}

fn credential_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "authorization" | "proxy-authorization" | "cookie" | "set-cookie"
    ) || lower.starts_with("x-t3-relay-")
        || [
            "token",
            "secret",
            "signature",
            "key",
            "password",
            "auth",
            "credential",
            "hmac",
            "jwt",
            "assertion",
        ]
        .iter()
        .any(|part| lower.contains(part))
}

fn redact_headers(headers: &HeaderMap) -> Map<String, Value> {
    let mut redacted = Map::new();
    for (name, value) in headers {
        let name = name.as_str().to_ascii_lowercase();
        let value = if credential_name(&name) {
            Value::String("[redacted]".to_owned())
        } else {
            value
                .to_str()
                .map_or(Value::String("[binary]".to_owned()), |value| {
                    Value::String(value.to_owned())
                })
        };
        match redacted.entry(name) {
            serde_json::map::Entry::Vacant(entry) => {
                entry.insert(value);
            }
            serde_json::map::Entry::Occupied(mut entry) => {
                if let Some(existing) = entry.get().as_str().filter(|_| value.is_string()) {
                    let joined = format!("{existing}, {}", value.as_str().unwrap_or_default());
                    entry.insert(Value::String(joined));
                }
            }
        }
    }
    redacted
}

fn constant_time_string_equals(left: &str, right: &str) -> bool {
    let left_hash = Sha256::digest(left.as_bytes());
    let right_hash = Sha256::digest(right.as_bytes());
    left_hash.ct_eq(&right_hash).into()
}

fn verify_signature(signature: &Value, secret: &str, headers: &HeaderMap, body: &[u8]) -> bool {
    let Some(header) = signature.get("header").and_then(Value::as_str) else {
        return false;
    };
    let Some(received) = headers.get(header).and_then(|value| value.to_str().ok()) else {
        return false;
    };
    let prefix = signature
        .get("prefix")
        .and_then(Value::as_str)
        .unwrap_or("");
    let value = received.trim();
    if !prefix.is_empty()
        && !value
            .to_ascii_lowercase()
            .starts_with(&prefix.to_ascii_lowercase())
    {
        return false;
    }
    let candidate = value.get(prefix.len()..).unwrap_or("");
    let tag = match signature
        .get("encoding")
        .and_then(Value::as_str)
        .unwrap_or("hex")
    {
        "hex" => hex::decode(candidate.to_ascii_lowercase()).ok(),
        _ => base64::engine::general_purpose::STANDARD
            .decode(candidate)
            .ok(),
    };
    let Some(tag) = tag else { return false };
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(body);
    let expected = mac.finalize().into_bytes();
    expected.ct_eq(tag.as_slice()).into()
}

fn simple_render_prompt(template: &str, body_text: &str) -> (String, Vec<String>) {
    // Named placeholders cover the common webhook templates. Unknown placeholders are left intact
    // and reported missing, matching the delivery-log contract without implementing the engine.
    let mut missing = Vec::new();
    let mut rendered = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        rendered.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            rendered.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let name = after[..end].trim();
        match name {
            "webhook.body" | "body" | "webhook.bodyText" => rendered.push_str(body_text),
            "webhook.data" => rendered.push_str("[webhook data]"),
            _ if name.starts_with("body.") || name.starts_with("webhook.") => {
                missing.push(name.to_owned());
            }
            _ => missing.push(name.to_owned()),
        }
        rest = &after[end + 2..];
    }
    rendered.push_str(rest);
    (rendered, missing)
}

async fn record_delivery(
    ctx: &Arc<ServerContext>,
    task_id: &str,
    received_at: &str,
    method: &str,
    query: &str,
    headers: &Map<String, Value>,
    body: &[u8],
    body_text: String,
    outcome: &str,
    signature_verified: bool,
    missing: Vec<String>,
    rendered_prompt: Option<String>,
    error: Option<&str>,
) -> Result<String, SqliteError> {
    let delivery_id = format!(
        "delivery:{}",
        uuid_v4().map_err(|error| SqliteError::InvalidColumn {
            column: "delivery_id".to_owned(),
            reason: error.to_string(),
        })?
    );
    let task_id = task_id.to_owned();
    let received_at = received_at.to_owned();
    let method = method.to_owned();
    let query = query.to_owned();
    let headers_json = serde_json::to_string(headers).unwrap_or_else(|_| "{}".to_owned());
    let truncated = body.len() > DELIVERY_BODY_LOG_LIMIT;
    let logged_body = if truncated {
        String::from_utf8_lossy(&body[..DELIVERY_BODY_LOG_LIMIT]).into_owned()
    } else {
        body_text
    };
    let body_len = i64::try_from(body.len()).unwrap_or(i64::MAX);
    let missing_json = serde_json::to_string(&missing).unwrap_or_else(|_| "[]".to_owned());
    let outcome = outcome.to_owned();
    let error = error.map(str::to_owned);
    let id = delivery_id.clone();
    ctx.pool
        .write(move |conn| {
            let transaction = conn.transaction()?;
            transaction.execute(
                "INSERT INTO scheduled_task_webhook_deliveries (
                    delivery_id,task_id,received_at,method,query,headers_json,body,body_bytes,
                    body_truncated,outcome,signature_verified,missing_fields_json,rendered_prompt,error
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                rusqlite::params![
                    id,
                    task_id,
                    received_at,
                    method,
                    query,
                    headers_json,
                    logged_body,
                    body_len,
                    i64::from(truncated),
                    outcome,
                    i64::from(signature_verified),
                    missing_json,
                    rendered_prompt,
                    error,
                ],
            )?;
            transaction.execute(
                "DELETE FROM scheduled_task_webhook_deliveries WHERE task_id = ?1 AND delivery_id NOT IN (
                    SELECT delivery_id FROM scheduled_task_webhook_deliveries
                    WHERE task_id = ?1 ORDER BY received_at DESC,rowid DESC LIMIT ?2
                 )",
                rusqlite::params![task_id, DELIVERY_RETENTION],
            )?;
            transaction.commit()?;
            Ok(delivery_id)
        })
        .await
}

async fn webhook(
    State(ctx): State<Arc<ServerContext>>,
    Path((hook_id, token)): Path<(String, String)>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    if hook_id.is_empty() || token.is_empty() || hook_id.contains('/') || token.contains('/') {
        return StatusCode::NOT_FOUND.into_response();
    }
    let limited = http_body_util::Limited::new(body, WEBHOOK_BODY_LIMIT + 1);
    let collected = match http_body_util::BodyExt::collect(limited).await {
        Ok(collected) => collected,
        Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
    };
    let bytes = collected.to_bytes();
    if bytes.len() > WEBHOOK_BODY_LIMIT {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let Ok(task_id) = url::form_urlencoded::parse(hook_id.as_bytes())
        .next()
        .map(|(name, _)| name.into_owned())
        .ok_or(())
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // urlencoded parse is for percent decoding the single component; '+' is literal in a path.
    let task_id = if hook_id.contains('%') {
        task_id
    } else {
        hook_id.clone()
    };
    let task_id_for_query = task_id.clone();
    let row = match ctx
        .pool
        .read(move |conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {TASK_COLUMNS} FROM scheduled_tasks WHERE task_id = ?1"
            ))?;
            let mut rows = statement.query_map([task_id_for_query], |row| {
                Ok((
                    row.get::<_, Option<String>>(21)?,
                    row.get::<_, Option<String>>(22)?,
                    row.get::<_, i64>(3)? != 0,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            Ok(rows.next().transpose()?)
        })
        .await
    {
        Ok(row) => row,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let Some((stored_token, secret, enabled, schedule_json, prompt)) = row else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(stored_token) = stored_token else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !constant_time_string_equals(&token, &stored_token) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(schedule) = serde_json::from_str::<Value>(&schedule_json) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if schedule.get("type").and_then(Value::as_str) != Some("webhook") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let body_text = String::from_utf8_lossy(&bytes).into_owned();
    let headers = redact_headers(&parts.headers);
    let query = parts.uri.query().unwrap_or("").to_owned();
    let method = parts.method.as_str().to_owned();
    let received_at = now_iso().unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".to_owned());
    let signature = schedule
        .get("signature")
        .filter(|value| !value.is_null())
        .cloned();
    let signature_verified = if let Some(signature) = signature.as_ref() {
        secret
            .as_deref()
            .is_some_and(|secret| verify_signature(signature, secret, &parts.headers, &bytes))
    } else {
        false
    };
    let outcome = if !enabled {
        "disabled"
    } else if signature.is_some() && !signature_verified {
        "rejected_signature"
    } else {
        "accepted"
    };
    let (rendered_prompt, missing) = if outcome == "accepted" {
        let (rendered, missing) = simple_render_prompt(&prompt, &body_text);
        (Some(rendered), missing)
    } else {
        (None, Vec::new())
    };
    let delivery_id = match record_delivery(
        &ctx,
        &task_id,
        &received_at,
        &method,
        &query,
        &headers,
        &bytes,
        body_text,
        outcome,
        signature_verified,
        missing,
        rendered_prompt,
        if outcome == "rejected_signature" {
            Some("The webhook signature is not valid.")
        } else {
            None
        },
    )
    .await
    {
        Ok(delivery_id) => delivery_id,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    match outcome {
        "accepted" => (
            StatusCode::ACCEPTED,
            Json(json!({ "deliveryId": delivery_id })),
        )
            .into_response(),
        "disabled" => (
            StatusCode::CONFLICT,
            Json(json!({ "error": "hook_disabled" })),
        )
            .into_response(),
        _ => (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid_signature" })),
        )
            .into_response(),
    }
}

fn subscribe(
    ctx: Arc<ServerContext>,
) -> impl futures_util::Stream<Item = Result<Value, RpcFailure>> + Send {
    let snapshot = futures_util::stream::once(async move {
        list_tasks(&ctx).await.map_err(|error| rpc_defect(&error))
    });
    snapshot.chain(futures_util::stream::pending())
}

pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let subscribe_ctx = Arc::clone(ctx);
    let upsert_ctx = Arc::clone(ctx);
    let delete_ctx = Arc::clone(ctx);
    let enabled_ctx = Arc::clone(ctx);
    let run_ctx = Arc::clone(ctx);
    let rotate_ctx = Arc::clone(ctx);
    let list_deliveries_ctx = Arc::clone(ctx);
    let get_delivery_ctx = Arc::clone(ctx);
    router
        .typed_stream(
            "scheduledTasks.subscribe",
            move |_context, _input: Value| subscribe(Arc::clone(&subscribe_ctx)),
        )
        .typed_unary("scheduledTasks.upsert", move |_context, input: Value| {
            let ctx = Arc::clone(&upsert_ctx);
            async move { upsert(ctx, input).await }
        })
        .typed_unary("scheduledTasks.delete", move |_context, input: Value| {
            let ctx = Arc::clone(&delete_ctx);
            async move { delete_task(ctx, input).await }
        })
        .typed_unary(
            "scheduledTasks.setEnabled",
            move |_context, input: Value| {
                let ctx = Arc::clone(&enabled_ctx);
                async move { set_enabled(ctx, input).await }
            },
        )
        .typed_unary("scheduledTasks.runNow", move |_context, input: Value| {
            let ctx = Arc::clone(&run_ctx);
            async move { run_now(ctx, input).await }
        })
        .typed_unary(
            "scheduledTasks.rotateWebhookToken",
            move |_context, input: Value| {
                let ctx = Arc::clone(&rotate_ctx);
                async move { rotate_webhook_token(ctx, input).await }
            },
        )
        .typed_unary(
            "scheduledTasks.listWebhookDeliveries",
            move |_context, input: Value| {
                let ctx = Arc::clone(&list_deliveries_ctx);
                async move { list_webhook_deliveries(ctx, input).await }
            },
        )
        .typed_unary(
            "scheduledTasks.getWebhookDelivery",
            move |_context, input: Value| {
                let ctx = Arc::clone(&get_delivery_ctx);
                async move { get_webhook_delivery(ctx, input).await }
            },
        )
}

pub fn routes(ctx: Arc<ServerContext>) -> Router {
    Router::new()
        .route(
            "/api/hooks/{hook_id}/{token}",
            get(webhook).post(webhook).put(webhook).patch(webhook),
        )
        .with_state(ctx)
}
