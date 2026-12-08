//! Wave 4B core MCP tools beyond the four read-only projections.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use t3_sqlite::pool::SqlitePool;

use crate::tools::ToolError;

const OPERATE_SCOPE: &str = "orchestration:operate";

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::InvalidRequest {
        message: message.into(),
    }
}

fn orchestration(message: impl Into<String>) -> ToolError {
    ToolError::Orchestration {
        message: message.into(),
    }
}

fn required<'a>(arguments: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid(format!("{key} is required.")))
}

fn optional<'a>(arguments: &'a Value, key: &str) -> Option<&'a str> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

fn require_operate(scopes: &[String], name: &str) -> Result<(), ToolError> {
    if scopes.iter().any(|scope| scope == OPERATE_SCOPE) {
        Ok(())
    } else {
        Err(ToolError::InsufficientScope {
            message: format!("The {OPERATE_SCOPE} scope is required to call {name}."),
        })
    }
}

fn uuid() -> Result<String, ToolError> {
    use std::fmt::Write as _;
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| orchestration(error.to_string()))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut hex = String::new();
    for byte in bytes {
        write!(hex, "{byte:02x}").map_err(|error| orchestration(error.to_string()))?;
    }
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

fn token() -> Result<String, ToolError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| orchestration(error.to_string()))?;
    Ok(hex::encode(bytes).replace('0', "x"))
}

fn iso_now() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
        });
    t3_contracts::DateTimeUtc::from_epoch_millis(ms).map_or_else(
        |_| "1970-01-01T00:00:00.000Z".to_owned(),
        t3_contracts::DateTimeUtc::to_iso_string,
    )
}

fn parse_ms(iso: &str) -> Option<i64> {
    t3_contracts::DateTimeUtc::parse(iso)
        .ok()
        .map(t3_contracts::DateTimeUtc::epoch_millis)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
        })
}

fn iso_from_ms(ms: i64) -> Option<String> {
    t3_contracts::DateTimeUtc::from_epoch_millis(ms)
        .ok()
        .map(t3_contracts::DateTimeUtc::to_iso_string)
}

#[allow(clippy::needless_pass_by_value)]
fn tool(
    name: &str,
    title: &str,
    description: &str,
    properties: Value,
    required: &[&str],
    read_only: bool,
    destructive: bool,
) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        },
        "annotations": {
            "readOnlyHint": read_only,
            "destructiveHint": destructive,
            "idempotentHint": read_only || !destructive
        }
    })
}

#[allow(clippy::needless_pass_by_value)]
fn thread_properties(extra: Value) -> Value {
    let mut properties = Map::new();
    properties.insert("environmentId".to_owned(), json!({"type":"string"}));
    properties.insert("threadId".to_owned(), json!({"type":"string"}));
    if let Some(extra) = extra.as_object() {
        for (key, value) in extra {
            properties.insert(key.clone(), value.clone());
        }
    }
    Value::Object(properties)
}

/// Descriptors of the Wave 4B tools. The four read-only tools stay in `tools.rs`.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn tool_descriptors() -> Vec<Value> {
    vec![
        tool(
            "t3_thread_launch",
            "Launch a T3 thread",
            "Launch a new thread in a project.",
            json!({
                "environmentId":{"type":"string"},"projectId":{"type":"string"},"prompt":{"type":"string"},"title":{"type":"string"},
                "model":{"type":"string"},"providerInstanceId":{"type":"string"},"runtimeMode":{"type":"string"},"interactionMode":{"type":"string"}
            }),
            &["projectId", "prompt"],
            false,
            false,
        ),
        tool(
            "t3_thread_send",
            "Send to a T3 thread",
            "Send a message to a thread.",
            thread_properties(json!({
                "text":{"type":"string"},"attachments":{"type":"array","items":{"type":"object"}}
            })),
            &["threadId", "text"],
            false,
            false,
        ),
        tool(
            "t3_thread_interrupt",
            "Interrupt a T3 thread",
            "Interrupt the active turn of a thread.",
            thread_properties(json!({})),
            &["threadId"],
            false,
            true,
        ),
        tool(
            "t3_thread_organize",
            "Organize a T3 thread",
            "Settle or archive state for a thread.",
            thread_properties(json!({
                "archived":{"type":"boolean"},"settled":{"type":"boolean"}
            })),
            &["threadId"],
            false,
            false,
        ),
        tool(
            "create_threads",
            "Create threads",
            "Create several threads in one batch.",
            json!({
                "environmentId":{"type":"string"},"threads":{"type":"array","minItems":1,"maxItems":20,"items":{"type":"object"}}
            }),
            &["threads"],
            false,
            false,
        ),
        tool(
            "delegate_task",
            "Delegate a task",
            "Start a delegated child task.",
            json!({
                "environmentId":{"type":"string"},"task":{"type":"string"},"target":{"type":"object"},"mode":{"type":"string"},"clientRequestId":{"type":"string"},"isolation":{"type":"string"}
            }),
            &["task", "target", "clientRequestId"],
            false,
            false,
        ),
        tool(
            "task_status",
            "Get delegated task status",
            "Read the state of a delegated task.",
            json!({
                "environmentId":{"type":"string"},"taskId":{"type":"string"}
            }),
            &["taskId"],
            true,
            false,
        ),
        tool(
            "task_cancel",
            "Cancel a delegated task",
            "Cancel a delegated task.",
            json!({
                "environmentId":{"type":"string"},"taskId":{"type":"string"}
            }),
            &["taskId"],
            false,
            true,
        ),
        tool(
            "list_scheduled_tasks",
            "List scheduled tasks",
            "List scheduled tasks. Omit `projectId` for every project.",
            json!({
                "environmentId":{"type":"string"},"projectId":{"type":"string"},"scheduledTaskId":{"type":"string"}
            }),
            &[],
            true,
            false,
        ),
        tool(
            "schedule_task",
            "Schedule a task",
            "Create scheduled work, or update one when `scheduledTaskId` is given.",
            json!({
                "environmentId":{"type":"string"},"projectId":{"type":"string"},"scheduledTaskId":{"type":"string"},"prompt":{"type":"string"},
                "schedule":{"type":"object"},"title":{"type":"string"},"enabled":{"type":"boolean"},"bindToCurrentThread":{"type":"boolean"},
                "freshSession":{"type":"boolean"},"clientRequestId":{"type":"string"}
            }),
            &[],
            false,
            true,
        ),
        tool(
            "delete_scheduled_task",
            "Delete a scheduled task",
            "Delete one scheduled task by `scheduledTaskId`.",
            json!({
                "environmentId":{"type":"string"},"scheduledTaskId":{"type":"string"}
            }),
            &["scheduledTaskId"],
            false,
            true,
        ),
        tool(
            "link_pull_request",
            "Link pull request to thread",
            "Link a PR to this thread. T3 shows its status.",
            thread_properties(json!({
                "url":{"type":"string"},"host":{"type":"string"},"repository":{"type":"string"},"number":{"type":"integer","minimum":1}
            })),
            &["threadId"],
            false,
            false,
        ),
        tool(
            "link_pull_requests",
            "Link pull requests to thread",
            "Link several PRs to a thread.",
            thread_properties(json!({
                "urls":{"type":"array","minItems":1,"items":{"type":"string"}}
            })),
            &["threadId", "urls"],
            false,
            false,
        ),
        tool(
            "list_thread_pull_requests",
            "List thread pull requests",
            "List a thread's PRs, with last known state and stack order.",
            thread_properties(json!({
                "states":{"type":"array","items":{"type":"string"}},"cursor":{"type":"string"}
            })),
            &["threadId"],
            true,
            false,
        ),
        tool(
            "link_issue",
            "Link issue to thread",
            "Link an issue to a thread.",
            thread_properties(json!({
                "url":{"type":"string"},"key":{"type":"string"},"projectId":{"type":"string"}
            })),
            &["threadId"],
            false,
            false,
        ),
        tool(
            "list_thread_issues",
            "List thread issues",
            "List the issues linked to a thread.",
            thread_properties(json!({})),
            &["threadId"],
            true,
            false,
        ),
    ]
}

fn parse_pr_url(url: &str) -> Option<(String, String, i64, String)> {
    let parsed = url::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let segments = parsed
        .path_segments()?
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if segments.len() != 4 || segments[2] != "pull" {
        return None;
    }
    let number = segments[3]
        .parse::<i64>()
        .ok()
        .filter(|number| *number > 0)?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let repository = format!("{}/{}", segments[0], segments[1]);
    Some((host, repository, number, url.to_owned()))
}

fn thread_exists(conn: &rusqlite::Connection, thread_id: &str) -> Result<bool, rusqlite::Error> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM orchestration_v2_projection_threads WHERE thread_id = ?1 AND deleted_at IS NULL)",
        [thread_id],
        |row| row.get::<_, i64>(0),
    ).map(|exists| exists != 0)
}

async fn require_thread(pool: &SqlitePool, thread_id: &str) -> Result<(), ToolError> {
    let thread_id = thread_id.to_owned();
    let exists = pool
        .read(move |conn| Ok(thread_exists(conn, &thread_id)?))
        .await
        .map_err(ToolError::from)?;
    if exists {
        Ok(())
    } else {
        Err(ToolError::ThreadNotFound {
            message: "Thread was not found.".to_owned(),
        })
    }
}

fn parse_json(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}

fn scheduled_task_output(row: &rusqlite::Row<'_>) -> Result<Value, rusqlite::Error> {
    let schedule = parse_json(&row.get::<_, String>(4)?);
    let thread_mode: Option<String> = row.get(7)?;
    let token: Option<String> = row.get(16)?;
    let secret: Option<String> = row.get(17)?;
    let mut task = Map::new();
    task.insert(
        "scheduledTaskId".to_owned(),
        Value::String(row.get::<_, String>(0)?),
    );
    task.insert("title".to_owned(), Value::String(row.get::<_, String>(1)?));
    task.insert("prompt".to_owned(), Value::String(row.get::<_, String>(2)?));
    task.insert(
        "enabled".to_owned(),
        Value::Bool(row.get::<_, i64>(3)? != 0),
    );
    task.insert(
        "projectId".to_owned(),
        Value::String(row.get::<_, String>(5)?),
    );
    task.insert(
        "boundThreadId".to_owned(),
        row.get::<_, Option<String>>(6)?
            .map_or(Value::Null, Value::String),
    );
    task.insert(
        "freshSession".to_owned(),
        Value::Bool(thread_mode.as_deref() == Some("reuse_thread_fresh_session")),
    );
    task.insert("schedule".to_owned(), schedule);
    task.insert(
        "nextRunAt".to_owned(),
        row.get::<_, Option<String>>(8)?
            .map_or(Value::Null, Value::String),
    );
    task.insert(
        "lastRunStatus".to_owned(),
        Value::String(row.get::<_, String>(9)?),
    );
    if token.is_some() {
        task.insert(
            "webhookSignature".to_owned(),
            Value::String(if secret.is_some() { "set" } else { "none" }.to_owned()),
        );
    }
    Ok(Value::Object(task))
}

const TASK_COLUMNS: &str = "task_id,title,prompt,enabled,schedule_json,project_id,thread_id,thread_mode,next_run_at,last_run_status,created_at,updated_at,workspace_strategy_json,model_selection_json,runtime_mode,interaction_mode,webhook_token,webhook_secret,run_count";

async fn list_scheduled(pool: &SqlitePool, arguments: &Value) -> Result<Value, ToolError> {
    let project_id = optional(arguments, "projectId").map(str::to_owned);
    let task_id = optional(arguments, "scheduledTaskId").map(str::to_owned);
    let tasks = pool
        .read(move |conn| {
            let base = format!("SELECT {TASK_COLUMNS} FROM scheduled_tasks");
            let order = " ORDER BY created_at DESC,task_id ASC";
            if let Some(task_id) = task_id {
                let mut statement = conn.prepare(&format!("{base} WHERE task_id = ?1{order}"))?;
                Ok(statement
                    .query_map([task_id], scheduled_task_output)?
                    .collect::<Result<Vec<_>, _>>()?)
            } else if let Some(project_id) = project_id {
                let mut statement =
                    conn.prepare(&format!("{base} WHERE project_id = ?1{order}"))?;
                Ok(statement
                    .query_map([project_id], scheduled_task_output)?
                    .collect::<Result<Vec<_>, _>>()?)
            } else {
                let mut statement = conn.prepare(&format!("{base}{order}"))?;
                Ok(statement
                    .query_map([], scheduled_task_output)?
                    .collect::<Result<Vec<_>, _>>()?)
            }
        })
        .await
        .map_err(ToolError::from)?;
    Ok(json!({ "tasks": tasks }))
}

fn validate_schedule(schedule: &Value) -> Result<(), ToolError> {
    let Some(kind) = schedule.get("type").and_then(Value::as_str) else {
        return Err(invalid("schedule.type is required."));
    };
    match kind {
        "interval"
            if schedule
                .get("everyMs")
                .and_then(Value::as_i64)
                .is_some_and(|ms| (15_000..=86_400_000).contains(&ms)) =>
        {
            Ok(())
        }
        "once"
            if schedule
                .get("runAt")
                .and_then(Value::as_str)
                .and_then(parse_ms)
                .is_some_and(|ms| ms > now_ms()) =>
        {
            Ok(())
        }
        "fixed_time"
            if schedule
                .get("hour")
                .and_then(Value::as_i64)
                .is_some_and(|hour| (0..24).contains(&hour))
                && schedule
                    .get("minute")
                    .and_then(Value::as_i64)
                    .is_some_and(|minute| (0..60).contains(&minute))
                && schedule
                    .get("weekdays")
                    .and_then(Value::as_array)
                    .is_some_and(|days| !days.is_empty()) =>
        {
            Ok(())
        }
        "webhook" => Ok(()),
        _ => Err(invalid(
            "schedule is not a valid interval, fixed_time, once, or webhook schedule.",
        )),
    }
}

fn next_run(schedule: &Value, enabled: bool) -> Option<String> {
    if !enabled {
        return None;
    }
    match schedule.get("type").and_then(Value::as_str)? {
        "interval" => iso_from_ms(now_ms() + schedule.get("everyMs")?.as_i64()?),
        "once" => schedule.get("runAt")?.as_str().map(str::to_owned),
        _ => None,
    }
}

#[allow(clippy::too_many_lines)]
async fn schedule_task(
    pool: &SqlitePool,
    arguments: &Value,
    scopes: &[String],
) -> Result<Value, ToolError> {
    require_operate(scopes, "schedule_task")?;
    let task_id = optional(arguments, "scheduledTaskId").map(str::to_owned);
    let now = iso_now();
    if let Some(task_id) = task_id {
        let id = task_id.clone();
        let patch = arguments.clone();
        let write_result = pool
            .write(move |conn| {
                let mut assignments = Vec::new();
                let mut values: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();
                if let Some(prompt) = patch.get("prompt").and_then(Value::as_str) {
                    assignments.push("prompt = ?");
                    values.push(Box::new(prompt.to_owned()));
                }
                if let Some(title) = patch.get("title").and_then(Value::as_str) {
                    assignments.push("title = ?");
                    values.push(Box::new(title.to_owned()));
                }
                if let Some(enabled) = patch.get("enabled").and_then(Value::as_bool) {
                    assignments.push("enabled = ?");
                    values.push(Box::new(i64::from(enabled)));
                }
                if let Some(schedule) = patch.get("schedule") {
                    validate_schedule(schedule).map_err(|error| {
                        rusqlite::Error::ToSqlConversionFailure(Box::new(error))
                    })?;
                    assignments.push("schedule_json = ?");
                    values.push(Box::new(
                        serde_json::to_string(schedule).unwrap_or_else(|_| "null".to_owned()),
                    ));
                }
                assignments.push("updated_at = ?");
                values.push(Box::new(iso_now()));
                if assignments.len() == 1 {
                    return Ok(0_usize);
                }
                values.push(Box::new(id.clone()));
                let sql = format!(
                    "UPDATE scheduled_tasks SET {} WHERE task_id = ?",
                    assignments.join(",")
                );
                let params = rusqlite::params_from_iter(values.iter().map(AsRef::as_ref));
                Ok(conn.execute(&sql, params)?)
            })
            .await;
        let update_count = match write_result {
            Ok(count) => count,
            Err(error) => return Err(ToolError::from(error)),
        };
        if update_count == 0 {
            return Err(ToolError::InvalidRequest {
                message: format!("Scheduled task {task_id} was not found."),
            });
        }
        let output = pool
            .read(move |conn| {
                let mut statement = conn.prepare(&format!(
                    "SELECT {TASK_COLUMNS} FROM scheduled_tasks WHERE task_id = ?1"
                ))?;
                Ok(statement.query_row([task_id], scheduled_task_output)?)
            })
            .await
            .map_err(ToolError::from)?;
        return Ok(output);
    }

    let prompt = required(arguments, "prompt")?.to_owned();
    let project_id = required(arguments, "projectId")?.to_owned();
    let schedule = arguments
        .get("schedule")
        .cloned()
        .ok_or_else(|| invalid("schedule is required."))?;
    validate_schedule(&schedule)?;
    let title = optional(arguments, "title")
        .map_or_else(|| prompt.chars().take(80).collect(), str::to_owned);
    let enabled = arguments
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let fresh = arguments
        .get("freshSession")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let bound = arguments
        .get("bindToCurrentThread")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let thread_mode = if bound && fresh {
        "reuse_thread_fresh_session"
    } else if bound {
        "existing_thread"
    } else {
        "new_thread"
    };
    let id = format!("scheduled-task:{}", uuid()?);
    let webhook = schedule.get("type").and_then(Value::as_str) == Some("webhook");
    let webhook_token = if webhook { Some(token()?) } else { None };
    let next = next_run(&schedule, enabled);
    let schedule_json =
        serde_json::to_string(&schedule).map_err(|error| invalid(error.to_string()))?;
    let id_insert = id.clone();
    pool.write(move |conn| {
        Ok(conn.execute(
            "INSERT INTO scheduled_tasks (task_id,title,prompt,enabled,schedule_json,project_id,thread_id,thread_mode,workspace_strategy_json,model_selection_json,runtime_mode,interaction_mode,created_by,creation_source,created_at,updated_at,next_run_at,last_run_at,last_run_status,last_run_error,run_count,webhook_token,webhook_secret)
             VALUES (?1,?2,?3,?4,?5,?6,NULL,?7,?8,?9,'full-access','default','agent','mcp',?10,?10,?11,NULL,'never',NULL,0,?12,NULL)",
            rusqlite::params![
                id_insert,
                title,
                prompt,
                i64::from(enabled),
                schedule_json,
                project_id,
                thread_mode,
                json!({"type":"project"}).to_string(),
                json!({}).to_string(),
                now,
                next,
                webhook_token,
            ],
        )?)
    })
    .await
    .map_err(ToolError::from)?;
    let output = pool
        .read({
            let id = id.clone();
            move |conn| {
                let mut statement = conn.prepare(&format!(
                    "SELECT {TASK_COLUMNS} FROM scheduled_tasks WHERE task_id = ?1"
                ))?;
                Ok(statement.query_row([id], scheduled_task_output)?)
            }
        })
        .await
        .map_err(ToolError::from)?;
    Ok(output)
}

async fn delete_scheduled(
    pool: &SqlitePool,
    arguments: &Value,
    scopes: &[String],
) -> Result<Value, ToolError> {
    require_operate(scopes, "delete_scheduled_task")?;
    let id = required(arguments, "scheduledTaskId")?.to_owned();
    let id_db = id.clone();
    let deleted = pool
        .write(move |conn| {
            let transaction = conn.transaction()?;
            transaction.execute(
                "DELETE FROM scheduled_task_webhook_deliveries WHERE task_id = ?1",
                [&id_db],
            )?;
            let count =
                transaction.execute("DELETE FROM scheduled_tasks WHERE task_id = ?1", [&id_db])?;
            transaction.commit()?;
            Ok(count)
        })
        .await
        .map_err(ToolError::from)?;
    Ok(json!({ "scheduledTaskId": id, "deleted": deleted > 0 }))
}

async fn link_pr(
    pool: &SqlitePool,
    arguments: &Value,
    scopes: &[String],
) -> Result<Value, ToolError> {
    require_operate(scopes, "link_pull_request")?;
    let thread_id = required(arguments, "threadId")?.to_owned();
    require_thread(pool, &thread_id).await?;
    let url = required(arguments, "url")?;
    let Some((host, repository, number, url)) = parse_pr_url(url) else {
        return Err(invalid("url is not a pull request URL."));
    };
    let now = iso_now();
    let inserted = pool
        .write({
            let thread_id = thread_id.clone();
            let host = host.clone();
            let repository = repository.clone();
            let url = url.clone();
            move |conn| {
                Ok(conn.execute(
                    "INSERT OR IGNORE INTO projection_thread_pull_requests (thread_id,host,repository,number,url,source,linked_at,snapshot_json,stack_json)
                     VALUES (?1,?2,?3,?4,?5,'agent',?6,NULL,NULL)",
                    rusqlite::params![thread_id, host, repository, number, url, now],
                )?)
            }
        })
        .await
        .map_err(ToolError::from)?;
    Ok(json!({
        "host": host,
        "repository": repository,
        "number": number,
        "url": url,
        "alreadyLinked": inserted == 0,
    }))
}

async fn link_prs(
    pool: &SqlitePool,
    arguments: &Value,
    scopes: &[String],
) -> Result<Value, ToolError> {
    require_operate(scopes, "link_pull_requests")?;
    let thread_id = required(arguments, "threadId")?.to_owned();
    require_thread(pool, &thread_id).await?;
    let urls = arguments
        .get("urls")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("urls is required."))?;
    let mut invalid_urls = Vec::new();
    let mut linked_groups: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    let mut already_groups: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    let mut linked_count = 0_i64;
    for value in urls {
        let Some(url) = value.as_str() else {
            invalid_urls.push(value.to_string());
            continue;
        };
        let Some((host, repository, number, canonical_url)) = parse_pr_url(url) else {
            invalid_urls.push(url.to_owned());
            continue;
        };
        let now = iso_now();
        let inserted = pool
            .write({
                let thread_id = thread_id.clone();
                let host = host.clone();
                let repository = repository.clone();
                let canonical_url = canonical_url.clone();
                move |conn| {
                    Ok(conn.execute(
                        "INSERT OR IGNORE INTO projection_thread_pull_requests (thread_id,host,repository,number,url,source,linked_at,snapshot_json,stack_json)
                         VALUES (?1,?2,?3,?4,?5,'agent',?6,NULL,NULL)",
                        rusqlite::params![thread_id, host, repository, number, canonical_url, now],
                    )?)
                }
            })
            .await
            .map_err(ToolError::from)?;
        let group_key = format!("{host}/{repository}");
        let groups = if inserted == 0 {
            &mut already_groups
        } else {
            &mut linked_groups
        };
        groups.entry(group_key).or_default().push(number);
        linked_count += 1;
    }
    let groups = |groups: BTreeMap<String, Vec<i64>>| {
        groups.into_iter().map(|(key, numbers)| {
            let mut split = key.splitn(2, '/');
            json!({"host":split.next().unwrap_or_default(),"repository":split.next().unwrap_or_default(),"numbers":numbers})
        }).collect::<Vec<_>>()
    };
    let mut result = json!({
        "linked": groups(linked_groups),
        "alreadyLinked": groups(already_groups),
        "linkedCount": linked_count,
    });
    if !invalid_urls.is_empty() {
        result["invalidUrls"] = json!(invalid_urls);
    }
    Ok(result)
}

async fn list_prs(pool: &SqlitePool, arguments: &Value) -> Result<Value, ToolError> {
    let thread_id = required(arguments, "threadId")?.to_owned();
    require_thread(pool, &thread_id).await?;
    let rows = pool
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT host,repository,number,url,source,linked_at,snapshot_json FROM projection_thread_pull_requests
                 WHERE thread_id = ?1 AND source != 'stack-dismissed' ORDER BY linked_at,host,repository,number LIMIT 50",
            )?;
            let rows = statement.query_map([thread_id], |row| {
                let snapshot = parse_json(&row.get::<_, Option<String>>(6)?.unwrap_or_else(|| "null".to_owned()));
                Ok(json!({
                    "host": row.get::<_, String>(0)?,
                    "repository": row.get::<_, String>(1)?,
                    "number": row.get::<_, i64>(2)?,
                    "url": row.get::<_, String>(3)?,
                    "source": row.get::<_, String>(4)?,
                    "watching": false,
                    "state": snapshot.get("state").cloned().unwrap_or(Value::Null),
                    "title": snapshot.get("title").cloned().unwrap_or(Value::Null),
                    "headBranch": snapshot.get("headBranch").cloned().unwrap_or(Value::Null),
                    "baseBranch": snapshot.get("baseBranch").cloned().unwrap_or(Value::Null),
                    "isDraft": snapshot.get("isDraft").cloned().unwrap_or(Value::Null),
                    "stack": Value::Null,
                }))
            })?.collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
        .map_err(ToolError::from)?;
    Ok(json!({ "pullRequests": rows, "chains": [], "nextCursor": Value::Null }))
}

fn parse_issue_url(
    url: &str,
    fallback_project: Option<&str>,
) -> Option<(String, String, String, String, String)> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let segments = parsed
        .path_segments()?
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if segments.len() == 4 && segments[2] == "issues" && segments[3].parse::<i64>().is_ok() {
        let scope = format!("{}/{}", segments[0], segments[1]);
        let project_id = fallback_project.unwrap_or("project:unknown").to_owned();
        return Some((
            project_id,
            "github".to_owned(),
            host,
            scope,
            segments[3].clone(),
        ));
    }
    None
}

async fn load_thread_payload(
    pool: &SqlitePool,
    thread_id: &str,
) -> Result<(String, Value), ToolError> {
    let thread_id = thread_id.to_owned();
    pool.read(move |conn| {
        Ok(conn.query_row(
            "SELECT project_id,payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1 AND deleted_at IS NULL",
            [thread_id],
            |row| Ok((row.get::<_, String>(0)?, parse_json(&row.get::<_, String>(1)?))),
        )?)
    })
    .await
    .map_err(ToolError::from)
}

async fn link_issue(
    pool: &SqlitePool,
    arguments: &Value,
    scopes: &[String],
) -> Result<Value, ToolError> {
    require_operate(scopes, "link_issue")?;
    let thread_id = required(arguments, "threadId")?.to_owned();
    let url = required(arguments, "url")?.to_owned();
    let (thread_project, mut payload) =
        load_thread_payload(pool, &thread_id)
            .await
            .map_err(|_| ToolError::ThreadNotFound {
                message: format!("Thread {thread_id} was not found."),
            })?;
    let fallback_project = optional(arguments, "projectId").unwrap_or(&thread_project);
    let Some((project_id, tracker, host, scope, key)) =
        parse_issue_url(&url, Some(fallback_project))
    else {
        return Err(invalid("url is not a supported issue URL."));
    };
    let now = iso_now();
    let issue = json!({
        "projectId": project_id,
        "tracker": tracker,
        "host": host,
        "scope": scope,
        "key": key,
        "url": url,
        "source": "agent",
        "linkedAt": now,
        "displayKey": format!("#{key}"),
        "title": format!("Issue #{key}"),
    });
    let issues = payload
        .get("issues")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let already = issues.iter().any(|existing| {
        existing.get("host").and_then(Value::as_str) == Some(host.as_str())
            && existing.get("scope").and_then(Value::as_str) == Some(scope.as_str())
            && existing.get("key").and_then(Value::as_str) == Some(key.as_str())
    });
    if !already {
        let mut issues = issues;
        issues.push(issue);
        payload["issues"] = Value::Array(issues);
        let payload_json =
            serde_json::to_string(&payload).map_err(|error| orchestration(error.to_string()))?;
        pool.write(move |conn| {
            Ok(conn.execute(
                "UPDATE orchestration_v2_projection_threads SET payload_json = ?1,updated_at = ?2 WHERE thread_id = ?3",
                rusqlite::params![payload_json, iso_now(), thread_id],
            )?)
        })
        .await
        .map_err(ToolError::from)?;
    }
    Ok(json!({
        "projectId": project_id,
        "tracker": tracker,
        "host": host,
        "scope": scope,
        "key": key,
        "url": url,
        "alreadyLinked": already,
    }))
}

async fn list_issues(pool: &SqlitePool, arguments: &Value) -> Result<Value, ToolError> {
    let thread_id = required(arguments, "threadId")?.to_owned();
    let (_, payload) =
        load_thread_payload(pool, &thread_id)
            .await
            .map_err(|_| ToolError::ThreadNotFound {
                message: format!("Thread {thread_id} was not found."),
            })?;
    let issues = payload
        .get("issues")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|issue| {
            json!({
                "projectId": issue.get("projectId").cloned().unwrap_or(Value::Null),
                "tracker": issue.get("tracker").cloned().unwrap_or(Value::Null),
                "host": issue.get("host").cloned().unwrap_or(Value::Null),
                "scope": issue.get("scope").cloned().unwrap_or(Value::Null),
                "key": issue.get("key").cloned().unwrap_or(Value::Null),
                "url": issue.get("url").cloned().unwrap_or(Value::Null),
                "source": issue.get("source").cloned().unwrap_or(Value::Null),
                "displayKey": issue.get("displayKey").cloned().unwrap_or(Value::Null),
                "title": issue.get("title").cloned().unwrap_or(Value::Null),
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({ "issues": issues }))
}

fn unavailable(feature: &str) -> ToolError {
    ToolError::Orchestration {
        message: format!(
            "{feature} needs the live orchestration engine, which this Rust migration does not expose to MCP yet."
        ),
    }
}

/// Calls one Wave 4B tool. `Ok(None)` means the name belongs to the base read-only module.
///
/// # Errors
/// Bad input, a missing scope or thread, an unavailable orchestration action, or a database failure.
pub async fn call_tool(
    pool: &SqlitePool,
    name: &str,
    arguments: &Value,
    scopes: &[String],
) -> Result<Option<Value>, ToolError> {
    let result = match name {
        "list_scheduled_tasks" => list_scheduled(pool, arguments).await?,
        "schedule_task" => schedule_task(pool, arguments, scopes).await?,
        "delete_scheduled_task" => delete_scheduled(pool, arguments, scopes).await?,
        "link_pull_request" => link_pr(pool, arguments, scopes).await?,
        "link_pull_requests" => link_prs(pool, arguments, scopes).await?,
        "list_thread_pull_requests" => list_prs(pool, arguments).await?,
        "link_issue" => link_issue(pool, arguments, scopes).await?,
        "list_thread_issues" => list_issues(pool, arguments).await?,
        "t3_thread_launch"
        | "t3_thread_send"
        | "t3_thread_interrupt"
        | "t3_thread_organize"
        | "create_threads"
        | "delegate_task"
        | "task_cancel" => {
            require_operate(scopes, name)?;
            return Err(unavailable(name));
        }
        "task_status" => return Err(unavailable(name)),
        _ => return Ok(None),
    };
    Ok(Some(result))
}
