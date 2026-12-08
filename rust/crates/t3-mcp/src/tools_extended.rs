//! Wave 4B core MCP tools beyond the four read-only projections.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use t3_sqlite::pool::SqlitePool;

use crate::tools::ToolError;
use crate::{McpOrchestrator, schedule as task_schedule};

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

/// The tools this module serves live; `tools.rs` routes them here before the platform fallbacks.
/// Their `tools/list` descriptors are the TS goldens the platform module lists.
pub const LIVE_TOOLS: [&str; 16] = [
    "t3_thread_launch",
    "t3_thread_send",
    "t3_thread_interrupt",
    "t3_thread_organize",
    "create_threads",
    "list_scheduled_tasks",
    "schedule_task",
    "delete_scheduled_task",
    "link_pull_request",
    "link_pull_requests",
    "list_thread_pull_requests",
    "link_issue",
    "list_thread_issues",
    "unlink_pull_request",
    "unlink_pull_requests",
    "unlink_issue",
];

fn valid_remote_reference_url(parsed: &url::Url) -> bool {
    matches!(parsed.scheme(), "http" | "https")
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.host_str().is_some_and(|host| !host.is_empty())
}

fn positive_id(segment: &str) -> Option<i64> {
    if segment.is_empty() || !segment.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    segment.parse::<i64>().ok().filter(|number| *number > 0)
}

fn parse_pr_url(url: &str) -> Option<(String, String, i64, String)> {
    let parsed = url::Url::parse(url).ok()?;
    if !valid_remote_reference_url(&parsed) {
        return None;
    }
    let segments = parsed
        .path_segments()?
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if segments.len() != 4
        || segments[0].is_empty()
        || segments[1].is_empty()
        || segments[2] != "pull"
    {
        return None;
    }
    let number = positive_id(&segments[3])?;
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
        Value::Bool(matches!(
            thread_mode.as_deref(),
            Some("reuse_thread_fresh_session" | "fresh_session")
        )),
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
    task_schedule::validate_schedule(schedule).map_err(invalid)
}

fn next_run(schedule: &Value, enabled: bool) -> Option<String> {
    if !enabled {
        return None;
    }
    match schedule.get("type").and_then(Value::as_str)? {
        "interval" => iso_from_ms(now_ms() + schedule.get("everyMs")?.as_i64()?),
        "fixed_time" => schedule
            .as_object()
            .and_then(|schedule| task_schedule::next_fixed_time_ms(schedule, now_ms()))
            .and_then(iso_from_ms),
        "once" => schedule.get("runAt")?.as_str().map(str::to_owned),
        _ => None,
    }
}

#[allow(clippy::too_many_lines)]
async fn schedule_task(
    pool: &SqlitePool,
    arguments: &Value,
    scopes: &[String],
    mode_limit: Option<(&str, &str)>,
) -> Result<Value, ToolError> {
    require_operate(scopes, "schedule_task")?;
    let task_id = optional(arguments, "scheduledTaskId").map(str::to_owned);
    let now = iso_now();
    if let Some(task_id) = task_id {
        let existing = pool
            .read({
                let id = task_id.clone();
                move |conn| {
                    Ok(conn
                        .query_row(
                            "SELECT webhook_secret IS NOT NULL,webhook_token IS NOT NULL,schedule_json,enabled FROM scheduled_tasks WHERE task_id = ?1",
                            [id],
                            |row| {
                                Ok((
                                    row.get::<_, i64>(0)? != 0,
                                    row.get::<_, i64>(1)? != 0,
                                    row.get::<_, String>(2)?,
                                    row.get::<_, i64>(3)? != 0,
                                ))
                            },
                        )
                        .ok())
                }
            })
            .await
            .map_err(ToolError::from)?;
        let Some((has_secret, has_token, existing_schedule_json, existing_enabled)) = existing
        else {
            return Err(ToolError::InvalidRequest {
                message: format!("Scheduled task {task_id} was not found."),
            });
        };
        let mut updates: Vec<(&'static str, Box<dyn rusqlite::types::ToSql + Send>)> = Vec::new();
        if let Some(prompt) = arguments.get("prompt").and_then(Value::as_str) {
            updates.push(("prompt = ?", Box::new(prompt.to_owned())));
        }
        if let Some(title) = arguments.get("title").and_then(Value::as_str) {
            updates.push(("title = ?", Box::new(title.to_owned())));
        }
        if let Some(enabled) = arguments.get("enabled").and_then(Value::as_bool) {
            updates.push(("enabled = ?", Box::new(i64::from(enabled))));
        }
        if let Some(schedule) = arguments.get("schedule") {
            validate_schedule(schedule)?;
            let action =
                task_schedule::secret_persistence(schedule, has_secret).map_err(invalid)?;
            let sanitized = task_schedule::sanitized_schedule(schedule);
            updates.push((
                "schedule_json = ?",
                Box::new(
                    serde_json::to_string(&sanitized)
                        .map_err(|error| invalid(error.to_string()))?,
                ),
            ));
            match action {
                task_schedule::SecretPersistence::Store(secret) => {
                    updates.push(("webhook_secret = ?", Box::new(Some(secret))));
                }
                task_schedule::SecretPersistence::Clear => {
                    updates.push(("webhook_secret = ?", Box::new(None::<String>)));
                }
                task_schedule::SecretPersistence::Preserve => {}
            }
            let webhook = schedule.get("type").and_then(Value::as_str) == Some("webhook");
            if webhook && !has_token {
                updates.push(("webhook_token = ?", Box::new(Some(token()?))));
            } else if !webhook {
                updates.push(("webhook_token = ?", Box::new(None::<String>)));
            }
        }
        let effective_schedule = arguments.get("schedule").cloned().unwrap_or_else(|| {
            serde_json::from_str(&existing_schedule_json).unwrap_or(Value::Null)
        });
        let effective_enabled = arguments
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(existing_enabled);
        updates.push((
            "next_run_at = ?",
            Box::new(next_run(&effective_schedule, effective_enabled)),
        ));
        let (runtime_mode, interaction_mode) = mode_limit.unwrap_or(("full-access", "default"));
        updates.push(("runtime_mode = ?", Box::new(runtime_mode.to_owned())));
        updates.push((
            "interaction_mode = ?",
            Box::new(interaction_mode.to_owned()),
        ));
        updates.push(("updated_at = ?", Box::new(iso_now())));
        let sql = format!(
            "UPDATE scheduled_tasks SET {} WHERE task_id = ?",
            updates
                .iter()
                .map(|(assignment, _)| *assignment)
                .collect::<Vec<_>>()
                .join(",")
        );
        let mut values = updates
            .into_iter()
            .map(|(_, value)| value)
            .collect::<Vec<_>>();
        values.push(Box::new(task_id.clone()));
        let update_count = pool
            .write(move |conn| {
                let params = rusqlite::params_from_iter(
                    values
                        .iter()
                        .map(|value| value.as_ref() as &dyn rusqlite::types::ToSql),
                );
                Ok(conn.execute(&sql, params)?)
            })
            .await
            .map_err(ToolError::from)?;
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
        "fresh_session"
    } else if bound {
        "continue"
    } else {
        "new_thread"
    };
    let id = format!("scheduled-task:{}", uuid()?);
    let webhook = schedule.get("type").and_then(Value::as_str) == Some("webhook");
    let webhook_token = if webhook { Some(token()?) } else { None };
    let secret_action = task_schedule::secret_persistence(&schedule, false).map_err(invalid)?;
    let webhook_secret = match secret_action {
        task_schedule::SecretPersistence::Store(secret) => Some(secret),
        task_schedule::SecretPersistence::Clear | task_schedule::SecretPersistence::Preserve => {
            None
        }
    };
    let sanitized = task_schedule::sanitized_schedule(&schedule);
    let next = next_run(&schedule, enabled);
    let schedule_json =
        serde_json::to_string(&sanitized).map_err(|error| invalid(error.to_string()))?;
    let (runtime_mode, interaction_mode) = mode_limit.unwrap_or(("full-access", "default"));
    let runtime_mode = runtime_mode.to_owned();
    let interaction_mode = interaction_mode.to_owned();
    let id_insert = id.clone();
    pool.write(move |conn| {
        Ok(conn.execute(
            "INSERT INTO scheduled_tasks (task_id,title,prompt,enabled,schedule_json,project_id,thread_id,thread_mode,workspace_strategy_json,model_selection_json,runtime_mode,interaction_mode,created_by,creation_source,created_at,updated_at,next_run_at,last_run_at,last_run_status,last_run_error,run_count,webhook_token,webhook_secret)
             VALUES (?1,?2,?3,?4,?5,?6,NULL,?7,?8,?9,?13,?14,'agent','mcp',?10,?10,?11,NULL,'never',NULL,0,?12,?15)",
            rusqlite::params![
                id_insert,
                title,
                prompt,
                i64::from(enabled),
                schedule_json,
                project_id,
                thread_mode,
                json!({"type":"root"}).to_string(),
                json!({"instanceId":"devReplay","model":"default"}).to_string(),
                now,
                next,
                webhook_token,
                runtime_mode,
                interaction_mode,
                webhook_secret,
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
    let mut parsed = Vec::new();
    for value in urls {
        let Some(url) = value.as_str() else {
            invalid_urls.push(value.to_string());
            continue;
        };
        if let Some(reference) = parse_pr_url(url) {
            parsed.push(reference);
        } else {
            invalid_urls.push(url.to_owned());
        }
    }
    let now = iso_now();
    let inserted_rows = pool
        .write({
            let thread_id = thread_id.clone();
            move |conn| {
                let transaction = conn.transaction()?;
                let mut inserted = Vec::new();
                for (host, repository, number, canonical_url) in parsed {
                    let count = transaction.execute(
                        "INSERT OR IGNORE INTO projection_thread_pull_requests (thread_id,host,repository,number,url,source,linked_at,snapshot_json,stack_json)
                         VALUES (?1,?2,?3,?4,?5,'agent',?6,NULL,NULL)",
                        rusqlite::params![thread_id, host, repository, number, canonical_url, now],
                    )?;
                    inserted.push((host, repository, number, count != 0));
                }
                transaction.commit()?;
                Ok(inserted)
            }
        })
        .await
        .map_err(ToolError::from)?;
    let mut linked_groups: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    let mut already_groups: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    let mut linked_count = 0_i64;
    let mut counted = std::collections::BTreeSet::new();
    for (host, repository, number, inserted) in inserted_rows {
        let group_key = format!("{host}/{repository}");
        let groups = if inserted {
            &mut linked_groups
        } else {
            &mut already_groups
        };
        groups.entry(group_key).or_default().push(number);
        if inserted && counted.insert((host.clone(), repository.clone(), number)) {
            linked_count += 1;
        }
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
    if !valid_remote_reference_url(&parsed) {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let segments = parsed
        .path_segments()?
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if segments.len() == 4
        && !segments[0].is_empty()
        && !segments[1].is_empty()
        && segments[2] == "issues"
        && positive_id(&segments[3]).is_some()
    {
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
    let (thread_project, _) =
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
    let already = pool
        .write({
            let thread_id = thread_id.clone();
            let url = url.clone();
            let project_id = project_id.clone();
            let tracker = tracker.clone();
            let host = host.clone();
            let scope = scope.clone();
            let key = key.clone();
            move |conn| {
                // Read, decide and write in one transaction so two simultaneous links cannot both
                // observe the same pre-insert payload and lose one update.
                let transaction = conn.transaction()?;
                let mut payload = transaction.query_row(
                    "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1 AND deleted_at IS NULL",
                    [&thread_id],
                    |row| Ok(parse_json(&row.get::<_, String>(0)?)),
                )?;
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
                    let payload_json = serde_json::to_string(&payload).map_err(|error| {
                        rusqlite::Error::ToSqlConversionFailure(Box::new(error))
                    })?;
                    transaction.execute(
                        "UPDATE orchestration_v2_projection_threads SET payload_json = ?1,updated_at = ?2 WHERE thread_id = ?3",
                        rusqlite::params![payload_json, iso_now(), thread_id],
                    )?;
                }
                transaction.commit()?;
                Ok(already)
            }
        })
        .await
        .map_err(ToolError::from)?;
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

/// The `(host, repository, number)` an unlink names: a PR `url`, or `repository` + `number`.
fn pr_target(arguments: &Value) -> Result<(String, String, i64), ToolError> {
    if let Some(url) = optional(arguments, "url") {
        let Some((host, repository, number, _)) = parse_pr_url(url) else {
            return Err(invalid("url is not a pull request URL."));
        };
        return Ok((host, repository, number));
    }
    let repository = required(arguments, "repository")?.to_owned();
    let number = arguments
        .get("number")
        .and_then(Value::as_i64)
        .filter(|number| *number > 0)
        .ok_or_else(|| invalid("url, or repository with number, is required."))?;
    let host = optional(arguments, "host")
        .unwrap_or("github.com")
        .to_ascii_lowercase();
    Ok((host, repository, number))
}

async fn unlink_pr(
    pool: &SqlitePool,
    arguments: &Value,
    scopes: &[String],
) -> Result<Value, ToolError> {
    require_operate(scopes, "unlink_pull_request")?;
    let thread_id = required(arguments, "threadId")?.to_owned();
    require_thread(pool, &thread_id).await?;
    let (host, repository, number) = pr_target(arguments)?;
    let deleted = pool
        .write({
            let host = host.clone();
            let repository = repository.clone();
            move |conn| {
                Ok(conn.execute(
                    "DELETE FROM projection_thread_pull_requests
                     WHERE thread_id = ?1 AND host = ?2 AND repository = ?3 AND number = ?4 AND source != 'stack-dismissed'",
                    rusqlite::params![thread_id, host, repository, number],
                )?)
            }
        })
        .await
        .map_err(ToolError::from)?;
    Ok(json!({
        "host": host,
        "repository": repository,
        "number": number,
        "wasLinked": deleted > 0,
    }))
}

/// `unlink_pull_requests`: unlinks the thread's PRs whose last known state is one of `states`.
/// A link without a snapshot has no known state, so it stays linked (TS `visibleThreadPullRequests`).
async fn unlink_prs(
    pool: &SqlitePool,
    arguments: &Value,
    scopes: &[String],
) -> Result<Value, ToolError> {
    require_operate(scopes, "unlink_pull_requests")?;
    let thread_id = required(arguments, "threadId")?.to_owned();
    require_thread(pool, &thread_id).await?;
    let states = arguments
        .get("states")
        .and_then(Value::as_array)
        .map(|states| {
            states
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|states| !states.is_empty())
        .ok_or_else(|| invalid("states is required."))?;
    let (unlinked, remaining) = pool
        .write(move |conn| {
            let transaction = conn.transaction()?;
            let rows = {
                let mut statement = transaction.prepare(
                    "SELECT host,repository,number,snapshot_json FROM projection_thread_pull_requests
                     WHERE thread_id = ?1 AND source != 'stack-dismissed' ORDER BY linked_at,host,repository,number",
                )?;
                statement
                    .query_map([&thread_id], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, i64>(2)?,
                            row.get::<_, Option<String>>(3)?,
                        ))
                    })?
                    .collect::<Result<Vec<_>, _>>()?
            };
            let mut unlinked = Vec::new();
            let mut remaining = 0_i64;
            for (host, repository, number, snapshot) in rows {
                let state = snapshot
                    .as_deref()
                    .map(parse_json)
                    .and_then(|snapshot| snapshot.get("state").and_then(Value::as_str).map(str::to_owned));
                match state {
                    Some(state) if states.contains(&state) => {
                        transaction.execute(
                            "DELETE FROM projection_thread_pull_requests WHERE thread_id = ?1 AND host = ?2 AND repository = ?3 AND number = ?4",
                            rusqlite::params![thread_id, host, repository, number],
                        )?;
                        unlinked.push((host, repository, state, number));
                    }
                    _ => remaining += 1,
                }
            }
            transaction.commit()?;
            Ok((unlinked, remaining))
        })
        .await
        .map_err(ToolError::from)?;
    let mut groups: BTreeMap<(String, String, String), Vec<i64>> = BTreeMap::new();
    for (host, repository, state, number) in &unlinked {
        groups
            .entry((host.clone(), repository.clone(), state.clone()))
            .or_default()
            .push(*number);
    }
    Ok(json!({
        "unlinked": groups.into_iter().map(|((host, repository, state), numbers)| {
            json!({ "host": host, "repository": repository, "state": state, "numbers": numbers })
        }).collect::<Vec<_>>(),
        "unlinkedCount": unlinked.len(),
        "remaining": remaining,
    }))
}

async fn unlink_issue(
    pool: &SqlitePool,
    arguments: &Value,
    scopes: &[String],
) -> Result<Value, ToolError> {
    require_operate(scopes, "unlink_issue")?;
    let thread_id = required(arguments, "threadId")?.to_owned();
    let url = optional(arguments, "url").map(str::to_owned);
    let key = optional(arguments, "key").map(|key| key.trim_start_matches('#').to_owned());
    if url.is_none() && key.is_none() {
        return Err(invalid("Pass either url, or key."));
    }
    let (thread_project, _) =
        load_thread_payload(pool, &thread_id)
            .await
            .map_err(|_| ToolError::ThreadNotFound {
                message: format!("Thread {thread_id} was not found."),
            })?;
    let fallback_project = optional(arguments, "projectId").unwrap_or(&thread_project);
    let target = match url.as_deref() {
        Some(url) => {
            let Some((_, _, host, scope, key)) = parse_issue_url(url, Some(fallback_project))
            else {
                return Err(invalid("url is not a supported issue URL."));
            };
            (Some(host), Some(scope), key)
        }
        None => (None, None, key.unwrap_or_default()),
    };
    let removed = pool
        .write(move |conn| {
            let transaction = conn.transaction()?;
            let mut payload = transaction.query_row(
                "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1 AND deleted_at IS NULL",
                [&thread_id],
                |row| Ok(parse_json(&row.get::<_, String>(0)?)),
            )?;
            let issues = payload
                .get("issues")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let (host, scope, key) = &target;
            let matches = |issue: &Value| {
                let field = |name: &str| issue.get(name).and_then(Value::as_str);
                field("key") == Some(key.as_str())
                    && host.as_deref().is_none_or(|host| field("host") == Some(host))
                    && scope.as_deref().is_none_or(|scope| field("scope") == Some(scope))
            };
            let removed = issues.iter().find(|issue| matches(issue)).cloned();
            if removed.is_some() {
                let kept = issues.into_iter().filter(|issue| !matches(issue)).collect();
                payload["issues"] = Value::Array(kept);
                let payload_json = serde_json::to_string(&payload)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
                transaction.execute(
                    "UPDATE orchestration_v2_projection_threads SET payload_json = ?1,updated_at = ?2 WHERE thread_id = ?3",
                    rusqlite::params![payload_json, iso_now(), thread_id],
                )?;
            }
            transaction.commit()?;
            Ok(removed)
        })
        .await
        .map_err(ToolError::from)?;
    Ok(match removed {
        Some(issue) => json!({
            "projectId": issue.get("projectId").cloned().unwrap_or(Value::Null),
            "tracker": issue.get("tracker").cloned().unwrap_or(Value::Null),
            "host": issue.get("host").cloned().unwrap_or(Value::Null),
            "scope": issue.get("scope").cloned().unwrap_or(Value::Null),
            "key": issue.get("key").cloned().unwrap_or(Value::Null),
            "url": issue.get("url").cloned().unwrap_or(Value::Null),
            "wasLinked": true,
        }),
        None => json!({ "url": url, "wasLinked": false }),
    })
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

fn require_orchestrator<'a>(
    orchestrator: Option<&'a std::sync::Arc<dyn McpOrchestrator>>,
    name: &str,
) -> Result<&'a std::sync::Arc<dyn McpOrchestrator>, ToolError> {
    orchestrator.ok_or_else(|| ToolError::Orchestration {
        message: format!(
            "{name} is unavailable because this MCP endpoint has no live orchestration engine."
        ),
    })
}

fn runtime_rank(mode: &str) -> Option<i64> {
    match mode {
        "approval-required" => Some(0),
        "auto-accept-edits" => Some(1),
        "auto" => Some(2),
        "full-access" => Some(3),
        _ => None,
    }
}

fn interaction_rank(mode: &str) -> Option<i64> {
    match mode {
        "plan" => Some(0),
        "default" => Some(1),
        _ => None,
    }
}

fn mode_or_ceiling(
    arguments: &Value,
    key: &str,
    ceiling: &str,
    rank: fn(&str) -> Option<i64>,
) -> Result<String, ToolError> {
    let requested = optional(arguments, key).unwrap_or(ceiling);
    let Some(requested_rank) = rank(requested) else {
        return Err(invalid(format!("{key} is not a supported mode.")));
    };
    if requested_rank > rank(ceiling).unwrap_or(0) {
        return Err(invalid(format!(
            "{key} may not exceed this request's T3-Mode-Limit ceiling."
        )));
    }
    Ok(requested.to_owned())
}

fn launch_input(
    arguments: &Value,
    ceiling: Option<(&str, &str)>,
    batch_index: Option<usize>,
) -> Result<Value, ToolError> {
    let project_id = required(arguments, "projectId")?;
    let prompt = optional(arguments, "prompt");
    let provider = optional(arguments, "providerInstanceId").unwrap_or("devReplay");
    let model = optional(arguments, "model").unwrap_or("default");
    let (runtime_ceiling, interaction_ceiling) = ceiling.unwrap_or(("full-access", "default"));
    let runtime = mode_or_ceiling(arguments, "runtimeMode", runtime_ceiling, runtime_rank)?;
    let interaction = mode_or_ceiling(
        arguments,
        "interactionMode",
        interaction_ceiling,
        interaction_rank,
    )?;
    let command_id = format!("mcp-launch:{}:{}", batch_index.unwrap_or(0), uuid()?);
    let thread_id = format!("thread:{}", uuid()?);
    let title = optional(arguments, "title").map_or_else(
        || {
            prompt.map_or_else(
                || "MCP thread".to_owned(),
                |prompt| prompt.chars().take(80).collect(),
            )
        },
        str::to_owned,
    );
    let mut input = json!({
        "commandId": command_id,
        "threadId": thread_id,
        "projectId": project_id,
        "title": title,
        "modelSelection": { "instanceId": provider, "model": model },
        "runtimeMode": runtime,
        "interactionMode": interaction,
        "workspaceStrategy": { "type": "root" },
        "creationSource": "mcp",
    });
    if let Some(prompt) = prompt {
        input["initialMessage"] = json!({ "text": prompt, "attachments": [] });
    }
    Ok(input)
}

async fn thread_launch(
    arguments: &Value,
    scopes: &[String],
    orchestrator: Option<&std::sync::Arc<dyn McpOrchestrator>>,
    ceiling: Option<(&str, &str)>,
) -> Result<Value, ToolError> {
    require_operate(scopes, "t3_thread_launch")?;
    let orchestrator = require_orchestrator(orchestrator, "t3_thread_launch")?;
    if optional(arguments, "prompt").is_none() {
        return Err(invalid("prompt is required."));
    }
    let input = launch_input(arguments, ceiling, None)?;
    orchestrator
        .launch_thread(input)
        .await
        .map_err(|error| ToolError::Orchestration { message: error })
}

async fn thread_send(
    arguments: &Value,
    scopes: &[String],
    orchestrator: Option<&std::sync::Arc<dyn McpOrchestrator>>,
) -> Result<Value, ToolError> {
    require_operate(scopes, "t3_thread_send")?;
    let orchestrator = require_orchestrator(orchestrator, "t3_thread_send")?;
    let thread_id = required(arguments, "threadId")?;
    let text = required(arguments, "text")?;
    let command = json!({
        "type": "message.dispatch",
        "createdBy": "user",
        "creationSource": "mcp",
        "commandId": format!("mcp-send:{}", uuid()?),
        "threadId": thread_id,
        "messageId": format!("message:{}", uuid()?),
        "text": text,
        "attachments": arguments.get("attachments").cloned().unwrap_or_else(|| json!([])),
        "dispatchMode": { "type": "start_immediately" },
    });
    let receipt = orchestrator
        .dispatch_command(command)
        .await
        .map_err(|error| ToolError::Orchestration { message: error })?;
    Ok(json!({
        "threadId": thread_id,
        "accepted": true,
        "sequence": receipt.get("sequence").cloned().unwrap_or(Value::Null),
    }))
}

async fn thread_interrupt(
    arguments: &Value,
    scopes: &[String],
    orchestrator: Option<&std::sync::Arc<dyn McpOrchestrator>>,
) -> Result<Value, ToolError> {
    require_operate(scopes, "t3_thread_interrupt")?;
    let orchestrator = require_orchestrator(orchestrator, "t3_thread_interrupt")?;
    let thread_id = required(arguments, "threadId")?;
    let receipt = orchestrator
        .interrupt_thread(thread_id)
        .await
        .map_err(|error| ToolError::Orchestration { message: error })?;
    Ok(json!({
        "threadId": thread_id,
        "interrupted": true,
        "sequence": receipt.get("sequence").cloned().unwrap_or(Value::Null),
    }))
}

async fn thread_organize(
    arguments: &Value,
    scopes: &[String],
    orchestrator: Option<&std::sync::Arc<dyn McpOrchestrator>>,
) -> Result<Value, ToolError> {
    require_operate(scopes, "t3_thread_organize")?;
    let orchestrator = require_orchestrator(orchestrator, "t3_thread_organize")?;
    let thread_id = required(arguments, "threadId")?;
    let mut operations = Vec::new();
    if let Some(archived) = arguments.get("archived").and_then(Value::as_bool) {
        operations.push(if archived {
            "thread.archive"
        } else {
            "thread.unarchive"
        });
    }
    if let Some(settled) = arguments.get("settled").and_then(Value::as_bool) {
        operations.push(if settled {
            "thread.settle"
        } else {
            "thread.unsettle"
        });
    }
    if operations.is_empty() {
        return Err(invalid("archived or settled is required."));
    }
    let mut sequence = Value::Null;
    for operation in operations {
        let receipt = orchestrator
            .dispatch_command(json!({
                "type": operation,
                "commandId": format!("mcp-organize:{}:{}", operation, uuid()?),
                "threadId": thread_id,
            }))
            .await
            .map_err(|error| ToolError::Orchestration { message: error })?;
        sequence = receipt.get("sequence").cloned().unwrap_or(Value::Null);
    }
    Ok(json!({
        "threadId": thread_id,
        "archived": arguments.get("archived").cloned().unwrap_or(Value::Null),
        "settled": arguments.get("settled").cloned().unwrap_or(Value::Null),
        "sequence": sequence,
    }))
}

async fn create_threads(
    arguments: &Value,
    scopes: &[String],
    orchestrator: Option<&std::sync::Arc<dyn McpOrchestrator>>,
    ceiling: Option<(&str, &str)>,
) -> Result<Value, ToolError> {
    require_operate(scopes, "create_threads")?;
    let orchestrator = require_orchestrator(orchestrator, "create_threads")?;
    let threads = arguments
        .get("threads")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("threads is required."))?;
    if threads.is_empty() || threads.len() > 20 {
        return Err(invalid("threads must contain between 1 and 20 requests."));
    }
    let mut created = Vec::with_capacity(threads.len());
    for (index, request) in threads.iter().enumerate() {
        let input = launch_input(request, ceiling, Some(index)).map_err(|error| {
            invalid(format!("threads[{index}] is invalid: {}", error.message()))
        })?;
        let result =
            orchestrator
                .launch_thread(input)
                .await
                .map_err(|error| ToolError::Orchestration {
                    message: format!("threads[{index}] failed to launch: {error}"),
                })?;
        created.push(result);
    }
    Ok(json!({ "threads": created, "createdCount": created.len() }))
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
    orchestrator: Option<&std::sync::Arc<dyn McpOrchestrator>>,
    mode_limit: Option<(&str, &str)>,
) -> Result<Option<Value>, ToolError> {
    let result = match name {
        "list_scheduled_tasks" => list_scheduled(pool, arguments).await?,
        "schedule_task" => schedule_task(pool, arguments, scopes, mode_limit).await?,
        "delete_scheduled_task" => delete_scheduled(pool, arguments, scopes).await?,
        "link_pull_request" => link_pr(pool, arguments, scopes).await?,
        "link_pull_requests" => link_prs(pool, arguments, scopes).await?,
        "list_thread_pull_requests" => list_prs(pool, arguments).await?,
        "link_issue" => link_issue(pool, arguments, scopes).await?,
        "list_thread_issues" => list_issues(pool, arguments).await?,
        "unlink_pull_request" => unlink_pr(pool, arguments, scopes).await?,
        "unlink_pull_requests" => unlink_prs(pool, arguments, scopes).await?,
        "unlink_issue" => unlink_issue(pool, arguments, scopes).await?,
        "t3_thread_launch" => thread_launch(arguments, scopes, orchestrator, mode_limit).await?,
        "t3_thread_send" => thread_send(arguments, scopes, orchestrator).await?,
        "t3_thread_interrupt" => thread_interrupt(arguments, scopes, orchestrator).await?,
        "t3_thread_organize" => thread_organize(arguments, scopes, orchestrator).await?,
        "create_threads" => create_threads(arguments, scopes, orchestrator, mode_limit).await?,
        _ => return Ok(None),
    };
    Ok(Some(result))
}
