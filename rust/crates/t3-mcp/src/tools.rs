//! The tools `/mcp` serves: their `tools/list` descriptors and `tools/call` handlers.
//!
//! The four read-only tools mirror `apps/server/src/mcp/toolkits`: `orchestrator_capabilities`
//! (`toolkits/orchestrator/tools.ts`), `t3_thread_list`, `t3_thread_read` and `t3_project_list`
//! (`toolkits/project/tools.ts`). Results are built from the SQLite projections the same way
//! `OrchestratorMcpService.ts` builds them from `OrchestrationV2ThreadShell`s.

use serde_json::{Map, Value, json};
use t3_sqlite::pool::SqlitePool;
use t3_sqlite::queries::projects::list_project_rows;
use t3_sqlite::queries::shell::thread_shells;
use t3_sqlite::queries::thread_detail::{MissingForkSource, load_thread_projection};
use t3_sqlite::queries::threads::list_thread_rows;

/// A tool call failure carrying the `OrchestratorMcpFailure` code of [`ToolError::code`]; tool
/// results keep the message and drop the code (`ToolFailures.ts`).
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ToolError {
    /// The arguments did not decode, or named something this server cannot serve.
    #[error("invalid_request: {message}")]
    InvalidRequest {
        /// The failure message clients see.
        message: String,
    },
    /// The named thread has no projection row.
    #[error("thread_not_found: {message}")]
    ThreadNotFound {
        /// The failure message clients see.
        message: String,
    },
    /// The state database could not be read.
    #[error("orchestration_error: {message}")]
    Orchestration {
        /// The failure message clients see.
        message: String,
    },
    /// The tool name is not one this server serves.
    #[error("unknown_tool: {name}")]
    UnknownTool {
        /// The name the caller asked for.
        name: String,
    },
    /// The caller's token lacks the scope the tool reads with.
    #[error("insufficient_scope: {message}")]
    InsufficientScope {
        /// The failure message clients see.
        message: String,
    },
    /// A read-only caller, or one limited to plan mode, asked for a tool that changes state.
    #[error("capability_denied: {message}")]
    CapabilityDenied {
        /// The failure message clients see.
        message: String,
    },
    /// The tool needs a runtime this server does not have (a live browser, a device, a forge).
    #[error("unavailable: {message}")]
    Unavailable {
        /// The failure message clients see.
        message: String,
    },
}

impl ToolError {
    /// The `OrchestratorMcpFailure` code this failure carries.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidRequest { .. } => "invalid_request",
            Self::ThreadNotFound { .. } => "thread_not_found",
            Self::Orchestration { .. } | Self::Unavailable { .. } => "orchestration_error",
            Self::UnknownTool { .. } => "unknown_tool",
            Self::InsufficientScope { .. } => "insufficient_scope",
            Self::CapabilityDenied { .. } => "capability_denied",
        }
    }

    /// The failure message; tool results keep the message and drop the code (`ToolFailures.ts`).
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::InvalidRequest { message }
            | Self::ThreadNotFound { message }
            | Self::Orchestration { message }
            | Self::InsufficientScope { message }
            | Self::CapabilityDenied { message }
            | Self::Unavailable { message } => message,
            Self::UnknownTool { name } => name,
        }
    }
}

impl From<t3_sqlite::SqliteError> for ToolError {
    fn from(error: t3_sqlite::SqliteError) -> Self {
        Self::Orchestration {
            message: format!("Unable to read the state database: {error}"),
        }
    }
}

/// The scope every tool of this endpoint reads its data with (`AuthOrchestrationReadScope`).
pub const ORCHESTRATION_READ_SCOPE: &str = "orchestration:read";

/// The scope every tool that changes state needs (`AuthOrchestrationOperateScope`); read-only
/// MCP clients are granted only [`ORCHESTRATION_READ_SCOPE`].
pub const ORCHESTRATION_OPERATE_SCOPE: &str = "orchestration:operate";

/// What a full-access MCP client holds beyond operate (`mcpClientScopes("full-access")`).
pub const SETTINGS_WRITE_SCOPE: &str = "settings:write";
/// The other scope only a full-access MCP client holds.
pub const SOURCE_CONTROL_WRITE_SCOPE: &str = "source-control:write";

/// TS `fullAccessRequired` in `McpToolAccess.ts`.
const FULL_ACCESS_REQUIRED: &str = "Changing projects or environment settings needs a live full-access/default calling thread or a full-access client.";

/// The access rule a tool call runs under, from the TS `McpToolAccess` declaration of the tool.
/// `readOnlyHint` is a client hint, never an authorization input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolTier {
    /// `reads`, `readsHistory` and `readsAsCaller`.
    Reads,
    /// `writes`, `writesThreads`, `writesWithCapability`, `writesOwnerWork`, `startsThreads` and
    /// `actsAsCaller`: a read-only or plan-mode caller is refused.
    Writes,
    /// `writesEnvironment`: additionally needs a full-access client.
    WritesEnvironment,
    /// `startsThreads`: a read-only caller is refused; a mode limit, plan included, is the
    /// ceiling the live handler clamps the started thread's modes to rather than a refusal.
    StartsThreads,
}

/// The tier of one call. `either` tools pick their branch from the arguments as TS does; any
/// tool this table does not name is treated as a write.
#[must_use]
pub fn tool_tier(name: &str, arguments: &Value) -> ToolTier {
    let action = arguments.get("action").and_then(Value::as_str);
    let reads = match name {
        "orchestrator_capabilities"
        | "t3_project_list"
        | "t3_thread_list"
        | "t3_thread_read"
        | "t3_thread_search"
        | "ci_logs"
        | "list_issues"
        | "list_scheduled_tasks"
        | "list_thread_issues"
        | "list_thread_pull_requests"
        | "pull_request_list"
        | "pull_request_read"
        | "read_issue"
        | "read_pull_request_guide"
        | "t3_environment_links"
        | "t3_environment_read"
        | "t3_mcp_servers_read"
        | "t3_project_read"
        | "t3_theme_read"
        | "t3_thread_wait"
        | "t3_worktree_list"
        | "t3_worktree_status"
        | "t3_background_wait"
        | "tool_search"
        | "t3_preview_list"
        | "preview_status"
        | "preview_snapshot"
        | "preview_wait_for"
        | "device_list"
        | "device_screenshot"
        | "html_preview" => true,
        "t3_workflow" => matches!(action, Some("list" | "read" | "questions" | "store")),
        "t3_queue" => matches!(action, Some("list" | "read")),
        "t3_pending_request" => action.is_some_and(|action| action != "respond"),
        "t3_thread_configure" => arguments.get("modelSelection").is_none(),
        "t3_thread_transfer" => action == Some("status"),
        _ => false,
    };
    if reads {
        return ToolTier::Reads;
    }
    // `schedule_task` is `either(startsThreads, writes)` on whether it names an existing task.
    if name == "t3_thread_launch"
        || (name == "schedule_task" && arguments.get("scheduledTaskId").is_none())
    {
        return ToolTier::StartsThreads;
    }
    match name {
        "t3_mcp_server_update"
        | "t3_theme_set"
        | "t3_environment_preferences_update"
        | "t3_environment_link"
        | "t3_environment_unlink"
        | "t3_project_create"
        | "t3_project_update"
        | "t3_project_delete"
        | "t3_project_clone"
        | "run_scheduled_task_now" => ToolTier::WritesEnvironment,
        _ => ToolTier::Writes,
    }
}

/// The header a client narrows its modes with (`McpInvocationContext.MODE_LIMIT_HEADER`).
pub const MODE_LIMIT_HEADER: &str = "t3-mode-limit";

const RUNTIME_MODES: [&str; 4] = [
    "approval-required",
    "auto-accept-edits",
    "auto",
    "full-access",
];
const INTERACTION_MODES: [&str; 2] = ["default", "plan"];

/// A `T3-Mode-Limit` value: `<runtimeMode>/<interactionMode>` (`McpHttpServer.parseModeLimit`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeLimit {
    /// One of `approval-required`, `auto-accept-edits`, `auto`, `full-access`.
    pub runtime_mode: String,
    /// `default` or `plan`.
    pub interaction_mode: String,
}

impl ModeLimit {
    /// Parses a header value; `None` when it is malformed.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let mut parts = t3_contracts::js::js_trim(value).split('/');
        let runtime_mode = parts.next()?;
        let interaction_mode = parts.next()?;
        if parts.next().is_some()
            || !RUNTIME_MODES.contains(&runtime_mode)
            || !INTERACTION_MODES.contains(&interaction_mode)
        {
            return None;
        }
        Some(Self {
            runtime_mode: runtime_mode.to_owned(),
            interaction_mode: interaction_mode.to_owned(),
        })
    }
}

/// What a caller may do: the scopes its token grants and the mode limit it asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolAccess {
    /// The granted scopes, as wire strings.
    pub scopes: Vec<String>,
    /// The `T3-Mode-Limit` the request carried.
    pub mode_limit: Option<ModeLimit>,
}

impl ToolAccess {
    /// Whether the token grants `scope`.
    #[must_use]
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|granted| granted == scope)
    }

    /// Refuses a tool that changes state for a read-only caller or one limited to plan mode
    /// (`McpToolAccess` refuses read-only clients before any write).
    pub fn require_write(&self, tool: &str) -> Result<(), ToolError> {
        self.require_operate(tool)?;
        if self
            .mode_limit
            .as_ref()
            .is_some_and(|limit| limit.interaction_mode == "plan")
        {
            return Err(ToolError::CapabilityDenied {
                message: format!("{tool} changes state; this request is limited to plan mode."),
            });
        }
        Ok(())
    }

    /// Refuses a tool that changes state for a read-only caller.
    pub fn require_operate(&self, tool: &str) -> Result<(), ToolError> {
        if !self.has_scope(ORCHESTRATION_OPERATE_SCOPE) {
            return Err(ToolError::CapabilityDenied {
                message: format!(
                    "{tool} changes state; this client is read-only ({ORCHESTRATION_OPERATE_SCOPE} is required)."
                ),
            });
        }
        Ok(())
    }

    /// Refuses a `writesEnvironment` tool unless the caller is a full-access client and any mode
    /// limit it sent is `full-access/default` (TS `assertFullAccess`).
    pub fn require_environment_write(&self, tool: &str) -> Result<(), ToolError> {
        self.require_write(tool)?;
        let full_access_client =
            self.has_scope(SETTINGS_WRITE_SCOPE) && self.has_scope(SOURCE_CONTROL_WRITE_SCOPE);
        let full_access_limit = self
            .mode_limit
            .as_ref()
            .is_none_or(|limit| limit.runtime_mode == "full-access");
        if !full_access_client || !full_access_limit {
            return Err(ToolError::CapabilityDenied {
                message: FULL_ACCESS_REQUIRED.to_owned(),
            });
        }
        Ok(())
    }

    /// Authorizes one call by its [`tool_tier`].
    pub fn authorize(&self, tool: &str, arguments: &Value) -> Result<(), ToolError> {
        match tool_tier(tool, arguments) {
            ToolTier::Reads => Ok(()),
            ToolTier::Writes => self.require_write(tool),
            ToolTier::WritesEnvironment => self.require_environment_write(tool),
            ToolTier::StartsThreads => self.require_operate(tool),
        }
    }
}

/// What a `tools/call` handler reads: the state database, the caller's access and the
/// in-process state of the tool modules.
#[derive(Clone, Copy)]
pub struct ToolContext<'a> {
    /// The state database.
    pub pool: &'a SqlitePool,
    /// The caller's scopes and mode limit.
    pub access: &'a ToolAccess,
    /// The platform tools' state (`tools_platform.rs`).
    pub platform: &'a crate::tools_platform::PlatformState,
    /// The preview, device and HTML tools' state (`tools_preview_device.rs`).
    pub preview_device: &'a crate::tools_preview_device::PreviewDeviceState,
    /// Live orchestration for the Wave 4B tools, absent only in read-only transport tests.
    pub orchestrator: Option<&'a std::sync::Arc<dyn crate::McpOrchestrator>>,
}

/// The default `t3_thread_read` page size (`DEFAULT_THREAD_READ_LIMIT`).
const DEFAULT_THREAD_READ_LIMIT: u64 = 10;
/// The default `t3_thread_read` run count (`DEFAULT_THREAD_RUN_LIMIT`).
const DEFAULT_THREAD_RUN_LIMIT: u64 = 10;
/// The default per-item text cut (`DEFAULT_THREAD_ITEM_MAX_CHARS`).
const DEFAULT_THREAD_ITEM_MAX_CHARS: u64 = 500;
/// The default page size for the paged tools.
const DEFAULT_LIST_LIMIT: u64 = 20;
/// The clamp `clampedPositiveInt(100)` applies to list and read limits.
const MAX_LIST_LIMIT: u64 = 100;

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn bool_field(value: &Value, key: &str) -> Option<bool> {
    value.get(key)?.as_bool()
}

fn u64_field(value: &Value, key: &str) -> Option<u64> {
    value.get(key)?.as_u64()
}

/// A positive limit clamped to `maximum`, defaulting to `default`, rejecting `0` the way
/// `clampedPositiveInt` does.
fn clamped_limit(value: Option<Value>, default: u64, maximum: u64) -> Result<u64, ToolError> {
    let Some(value) = value else {
        return Ok(default);
    };
    let Some(raw) = value.as_u64() else {
        return Err(ToolError::InvalidRequest {
            message: "limit must be a positive integer.".to_owned(),
        });
    };
    if raw < 1 {
        return Err(ToolError::InvalidRequest {
            message: "limit must be at least 1.".to_owned(),
        });
    }
    Ok(raw.min(maximum))
}

/// Whether a wire field carries a value: JSON `null` is absent, like `!= null` in TS.
fn is_present(value: Option<&Value>) -> bool {
    value.is_some_and(|value| !value.is_null())
}

fn parse_json_column(raw: Option<&str>) -> Value {
    match raw.and_then(|raw| serde_json::from_str::<Value>(raw).ok()) {
        Some(value) => value,
        None => Value::Null,
    }
}

fn iso_to_ms(iso: &str) -> Option<i64> {
    t3_contracts::datetime::DateTimeUtc::parse(iso)
        .ok()
        .map(t3_contracts::datetime::DateTimeUtc::epoch_millis)
}

/// The current wall-clock time in milliseconds since the Unix epoch.
fn now_ms() -> i64 {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0_u128, |duration| duration.as_millis());
    i64::try_from(elapsed).unwrap_or(i64::MAX)
}

/// Cuts `text` to at most `max_chars` UTF-16 code units, the way `String.prototype.slice` does.
fn cut_utf16(text: &str, max_chars: u64) -> (String, bool) {
    let Ok(max_chars) = usize::try_from(max_chars) else {
        return (text.to_owned(), false);
    };
    if t3_contracts::js::js_length(text) <= max_chars {
        return (text.to_owned(), false);
    }
    let mut out = String::new();
    let mut seen = 0_usize;
    for ch in text.chars() {
        let width = ch.len_utf16();
        if seen + width > max_chars {
            break;
        }
        out.push(ch);
        seen += width;
    }
    (out, true)
}

/// The UTF-16 code-unit index where a text slice starts, bounded by its length.
fn utf16_slice_start(text: &str, offset: u64) -> u64 {
    let total = u64::try_from(t3_contracts::js::js_length(text)).unwrap_or(u64::MAX);
    offset.min(total)
}

/// The suffix of `text` starting at UTF-16 code-unit index `start`.
fn utf16_slice_from(text: &str, start: u64) -> &str {
    let mut seen = 0_u64;
    for (index, ch) in text.char_indices() {
        if seen >= start {
            return &text[index..];
        }
        seen += u64::try_from(ch.len_utf16()).unwrap_or(u64::MAX);
    }
    ""
}

/// Every `tools/list` descriptor: the core tools, then the platform and the preview/device
/// modules, deduplicated by name so a tool another module already serves is listed once.
#[must_use]
pub fn tool_descriptors() -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    core_tool_descriptors()
        .into_iter()
        .chain(crate::tools_platform::tool_descriptors())
        .chain(crate::tools_preview_device::tool_descriptors())
        .filter(|descriptor| {
            descriptor
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| seen.insert(name.to_owned()))
        })
        .collect()
}

/// The `tools/list` descriptors of the four core tools, in toolkit order.
#[must_use]
pub fn core_tool_descriptors() -> Vec<Value> {
    vec![
        json!({
            "name": "orchestrator_capabilities",
            "title": "Get orchestration capabilities",
            "description": "List providers, models, options, and runtime modes for `delegate_task`. Short list. `search` finds others. Any catalog model works.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "environmentId": { "type": "string" },
                    "search": { "type": "string", "maxLength": 200 }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "t3_project_list",
            "title": "List projects",
            "description": "List projects. Pages can shift.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "environmentId": { "type": "string" },
                    "cursor": { "type": "integer", "minimum": 0 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "t3_thread_list",
            "title": "List T3 threads",
            "description": "List threads newest first, in one project or with `allProjects`. Page with `cursor`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "environmentId": { "type": "string" },
                    "projectId": { "type": "string" },
                    "allProjects": { "type": "boolean" },
                    "statuses": { "type": "array", "items": { "type": "string" }, "maxItems": 10 },
                    "titleContains": { "type": "string", "maxLength": 256 },
                    "settled": { "type": "boolean" },
                    "snoozed": { "type": "boolean" },
                    "includeSubagents": { "type": "boolean" },
                    "cursor": { "type": "integer", "minimum": 0 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "t3_thread_read",
            "title": "Read a T3 thread",
            "description": "Read any thread by id. View `messages` (default) or `activity` (all items). Newest first; older: `beforePosition=earlierPosition`; from the start: `afterPosition=-1`, then `nextPosition`. Cut-off text: `itemId`, `textOffset=nextTextOffset`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "environmentId": { "type": "string" },
                    "threadId": { "type": "string" },
                    "itemId": { "type": "string" },
                    "textOffset": { "type": "integer", "minimum": 0 },
                    "view": { "type": "string", "enum": ["messages", "activity"] },
                    "afterPosition": { "type": "integer", "minimum": -1 },
                    "beforePosition": { "type": "integer", "minimum": 0 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "runLimit": { "type": "integer", "minimum": 1, "maximum": 50 },
                    "maxCharsPerItem": { "type": "integer", "minimum": 1, "maximum": 20000 }
                },
                "required": ["threadId"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true }
        }),
    ]
}

/// Runs one `tools/call` with the caller's access and returns its `structuredContent`, or the
/// [`ToolError`] the call fails with. The core tools answer first, then the live Wave 4B tools,
/// then the platform module, then the preview/device module.
///
/// # Errors
/// Bad arguments, a missing scope, a refused write, an unknown thread or tool, or a failed
/// state-database read.
pub async fn call_tool(
    ctx: &ToolContext<'_>,
    name: &str,
    arguments: Option<&Value>,
) -> Result<Value, ToolError> {
    let pool = ctx.pool;
    let arguments = arguments.unwrap_or(&Value::Null);
    if !arguments.is_object() {
        return Err(ToolError::InvalidRequest {
            message: "arguments must be a JSON object.".to_owned(),
        });
    }
    // Every tool of this endpoint reads orchestration data, so all of them need this scope.
    if !ctx.access.has_scope(ORCHESTRATION_READ_SCOPE) {
        return Err(ToolError::InsufficientScope {
            message: format!("The {ORCHESTRATION_READ_SCOPE} scope is required to call {name}."),
        });
    }
    match name {
        "orchestrator_capabilities" => Ok(capabilities()),
        "t3_project_list" => project_list(pool, arguments).await,
        "t3_thread_list" => thread_list(pool, arguments).await,
        "t3_thread_read" => thread_read(pool, arguments).await,
        other => {
            if crate::tools_extended::LIVE_TOOLS.contains(&other) {
                // The live Wave 4B handlers answer before the platform fallbacks, under the same
                // access tiers and argument security checks.
                ctx.access.authorize(other, arguments)?;
                crate::tools_platform::security_check(arguments)?;
                let mode_limit =
                    ctx.access.mode_limit.as_ref().map(|limit| {
                        (limit.runtime_mode.as_str(), limit.interaction_mode.as_str())
                    });
                if let Some(result) = crate::tools_extended::call_tool(
                    pool,
                    other,
                    arguments,
                    &ctx.access.scopes,
                    ctx.orchestrator,
                    mode_limit,
                )
                .await?
                {
                    return Ok(result);
                }
            }
            if let Some(result) = crate::tools_platform::call_tool(ctx, other, arguments).await {
                return result;
            }
            if let Some(result) =
                crate::tools_preview_device::call_tool(ctx, other, arguments).await
            {
                return result;
            }
            Err(ToolError::UnknownTool {
                name: other.to_owned(),
            })
        }
    }
}

/// The `orchestrator_capabilities` result: this server only runs the `Replay (dev)` ACP agent, so
/// `providers` advertises exactly that instance with no models of its own.
fn capabilities() -> Value {
    json!({
        "parentThreadId": null,
        "inheritedProviderInstanceId": null,
        "inheritedModel": null,
        "inheritedOptions": [],
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "providers": [
            {
                "providerInstanceId": "devReplay",
                "driverKind": "acpRegistry",
                "displayName": "Replay (dev)",
                "models": [],
                "canRunChildTask": true,
                "canRunCrossProviderChildTask": true,
                "constraints": []
            }
        ],
        "features": {
            "appOwnedSubagents": false,
            "asyncPolling": false,
            "cancellation": false,
            "batchThreadCreation": true,
            "threadManagement": true,
            "incrementalThreadRead": true,
            "scheduledTasks": true,
            "maxBatchThreads": 20
        }
    })
}

/// The `Project` wire object of one `projection_projects` row, in
/// `packages/contracts/src/project.ts` key order.
fn project_value(row: &t3_sqlite::queries::projects::ProjectRow) -> Value {
    let mut out = Map::new();
    out.insert("id".to_owned(), json!(row.project_id));
    out.insert("title".to_owned(), json!(row.title));
    out.insert("workspaceRoot".to_owned(), json!(row.workspace_root));
    if let Some(favicon_path) = &row.favicon_path {
        out.insert("faviconPath".to_owned(), json!(favicon_path));
    }
    if let Some(icon) = &row.project_icon_json {
        out.insert("projectIcon".to_owned(), parse_json_column(Some(icon)));
    }
    out.insert(
        "defaultModelSelection".to_owned(),
        parse_json_column(row.default_model_selection_json.as_deref()),
    );
    if let Some(mode) = &row.default_thread_env_mode {
        out.insert("defaultThreadEnvMode".to_owned(), json!(mode));
    }
    out.insert("autoPull".to_owned(), json!(row.auto_pull != 0));
    out.insert(
        "scripts".to_owned(),
        serde_json::from_str::<Value>(&row.scripts_json).unwrap_or_else(|_| json!([])),
    );
    if !row.tracked_folders_json.is_empty() && row.tracked_folders_json != "[]" {
        out.insert(
            "trackedFolders".to_owned(),
            serde_json::from_str::<Value>(&row.tracked_folders_json).unwrap_or_else(|_| json!([])),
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
    Value::Object(out)
}

async fn project_list(pool: &SqlitePool, arguments: &Value) -> Result<Value, ToolError> {
    let cursor = u64_field(arguments, "cursor").unwrap_or(0);
    let limit = clamped_limit(
        arguments.get("limit").cloned(),
        DEFAULT_LIST_LIMIT,
        MAX_LIST_LIMIT,
    )?;
    let rows = pool.read(|conn| list_project_rows(conn)).await?;
    let projects: Vec<Value> = rows
        .iter()
        .filter(|row| row.deleted_at.is_none())
        .map(project_value)
        .collect();
    let total = projects.len() as u64;
    let page: Vec<Value> = projects
        .into_iter()
        .skip(usize::try_from(cursor).unwrap_or(usize::MAX))
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
        .collect();
    let next_cursor = if cursor + limit < total {
        Some(cursor + limit)
    } else {
        None
    };
    Ok(json!({
        "projects": page,
        "nextCursor": next_cursor,
    }))
}

/// `threadStatus` (`OrchestratorMcpService.ts`): the activity run's status when one runs,
/// otherwise the shell status.
fn thread_status(shell: &Value) -> Value {
    if let Some(status) = shell
        .get("activityRunStatus")
        .and_then(Value::as_str)
        .filter(|status| !status.is_empty())
    {
        return json!(status);
    }
    shell
        .get("status")
        .cloned()
        .unwrap_or_else(|| json!("idle"))
}

fn settled_of(shell: &Value) -> bool {
    shell.get("settledOverride").and_then(Value::as_str) == Some("settled")
}

fn is_snoozed(shell: &Value, now_ms: i64) -> bool {
    shell
        .get("snoozedUntil")
        .and_then(Value::as_str)
        .and_then(iso_to_ms)
        .is_some_and(|until_ms| until_ms > now_ms)
}

/// The filters `t3_thread_list` applies after loading the shells.
struct ThreadListFilters {
    project_id: Option<String>,
    statuses: Option<Vec<String>>,
    title_contains: Option<String>,
    settled: Option<bool>,
    snoozed: Option<bool>,
    include_subagents: bool,
}

fn thread_list_filters(arguments: &Value) -> Result<ThreadListFilters, ToolError> {
    let all_projects = bool_field(arguments, "allProjects").unwrap_or(false);
    let project_id = str_field(arguments, "projectId").map(str::to_owned);
    if !all_projects && project_id.is_none() {
        return Err(ToolError::InvalidRequest {
            message: "projectId is required outside a thread; pass one or set allProjects."
                .to_owned(),
        });
    }
    let statuses = match arguments.get("statuses") {
        Some(Value::Array(values)) => Some(
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        ),
        Some(_) => {
            return Err(ToolError::InvalidRequest {
                message: "statuses must be an array of strings.".to_owned(),
            });
        }
        None => None,
    };
    let title_contains = str_field(arguments, "titleContains")
        .map(str::to_lowercase)
        .filter(|title| !title.is_empty());
    Ok(ThreadListFilters {
        project_id,
        statuses,
        title_contains,
        settled: bool_field(arguments, "settled"),
        snoozed: bool_field(arguments, "snoozed"),
        include_subagents: bool_field(arguments, "includeSubagents").unwrap_or(false),
    })
}

fn thread_matches(shell: &Value, filters: &ThreadListFilters, now: i64) -> bool {
    let lineage = shell.get("lineage");
    let is_subagent = lineage
        .and_then(|lineage| lineage.get("relationshipToParent"))
        .and_then(Value::as_str)
        == Some("subagent");
    if is_subagent && !filters.include_subagents {
        return false;
    }
    if lineage
        .and_then(|lineage| lineage.get("sideChat"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        return false;
    }
    if let Some(project_id) = &filters.project_id
        && shell.get("projectId").and_then(Value::as_str) != Some(project_id.as_str())
    {
        return false;
    }
    if let Some(statuses) = &filters.statuses {
        let status = thread_status(shell);
        if !statuses
            .iter()
            .any(|wanted| Some(wanted.as_str()) == status.as_str())
        {
            return false;
        }
    }
    let title = shell
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_lowercase();
    if let Some(title_contains) = &filters.title_contains
        && !title.contains(title_contains)
    {
        return false;
    }
    if let Some(settled) = filters.settled
        && settled_of(shell) != settled
    {
        return false;
    }
    if let Some(snoozed) = filters.snoozed
        && is_snoozed(shell, now) != snoozed
    {
        return false;
    }
    true
}

/// The `OrchestratorMcpThreadListItem` of one shell, in `listItemFromShell` key order.
fn thread_list_item(shell: &Value) -> Value {
    let mut out = thread_list_identity(shell);
    out.extend(thread_list_lifecycle(shell));
    Value::Object(out)
}

fn thread_list_identity(shell: &Value) -> Map<String, Value> {
    let model_selection = shell.get("modelSelection");
    let mut out = Map::new();
    out.insert(
        "threadId".to_owned(),
        shell.get("id").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "projectId".to_owned(),
        shell.get("projectId").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "title".to_owned(),
        shell.get("title").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "createdBy".to_owned(),
        shell.get("createdBy").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "creationSource".to_owned(),
        shell.get("creationSource").cloned().unwrap_or(Value::Null),
    );
    out.insert("status".to_owned(), thread_status(shell));
    out.insert(
        "latestRunId".to_owned(),
        shell.get("latestRunId").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "providerInstanceId".to_owned(),
        shell
            .get("providerInstanceId")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "model".to_owned(),
        model_selection
            .and_then(|selection| selection.get("model"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "runtimeMode".to_owned(),
        shell.get("runtimeMode").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "interactionMode".to_owned(),
        shell.get("interactionMode").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "linkedPullRequest".to_owned(),
        shell
            .get("linkedPullRequest")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out
}

/// The settled, snooze, lineage and count fields of a list item.
fn thread_list_lifecycle(shell: &Value) -> Map<String, Value> {
    let lineage = shell.get("lineage");
    let settled = settled_of(shell);
    let snoozed = is_snoozed(shell, now_ms());
    let mut out = Map::new();
    out.insert("settled".to_owned(), json!(settled));
    out.insert(
        "settledAt".to_owned(),
        if settled {
            shell.get("settledAt").cloned().unwrap_or(Value::Null)
        } else {
            Value::Null
        },
    );
    out.insert("snoozed".to_owned(), json!(snoozed));
    out.insert(
        "snoozedUntil".to_owned(),
        if snoozed {
            shell
                .get("snoozedUntil")
                .and_then(Value::as_str)
                .map_or(Value::Null, Value::from)
        } else {
            Value::Null
        },
    );
    out.insert(
        "pinned".to_owned(),
        json!(is_present(shell.get("pinnedAt"))),
    );
    out.insert(
        "parentThreadId".to_owned(),
        lineage
            .and_then(|lineage| lineage.get("parentThreadId"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "relationshipToParent".to_owned(),
        lineage
            .and_then(|lineage| lineage.get("relationshipToParent"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "itemCount".to_owned(),
        shell.get("visibleItemCount").cloned().unwrap_or(json!(0)),
    );
    out.insert(
        "createdAt".to_owned(),
        shell.get("createdAt").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "updatedAt".to_owned(),
        shell.get("updatedAt").cloned().unwrap_or(Value::Null),
    );
    out
}

async fn thread_list(pool: &SqlitePool, arguments: &Value) -> Result<Value, ToolError> {
    let filters = thread_list_filters(arguments)?;
    let cursor = u64_field(arguments, "cursor").unwrap_or(0);
    let limit = clamped_limit(
        arguments.get("limit").cloned(),
        DEFAULT_LIST_LIMIT,
        MAX_LIST_LIMIT,
    )?;

    let rows = pool.read(|conn| list_thread_rows(conn)).await?;
    let candidates: Vec<String> = rows
        .iter()
        .filter(|row| row.deleted_at.is_none() && row.archived_at.is_none())
        .map(|row| row.thread_id.clone())
        .collect();
    let shells = {
        let thread_ids = candidates;
        pool.read(move |conn| thread_shells(conn, &thread_ids))
            .await?
    };
    let now = now_ms();
    let mut matched: Vec<Value> = shells
        .iter()
        .filter(|shell| thread_matches(shell, &filters, now))
        .cloned()
        .collect();

    matched.sort_by(|left, right| {
        right
            .get("updatedAt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .cmp(
                left.get("updatedAt")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )
            .then_with(|| {
                right
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .cmp(left.get("id").and_then(Value::as_str).unwrap_or_default())
            })
    });

    let total = matched.len() as u64;
    let threads: Vec<Value> = matched
        .iter()
        .skip(usize::try_from(cursor).unwrap_or(usize::MAX))
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
        .map(thread_list_item)
        .collect();
    let next_cursor = if cursor + limit < total {
        Some(cursor + limit)
    } else {
        None
    };
    let project_id = if filters.project_id.is_some() {
        filters.project_id.clone().map_or(Value::Null, Value::from)
    } else {
        Value::Null
    };
    Ok(json!({
        "projectId": project_id,
        "currentThreadId": null,
        "threads": threads,
        "nextCursor": next_cursor,
        "total": total,
    }))
}

/// `turnItemText` (`OrchestratorMcpService.ts`) for the item types the tools surface.
fn turn_item_text(item: &Value) -> Option<String> {
    match item.get("type").and_then(Value::as_str)? {
        "notification" => {
            let mut parts = Vec::new();
            if let Some(summary) = item.get("summary").and_then(Value::as_str) {
                parts.push(summary.to_owned());
            }
            if let Some(detail) = item.get("detail").and_then(Value::as_str) {
                parts.push(detail.to_owned());
            }
            Some(parts.join("\n"))
        }
        "user_message" | "assistant_message" | "reasoning" => {
            item.get("text").and_then(Value::as_str).map(str::to_owned)
        }
        "proposed_plan" => item
            .get("markdown")
            .and_then(Value::as_str)
            .map(str::to_owned),
        "todo_list" => Some(todo_list_text(item)),
        _ => None,
    }
}

fn todo_list_text(item: &Value) -> String {
    let mut lines = Vec::new();
    if let Some(explanation) = item.get("explanation").and_then(Value::as_str) {
        lines.push(explanation.to_owned());
    }
    if let Some(steps) = item.get("steps").and_then(Value::as_array) {
        for step in steps {
            let status = step
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("pending");
            let text = step.get("text").and_then(Value::as_str).unwrap_or_default();
            lines.push(format!("[{status}] {text}"));
        }
    }
    lines.join("\n")
}

fn thread_run_value(run: &Value) -> Value {
    json!({
        "runId": run.get("id").cloned().unwrap_or(Value::Null),
        "ordinal": run.get("ordinal").cloned().unwrap_or(json!(0)),
        "status": run.get("status").cloned().unwrap_or(Value::Null),
        "providerInstanceId": run.get("providerInstanceId").cloned().unwrap_or(Value::Null),
        "model": run.get("modelSelection").and_then(|selection| selection.get("model")).cloned().unwrap_or(Value::Null),
        "requestedAt": run.get("requestedAt").cloned().unwrap_or(Value::Null),
        "startedAt": run.get("startedAt").cloned().unwrap_or(Value::Null),
        "completedAt": run.get("completedAt").cloned().unwrap_or(Value::Null),
    })
}

/// The `t3_thread_read` pagination and cut inputs.
#[derive(Clone)]
struct ThreadReadFilters {
    view: String,
    run_limit: u64,
    limit: u64,
    max_chars: u64,
    after_position: Option<i64>,
    before_position: Option<u64>,
    text_offset: u64,
    item_id: Option<String>,
}

fn thread_read_filters(arguments: &Value) -> Result<ThreadReadFilters, ToolError> {
    let view = str_field(arguments, "view").unwrap_or("messages");
    if view != "messages" && view != "activity" {
        return Err(ToolError::InvalidRequest {
            message: "view must be \"messages\" or \"activity\".".to_owned(),
        });
    }
    let after_position = match arguments.get("afterPosition") {
        Some(value) if !value.is_null() => {
            Some(value.as_i64().ok_or_else(|| ToolError::InvalidRequest {
                message: "afterPosition must be an integer.".to_owned(),
            })?)
        }
        _ => None,
    };
    let before_position = match arguments.get("beforePosition") {
        Some(value) if !value.is_null() => {
            Some(value.as_u64().ok_or_else(|| ToolError::InvalidRequest {
                message: "beforePosition must be a non-negative integer.".to_owned(),
            })?)
        }
        _ => None,
    };
    Ok(ThreadReadFilters {
        view: view.to_owned(),
        run_limit: clamped_limit(
            arguments.get("runLimit").cloned(),
            DEFAULT_THREAD_RUN_LIMIT,
            50,
        )?,
        limit: clamped_limit(
            arguments.get("limit").cloned(),
            DEFAULT_THREAD_READ_LIMIT,
            MAX_LIST_LIMIT,
        )?,
        max_chars: clamped_limit(
            arguments.get("maxCharsPerItem").cloned(),
            DEFAULT_THREAD_ITEM_MAX_CHARS,
            20_000,
        )?,
        after_position,
        before_position,
        text_offset: u64_field(arguments, "textOffset").unwrap_or(0),
        item_id: str_field(arguments, "itemId").map(str::to_owned),
    })
}

/// The `thread` detail object of `t3_thread_read`, in `threadDetail` key order.
fn thread_detail(thread: &Value, runs: &[Value], item_count: usize) -> Value {
    let active_run = runs.iter().find(|run| {
        matches!(
            run.get("status").and_then(Value::as_str),
            Some("preparing" | "queued" | "starting" | "running" | "waiting")
        )
    });
    let mut out = Map::new();
    out.insert(
        "threadId".to_owned(),
        thread.get("id").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "projectId".to_owned(),
        thread.get("projectId").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "title".to_owned(),
        thread.get("title").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "createdBy".to_owned(),
        thread.get("createdBy").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "creationSource".to_owned(),
        thread.get("creationSource").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "status".to_owned(),
        runs.first()
            .and_then(|run| run.get("status"))
            .cloned()
            .unwrap_or_else(|| json!("idle")),
    );
    out.insert(
        "latestRunId".to_owned(),
        runs.first().map_or(Value::Null, |run| {
            run.get("id").cloned().unwrap_or(Value::Null)
        }),
    );
    out.insert(
        "activeRunId".to_owned(),
        active_run.map_or(Value::Null, |run| {
            run.get("id").cloned().unwrap_or(Value::Null)
        }),
    );
    out.extend(thread_detail_context(thread));
    out.insert("runCount".to_owned(), json!(runs.len()));
    out.insert("itemCount".to_owned(), json!(item_count));
    out.extend(thread_detail_lifecycle(thread));
    Value::Object(out)
}

/// The provider, branch and lineage fields of the `thread` detail object.
fn thread_detail_context(thread: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert(
        "providerInstanceId".to_owned(),
        thread
            .get("providerInstanceId")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "model".to_owned(),
        thread
            .get("modelSelection")
            .and_then(|selection| selection.get("model"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "runtimeMode".to_owned(),
        thread.get("runtimeMode").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "interactionMode".to_owned(),
        thread
            .get("interactionMode")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "linkedPullRequest".to_owned(),
        thread
            .get("linkedPullRequest")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "titleRegeneration".to_owned(),
        thread
            .get("titleRegeneration")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "branch".to_owned(),
        thread.get("branch").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "worktreePath".to_owned(),
        thread.get("worktreePath").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "parentThreadId".to_owned(),
        thread
            .get("lineage")
            .and_then(|lineage| lineage.get("parentThreadId"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "relationshipToParent".to_owned(),
        thread
            .get("lineage")
            .and_then(|lineage| lineage.get("relationshipToParent"))
            .cloned()
            .unwrap_or(Value::Null),
    );
    out
}

/// The settled, snooze, pin and background-work fields of the `thread` detail object.
fn thread_detail_lifecycle(thread: &Value) -> Map<String, Value> {
    let settled = thread.get("settledOverride").and_then(Value::as_str) == Some("settled");
    let snoozed = thread
        .get("snoozedUntil")
        .and_then(Value::as_str)
        .and_then(iso_to_ms)
        .is_some_and(|until| until > now_ms());
    let mut out = Map::new();
    out.insert("pendingRequestCount".to_owned(), json!(0));
    out.insert(
        "archived".to_owned(),
        json!(is_present(thread.get("archivedAt"))),
    );
    out.insert("settled".to_owned(), json!(settled));
    out.insert(
        "settledAt".to_owned(),
        if settled {
            thread.get("settledAt").cloned().unwrap_or(Value::Null)
        } else {
            Value::Null
        },
    );
    out.insert("snoozed".to_owned(), json!(snoozed));
    out.insert(
        "snoozedUntil".to_owned(),
        if snoozed {
            thread
                .get("snoozedUntil")
                .and_then(Value::as_str)
                .map_or(Value::Null, Value::from)
        } else {
            Value::Null
        },
    );
    out.insert(
        "pinned".to_owned(),
        json!(is_present(thread.get("pinnedAt"))),
    );
    out.insert(
        "blockedOnThreadWait".to_owned(),
        json!(thread.get("blockedOnThreadWait") == Some(&json!(true))),
    );
    out.insert("pendingBackgroundTasks".to_owned(), json!([]));
    out.insert(
        "createdAt".to_owned(),
        thread.get("createdAt").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "updatedAt".to_owned(),
        thread.get("updatedAt").cloned().unwrap_or(Value::Null),
    );
    out
}

/// One timeline item of a `visibleTurnItems` row, cut to `filters.max_chars`.
fn timeline_item(row: &Value, filters: &ThreadReadFilters) -> (Value, bool) {
    let item = row.get("item").cloned().unwrap_or(Value::Null);
    let text = turn_item_text(&item);
    let offset_applies = filters
        .item_id
        .as_deref()
        .is_some_and(|id| row.get("sourceItemId").and_then(Value::as_str) == Some(id));
    let (text, truncated, end) = match text {
        Some(text) => {
            let start = if offset_applies {
                utf16_slice_start(&text, filters.text_offset)
            } else {
                0
            };
            let rest = utf16_slice_from(&text, start);
            let (cut, _cut_off) = cut_utf16(rest, filters.max_chars);
            // `timelineItem`: text was cut only when the page ends before the text does, so the
            // last chunk reports `false` and a client loop terminates.
            let end = start + u64::try_from(t3_contracts::js::js_length(&cut)).unwrap_or(u64::MAX);
            (
                Some(cut),
                end < u64::try_from(t3_contracts::js::js_length(&text)).unwrap_or(u64::MAX),
                end,
            )
        }
        None => (None, false, 0),
    };
    let next_text_offset = if truncated { Some(end) } else { None };
    let mut out = Map::new();
    out.insert(
        "position".to_owned(),
        row.get("position").cloned().unwrap_or(json!(0)),
    );
    out.insert(
        "visibility".to_owned(),
        row.get("visibility")
            .cloned()
            .unwrap_or_else(|| json!("local")),
    );
    out.insert(
        "sourceThreadId".to_owned(),
        row.get("sourceThreadId").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "itemId".to_owned(),
        row.get("sourceItemId").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "runId".to_owned(),
        item.get("runId").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "messageId".to_owned(),
        match item.get("type").and_then(Value::as_str) {
            Some("user_message" | "assistant_message") => {
                item.get("messageId").cloned().unwrap_or(Value::Null)
            }
            _ => Value::Null,
        },
    );
    out.insert("createdBy".to_owned(), Value::Null);
    out.insert("creationSource".to_owned(), Value::Null);
    out.insert(
        "type".to_owned(),
        item.get("type").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "status".to_owned(),
        item.get("status").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "title".to_owned(),
        item.get("title").cloned().unwrap_or(Value::Null),
    );
    out.insert("text".to_owned(), text.map_or(Value::Null, Value::from));
    out.insert("textTruncated".to_owned(), json!(truncated));
    out.insert(
        "nextTextOffset".to_owned(),
        next_text_offset.map_or(Value::Null, |offset| json!(offset)),
    );
    out.insert(
        "updatedAt".to_owned(),
        item.get("updatedAt").cloned().unwrap_or(Value::Null),
    );
    (Value::Object(out), truncated)
}

/// The paginated item window of `t3_thread_read`.
#[derive(Debug, Clone, PartialEq)]
struct ThreadReadPage {
    items: Vec<Value>,
    has_more: bool,
    earlier_position: Option<u64>,
    next_position: Option<u64>,
}

/// The page window: the items inside the `afterPosition`/`beforePosition` bounds, oldest first.
fn thread_read_window<'a>(rows: &'a [Value], filters: &ThreadReadFilters) -> Vec<&'a Value> {
    rows.iter()
        .filter(|row| {
            let position = row
                .get("position")
                .and_then(Value::as_u64)
                .unwrap_or_default();
            let after = filters.after_position.is_none_or(|after| {
                after < 0 || position > u64::try_from(after).unwrap_or(u64::MAX)
            });
            let before = filters
                .before_position
                .is_none_or(|before| position < before);
            // TS `getTimelinePage({ itemId })` narrows the timeline to that one turn item.
            let item = filters
                .item_id
                .as_deref()
                .is_none_or(|id| row.get("sourceItemId").and_then(Value::as_str) == Some(id));
            after && before && item
        })
        .collect()
}

/// One page of the window, in ascending position order in both paging directions.
///
/// `earlierPosition` is the first position of the page and `nextPosition` the last, so walking
/// pages either way never skips or repeats an item (`OrchestratorMcpService.readThread`).
fn thread_read_page(rows: &[Value], filters: &ThreadReadFilters) -> ThreadReadPage {
    let window = thread_read_window(rows, filters);
    let newest_first = filters.before_position.is_some() || filters.after_position.is_none();
    let window_len = window.len();
    let take = usize::try_from(filters.limit).unwrap_or(usize::MAX);
    let page: Vec<&Value> = if newest_first {
        window.into_iter().rev().take(take).collect()
    } else {
        window.into_iter().take(take).collect()
    };
    let has_more = page.len() < window_len;
    let mut items: Vec<Value> = page
        .into_iter()
        .map(|row| timeline_item(row, filters).0)
        .collect();
    // Both paging directions return the page chronologically.
    items.sort_by_key(|item| {
        item.get("position")
            .and_then(Value::as_u64)
            .unwrap_or_default()
    });
    // `timeline.hasEarlier`: an earlier page exists only when the thread holds items older than
    // the first one this page returns.
    let oldest = rows
        .iter()
        .filter_map(|row| row.get("position").and_then(Value::as_u64))
        .min();
    let earlier_position = match (position_of(items.first()), oldest) {
        (Some(first), Some(oldest)) if first > oldest => Some(first),
        _ => None,
    };
    let next_position = position_of(items.last());
    ThreadReadPage {
        items,
        has_more,
        earlier_position,
        next_position,
    }
}

/// The `position` of one timeline item, if it carries one.
fn position_of(item: Option<&Value>) -> Option<u64> {
    item.and_then(|item| item.get("position").and_then(Value::as_u64))
}

async fn thread_read(pool: &SqlitePool, arguments: &Value) -> Result<Value, ToolError> {
    let thread_id: String = str_field(arguments, "threadId")
        .ok_or_else(|| ToolError::InvalidRequest {
            message: "threadId is required.".to_owned(),
        })?
        .to_owned();
    let filters = thread_read_filters(arguments)?;

    let Some(projection) = pool
        .read({
            let thread_id = thread_id.clone();
            move |conn| load_thread_projection(conn, &thread_id, MissingForkSource::LocalOnly)
        })
        .await?
    else {
        return Err(ToolError::ThreadNotFound {
            message: format!("Thread {thread_id} was not found."),
        });
    };

    let thread = projection
        .get("thread")
        .cloned()
        .unwrap_or_else(|| json!({ "id": thread_id }));
    let mut runs = projection
        .get("runs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    runs.sort_by(|left, right| {
        right
            .get("ordinal")
            .and_then(Value::as_u64)
            .unwrap_or_default()
            .cmp(
                &left
                    .get("ordinal")
                    .and_then(Value::as_u64)
                    .unwrap_or_default(),
            )
    });
    let recent_runs: Vec<Value> = runs
        .iter()
        .take(usize::try_from(filters.run_limit).unwrap_or(usize::MAX))
        .map(thread_run_value)
        .collect();

    let mut rows: Vec<Value> = projection
        .get("visibleTurnItems")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    rows.sort_by(|left, right| {
        left.get("position")
            .and_then(Value::as_u64)
            .unwrap_or_default()
            .cmp(
                &right
                    .get("position")
                    .and_then(Value::as_u64)
                    .unwrap_or_default(),
            )
    });
    if filters.view == "messages" {
        rows.retain(|row| {
            matches!(
                row.get("item")
                    .and_then(|item| item.get("type"))
                    .and_then(Value::as_str),
                Some("user_message" | "assistant_message")
            )
        });
    }
    let page = thread_read_page(&rows, &filters);
    let note = if page
        .items
        .iter()
        .any(|item| item.get("textTruncated") == Some(&json!(true)))
    {
        json!("Item text was cut. Read the rest with itemId and textOffset=nextTextOffset.")
    } else {
        Value::Null
    };

    Ok(json!({
        "thread": thread_detail(&thread, &runs, rows.len()),
        "recentRuns": recent_runs,
        "items": page.items,
        "nextPosition": page.next_position,
        "hasMore": page.has_more,
        "earlierPosition": page.earlier_position,
        "note": note,
    }))
}

#[cfg(test)]
mod tests {
    use super::{
        ThreadReadFilters, ThreadReadPage, capabilities, core_tool_descriptors, cut_utf16,
        thread_detail_lifecycle, thread_list_item, thread_read_page, thread_run_value,
        timeline_item,
    };
    use serde_json::json;

    #[test]
    fn descriptors_cover_the_four_tools() {
        let descriptors = core_tool_descriptors();
        assert_eq!(descriptors.len(), 4, "four tools are described");
        let names: Vec<&str> = descriptors
            .iter()
            .filter_map(|tool| tool.get("name").and_then(serde_json::Value::as_str))
            .collect();
        assert_eq!(
            names,
            vec![
                "orchestrator_capabilities",
                "t3_project_list",
                "t3_thread_list",
                "t3_thread_read"
            ],
            "tool order matches the toolkits"
        );
        for tool in &descriptors {
            assert!(
                tool.get("inputSchema").is_some(),
                "descriptor {} has an inputSchema",
                tool["name"]
            );
        }
    }

    #[test]
    fn capabilities_advertises_dev_replay() {
        let result = capabilities();
        let providers = result["providers"].as_array().expect("providers array");
        assert_eq!(providers.len(), 1, "one provider capability");
        assert_eq!(providers[0]["providerInstanceId"], json!("devReplay"));
        assert_eq!(providers[0]["driverKind"], json!("acpRegistry"));
        assert_eq!(providers[0]["displayName"], json!("Replay (dev)"));
        assert_eq!(result["features"]["maxBatchThreads"], json!(20));
    }

    #[test]
    fn thread_list_item_follows_the_shell() {
        let shell = json!({
            "id": "thread:1",
            "projectId": "project:1",
            "title": "Work",
            "createdBy": { "kind": "user", "id": "user:1" },
            "creationSource": "app",
            "status": "idle",
            "activityRunStatus": null,
            "latestRunId": null,
            "providerInstanceId": "devReplay",
            "modelSelection": { "instanceId": "devReplay", "model": "replay" },
            "runtimeMode": "full-access",
            "interactionMode": "default",
            "settledOverride": "settled",
            "settledAt": "2026-01-01T00:00:00.000Z",
            "lineage": { "parentThreadId": null, "relationshipToParent": null },
            "visibleItemCount": 3,
            "createdAt": "2026-01-01T00:00:00.000Z",
            "updatedAt": "2026-01-02T00:00:00.000Z"
        });
        let item = thread_list_item(&shell);
        assert_eq!(item["threadId"], json!("thread:1"));
        assert_eq!(item["status"], json!("idle"));
        assert_eq!(item["settled"], json!(true));
        assert_eq!(item["settledAt"], json!("2026-01-01T00:00:00.000Z"));
        assert_eq!(item["itemCount"], json!(3));
    }

    #[test]
    fn cut_utf16_counts_code_units() {
        let (cut, truncated) = cut_utf16("héllo", 4);
        assert_eq!(cut, "héll", "cut stops at the UTF-16 boundary");
        assert!(truncated, "the text was cut");
        let (whole, truncated) = cut_utf16("abc", 10);
        assert_eq!(whole, "abc");
        assert!(!truncated, "short text is not cut");
    }

    /// `message` rows at positions `0..count`.
    fn message_rows(count: u64) -> Vec<serde_json::Value> {
        (0..count)
            .map(|position| {
                json!({
                    "position": position,
                    "visibility": "local",
                    "sourceThreadId": "thread:1",
                    "sourceItemId": format!("item:{position}"),
                    "item": { "type": "user_message", "text": format!("message {position}") }
                })
            })
            .collect()
    }

    fn read_filters(limit: u64) -> ThreadReadFilters {
        ThreadReadFilters {
            view: "messages".to_owned(),
            run_limit: 10,
            limit,
            max_chars: 500,
            after_position: None,
            before_position: None,
            text_offset: 0,
            item_id: None,
        }
    }

    fn positions(page: &ThreadReadPage) -> Vec<u64> {
        page.items
            .iter()
            .map(|item| item["position"].as_u64().expect("a position"))
            .collect()
    }

    /// Seven `message` rows paged three at a time forward with `afterPosition`/`nextPosition`.
    #[test]
    fn thread_read_pages_walk_forward_over_every_item_once() {
        let rows = message_rows(7);
        let mut pages: Vec<Vec<u64>> = Vec::new();
        let mut after = Some(-1_i64);
        while let Some(position) = after {
            let mut filters = read_filters(3);
            filters.after_position = Some(position);
            let page = thread_read_page(&rows, &filters);
            assert!(
                positions(&page).windows(2).is_sorted(),
                "case the page is ascending: {page:?}"
            );
            let page_positions = positions(&page);
            after = if page.has_more {
                page.next_position
                    .and_then(|position| i64::try_from(position).ok())
            } else {
                None
            };
            pages.push(page_positions);
        }
        assert_eq!(
            pages,
            vec![vec![0, 1, 2], vec![3, 4, 5], vec![6]],
            "case three pages of three"
        );
        let walked: Vec<u64> = pages.concat();
        assert_eq!(
            walked,
            (0..7).collect::<Vec<u64>>(),
            "case every item exactly once"
        );
    }

    /// The same seven rows paged three at a time backward with `beforePosition`/`earlierPosition`.
    #[test]
    fn thread_read_pages_walk_backward_over_every_item_once() {
        let rows = message_rows(7);
        let mut pages: Vec<Vec<u64>> = Vec::new();
        let mut before = Some(7_u64);
        while let Some(position) = before {
            let mut filters = read_filters(3);
            filters.before_position = Some(position);
            let page = thread_read_page(&rows, &filters);
            assert!(
                positions(&page).windows(2).is_sorted(),
                "case the backward page is chronological: {page:?}"
            );
            let page_positions = positions(&page);
            before = page.earlier_position;
            pages.push(page_positions);
        }
        // A backward page is chronological too, so the walk reads the newest page first.
        assert_eq!(
            pages,
            vec![vec![4, 5, 6], vec![1, 2, 3], vec![0]],
            "case three pages of three"
        );
        let walked: Vec<u64> = pages.concat();
        let mut ascending = walked.clone();
        ascending.sort_unstable();
        assert_eq!(
            ascending,
            (0..7).collect::<Vec<u64>>(),
            "case every item exactly once"
        );
    }

    #[test]
    fn thread_read_boundaries_are_exact_and_null_at_the_ends() {
        let rows = message_rows(5);
        let mut filters = read_filters(2);
        filters.after_position = Some(-1);
        let page = thread_read_page(&rows, &filters);
        assert_eq!(positions(&page), vec![0, 1], "case the first page");
        assert_eq!(
            page.next_position,
            Some(1),
            "case nextPosition is the last position"
        );
        assert_eq!(page.earlier_position, None, "case nothing is older");

        // The last item alone: four earlier items exist, so a backward walk may still start here.
        filters.after_position = Some(3);
        let page = thread_read_page(&rows, &filters);
        assert_eq!(positions(&page), vec![4], "case the last item");
        assert!(!page.has_more, "case the walk ends");
        assert_eq!(
            page.earlier_position,
            Some(4),
            "case earlierPosition is the first position of the page"
        );
        assert_eq!(
            page.next_position,
            Some(4),
            "case nextPosition is the last position"
        );

        filters.after_position = None;
        filters.before_position = Some(4);
        let page = thread_read_page(&rows, &filters);
        assert_eq!(positions(&page), vec![2, 3], "case the backward page");
        assert_eq!(
            page.earlier_position,
            Some(2),
            "case earlierPosition is the first position"
        );
        assert_eq!(
            page.next_position,
            Some(3),
            "case nextPosition is the last position"
        );

        // The oldest item alone has nothing earlier to walk back to.
        filters.before_position = Some(1);
        let page = thread_read_page(&rows, &filters);
        assert_eq!(positions(&page), vec![0], "case the oldest item");
        assert_eq!(page.earlier_position, None, "case nothing is older");
    }

    #[test]
    fn archived_and_pinned_read_json_null_as_false() {
        let thread = json!({
            "id": "thread:1",
            "archivedAt": null,
            "pinnedAt": null,
            "settledOverride": null,
            "createdAt": null,
            "updatedAt": null
        });
        let detail = thread_detail_lifecycle(&thread);
        assert_eq!(
            detail["archived"],
            json!(false),
            "case a null archivedAt is false"
        );
        assert_eq!(
            detail["pinned"],
            json!(false),
            "case a null pinnedAt is false"
        );

        let pinned = json!({ "pinnedAt": "2026-01-01T00:00:00.000Z" });
        let item = thread_list_item(&pinned);
        assert_eq!(
            item["pinned"],
            json!(true),
            "case a stamped pinnedAt is true"
        );
        let archived = json!({ "archivedAt": "2026-01-01T00:00:00.000Z" });
        assert!(
            thread_detail_lifecycle(&archived)["archived"]
                .as_bool()
                .unwrap_or(false),
            "case a stamped archivedAt is true"
        );
    }

    #[test]
    fn an_item_id_reads_only_that_item() {
        let rows = message_rows(7);
        let mut filters = read_filters(5);
        filters.item_id = Some("item:2".to_owned());
        let page = thread_read_page(&rows, &filters);
        assert_eq!(positions(&page), vec![2], "case the single item");
        assert!(!page.has_more, "case nothing else to page");
    }

    #[test]
    fn the_final_text_chunk_reports_no_truncation() {
        let row = json!({
            "position": 0,
            "visibility": "local",
            "sourceThreadId": "thread:1",
            "sourceItemId": "item:0",
            "item": { "type": "user_message", "text": "abcdefghij" }
        });
        let mut filters = read_filters(10);
        filters.item_id = Some("item:0".to_owned());
        filters.max_chars = 4;

        let first = timeline_item(&row, &filters);
        assert_eq!(first.0["text"], json!("abcd"), "case the first chunk");
        assert_eq!(
            first.0["textTruncated"],
            json!(true),
            "case the first chunk is cut"
        );
        assert_eq!(first.0["nextTextOffset"], json!(4), "case the next offset");

        filters.text_offset = 4;
        let second = timeline_item(&row, &filters);
        assert_eq!(second.0["text"], json!("efgh"), "case the second chunk");

        filters.text_offset = 8;
        let last = timeline_item(&row, &filters);
        assert_eq!(last.0["text"], json!("ij"), "case the last chunk");
        assert_eq!(
            last.0["textTruncated"],
            json!(false),
            "case the last chunk terminates the client loop"
        );
        assert_eq!(
            last.0["nextTextOffset"],
            json!(null),
            "case there is no rest"
        );
    }

    #[test]
    fn thread_run_value_reports_the_run() {
        let run = json!({
            "id": "run:1",
            "ordinal": 3,
            "status": "running",
            "providerInstanceId": "devReplay",
            "modelSelection": { "instanceId": "devReplay", "model": "replay" },
            "requestedAt": "2026-01-01T00:00:00.000Z",
            "startedAt": "2026-01-01T00:00:01.000Z",
            "completedAt": null
        });
        let value = thread_run_value(&run);
        assert_eq!(value["runId"], json!("run:1"));
        assert_eq!(value["status"], json!("running"));
        assert_eq!(value["model"], json!("replay"));
        assert_eq!(value["completedAt"], json!(null));
    }
}
