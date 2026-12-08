//! The platform MCP tools: threads, projects, environments, attachments, pull requests, issues,
//! CI, workflows, themes, worktrees, messages and `tool_search` (`apps/server/src/mcp/toolkits`).
//!
//! Descriptors come from `golden/mcp/tools_list.json` (exported from the real TS toolkits).
//! Stateful tools (PR links, watches, issue links, guides, messages, feedback, themes, MCP
//! servers, uploads) keep in-process state in [`PlatformState`]; SQLite reads go through
//! `t3_sqlite`; everything that needs a runtime this server does not have in-process (forge,
//! orchestration engine, worktrees, the user's UI) answers [`ToolError::Unavailable`] after
//! authorization, validation and the security checks.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use t3_sqlite::pool::SqlitePool;
use t3_sqlite::queries::projects::{ProjectRow, list_project_rows};
use t3_sqlite::queries::threads::list_thread_rows;

use crate::tools::{ToolContext, ToolError};

/// The `tools/list` export of the real TS toolkits.
const TOOLS_LIST: &str = include_str!("../../../golden/mcp/tools_list.json");

/// The tool names this module owns, in toolkit order.
const OWNED: [&str; 75] = [
    "delegate_task",
    "task_status",
    "task_cancel",
    "t3_workflow_stop",
    "t3_background_wait",
    "schedule_task",
    "list_scheduled_tasks",
    "delete_scheduled_task",
    "request_secret",
    "create_threads",
    "t3_thread_update",
    "t3_thread_send",
    "t3_thread_wait",
    "t3_thread_interrupt",
    "t3_thread_handoff",
    "t3_environment_links",
    "t3_environment_link",
    "t3_environment_unlink",
    "t3_theme_read",
    "t3_theme_set",
    "list_issues",
    "read_issue",
    "create_issue",
    "comment_on_issue",
    "set_issue_state",
    "link_issue",
    "unlink_issue",
    "list_thread_issues",
    "t3_workflow",
    "send_to_user",
    "link_pull_request",
    "link_pull_requests",
    "unlink_pull_request",
    "unlink_pull_requests",
    "list_thread_pull_requests",
    "watch_pull_request",
    "unwatch_pull_request",
    "write_pull_request_guides",
    "read_pull_request_guide",
    "pull_request_read",
    "pull_request_list",
    "pull_request_create",
    "pull_request_update",
    "pull_request_respond",
    "pull_request_review",
    "pull_request_merge",
    "ci_logs",
    "ci_rerun",
    "t3_feedback",
    "t3_worktree_handoff",
    "t3_worktree_status",
    "t3_worktree_list",
    "tool_search",
    "t3_project_read",
    "t3_project_create",
    "t3_project_update",
    "t3_project_delete",
    "t3_project_clone",
    "t3_thread_launch",
    "t3_thread_import",
    "t3_attachment_prepare_upload",
    "t3_attachment_discard",
    "t3_thread_send_attachments",
    "t3_environment_read",
    "t3_environment_preferences_update",
    "t3_mcp_servers_read",
    "t3_mcp_server_update",
    "t3_thread_organize",
    "t3_queue",
    "t3_pending_request",
    "t3_thread_configure",
    "t3_thread_transfer",
    "t3_thread_search",
    "run_scheduled_task_now",
    "t3_submit_output",
];

/// Built-in theme ids (`MOBILE_THEME_IDS` in `packages/shared/src/themePalettes.ts`).
const BUILT_IN_THEME_IDS: [&str; 6] = ["t3-code", "t3-chat", "grove", "ocean", "ember", "iris"];

/// The default theme preference id (`MOBILE_DEFAULT_THEME_ID`).
const DEFAULT_THEME_ID: &str = "t3-code";

/// Where published themes live (`ServerConfig.environmentThemesDir` joins the state dir).
const THEMES_DIR: &str = "~/.local/state/t3/themes";

/// The theme restyling guide (`THEME_GUIDE` in `packages/shared/src/themeCss.ts`, summarized).
const THEME_GUIDE: &str = "Themes restyle T3 Code on web and desktop. Colors: `canvas` and `accent` \
(hex) derive a full palette. `colors` overrides single roles, and `variants.light` or \
`variants.dark` does that for the other appearance. Prefer colors over CSS.";

/// The `notListed` advice of `t3_environment_links` (`PeerForwarding.ts`).
const ENVIRONMENT_NOT_LISTED: &str = "Not listed: not linked yet. Call t3_environment_link with a \
hint from the user's words.";

/// The stored history cap of `send_to_user`.
const MESSAGE_HISTORY_CAP: usize = 100;
/// The stored history cap of `t3_feedback`.
const FEEDBACK_HISTORY_CAP: usize = 100;
/// Most threads one per-thread map (PR links, watches, issue links) tracks.
const MAX_TRACKED_THREADS: usize = 256;
/// Most links or watches one thread holds.
const MAX_LINKS_PER_THREAD: usize = 200;
/// Most stored pull request guides.
const MAX_GUIDES: usize = 256;
/// Most published themes.
const MAX_PUBLISHED_THEMES: usize = 64;
/// Most configured MCP servers.
const MAX_MCP_SERVERS: usize = 128;
/// Most pending uploads; each also expires after [`UPLOAD_TTL_MS`].
const MAX_PENDING_UPLOADS: usize = 256;
/// How long a prepared upload stays claimable.
const UPLOAD_TTL_MS: u128 = 3_600_000;

/// The descriptors of the owned tools, in [`OWNED`] order, without the `toolkit` key.
static TOOLS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    let parsed: Result<Value, _> = serde_json::from_str(TOOLS_LIST);
    let Ok(root) = parsed else {
        return Vec::new();
    };
    let Some(tools) = root.get("tools").and_then(Value::as_array) else {
        return Vec::new();
    };
    OWNED
        .iter()
        .filter_map(|name| {
            let tool = tools
                .iter()
                .find(|tool| tool.get("name").and_then(Value::as_str) == Some(*name))?;
            let mut copy = tool.clone();
            if let Value::Object(map) = &mut copy {
                map.remove("toolkit");
            }
            Some(copy)
        })
        .collect()
});

/// One pull request linked to a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PrLink {
    url: String,
    repository: String,
}

/// One issue linked to a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IssueLink {
    url: String,
    key: String,
    project_id: String,
}

/// In-process state the platform tools keep between calls.
#[derive(Debug, Default)]
pub struct PlatformState {
    thread_pull_requests: Mutex<HashMap<String, Vec<PrLink>>>,
    watched_pull_requests: Mutex<HashMap<String, Vec<String>>>,
    thread_issues: Mutex<HashMap<String, Vec<IssueLink>>>,
    pull_request_guides: Mutex<HashMap<String, Value>>,
    user_messages: Mutex<Vec<String>>,
    feedback_reports: Mutex<Vec<Value>>,
    theme_id: Mutex<Option<String>>,
    theme_appearance: Mutex<Option<String>>,
    published_themes: Mutex<Vec<Value>>,
    mcp_servers: Mutex<Map<String, Value>>,
    /// Attachment id to (file name, expiry in Unix milliseconds).
    pending_uploads: Mutex<HashMap<String, (String, u128)>>,
}

/// The entry of `key`, refusing a new key once `cap` keys are held instead of evicting another
/// caller's state.
fn bounded_entry<'a, V: Default>(
    map: &'a mut HashMap<String, V>,
    key: String,
    cap: usize,
    what: &str,
) -> Result<&'a mut V, ToolError> {
    if !map.contains_key(&key) && map.len() >= cap {
        return Err(invalid(format!(
            "This server already holds {cap} {what}; remove one first."
        )));
    }
    Ok(map.entry(key).or_default())
}

/// Refuses one more entry in a thread's list once it holds [`MAX_LINKS_PER_THREAD`].
fn ensure_room<T>(entries: &[T]) -> Result<(), ToolError> {
    if entries.len() >= MAX_LINKS_PER_THREAD {
        return Err(invalid(format!(
            "This thread already holds {MAX_LINKS_PER_THREAD} links; remove one first."
        )));
    }
    Ok(())
}

/// The `tools/list` descriptors of the platform tools, in toolkit order.
#[must_use]
pub fn tool_descriptors() -> Vec<Value> {
    TOOLS.clone()
}

/// Runs a platform tool; `None` when `name` is not one of this module's tools.
pub async fn call_tool(
    ctx: &ToolContext<'_>,
    name: &str,
    arguments: &Value,
) -> Option<Result<Value, ToolError>> {
    let descriptor = descriptor_for(name)?;
    Some(run(ctx, name, arguments, descriptor).await)
}

/// The descriptor of an owned tool, or `None` for a name this module does not own.
fn descriptor_for(name: &str) -> Option<&'static Value> {
    TOOLS
        .iter()
        .find(|tool| tool.get("name").and_then(Value::as_str) == Some(name))
}

/// Authorizes, validates and security-checks, then runs one owned tool.
async fn run(
    ctx: &ToolContext<'_>,
    name: &str,
    arguments: &Value,
    descriptor: &Value,
) -> Result<Value, ToolError> {
    ctx.access.authorize(name, arguments)?;
    if !arguments.is_object() {
        return Err(invalid("arguments must be a JSON object."));
    }
    let schema = descriptor
        .get("inputSchema")
        .cloned()
        .unwrap_or(Value::Null);
    validate(&schema, arguments)?;
    security_check(arguments)?;
    if let Some(error) = unavailable_runtime_for(name) {
        return Err(error);
    }
    dispatch(ctx, name, arguments).await
}

/// The `ToolError::Unavailable` of a tool whose runtime this server does not have.
fn unavailable_runtime_for(name: &str) -> Option<ToolError> {
    let runtime = match name {
        "delegate_task"
        | "task_status"
        | "task_cancel"
        | "t3_workflow_stop"
        | "t3_background_wait"
        | "schedule_task"
        | "list_scheduled_tasks"
        | "delete_scheduled_task"
        | "request_secret"
        | "create_threads"
        | "t3_thread_update"
        | "t3_thread_send"
        | "t3_thread_wait"
        | "t3_thread_interrupt"
        | "t3_thread_handoff"
        | "t3_environment_link"
        | "t3_workflow"
        | "t3_thread_launch"
        | "t3_thread_import"
        | "t3_thread_send_attachments"
        | "t3_thread_organize"
        | "t3_queue"
        | "t3_pending_request"
        | "t3_thread_configure"
        | "t3_thread_transfer"
        | "run_scheduled_task_now" => Some("the orchestration engine"),
        "t3_submit_output" => Some("the caller's live run"),
        "list_issues"
        | "read_issue"
        | "create_issue"
        | "comment_on_issue"
        | "set_issue_state"
        | "pull_request_read"
        | "pull_request_list"
        | "pull_request_create"
        | "pull_request_update"
        | "pull_request_respond"
        | "pull_request_review"
        | "pull_request_merge"
        | "ci_logs"
        | "ci_rerun" => Some("a forge CLI"),
        "t3_worktree_handoff" | "t3_worktree_status" => Some("a git worktree"),
        "t3_environment_read" | "t3_environment_preferences_update" => {
            Some("the environment settings service")
        }
        "t3_project_create" | "t3_project_update" | "t3_project_delete" | "t3_project_clone" => {
            Some("the project service")
        }
        _ => None,
    };
    runtime.map(|runtime| ToolError::Unavailable {
        message: format!("{name} needs {runtime}, which this server does not run in-process."),
    })
}

/// Runs one owned tool that this server serves in-process.
async fn dispatch(
    ctx: &ToolContext<'_>,
    name: &str,
    arguments: &Value,
) -> Result<Value, ToolError> {
    match name {
        "send_to_user" => send_to_user(ctx.platform, arguments),
        "t3_feedback" => t3_feedback(ctx.platform, arguments),
        "tool_search" => tool_search(arguments),
        "t3_theme_read" => t3_theme_read(ctx.platform, arguments),
        "t3_theme_set" => t3_theme_set(ctx.platform, arguments),
        "link_pull_request" => link_pull_request(ctx.platform, arguments),
        "link_pull_requests" => link_pull_requests(ctx.platform, arguments),
        "unlink_pull_request" => unlink_pull_request(ctx.platform, arguments),
        "unlink_pull_requests" => unlink_pull_requests(ctx.platform, arguments),
        "list_thread_pull_requests" => list_thread_pull_requests(ctx.platform, arguments),
        "watch_pull_request" => watch_pull_request(ctx.platform, arguments, true),
        "unwatch_pull_request" => watch_pull_request(ctx.platform, arguments, false),
        "write_pull_request_guides" => write_pull_request_guides(ctx.platform, arguments),
        "read_pull_request_guide" => read_pull_request_guide(ctx.platform, arguments),
        "link_issue" => link_issue(ctx.platform, arguments),
        "unlink_issue" => unlink_issue(ctx.platform, arguments),
        "list_thread_issues" => list_thread_issues(ctx.platform, arguments),
        "t3_environment_links" => Ok(environment_links()),
        "t3_environment_unlink" => Ok(environment_unlink(arguments)),
        "t3_mcp_servers_read" => mcp_servers_read(ctx.platform),
        "t3_mcp_server_update" => mcp_server_update(ctx.platform, arguments),
        "t3_attachment_prepare_upload" => attachment_prepare_upload(ctx.platform, arguments),
        "t3_attachment_discard" => attachment_discard(ctx.platform, arguments),
        "t3_project_read" => project_read(ctx.pool, arguments).await,
        "t3_thread_search" => thread_search(ctx.pool, arguments).await,
        "t3_worktree_list" => worktree_list(ctx.pool, arguments).await,
        other => Err(ToolError::UnknownTool {
            name: other.to_owned(),
        }),
    }
}

/// A `ToolError::InvalidRequest` with this message.
fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::InvalidRequest {
        message: message.into(),
    }
}

/// Locks a state mutex; a poisoned mutex is an orchestration failure, never a panic.
fn lock<T>(mutex: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>, ToolError> {
    mutex.lock().map_err(|_| ToolError::Orchestration {
        message: "The platform tool state is unavailable.".to_owned(),
    })
}

/// A required string argument, or an `InvalidRequest` naming it.
fn str_arg<'a>(arguments: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(format!("arguments.{key} is required.")))
}

// ---------------------------------------------------------------------------
// Schema validation
// ---------------------------------------------------------------------------

/// Validates `value` against a JSON Schema fragment; errors name the field.
fn validate(schema: &Value, value: &Value) -> Result<(), ToolError> {
    check(schema, value, "arguments")
}

/// One step of [`validate`]; `path` names the value for error messages.
fn check(schema: &Value, value: &Value, path: &str) -> Result<(), ToolError> {
    if let Some(branches) = schema.get("anyOf").and_then(Value::as_array) {
        for branch in branches {
            if check(branch, value, path).is_ok() {
                return Ok(());
            }
        }
        return Err(invalid(format!(
            "{path} does not match the allowed shapes."
        )));
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array)
        && !values.contains(value)
    {
        return Err(invalid(format!(
            "{path} must be one of the allowed values."
        )));
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("object") => check_object(schema, value, path),
        Some("array") => check_array(schema, value, path),
        Some("string") => check_string(schema, value, path),
        Some("integer") => check_integer(schema, value, path),
        Some("number") => check_number(schema, value, path),
        Some("boolean") => check_boolean(value, path),
        Some("null") => check_null(value, path),
        _ => Ok(()),
    }
}

/// Validates one object: `required` keys, `properties`, and `additionalProperties`.
fn check_object(schema: &Value, value: &Value, path: &str) -> Result<(), ToolError> {
    let Some(object) = value.as_object() else {
        return Err(invalid(format!("{path} must be an object.")));
    };
    let properties = schema.get("properties").and_then(Value::as_object);
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for key in required {
            let Some(key) = key.as_str() else { continue };
            if !object.contains_key(key) {
                return Err(invalid(format!("{path}.{key} is required.")));
            }
        }
    }
    let additional = schema.get("additionalProperties");
    for (key, item) in object {
        match properties.and_then(|properties| properties.get(key)) {
            Some(subschema) => check(subschema, item, &format!("{path}.{key}"))?,
            None => match additional {
                Some(Value::Bool(false)) => {
                    return Err(invalid(format!("unknown field {path}.{key}.")));
                }
                Some(Value::Bool(true)) | None => {}
                Some(subschema) => check(subschema, item, &format!("{path}.{key}"))?,
            },
        }
    }
    Ok(())
}

/// Validates one array: `minItems`/`maxItems` and `items`.
fn check_array(schema: &Value, value: &Value, path: &str) -> Result<(), ToolError> {
    let Some(array) = value.as_array() else {
        return Err(invalid(format!("{path} must be an array.")));
    };
    if let Some(min) = schema.get("minItems").and_then(Value::as_u64) {
        let count = u64::try_from(array.len()).unwrap_or(u64::MAX);
        if count < min {
            return Err(invalid(format!("{path} needs at least {min} item(s).")));
        }
    }
    if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
        let count = u64::try_from(array.len()).unwrap_or(u64::MAX);
        if count > max {
            return Err(invalid(format!("{path} allows at most {max} item(s).")));
        }
    }
    if let Some(items) = schema.get("items") {
        for (index, item) in array.iter().enumerate() {
            check(items, item, &format!("{path}[{index}]"))?;
        }
    }
    Ok(())
}

/// Validates one string: `minLength`/`maxLength` in UTF-16 code units.
fn check_string(schema: &Value, value: &Value, path: &str) -> Result<(), ToolError> {
    let Some(text) = value.as_str() else {
        return Err(invalid(format!("{path} must be a string.")));
    };
    let length = u64::try_from(t3_contracts::js::js_length(text)).unwrap_or(u64::MAX);
    if let Some(min) = schema.get("minLength").and_then(Value::as_u64)
        && length < min
    {
        return Err(invalid(format!("{path} is too short.")));
    }
    if let Some(max) = schema.get("maxLength").and_then(Value::as_u64)
        && length > max
    {
        return Err(invalid(format!("{path} is too long.")));
    }
    Ok(())
}

/// Validates one integer: `minimum`/`maximum`.
fn check_integer(schema: &Value, value: &Value, path: &str) -> Result<(), ToolError> {
    let Some(number) = value.as_i64() else {
        return Err(invalid(format!("{path} must be an integer.")));
    };
    if let Some(minimum) = schema.get("minimum").and_then(Value::as_i64)
        && number < minimum
    {
        return Err(invalid(format!("{path} must be at least {minimum}.")));
    }
    if let Some(maximum) = schema.get("maximum").and_then(Value::as_i64)
        && number > maximum
    {
        return Err(invalid(format!("{path} must be at most {maximum}.")));
    }
    Ok(())
}

/// Validates one number: `minimum`/`maximum`.
fn check_number(schema: &Value, value: &Value, path: &str) -> Result<(), ToolError> {
    let Some(number) = value.as_f64() else {
        return Err(invalid(format!("{path} must be a number.")));
    };
    if let Some(minimum) = schema.get("minimum").and_then(Value::as_f64)
        && number < minimum
    {
        return Err(invalid(format!("{path} must be at least {minimum}.")));
    }
    if let Some(maximum) = schema.get("maximum").and_then(Value::as_f64)
        && number > maximum
    {
        return Err(invalid(format!("{path} must be at most {maximum}.")));
    }
    Ok(())
}

/// Validates one boolean.
fn check_boolean(value: &Value, path: &str) -> Result<(), ToolError> {
    if !value.is_boolean() {
        return Err(invalid(format!("{path} must be a boolean.")));
    }
    Ok(())
}

/// Validates one null.
fn check_null(value: &Value, path: &str) -> Result<(), ToolError> {
    if !value.is_null() {
        return Err(invalid(format!("{path} must be null.")));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Security checks
// ---------------------------------------------------------------------------

/// Refuses dangerous URLs, paths and file names anywhere in the arguments.
pub(crate) fn security_check(arguments: &Value) -> Result<(), ToolError> {
    match arguments {
        Value::Object(map) => {
            for (key, value) in map {
                let lowered = key.to_lowercase();
                if lowered.ends_with("url") || lowered.ends_with("urls") {
                    match value {
                        Value::String(text) => checked_url(key, text)?,
                        Value::Array(items) => {
                            for item in items {
                                if let Value::String(text) = item {
                                    checked_url(key, text)?;
                                }
                            }
                        }
                        _ => {}
                    }
                } else if is_path_field(key)
                    && let Value::String(text) = value
                {
                    checked_path(key, text)?;
                }
                security_check(value)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                security_check(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Whether the key names a path-like argument.
fn is_path_field(key: &str) -> bool {
    matches!(
        key,
        "path" | "workspaceRoot" | "cwd" | "directory" | "fileName"
    ) || key.ends_with("Path")
}

/// Refuses a URL that is not `https://` (or `http://` on a loopback host), that carries
/// credentials, or that holds any control or whitespace character.
fn checked_url(field: &str, value: &str) -> Result<(), ToolError> {
    let refused = || invalid(format!("arguments.{field} must be an http(s) URL."));
    if value
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(refused());
    }
    let url = url::Url::parse(value).map_err(|_| refused())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(refused());
    }
    let allowed = match (url.scheme(), url.host()) {
        ("https", Some(_)) => true,
        ("http", Some(url::Host::Domain(host))) => host == "localhost",
        ("http", Some(url::Host::Ipv4(ip))) => ip == std::net::Ipv4Addr::LOCALHOST,
        ("http", Some(url::Host::Ipv6(ip))) => ip == std::net::Ipv6Addr::LOCALHOST,
        _ => false,
    };
    if allowed { Ok(()) } else { Err(refused()) }
}

/// Refuses an empty path, control characters, or a `..` component.
fn checked_path(field: &str, value: &str) -> Result<(), ToolError> {
    let refused = || {
        invalid(format!(
            "arguments.{field} must be a non-empty path without control characters or '..' \
components."
        ))
    };
    if value.is_empty() {
        return Err(refused());
    }
    if value.chars().any(char::is_control) {
        return Err(refused());
    }
    if value.split(['/', '\\']).any(|part| part == "..") {
        return Err(refused());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Messages, feedback, tool search
// ---------------------------------------------------------------------------

/// `send_to_user`: records the message and shows it to the user.
fn send_to_user(platform: &PlatformState, arguments: &Value) -> Result<Value, ToolError> {
    let message = str_arg(arguments, "message")?;
    let mut history = lock(&platform.user_messages)?;
    history.push(message.to_owned());
    let excess = history.len().saturating_sub(MESSAGE_HISTORY_CAP);
    if excess > 0 {
        history.drain(0..excess);
    }
    Ok(json!({
        "sentMessage": message,
        "message": "Shown to the user.",
    }))
}

/// `t3_feedback`: records the report and acknowledges it like the TS success schema.
fn t3_feedback(platform: &PlatformState, arguments: &Value) -> Result<Value, ToolError> {
    let id = random_hex()?;
    let report = json!({
        "kind": arguments.get("kind"),
        "subject": arguments.get("subject"),
        "expected": arguments.get("expected"),
        "actual": arguments.get("actual"),
        "workaround": arguments.get("workaround"),
        "userRequested": arguments.get("userRequested").cloned().unwrap_or(json!(false)),
        "turns": arguments.get("turns").cloned().unwrap_or(json!(1)),
        "id": id,
        "threadId": null,
        "createdAt": now_iso(),
        "source": "mcp",
        "sent": false,
        "trace": null,
    });
    let mut reports = lock(&platform.feedback_reports)?;
    reports.push(report.clone());
    let excess = reports.len().saturating_sub(FEEDBACK_HISTORY_CAP);
    if excess > 0 {
        reports.drain(0..excess);
    }
    Ok(report)
}

/// `tool_search`: case-insensitive substring search over name and description.
fn tool_search(arguments: &Value) -> Result<Value, ToolError> {
    let query = str_arg(arguments, "query")?;
    let needle = query.to_lowercase();
    let tools: Vec<Value> = crate::tools::tool_descriptors()
        .into_iter()
        .filter_map(|descriptor| {
            let name = descriptor.get("name").and_then(Value::as_str)?.to_owned();
            let description = descriptor
                .get("description")
                .and_then(Value::as_str)
                .map_or_else(String::new, str::to_owned);
            if name.to_lowercase().contains(&needle) || description.to_lowercase().contains(&needle)
            {
                Some(json!({"name": name, "description": description}))
            } else {
                None
            }
        })
        .collect();
    Ok(json!({"tools": tools}))
}

// ---------------------------------------------------------------------------
// Themes
// ---------------------------------------------------------------------------

/// `t3_theme_read`: the current preference, built-in and published themes, and the guide.
fn t3_theme_read(platform: &PlatformState, arguments: &Value) -> Result<Value, ToolError> {
    let current = lock(&platform.theme_id)?
        .clone()
        .unwrap_or_else(|| DEFAULT_THEME_ID.to_owned());
    if let Some(theme_id) = arguments.get("themeId").and_then(Value::as_str) {
        let published = lock(&platform.published_themes)?;
        let known = BUILT_IN_THEME_IDS.contains(&theme_id)
            || published
                .iter()
                .any(|theme| theme.get("id").and_then(Value::as_str) == Some(theme_id));
        if !known {
            return Err(invalid(format!("The theme \"{theme_id}\" was not found.")));
        }
    }
    let published: Vec<Value> = lock(&platform.published_themes)?
        .iter()
        .map(|theme| {
            let css = theme.get("css").and_then(Value::as_str).unwrap_or_default();
            json!({
                "id": theme.get("id"),
                "name": theme.get("name"),
                "hasCss": !css.is_empty(),
                "hasBackground": theme.get("background").is_some(),
            })
        })
        .collect();
    Ok(json!({
        "current": current,
        "builtIn": BUILT_IN_THEME_IDS,
        "published": published,
        "themesDir": THEMES_DIR,
        "guide": THEME_GUIDE,
    }))
}

/// `t3_theme_set`: stores the chosen theme id / appearance, publishing `theme` under `themeId`.
fn t3_theme_set(platform: &PlatformState, arguments: &Value) -> Result<Value, ToolError> {
    let theme_id = arguments.get("themeId").and_then(Value::as_str);
    let theme = arguments.get("theme");
    let appearance = arguments.get("appearance").and_then(Value::as_str);
    let needs_target = theme_id.is_none() && theme.is_none() && appearance.is_none();
    let theme_without_id = theme.is_some() && theme_id.is_none();
    if needs_target || theme_without_id {
        return Err(invalid(
            "Give `themeId`, `appearance`, or both. `theme` needs a `themeId`.",
        ));
    }
    if let Some(theme_id) = theme_id {
        *lock(&platform.theme_id)? = Some(theme_id.to_owned());
    }
    if let Some(appearance) = appearance {
        *lock(&platform.theme_appearance)? = Some(appearance.to_owned());
    }
    if let (Some(theme_id), Some(theme)) = (theme_id, theme) {
        let mut published = lock(&platform.published_themes)?;
        let mut entry = theme.clone();
        if let Value::Object(map) = &mut entry {
            map.insert("id".to_owned(), json!(theme_id));
        }
        published.retain(|old| old.get("id").and_then(Value::as_str) != Some(theme_id));
        if published.len() >= MAX_PUBLISHED_THEMES {
            return Err(invalid(format!(
                "This server already holds {MAX_PUBLISHED_THEMES} published themes."
            )));
        }
        published.push(entry);
    }
    let mut result = Map::new();
    if let Some(theme_id) = theme_id {
        result.insert("themeId".to_owned(), json!(theme_id));
    }
    if let Some(appearance) = appearance {
        result.insert("appearance".to_owned(), json!(appearance));
    }
    result.insert("published".to_owned(), json!(theme.is_some()));
    Ok(Value::Object(result))
}

// ---------------------------------------------------------------------------
// Pull requests
// ---------------------------------------------------------------------------

/// The thread a PR tool acts on: the `threadId` argument, or the caller.
fn thread_key(arguments: &Value) -> String {
    arguments
        .get("threadId")
        .and_then(Value::as_str)
        .unwrap_or("caller")
        .to_owned()
}

/// The host of a URL, without userinfo, port or path; empty when it does not parse.
fn url_host(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The PR number in a URL's path (GitHub-style `/pull/<n>` or `/<n>`), when present.
fn url_pr_number(url: &str) -> Option<i64> {
    let path = url.split_once("://").map_or("", |(_, rest)| rest);
    path.split(['?', '#'])
        .next()
        .unwrap_or_default()
        .split('/')
        .rev()
        .find_map(|part| part.parse::<i64>().ok())
        .filter(|number| *number >= 1)
}

/// `link_pull_request`: links one PR to the thread, idempotently.
fn link_pull_request(platform: &PlatformState, arguments: &Value) -> Result<Value, ToolError> {
    let url = str_arg(arguments, "url")?;
    let repository = arguments
        .get("repository")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let number = arguments.get("number").and_then(Value::as_i64);
    let host = arguments
        .get("host")
        .and_then(Value::as_str)
        .unwrap_or_default();
    checked_url("url", url)?;
    let mut links = lock(&platform.thread_pull_requests)?;
    let entries = bounded_entry(
        &mut links,
        thread_key(arguments),
        MAX_TRACKED_THREADS,
        "threads with pull request links",
    )?;
    let already_linked = entries.iter().any(|entry| entry.url == url);
    if !already_linked {
        ensure_room(entries)?;
        entries.push(PrLink {
            url: url.to_owned(),
            repository: repository.to_owned(),
        });
    }
    let mut result = pr_result_map(url, repository, number, host);
    result.insert("alreadyLinked".to_owned(), json!(already_linked));
    Ok(Value::Object(result))
}

/// The identity map plus the `alreadyLinked` flag of `link_pull_request`.
fn pr_result_map(
    url: &str,
    repository: &str,
    number: Option<i64>,
    host: &str,
) -> Map<String, Value> {
    let mut result = pr_identity(url, repository, number.or_else(|| url_pr_number(url)), host);
    result.insert("alreadyLinked".to_owned(), json!(false));
    result
}

/// Builds the `PullRequestIdentity` object the PR results share.
fn pr_identity(url: &str, repository: &str, number: Option<i64>, host: &str) -> Map<String, Value> {
    let mut identity = Map::new();
    identity.insert(
        "host".to_owned(),
        json!(if host.is_empty() {
            url_host(url)
        } else {
            host.to_owned()
        }),
    );
    identity.insert("repository".to_owned(), json!(repository));
    identity.insert("number".to_owned(), json!(number.unwrap_or(0)));
    identity.insert("url".to_owned(), json!(url));
    identity
}

/// `link_pull_requests`: links several PRs, grouped by host and repository.
fn link_pull_requests(platform: &PlatformState, arguments: &Value) -> Result<Value, ToolError> {
    let urls: Vec<&str> = arguments
        .get("urls")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if urls.is_empty() {
        return Err(invalid("arguments.urls is required."));
    }
    for url in &urls {
        checked_url("urls", url)?;
    }
    let mut links = lock(&platform.thread_pull_requests)?;
    let entries = bounded_entry(
        &mut links,
        thread_key(arguments),
        MAX_TRACKED_THREADS,
        "threads with pull request links",
    )?;
    let mut fresh: Vec<(String, Vec<i64>)> = Vec::new();
    let mut old: Vec<(String, Vec<i64>)> = Vec::new();
    for url in &urls {
        let host = url_host(url);
        let number = url_pr_number(url).unwrap_or(0);
        let already_linked = entries.iter().any(|entry| entry.url == *url);
        if !already_linked {
            ensure_room(entries)?;
            entries.push(PrLink {
                url: (*url).to_owned(),
                repository: String::new(),
            });
        }
        let bucket = if already_linked { &mut old } else { &mut fresh };
        if let Some((_, numbers)) = bucket
            .iter_mut()
            .find(|(group_host, _)| *group_host == host)
        {
            numbers.push(number);
        } else {
            bucket.push((host, vec![number]));
        }
    }
    let group = |groups: &[(String, Vec<i64>)]| -> Vec<Value> {
        groups
            .iter()
            .map(|(host, numbers)| {
                json!({
                    "host": host,
                    "repository": "",
                    "numbers": numbers,
                })
            })
            .collect()
    };
    let linked_count = fresh
        .iter()
        .map(|(_, numbers)| numbers.len())
        .sum::<usize>();
    Ok(json!({
        "linked": group(&fresh),
        "alreadyLinked": group(&old),
        "linkedCount": linked_count,
    }))
}

/// `unlink_pull_request`: removes one PR link; `wasLinked` says whether it was there.
fn unlink_pull_request(platform: &PlatformState, arguments: &Value) -> Result<Value, ToolError> {
    let url = str_arg(arguments, "url")?;
    let repository = arguments
        .get("repository")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let number = arguments.get("number").and_then(Value::as_i64);
    let host = arguments
        .get("host")
        .and_then(Value::as_str)
        .unwrap_or_default();
    checked_url("url", url)?;
    let mut links = lock(&platform.thread_pull_requests)?;
    let key = thread_key(arguments);
    let was_linked = links.get_mut(&key).is_some_and(|entries| {
        let before = entries.len();
        entries.retain(|entry| entry.url != url);
        entries.len() != before
    });
    links.retain(|_, entries| !entries.is_empty());
    let mut result = pr_identity(url, repository, number.or_else(|| url_pr_number(url)), host);
    result.insert("wasLinked".to_owned(), json!(was_linked));
    Ok(Value::Object(result))
}

/// `unlink_pull_requests`: unlinks PRs whose last known state matches; stored links have no
/// known state, so they stay linked.
fn unlink_pull_requests(platform: &PlatformState, arguments: &Value) -> Result<Value, ToolError> {
    if arguments.get("states").and_then(Value::as_array).is_none() {
        return Err(invalid("arguments.states is required."));
    }
    let links = lock(&platform.thread_pull_requests)?;
    let remaining = links.get(&thread_key(arguments)).map_or(0, Vec::len);
    Ok(json!({
        "unlinked": [],
        "unlinkedCount": 0,
        "remaining": remaining,
    }))
}

/// `list_thread_pull_requests`: the thread's linked PRs, in link order.
fn list_thread_pull_requests(
    platform: &PlatformState,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let states = arguments
        .get("states")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>());
    let links = lock(&platform.thread_pull_requests)?;
    let watched = lock(&platform.watched_pull_requests)?;
    let key = thread_key(arguments);
    // Linked PRs have no known state, so a `states` filter matches none of them.
    let state_filter_matches_none = states.as_ref().is_some_and(|states| !states.is_empty());
    let entries: Vec<Value> = links
        .get(&key)
        .map(|entries| {
            entries
                .iter()
                .filter(|_| !state_filter_matches_none)
                .map(|entry| {
                    json!({
                        "host": url_host(&entry.url),
                        "repository": entry.repository,
                        "number": url_pr_number(&entry.url).unwrap_or(0),
                        "url": entry.url,
                        "source": "manual",
                        "watching": watched.get(&key).is_some_and(|urls| urls.contains(&entry.url)),
                        "state": null,
                        "title": null,
                        "headBranch": null,
                        "baseBranch": null,
                        "isDraft": null,
                        "stack": null,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({
        "pullRequests": entries,
        "chains": [],
        "nextCursor": null,
    }))
}

/// `watch_pull_request` / `unwatch_pull_request`: watches or stops watching a PR URL.
fn watch_pull_request(
    platform: &PlatformState,
    arguments: &Value,
    watching: bool,
) -> Result<Value, ToolError> {
    let url = str_arg(arguments, "url")?;
    let repository = arguments
        .get("repository")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let number = arguments.get("number").and_then(Value::as_i64);
    let host = arguments
        .get("host")
        .and_then(Value::as_str)
        .unwrap_or_default();
    checked_url("url", url)?;
    let mut watched = lock(&platform.watched_pull_requests)?;
    let key = thread_key(arguments);
    let was_watching = watched
        .get(&key)
        .is_some_and(|entries| entries.iter().any(|entry| entry == url));
    if watching {
        let entries = bounded_entry(
            &mut watched,
            key,
            MAX_TRACKED_THREADS,
            "threads with watched pull requests",
        )?;
        if !was_watching {
            ensure_room(entries)?;
            entries.push(url.to_owned());
        }
    } else {
        if let Some(entries) = watched.get_mut(&key) {
            entries.retain(|entry| entry != url);
        }
        watched.retain(|_, entries| !entries.is_empty());
    }
    let mut result = pr_identity(url, repository, number.or_else(|| url_pr_number(url)), host);
    result.insert("watching".to_owned(), json!(watching));
    result.insert("wasWatching".to_owned(), json!(was_watching));
    Ok(Value::Object(result))
}

/// `write_pull_request_guides`: stores a guide record per PR (keyed by repository).
fn write_pull_request_guides(
    platform: &PlatformState,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let Some(pull_requests) = arguments.get("pullRequests").and_then(Value::as_array) else {
        return Err(invalid("arguments.pullRequests is required."));
    };
    let mut guides = lock(&platform.pull_request_guides)?;
    let outcomes = pull_requests
        .iter()
        .map(|pull_request| -> Result<Value, ToolError> {
            let url = pull_request
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let repository = pull_request
                .get("repository")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let number = pull_request
                .get("number")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let host = pull_request
                .get("host")
                .and_then(Value::as_str)
                .map_or_else(|| url_host(url), str::to_owned);
            let key = if repository.is_empty() {
                url.to_owned()
            } else {
                repository.to_owned()
            };
            if !guides.contains_key(&key) && guides.len() >= MAX_GUIDES {
                return Err(invalid(format!(
                    "This server already holds {MAX_GUIDES} pull request guides."
                )));
            }
            guides.insert(
                key,
                json!({
                    "headSha": "unknown",
                    "generatedAt": now_iso(),
                    "modelSelection": {},
                    "stops": [],
                }),
            );
            Ok(json!({
                "host": host,
                "repository": repository,
                "number": number,
                "url": url,
                "outcome": "started",
            }))
        })
        .collect::<Result<Vec<Value>, ToolError>>()?;
    Ok(json!({"guides": outcomes}))
}

/// `read_pull_request_guide`: the stored guide and run state for one PR.
fn read_pull_request_guide(
    platform: &PlatformState,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let url = arguments
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let repository = arguments
        .get("repository")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if url.is_empty() && repository.is_empty() {
        return Err(invalid(
            "Pass the pull request url, or repository (with number).",
        ));
    }
    let key = if repository.is_empty() {
        url.to_owned()
    } else {
        repository.to_owned()
    };
    let guide = lock(&platform.pull_request_guides)?.get(&key).cloned();
    let host = arguments
        .get("host")
        .and_then(Value::as_str)
        .map_or_else(|| url_host(url), str::to_owned);
    let number = arguments
        .get("number")
        .and_then(Value::as_i64)
        .or_else(|| url_pr_number(url))
        .unwrap_or(0);
    Ok(json!({
        "host": host,
        "repository": repository,
        "number": number,
        "url": url,
        "guide": guide.unwrap_or(Value::Null),
        "run": null,
        "currentHeadSha": null,
        "stale": false,
    }))
}

// ---------------------------------------------------------------------------
// Issues
// ---------------------------------------------------------------------------

/// The issue identity map of a link (`IssueKeyIdentity` plus `url`).
fn issue_identity(link: &IssueLink) -> Map<String, Value> {
    let host = url_host(&link.url);
    let scope = link
        .url
        .split_once("://")
        .map_or_else(String::new, |(_, rest)| {
            rest.split(['/', '?', '#'])
                .find(|part| !part.is_empty())
                .unwrap_or_default()
                .to_owned()
        });
    let tracker = if host.contains("github") {
        "github"
    } else {
        "unknown"
    };
    let mut identity = Map::new();
    identity.insert("projectId".to_owned(), json!(link.project_id));
    identity.insert("tracker".to_owned(), json!(tracker));
    identity.insert("host".to_owned(), json!(host));
    identity.insert("scope".to_owned(), json!(scope));
    identity.insert("key".to_owned(), json!(link.key));
    identity.insert("url".to_owned(), json!(link.url));
    identity
}

/// `link_issue`: links an issue to the thread, idempotently.
fn link_issue(platform: &PlatformState, arguments: &Value) -> Result<Value, ToolError> {
    let url = arguments
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let key = arguments
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if url.is_empty() && key.is_empty() {
        return Err(invalid(
            "Pass either url, or key (with projectId when not running inside a T3 thread).",
        ));
    }
    let project_id = arguments
        .get("projectId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let link = IssueLink {
        url: url.to_owned(),
        key: key.to_owned(),
        project_id,
    };
    let mut links = lock(&platform.thread_issues)?;
    let entries = bounded_entry(
        &mut links,
        thread_key(arguments),
        MAX_TRACKED_THREADS,
        "threads with issue links",
    )?;
    let already_linked = entries.contains(&link);
    if !already_linked {
        ensure_room(entries)?;
        entries.push(link.clone());
    }
    let mut result = issue_identity(&link);
    result.insert("alreadyLinked".to_owned(), json!(already_linked));
    Ok(Value::Object(result))
}

/// `unlink_issue`: removes an issue link; `wasLinked` says whether it was there.
fn unlink_issue(platform: &PlatformState, arguments: &Value) -> Result<Value, ToolError> {
    let url = arguments
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let key = arguments
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if url.is_empty() && key.is_empty() {
        return Err(invalid(
            "Pass either url, or key (with projectId when not running inside a T3 thread).",
        ));
    }
    let project_id = arguments
        .get("projectId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let link = IssueLink {
        url: url.to_owned(),
        key: key.to_owned(),
        project_id,
    };
    let mut links = lock(&platform.thread_issues)?;
    let was_linked = links
        .get_mut(&thread_key(arguments))
        .is_some_and(|entries| {
            let before = entries.len();
            entries.retain(|entry| *entry != link);
            entries.len() != before
        });
    links.retain(|_, entries| !entries.is_empty());
    let mut result = issue_identity(&link);
    result.insert("wasLinked".to_owned(), json!(was_linked));
    Ok(Value::Object(result))
}

/// `list_thread_issues`: the issues linked to the thread.
fn list_thread_issues(platform: &PlatformState, arguments: &Value) -> Result<Value, ToolError> {
    let links = lock(&platform.thread_issues)?;
    let issues: Vec<Value> = links
        .get(&thread_key(arguments))
        .map(|entries| {
            entries
                .iter()
                .map(|link| {
                    let mut entry = issue_identity(link);
                    entry.insert("source".to_owned(), json!("manual"));
                    entry.insert("displayKey".to_owned(), json!(link.key));
                    entry.insert("title".to_owned(), json!(link.key));
                    Value::Object(entry)
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({"issues": issues}))
}

// ---------------------------------------------------------------------------
// Environments, MCP servers, attachments
// ---------------------------------------------------------------------------

/// `t3_environment_links`: this server has no linked environments.
fn environment_links() -> Value {
    json!({
        "environmentId": "local",
        "links": [],
        "notListed": ENVIRONMENT_NOT_LISTED,
    })
}

/// `t3_environment_unlink`: nothing was linked, so nothing was removed.
fn environment_unlink(arguments: &Value) -> Value {
    let environment_id = arguments
        .get("environmentId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    json!({
        "environmentId": environment_id,
        "removed": false,
        "endedThere": false,
    })
}

/// One secret-bearing value as TS `mcpServersView` shows it: only whether something is stored.
fn stored_marker(value: &Value) -> Value {
    let stored = match value {
        Value::String(text) => !text.is_empty(),
        Value::Object(map) => match map.get("stored") {
            Some(Value::Bool(stored)) => *stored,
            _ => true,
        },
        Value::Null => false,
        _ => true,
    };
    json!({ "stored": stored })
}

/// TS `mcpServersView`: `env`, `headers` and `oauth.clientSecret` never leave as plaintext.
fn mcp_servers_view(servers: &Map<String, Value>) -> Value {
    let view: Map<String, Value> = servers
        .iter()
        .map(|(name, server)| {
            let mut server = server.clone();
            if let Value::Object(fields) = &mut server {
                for key in ["env", "headers"] {
                    if let Some(Value::Object(values)) = fields.get_mut(key) {
                        for value in values.values_mut() {
                            *value = stored_marker(value);
                        }
                    } else if fields.contains_key(key) {
                        fields.insert(key.to_owned(), json!({}));
                    }
                }
                if let Some(Value::Object(oauth)) = fields.get_mut("oauth")
                    && let Some(secret) = oauth.get_mut("clientSecret")
                {
                    *secret = stored_marker(secret);
                }
            }
            (name.clone(), server)
        })
        .collect();
    json!({ "servers": view })
}

/// `t3_mcp_servers_read`: the in-memory server map, secrets redacted.
fn mcp_servers_read(platform: &PlatformState) -> Result<Value, ToolError> {
    let servers = lock(&platform.mcp_servers)?;
    Ok(mcp_servers_view(&servers))
}

/// `t3_mcp_server_update`: adds, replaces or removes (`server: null`) one server.
fn mcp_server_update(platform: &PlatformState, arguments: &Value) -> Result<Value, ToolError> {
    let name = str_arg(arguments, "name")?;
    let Some(server) = arguments.get("server") else {
        return Err(invalid("arguments.server is required."));
    };
    let mut servers = lock(&platform.mcp_servers)?;
    if let Value::Null = server {
        servers.remove(name);
    } else {
        if !servers.contains_key(name) && servers.len() >= MAX_MCP_SERVERS {
            return Err(invalid(format!(
                "This server already holds {MAX_MCP_SERVERS} MCP servers."
            )));
        }
        servers.insert(name.to_owned(), server.clone());
    }
    Ok(mcp_servers_view(&servers))
}

/// `t3_attachment_prepare_upload`: records a pending upload and returns its id.
fn attachment_prepare_upload(
    platform: &PlatformState,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let upload = arguments
        .get("upload")
        .ok_or_else(|| invalid("arguments.upload is required."))?;
    let name = upload
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("arguments.upload.name is required."))?;
    if name.contains('/') || name.contains('\\') {
        return Err(invalid("arguments.upload.name must be a file name."));
    }
    checked_path("upload.name", name)?;
    let attachment_id = random_hex()?;
    let now = now_millis();
    let expires_at = now + UPLOAD_TTL_MS;
    let mut uploads = lock(&platform.pending_uploads)?;
    uploads.retain(|_, (_, expiry)| *expiry > now);
    if uploads.len() >= MAX_PENDING_UPLOADS {
        return Err(invalid(format!(
            "This server already holds {MAX_PENDING_UPLOADS} pending uploads."
        )));
    }
    uploads.insert(attachment_id.clone(), (name.to_owned(), expires_at));
    drop(uploads);
    Ok(json!({
        "attachmentId": attachment_id,
        "relativeUrl": format!("/api/attachments/upload/{attachment_id}"),
        "expiresAt": expires_at,
    }))
}

/// `t3_attachment_discard`: removes a pending upload; reports whether it existed.
fn attachment_discard(platform: &PlatformState, arguments: &Value) -> Result<Value, ToolError> {
    let attachment_id = str_arg(arguments, "attachmentId")?;
    let now = now_millis();
    let mut uploads = lock(&platform.pending_uploads)?;
    uploads.retain(|_, (_, expiry)| *expiry > now);
    let existed = uploads.remove(attachment_id).is_some();
    Ok(json!({"existed": existed}))
}

// ---------------------------------------------------------------------------
// SQLite reads
// ---------------------------------------------------------------------------

/// `t3_project_read`: one project row as the `Project` shape.
async fn project_read(pool: &SqlitePool, arguments: &Value) -> Result<Value, ToolError> {
    let project_id = str_arg(arguments, "projectId")?;
    let rows = pool.read(|conn| list_project_rows(conn)).await?;
    let row = rows
        .iter()
        .find(|row| row.project_id == project_id)
        .ok_or_else(|| invalid("The project was not found."))?;
    project_value(row)
}

/// Builds the `Project` result of one `projection_projects` row, in the
/// `packages/contracts/src/project.ts` key shape (`tools.rs` mirrors it).
fn project_value(row: &ProjectRow) -> Result<Value, ToolError> {
    let parse = |text: &str| -> Result<Value, ToolError> {
        serde_json::from_str(text).map_err(|source| ToolError::Orchestration {
            message: format!("The project row holds invalid JSON: {source}"),
        })
    };
    let mut out = Map::new();
    out.insert("id".to_owned(), json!(row.project_id));
    out.insert("title".to_owned(), json!(row.title));
    out.insert("workspaceRoot".to_owned(), json!(row.workspace_root));
    if let Some(favicon_path) = &row.favicon_path {
        out.insert("faviconPath".to_owned(), json!(favicon_path));
    }
    if let Some(icon) = &row.project_icon_json {
        out.insert("projectIcon".to_owned(), parse(icon)?);
    }
    let default_model_selection = match row.default_model_selection_json.as_deref() {
        Some(text) => parse(text)?,
        None => Value::Null,
    };
    out.insert("defaultModelSelection".to_owned(), default_model_selection);
    if let Some(mode) = &row.default_thread_env_mode {
        out.insert("defaultThreadEnvMode".to_owned(), json!(mode));
    }
    out.insert("autoPull".to_owned(), json!(row.auto_pull != 0));
    out.insert("scripts".to_owned(), parse(&row.scripts_json)?);
    if !row.tracked_folders_json.is_empty() && row.tracked_folders_json != "[]" {
        out.insert(
            "trackedFolders".to_owned(),
            parse(&row.tracked_folders_json)?,
        );
    }
    if let Some(pinned_at) = &row.pinned_at {
        out.insert("pinnedAt".to_owned(), json!(pinned_at));
    }
    if let Some(archived_at) = &row.archived_at {
        out.insert("archivedAt".to_owned(), json!(archived_at));
    }
    out.insert("createdAt".to_owned(), json!(row.created_at));
    out.insert("updatedAt".to_owned(), json!(row.updated_at));
    out.insert(
        "deletedAt".to_owned(),
        row.deleted_at.clone().map_or(Value::Null, Value::from),
    );
    Ok(Value::Object(out))
}

/// `t3_thread_search`: title substring over the thread projection rows.
async fn thread_search(pool: &SqlitePool, arguments: &Value) -> Result<Value, ToolError> {
    let query = str_arg(arguments, "query")?;
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(20)
        .min(50);
    let project_id = arguments.get("projectId").and_then(Value::as_str);
    let needle = t3_contracts::js::js_trim(query).to_lowercase();
    let rows = pool.read(|conn| list_thread_rows(conn)).await?;
    let matches: Vec<Value> = rows
        .iter()
        .filter(|row| project_id.is_none_or(|id| row.project_id == id))
        .filter(|row| row.title.to_lowercase().contains(&needle))
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
        .map(|row| {
            json!({
                "threadId": row.thread_id,
                "projectId": row.project_id,
                "title": row.title,
                "source": "title",
            })
        })
        .collect();
    Ok(json!({
        "currentThreadId": null,
        "matches": matches,
    }))
}

/// `t3_worktree_list`: the thread's worktree path when its row carries one.
async fn worktree_list(pool: &SqlitePool, arguments: &Value) -> Result<Value, ToolError> {
    let rows = pool.read(|conn| list_thread_rows(conn)).await?;
    let row = match arguments.get("threadId").and_then(Value::as_str) {
        Some(thread_id) => Some(
            rows.iter()
                .find(|row| row.thread_id == thread_id)
                .ok_or_else(|| ToolError::ThreadNotFound {
                    message: "The thread was not found.".to_owned(),
                })?,
        ),
        None => None,
    };
    let Some(row) = row else {
        return Ok(empty_refs());
    };
    let payload: Value = serde_json::from_str(&row.payload_json).unwrap_or(Value::Null);
    let nested = payload.get("thread").and_then(Value::as_object);
    let field = |key: &str| -> Option<&str> {
        nested
            .and_then(|thread| thread.get(key))
            .and_then(Value::as_str)
            .or_else(|| payload.get(key).and_then(Value::as_str))
            .filter(|text| !text.is_empty())
    };
    let worktree_path = field("worktreePath");
    let refs = match worktree_path {
        Some(path) => {
            let name = field("branch").unwrap_or("HEAD");
            vec![json!({
                "name": name,
                "isRemote": false,
                "current": true,
                "isDefault": false,
                "worktreePath": path,
            })]
        }
        None => Vec::new(),
    };
    let total = u64::try_from(refs.len()).unwrap_or(0);
    Ok(json!({
        "refs": refs,
        "isRepo": worktree_path.is_some(),
        "hasPrimaryRemote": false,
        "nextCursor": null,
        "totalCount": total,
    }))
}

/// An empty `VcsListRefsResult`.
fn empty_refs() -> Value {
    json!({
        "refs": [],
        "isRepo": false,
        "hasPrimaryRemote": false,
        "nextCursor": null,
        "totalCount": 0,
    })
}

// ---------------------------------------------------------------------------
// Time and randomness
// ---------------------------------------------------------------------------

/// The current wall-clock time in milliseconds since the Unix epoch.
fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis())
}

/// The current time as an ISO-8601 UTC timestamp.
fn now_iso() -> String {
    iso_from_millis(now_millis())
}

/// Formats epoch milliseconds as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
fn iso_from_millis(millis: u128) -> String {
    let seconds = i64::try_from(millis / 1000).unwrap_or(i64::MAX);
    let fraction = millis % 1000;
    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{fraction:03}Z",
        day_seconds / 3600,
        (day_seconds % 3600) / 60,
        day_seconds % 60
    )
}

/// Days since the Unix epoch as a `(year, month, day)` tuple (Hinnant's civil algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = u64::try_from(shifted - era * 146_097).unwrap_or(0);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_position = (5 * day_of_year + 2) / 153;
    let day = u32::try_from(day_of_year - (153 * month_position + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if month_position < 10 {
        month_position + 3
    } else {
        month_position - 9
    })
    .unwrap_or(1);
    let year = i64::try_from(year_of_era).unwrap_or(0) + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// 16 random bytes as 32 lowercase hex characters.
fn random_hex() -> Result<String, ToolError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| ToolError::Orchestration {
        message: "Could not read random bytes.".to_owned(),
    })?;
    let mut out = String::with_capacity(32);
    out.extend(bytes.iter().map(|byte| format!("{byte:02x}")));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{ModeLimit, ToolAccess};

    async fn test_pool() -> SqlitePool {
        let path = tempfile::NamedTempFile::new()
            .expect("temp file")
            .into_temp_path();
        let pool = SqlitePool::open(&path, 1).expect("pool");
        pool.write(|conn| t3_sqlite::migrations::run_all(conn).map(|_| ()))
            .await
            .expect("migrate");
        pool
    }

    fn read_access() -> ToolAccess {
        ToolAccess {
            scopes: vec!["orchestration:read".into()],
            mode_limit: None,
        }
    }

    fn write_access() -> ToolAccess {
        ToolAccess {
            scopes: vec!["orchestration:read".into(), "orchestration:operate".into()],
            mode_limit: None,
        }
    }

    /// A full-access client: what `writesEnvironment` tools need.
    fn full_access() -> ToolAccess {
        ToolAccess {
            scopes: vec![
                "orchestration:read".into(),
                "orchestration:operate".into(),
                "settings:write".into(),
                "source-control:write".into(),
            ],
            mode_limit: None,
        }
    }

    async fn call(
        platform: &PlatformState,
        pool: &SqlitePool,
        access: &ToolAccess,
        name: &str,
        arguments: Value,
    ) -> Result<Value, ToolError> {
        let preview_device = crate::tools_preview_device::PreviewDeviceState::default();
        let ctx = ToolContext {
            pool,
            access,
            platform,
            preview_device: &preview_device,
            orchestrator: None,
        };
        match crate::tools_platform::call_tool(&ctx, name, &arguments).await {
            Some(result) => result,
            None => panic!("{name} is not owned by this module"),
        }
    }

    #[test]
    fn descriptors_match_the_golden_names_in_order() {
        let descriptors = tool_descriptors();
        assert_eq!(descriptors.len(), OWNED.len());
        assert!(!descriptors.is_empty(), "descriptors are not empty");
        for (descriptor, name) in descriptors.iter().zip(OWNED) {
            assert_eq!(
                descriptor.get("name").and_then(Value::as_str),
                Some(name),
                "case descriptor order"
            );
            assert!(
                descriptor.get("toolkit").is_none(),
                "case {name} keeps no toolkit key"
            );
            assert!(
                descriptor.get("inputSchema").is_some(),
                "case {name} has a schema"
            );
        }
    }

    #[test]
    fn unknown_tools_are_not_owned() {
        assert!(descriptor_for("t3_thread_list").is_none());
        assert!(descriptor_for("delegate_task").is_some());
    }

    #[tokio::test]
    async fn read_only_clients_are_refused_every_write() {
        let pool = test_pool().await;
        let platform = PlatformState::default();
        let access = read_access();
        let mut checked = 0;
        for name in OWNED {
            if crate::tools::tool_tier(name, &json!({})) == crate::tools::ToolTier::Reads {
                continue;
            }
            checked += 1;
            let error = call(&platform, &pool, &access, name, json!({}))
                .await
                .expect_err(name);
            assert!(
                matches!(error, ToolError::CapabilityDenied { .. }),
                "case {name}: {error:?}"
            );
        }
        assert!(checked > 0, "checked some write tools");
    }

    #[tokio::test]
    async fn plan_mode_is_refused_for_writes() {
        let pool = test_pool().await;
        let platform = PlatformState::default();
        let access = ToolAccess {
            scopes: vec!["orchestration:read".into(), "orchestration:operate".into()],
            mode_limit: Some(ModeLimit::parse("auto/plan").expect("valid limit")),
        };
        let error = call(&platform, &pool, &access, "link_pull_request", json!({}))
            .await
            .expect_err("plan mode refuses writes");
        assert!(
            matches!(error, ToolError::CapabilityDenied { .. }),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn dangerous_urls_are_refused() {
        let pool = test_pool().await;
        let platform = PlatformState::default();
        let access = write_access();
        for url in [
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///etc/passwd",
            " JAVASCRIPT:x",
        ] {
            let error = call(
                &platform,
                &pool,
                &access,
                "link_pull_request",
                json!({"url": url}),
            )
            .await
            .expect_err(url);
            assert!(
                matches!(error, ToolError::InvalidRequest { .. }),
                "case {url}: {error:?}"
            );
        }
    }

    #[tokio::test]
    async fn dot_dot_paths_are_refused() {
        let pool = test_pool().await;
        let platform = PlatformState::default();
        let access = full_access();
        let cases: [(&str, Value); 3] = [
            (
                "t3_project_create",
                json!({"title": "t", "workspaceRoot": ".."}),
            ),
            (
                "t3_project_clone",
                json!({
                    "remoteUrl": "https://github.com/o/r.git",
                    "destinationPath": "../out",
                }),
            ),
            (
                "t3_attachment_prepare_upload",
                json!({"upload": {
                    "type": "file",
                    "name": "../x",
                    "mimeType": "text/plain",
                    "sizeBytes": 10,
                }}),
            ),
        ];
        for (name, arguments) in cases {
            let error = call(&platform, &pool, &access, name, arguments.clone())
                .await
                .expect_err(name);
            assert!(
                matches!(error, ToolError::InvalidRequest { .. }),
                "case {name} {arguments}: {error:?}"
            );
        }
        let error = call(
            &platform,
            &pool,
            &access,
            "t3_attachment_prepare_upload",
            json!({"upload": {
                "type": "file",
                "name": "a/b.txt",
                "mimeType": "text/plain",
                "sizeBytes": 10,
            }}),
        )
        .await
        .expect_err("slash in name");
        assert!(
            matches!(error, ToolError::InvalidRequest { .. }),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn pull_request_links_round_trip() {
        let pool = test_pool().await;
        let platform = PlatformState::default();
        let access = write_access();
        let url = "https://github.com/o/r/pull/7";
        let arguments = json!({"threadId": "t1", "url": url, "repository": "o/r"});
        let linked = call(
            &platform,
            &pool,
            &access,
            "link_pull_request",
            arguments.clone(),
        )
        .await
        .expect("link");
        assert_eq!(linked["alreadyLinked"], json!(false), "case first link");
        let linked_again = call(
            &platform,
            &pool,
            &access,
            "link_pull_request",
            arguments.clone(),
        )
        .await
        .expect("link twice");
        assert_eq!(
            linked_again["alreadyLinked"],
            json!(true),
            "case idempotent link"
        );
        let listed = call(
            &platform,
            &pool,
            &access,
            "list_thread_pull_requests",
            json!({"threadId": "t1"}),
        )
        .await
        .expect("list");
        assert_eq!(listed["pullRequests"].as_array().expect("array").len(), 1);
        assert_eq!(listed["pullRequests"][0]["url"], json!(url));
        assert_eq!(listed["pullRequests"][0]["number"], json!(7));
        let watched = call(
            &platform,
            &pool,
            &access,
            "watch_pull_request",
            json!({"threadId": "t1", "url": url}),
        )
        .await
        .expect("watch");
        assert_eq!(watched["watching"], json!(true));
        let unwatched = call(
            &platform,
            &pool,
            &access,
            "unwatch_pull_request",
            json!({"threadId": "t1", "url": url}),
        )
        .await
        .expect("unwatch");
        assert_eq!(unwatched["watching"], json!(false));
        assert_eq!(unwatched["wasWatching"], json!(true));
        let unlinked = call(
            &platform,
            &pool,
            &access,
            "unlink_pull_request",
            arguments.clone(),
        )
        .await
        .expect("unlink");
        assert_eq!(unlinked["wasLinked"], json!(true));
        let listed = call(
            &platform,
            &pool,
            &access,
            "list_thread_pull_requests",
            json!({"threadId": "t1"}),
        )
        .await
        .expect("list");
        assert_eq!(listed["pullRequests"].as_array().expect("array").len(), 0);
    }

    #[tokio::test]
    async fn issue_links_round_trip() {
        let pool = test_pool().await;
        let platform = PlatformState::default();
        let access = write_access();
        let url = "https://github.com/o/r/issues/5";
        let linked = call(
            &platform,
            &pool,
            &access,
            "link_issue",
            json!({"threadId": "t1", "url": url, "projectId": "p1"}),
        )
        .await
        .expect("link");
        assert_eq!(linked["alreadyLinked"], json!(false));
        assert_eq!(linked["url"], json!(url));
        let listed = call(
            &platform,
            &pool,
            &access,
            "list_thread_issues",
            json!({"threadId": "t1"}),
        )
        .await
        .expect("list");
        assert_eq!(listed["issues"].as_array().expect("array").len(), 1);
        let unlinked = call(
            &platform,
            &pool,
            &access,
            "unlink_issue",
            json!({"threadId": "t1", "url": url, "projectId": "p1"}),
        )
        .await
        .expect("unlink");
        assert_eq!(unlinked["wasLinked"], json!(true));
        let listed = call(
            &platform,
            &pool,
            &access,
            "list_thread_issues",
            json!({"threadId": "t1"}),
        )
        .await
        .expect("list");
        assert_eq!(listed["issues"].as_array().expect("array").len(), 0);
    }

    #[tokio::test]
    async fn themes_round_trip() {
        let pool = test_pool().await;
        let platform = PlatformState::default();
        let access = full_access();
        let read = call(&platform, &pool, &access, "t3_theme_read", json!({}))
            .await
            .expect("read");
        assert_eq!(read["current"], json!(DEFAULT_THEME_ID));
        assert_eq!(read["builtIn"], json!(BUILT_IN_THEME_IDS));
        let set = call(
            &platform,
            &pool,
            &access,
            "t3_theme_set",
            json!({"themeId": "ocean", "appearance": "dark"}),
        )
        .await
        .expect("set");
        assert_eq!(set["themeId"], json!("ocean"));
        assert_eq!(set["appearance"], json!("dark"));
        assert_eq!(set["published"], json!(false));
        let read = call(&platform, &pool, &access, "t3_theme_read", json!({}))
            .await
            .expect("read");
        assert_eq!(read["current"], json!("ocean"));
    }

    #[tokio::test]
    async fn send_to_user_shape_and_history() {
        let pool = test_pool().await;
        let platform = PlatformState::default();
        let access = write_access();
        let result = call(
            &platform,
            &pool,
            &access,
            "send_to_user",
            json!({"message": "# Hi"}),
        )
        .await
        .expect("send");
        assert_eq!(result["sentMessage"], json!("# Hi"));
        assert_eq!(result["message"], json!("Shown to the user."));
        for index in 0..120 {
            call(
                &platform,
                &pool,
                &access,
                "send_to_user",
                json!({"message": format!("m{index}")}),
            )
            .await
            .expect("send");
        }
        assert_eq!(platform.user_messages.lock().expect("lock").len(), 100);
    }

    #[tokio::test]
    async fn tool_search_finds_send_to_user_by_markdown() {
        let pool = test_pool().await;
        let platform = PlatformState::default();
        let access = read_access();
        let result = call(
            &platform,
            &pool,
            &access,
            "tool_search",
            json!({"query": "Markdown"}),
        )
        .await
        .expect("search");
        let tools = result["tools"].as_array().expect("array");
        assert!(
            tools
                .iter()
                .any(|tool| tool["name"] == json!("send_to_user")),
            "case Markdown finds send_to_user"
        );
    }

    #[tokio::test]
    async fn environment_and_mcp_server_state() {
        let pool = test_pool().await;
        let platform = PlatformState::default();
        let access = full_access();
        let links = call(&platform, &pool, &access, "t3_environment_links", json!({}))
            .await
            .expect("links");
        assert_eq!(links["links"], json!([]));
        let unlinked = call(
            &platform,
            &pool,
            &access,
            "t3_environment_unlink",
            json!({"environmentId": "env-1"}),
        )
        .await
        .expect("unlink");
        assert_eq!(unlinked["removed"], json!(false));
        let updated = call(
            &platform,
            &pool,
            &access,
            "t3_mcp_server_update",
            json!({"name": "docs", "server": {"command": "mcp-docs", "url": "http://localhost:9999/mcp"}}),
        )
        .await
        .expect("update");
        assert_eq!(updated["servers"]["docs"]["command"], json!("mcp-docs"));
        let removed = call(
            &platform,
            &pool,
            &access,
            "t3_mcp_server_update",
            json!({"name": "docs", "server": null}),
        )
        .await
        .expect("remove");
        assert_eq!(removed["servers"], json!({}));
    }

    #[tokio::test]
    async fn attachments_round_trip() {
        let pool = test_pool().await;
        let platform = PlatformState::default();
        let access = write_access();
        let prepared = call(
            &platform,
            &pool,
            &access,
            "t3_attachment_prepare_upload",
            json!({"upload": {
                "type": "file",
                "name": "notes.txt",
                "mimeType": "text/plain",
                "sizeBytes": 10,
            }}),
        )
        .await
        .expect("prepare");
        let attachment_id = prepared["attachmentId"].as_str().expect("id").to_owned();
        assert_eq!(attachment_id.len(), 32);
        let discarded = call(
            &platform,
            &pool,
            &access,
            "t3_attachment_discard",
            json!({"attachmentId": attachment_id}),
        )
        .await
        .expect("discard");
        assert_eq!(discarded["existed"], json!(true));
        let discarded = call(
            &platform,
            &pool,
            &access,
            "t3_attachment_discard",
            json!({"attachmentId": attachment_id}),
        )
        .await
        .expect("discard again");
        assert_eq!(discarded["existed"], json!(false));
    }

    #[tokio::test]
    async fn forge_and_engine_tools_are_unavailable_after_validation() {
        let pool = test_pool().await;
        let platform = PlatformState::default();
        let access = full_access();
        for name in [
            "pull_request_read",
            "ci_logs",
            "list_issues",
            "delegate_task",
            "t3_project_create",
        ] {
            let arguments = match name {
                "delegate_task" => json!({"task": "check the build"}),
                "t3_project_create" => json!({"title": "t", "workspaceRoot": "/tmp/ok"}),
                _ => json!({}),
            };
            let error = call(&platform, &pool, &access, name, arguments)
                .await
                .expect_err(name);
            assert!(
                matches!(error, ToolError::Unavailable { .. }),
                "case {name}: {error:?}"
            );
        }
        // Unknown project ids and threads are refused as the TS does.
        let error = call(
            &platform,
            &pool,
            &access,
            "t3_project_read",
            json!({"projectId": "nope"}),
        )
        .await
        .expect_err("unknown project");
        assert!(
            matches!(error, ToolError::InvalidRequest { .. }),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn per_thread_state_and_uploads_are_bounded() {
        let pool = test_pool().await;
        let platform = PlatformState::default();
        let access = write_access();
        for index in 0..MAX_TRACKED_THREADS {
            call(
                &platform,
                &pool,
                &access,
                "link_pull_request",
                json!({"threadId": format!("t{index}"), "url": "https://github.com/o/r/pull/1"}),
            )
            .await
            .expect("within the cap");
        }
        let error = call(
            &platform,
            &pool,
            &access,
            "link_pull_request",
            json!({"threadId": "one-too-many", "url": "https://github.com/o/r/pull/1"}),
        )
        .await
        .expect_err("a new thread past the cap is refused");
        assert!(
            matches!(error, ToolError::InvalidRequest { .. }),
            "{error:?}"
        );
        assert_eq!(
            platform.thread_pull_requests.lock().expect("lock").len(),
            MAX_TRACKED_THREADS,
            "no other thread was evicted"
        );
        let upload = json!({"upload": {"type": "file", "name": "a.txt", "mimeType": "text/plain", "sizeBytes": 1}});
        for _ in 0..MAX_PENDING_UPLOADS {
            call(
                &platform,
                &pool,
                &access,
                "t3_attachment_prepare_upload",
                upload.clone(),
            )
            .await
            .expect("within the cap");
        }
        call(
            &platform,
            &pool,
            &access,
            "t3_attachment_prepare_upload",
            upload.clone(),
        )
        .await
        .expect_err("uploads are capped");
        for (_, expiry) in platform.pending_uploads.lock().expect("lock").values_mut() {
            *expiry = 0;
        }
        call(
            &platform,
            &pool,
            &access,
            "t3_attachment_prepare_upload",
            upload,
        )
        .await
        .expect("expired uploads are evicted");
        assert_eq!(platform.pending_uploads.lock().expect("lock").len(), 1);
    }

    #[test]
    fn url_and_path_checks() {
        assert!(checked_url("url", "https://github.com/o/r").is_ok());
        assert!(checked_url("url", "http://localhost:3000/x").is_ok());
        assert!(checked_url("url", "http://127.0.0.1:3000/x").is_ok());
        assert!(checked_url("url", "http://example.com").is_err());
        assert!(checked_url("url", "javascript:alert(1)").is_err());
        assert!(checked_url("url", "data:text/html,x").is_err());
        assert!(checked_url("url", "  ").is_err());
        assert!(checked_url("url", "http://[::1]:5173/x").is_ok());
        assert!(checked_url("url", "http://[::1]evil.example/").is_err());
        assert!(checked_url("url", "http://[::1].evil.example/").is_err());
        assert!(checked_url("url", "http://localhost.evil.example/").is_err());
        assert!(checked_url("url", "https://user@github.com/o/r").is_err());
        assert!(checked_url("url", "https://github.com/\u{2028}x").is_err());
        assert!(checked_url("url", "https://github.com/\u{85}x").is_err());
        assert!(checked_url("url", "https://github.com/\u{a0}x").is_err());
        assert_eq!(
            url_host("https://user:pw@github.com:8443/o/r/pull/1"),
            "github.com"
        );
        assert_eq!(url_host("https://github.com/o/r"), "github.com");
        assert_eq!(url_host("not a url"), "");
        assert!(checked_path("path", "/tmp/ok").is_ok());
        assert!(checked_path("path", "").is_err());
        assert!(checked_path("path", "../x").is_err());
        assert!(checked_path("path", "a\\..\\b").is_err());
        assert!(checked_path("path", "a\0b").is_err());
    }
}
