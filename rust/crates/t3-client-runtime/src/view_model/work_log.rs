//! A work row's words and glyph as Nightly writes them: `liveWorkEntryLabel` and
//! `workEntryDisplayLabel` (`MessagesTimeline.logic.ts`), `resolveWorkEntryToolPresentation`
//! (`work-log/presentation.ts`), `commandProgramName` and `commandDisplayText`
//! (`work-log/commandLabel.ts`), `workEntryIconName` (`TimelineWorkEntryRow.logic.ts`) and
//! `liveThoughtLine`.

use serde_json::Value;

use super::t3_tools::{MCP_SERVER_REMOVE, PULL_REQUEST_SEARCH, T3_TOOLS, T3Tool};

/// A work row's glyph (`WorkEntryIconName`, drawn by `TimelineToolActivityIcon.tsx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkIcon {
    /// `bot`: subagents and delegated tasks.
    Bot,
    /// `brain`: reasoning.
    Brain,
    /// `browser`: the preview browser and computer use.
    Browser,
    /// `circle-alert`: a failed notification.
    CircleAlert,
    /// `code`: a JavaScript REPL.
    Code,
    /// `device`: the Device panel.
    Device,
    /// `eye`: reads and monitors.
    Eye,
    /// `globe`: web searches.
    Globe,
    /// `hammer`.
    Hammer,
    /// `list-todo`.
    ListTodo,
    /// `message-circle`: questions and approvals.
    MessageCircle,
    /// `pull-request`: pull request tools.
    PullRequest,
    /// `search`: file and code searches.
    Search,
    /// `square-pen`: edits.
    SquarePen,
    /// `t3-code`: T3 Code's own tools.
    T3Code,
    /// `terminal`: commands.
    Terminal,
    /// `wrench`: any other tool.
    Wrench,
    /// `zap`: background tasks.
    Zap,
}

/// A work item's status for its words (`projectedWorkEntryStatus`, then
/// `liveActivityToolStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkStatus {
    /// Pending, running or waiting.
    InProgress,
    /// Completed.
    Completed,
    /// Failed.
    Failed,
    /// Cancelled before it ran.
    Declined,
    /// Cancelled or interrupted while it ran.
    Stopped,
    /// Idle.
    Idle,
}

impl WorkStatus {
    /// The item's `status` as `projectedWorkEntryStatus` reads it.
    #[must_use]
    pub fn of(item: &Value) -> Self {
        match str_at(item, "status") {
            Some("pending" | "running" | "waiting") => Self::InProgress,
            Some("idle") => Self::Idle,
            Some("failed") => Self::Failed,
            Some("cancelled" | "interrupted") => {
                if str_at(item, "toolNonExecutionKind") == Some("declined") {
                    Self::Declined
                } else {
                    Self::Stopped
                }
            }
            _ => Self::Completed,
        }
    }
}

/// A work row's words and glyph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkLabel {
    /// The row's words: `Ran ssh`, `Read t3code/src/app.ts`, `Watching PR #3625`.
    pub label: String,
    /// The row's glyph.
    pub icon: WorkIcon,
    /// A command's text (`commandDisplayText`), which the row shows whole when it opens.
    pub command: Option<String>,
}

fn str_at<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn trimmed<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    str_at(value, key)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// `normalizeCompactToolLabel`: drops a trailing "complete" or "completed".
fn normalize_compact_label(value: &str) -> &str {
    let value = value.trim_end();
    for suffix in ["completed", "complete"] {
        if value.len() > suffix.len()
            && let Some(head) = value.get(..value.len() - suffix.len())
            && value[head.len()..].eq_ignore_ascii_case(suffix)
            && head.ends_with(char::is_whitespace)
        {
            return head.trim();
        }
    }
    value.trim()
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// One work item's row words and glyph, or `None` for items that are not work rows.
#[must_use]
pub fn work_label(item: &Value, workspace_root: Option<&str>) -> Option<WorkLabel> {
    let status = WorkStatus::of(item);
    let label = |label: String, icon: WorkIcon| WorkLabel {
        label,
        icon,
        command: None,
    };
    match str_at(item, "type")? {
        "notification" => Some(label(
            trimmed(item, "summary")?.to_owned(),
            notification_icon(item),
        )),
        "command_execution" => Some(command_label(item, status)),
        "file_change" => {
            let changes: Vec<&str> = item
                .get("changes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|change| trimmed(change, "path"))
                .collect();
            let paths = if changes.is_empty() {
                trimmed(item, "fileName").into_iter().collect()
            } else {
                changes
            };
            let words = paths.first().map_or_else(
                || "File change".to_owned(),
                |first| {
                    let path = workspace_relative_path(first, workspace_root);
                    match paths.len() - 1 {
                        0 => path,
                        more => format!("{path} +{more} more"),
                    }
                },
            );
            Some(label(words, WorkIcon::SquarePen))
        }
        "file_search" => {
            let words = trimmed(item, "title")
                .map(str::to_owned)
                .or_else(|| search_label(item))
                .unwrap_or_else(|| "Searched files".to_owned());
            Some(label(words, WorkIcon::Search))
        }
        "web_search" => Some(label(web_search_label(item), WorkIcon::Globe)),
        "dynamic_tool" => Some(dynamic_tool_label(item, status, workspace_root)),
        _ => None,
    }
}

/// `workEntryIconName` for a notification: what reported back, or the alert when it failed.
fn notification_icon(item: &Value) -> WorkIcon {
    if str_at(item, "outcome") == Some("failed") {
        return WorkIcon::CircleAlert;
    }
    match item.get("source").and_then(|source| str_at(source, "kind")) {
        Some("subagent" | "delegated_task") => WorkIcon::Bot,
        Some("command") => WorkIcon::Terminal,
        Some("monitor") => WorkIcon::Eye,
        Some("system") => WorkIcon::T3Code,
        _ => WorkIcon::Zap,
    }
}

const GENERIC_COMMAND_TITLES: [&str; 3] = ["Ran command", "Run command", "Command"];

/// `genericCommandStatusLabel`.
fn generic_command_label(status: WorkStatus) -> String {
    match status {
        WorkStatus::InProgress => "Running command",
        WorkStatus::Failed => "Failed command",
        WorkStatus::Declined => "Declined command",
        WorkStatus::Stopped => "Stopped command",
        WorkStatus::Completed | WorkStatus::Idle => "Ran command",
    }
    .to_owned()
}

/// `liveWorkEntryLabel` for a command: `Ran ssh`, `Running vp`, `Failed cargo`, or the generic
/// status words when no program reads from it; a command-less row keeps a meaningful title.
fn command_label(item: &Value, status: WorkStatus) -> WorkLabel {
    let Some(input) = trimmed(item, "input") else {
        let title = trimmed(item, "title").map(normalize_compact_label);
        let label = match title {
            Some(title) if !GENERIC_COMMAND_TITLES.contains(&title) => capitalized(title),
            _ => generic_command_label(status),
        };
        return WorkLabel {
            label,
            icon: WorkIcon::Terminal,
            command: None,
        };
    };
    let label = command_program_name(input).map_or_else(
        || generic_command_label(status),
        |program| {
            let verb = match status {
                WorkStatus::InProgress => "Running",
                WorkStatus::Failed => "Failed",
                WorkStatus::Declined => "Declined",
                WorkStatus::Stopped => "Stopped",
                WorkStatus::Completed | WorkStatus::Idle => "Ran",
            };
            format!("{verb} {program}")
        },
    );
    WorkLabel {
        label,
        icon: WorkIcon::Terminal,
        command: Some(command_display_text(input)),
    }
}

/// A web search's words: its query, else its patterns, else its title.
fn web_search_label(item: &Value) -> String {
    if let Some(label) = search_label(item) {
        return label;
    }
    let patterns: Vec<&str> = item
        .get("patterns")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let detail = patterns.join(", ");
    if !detail.trim().is_empty() && !detail.contains(['\r', '\n']) {
        return detail.trim().to_owned();
    }
    capitalized(normalize_compact_label(
        trimmed(item, "title").unwrap_or("Web search"),
    ))
}

/// What a dynamic tool call reads as: a T3 tool's sentence, a read or search, a JavaScript or
/// Skill title, else its own title.
fn dynamic_tool_label(item: &Value, status: WorkStatus, root: Option<&str>) -> WorkLabel {
    let tool_name = trimmed(item, "toolName");
    let input = item.get("input").unwrap_or(&Value::Null);
    let label = |label: String, icon: WorkIcon| WorkLabel {
        label,
        icon,
        command: None,
    };
    if let Some(tool) = t3_tool(tool_name, input) {
        return label(t3_tool_sentence(&tool, status, input), tool.icon);
    }
    let action = tool_action(tool_name, input);
    let icon = if is_javascript_repl(tool_name) {
        WorkIcon::Code
    } else {
        match action {
            ToolAction::Read => WorkIcon::Eye,
            ToolAction::Edit => WorkIcon::SquarePen,
            ToolAction::Command => WorkIcon::Terminal,
            ToolAction::Search => WorkIcon::Search,
            ToolAction::Other => WorkIcon::Wrench,
        }
    };
    let data = serde_json::json!({ "input": input });
    if action == ToolAction::Search
        && let Some(words) = search_label(&data)
    {
        return label(words, icon);
    }
    if action == ToolAction::Read {
        let paths = collect_tool_file_paths(&data);
        return label(
            paths.first().map_or_else(
                || "Read file".to_owned(),
                |first| {
                    let path = workspace_relative_path(first, root);
                    match paths.len() - 1 {
                        0 => format!("Read {path}"),
                        more => format!("Read {path} +{more} more"),
                    }
                },
            ),
            icon,
        );
    }
    if let Some(title) = dynamic_tool_title(tool_name, input, trimmed(item, "title")) {
        return label(title, icon);
    }
    let heading = trimmed(item, "title").or(tool_name).unwrap_or("Tool");
    label(capitalized(normalize_compact_label(heading)), icon)
}

fn is_javascript_repl(tool_name: Option<&str>) -> bool {
    matches!(tool_name, Some("js" | "cua_repl.js" | "node_repl.js"))
}

/// `describeDynamicToolTitle`: a JavaScript REPL call's own title, or a Claude Skill's name.
fn dynamic_tool_title(
    tool_name: Option<&str>,
    input: &Value,
    retained: Option<&str>,
) -> Option<String> {
    if is_javascript_repl(tool_name) {
        let meaningful = retained.filter(|title| {
            !title.eq_ignore_ascii_case("js")
                && tool_name.is_none_or(|name| !title.eq_ignore_ascii_case(name))
        });
        let shown = trimmed(input, "title").or(meaningful);
        if let Some(shown) = shown {
            return Some(shown.to_owned());
        }
        let code = str_at(input, "code").unwrap_or_default();
        let computer = tool_name == Some("cua_repl.js")
            || code.contains("sky.")
            || code.contains("\"@oai/sky\"")
            || code.contains("'@oai/sky'");
        return Some(
            if computer {
                "Computer use"
            } else {
                "Run JavaScript"
            }
            .to_owned(),
        );
    }
    (tool_name == Some("Skill"))
        .then(|| trimmed(input, "skill"))
        .flatten()
        .map(|name| format!("Skill: {name}"))
}

/// `toolGroupAction` of a dynamic tool call (`classifyToolActivity` on its name and input).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolAction {
    Read,
    Edit,
    Command,
    Search,
    Other,
}

fn tool_action(tool_name: Option<&str>, input: &Value) -> ToolAction {
    let kind = trimmed(input, "kind").map(str::to_ascii_lowercase);
    let token = tool_name
        .filter(|name| !name.contains("__") && !name.contains(['.', '/']))
        .map(|name| {
            name.chars()
                .filter(|c| !matches!(c, '_' | '-') && !c.is_whitespace())
                .collect::<String>()
                .to_ascii_lowercase()
        });
    let token = token.as_deref();
    match (kind.as_deref(), token) {
        (Some("execute"), _) => ToolAction::Command,
        (Some("edit" | "move" | "delete" | "write"), _) => ToolAction::Edit,
        (Some("search"), _) | (_, Some("find" | "grep" | "glob" | "rg" | "ls")) => {
            ToolAction::Search
        }
        (Some("read"), _) | (_, Some("read" | "readfile")) => ToolAction::Read,
        (_, Some("terminal" | "bash" | "shell")) => ToolAction::Command,
        _ => ToolAction::Other,
    }
}

const SEARCH_QUERY_KEYS: [&str; 6] = ["pattern", "query", "searchTerm", "regex", "grep", "needle"];
const SEARCH_GLOB_KEYS: [&str; 6] = [
    "glob",
    "globPattern",
    "glob_pattern",
    "include",
    "filePattern",
    "file_pattern",
];
const SEARCH_TARGET_KEYS: [&str; 6] = [
    "path",
    "target_directory",
    "targetDirectory",
    "directory",
    "cwd",
    "root",
];

/// `formatSearchToolLabel`: `Searched <query> in <folder>`, `Searched files <glob>`, ...
fn search_label(data: &Value) -> Option<String> {
    let nonempty = |value: Option<&Value>| {
        value
            .filter(|value| value.as_object().is_some_and(|record| !record.is_empty()))
            .cloned()
    };
    let record = nonempty(data.get("rawInput"))
        .or_else(|| nonempty(data.get("input")))
        .or_else(|| nonempty(data.get("item").and_then(|item| item.get("input"))))
        .unwrap_or_else(|| data.clone());
    let first = |keys: &[&str]| keys.iter().find_map(|key| trimmed(&record, key));
    let query = first(&SEARCH_QUERY_KEYS);
    let glob = first(&SEARCH_GLOB_KEYS);
    let target = first(&SEARCH_TARGET_KEYS).and_then(|path| {
        path.rsplit(['/', '\\'])
            .find(|part| !part.is_empty() && *part != ".")
    });
    match (query, glob, target) {
        (Some(query), _, Some(target)) => Some(format!("Searched {query} in {target}")),
        (None, Some(glob), Some(target)) => Some(format!("Searched files {glob} in {target}")),
        (None, Some(glob), None) => Some(format!("Searched files {glob}")),
        (Some(query), _, None) => Some(format!("Searched {query}")),
        (None, None, Some(target)) => Some(format!("Searched in {target}")),
        (None, None, None) => None,
    }
}

const PATH_KEYS: [&str; 8] = [
    "path",
    "filePath",
    "file_path",
    "relativePath",
    "filename",
    "fileName",
    "newPath",
    "oldPath",
];
const NESTED_PATH_KEYS: [&str; 7] = [
    "locations",
    "item",
    "input",
    "result",
    "rawInput",
    "data",
    "changes",
];
const MAX_PATHS: usize = 8;

/// `collectToolFilePaths`: the file paths a tool call names, outermost first.
#[must_use]
pub fn collect_tool_file_paths(data: &Value) -> Vec<String> {
    fn collect(value: &Value, paths: &mut Vec<String>, depth: usize) {
        if depth > 4 || paths.len() >= MAX_PATHS {
            return;
        }
        if let Some(values) = value.as_array() {
            for value in values {
                collect(value, paths, depth + 1);
                if paths.len() >= MAX_PATHS {
                    return;
                }
            }
            return;
        }
        let Some(record) = value.as_object() else {
            return;
        };
        for key in PATH_KEYS {
            let Some(candidate) = record.get(key).and_then(Value::as_str) else {
                continue;
            };
            if candidate.trim().is_empty() || paths.iter().any(|path| path == candidate) {
                continue;
            }
            paths.push(candidate.to_owned());
            if paths.len() >= MAX_PATHS {
                return;
            }
        }
        for key in NESTED_PATH_KEYS {
            if let Some(nested) = record.get(key) {
                collect(nested, paths, depth + 1);
                if paths.len() >= MAX_PATHS {
                    return;
                }
            }
        }
    }
    let mut paths = Vec::new();
    collect(data, &mut paths, 0);
    paths
}

fn is_windows_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/'))
        || path.starts_with("\\\\")
}

/// `stripSlashPrefixedWindowsDrive`: `/C:/x` is `C:/x`.
fn strip_slash_drive(path: &str) -> &str {
    path.strip_prefix('/')
        .filter(|rest| is_windows_absolute(rest))
        .unwrap_or(path)
}

/// `isHostPath`: absolute, or under the home folder.
fn is_host_path(path: &str) -> bool {
    path.starts_with('/')
        || is_windows_absolute(path)
        || path.starts_with("~/")
        || path.starts_with("~\\")
}

/// `formatWorkspaceRelativePath`: a path under the workspace reads from the workspace's folder
/// name (`/w/t3code/src/app.ts` in `/w/t3code` is `t3code/src/app.ts`); a relative path joins it.
#[must_use]
pub fn workspace_relative_path(path: &str, workspace_root: Option<&str>) -> String {
    let windows = workspace_root
        .is_none_or(|root| is_windows_absolute(strip_slash_drive(root)) || root.starts_with("//"));
    let normalize = |path: &str| {
        if windows {
            strip_slash_drive(&path.replace('\\', "/")).to_owned()
        } else {
            path.to_owned()
        }
    };
    let path = normalize(path);
    let Some(root) = workspace_root else {
        return path;
    };
    let root = normalize(root);
    let root = root.trim_end_matches('/');
    let label = root.rsplit('/').next().unwrap_or_default();
    let fold = |text: &str| {
        if windows {
            text.to_lowercase()
        } else {
            text.to_owned()
        }
    };
    let (compared, root_compared) = (fold(&path), fold(root));
    if compared == root_compared {
        return label.to_owned();
    }
    if compared.starts_with(&format!("{root_compared}/")) {
        return format!("{label}/{}", &path[root.len() + 1..]);
    }
    if is_host_path(&path) {
        return path;
    }
    if compared.starts_with(&format!("{}/", fold(label))) {
        return path;
    }
    let relative = path.trim_start_matches("./").trim_start_matches('/');
    format!("{label}/{relative}")
}

const T3_SERVER_ALIASES: [&str; 5] = [
    "t3-code",
    "t3_code",
    "t3code",
    "t3-code-direct",
    "t3_code_direct",
];

fn t3_tool_named(name: &str) -> Option<&'static T3Tool> {
    T3_TOOLS
        .iter()
        .find(|(tool, _)| *tool == name)
        .map(|(_, tool)| tool)
}

/// `parseT3McpToolName`: the T3 tool a provider's tool name calls (`mcp__t3-code__…`,
/// `t3-code.…`, `t3_code__…`), or the bare tool name.
fn t3_tool_name(value: &str) -> Option<&'static str> {
    let label = normalize_compact_label(value);
    let known = |name: &str| {
        T3_TOOLS
            .iter()
            .find(|(tool, _)| *tool == name)
            .map(|(t, _)| *t)
    };
    if let Some(rest) = label
        .get(..5)
        .filter(|head| head.eq_ignore_ascii_case("mcp__"))
        .map(|_| &label[5..])
        && let Some(split) = rest.find("__")
    {
        let (server, tool) = (&rest[..split], &rest[split + 2..]);
        return T3_SERVER_ALIASES
            .contains(&server.to_ascii_lowercase().as_str())
            .then(|| known(tool))
            .flatten();
    }
    let lower = label.to_ascii_lowercase();
    for server in [
        "t3-code-direct",
        "t3_code_direct",
        "t3-code",
        "t3_code",
        "t3code",
    ] {
        if lower.starts_with(server) {
            let rest = &label[server.len()..];
            for separator in [".", ":", "/", "__", "_", "-", " · ", "·", " "] {
                if let Some(tool) = rest.strip_prefix(separator)
                    && let Some(name) = known(tool.trim())
                {
                    return Some(name);
                }
            }
        }
    }
    if let Some(name) = known(label) {
        return Some(name);
    }
    if !lower.starts_with("t3-code-") {
        return None;
    }
    T3_TOOLS
        .iter()
        .map(|(tool, _)| *tool)
        .filter(|tool| label.ends_with(&format!("_{tool}")))
        .max_by_key(|tool| tool.len())
}

/// `resolveT3McpToolDefinition`: the T3 tool a call makes, its action tools resolved to the
/// action they run.
fn t3_tool(tool_name: Option<&str>, input: &Value) -> Option<T3Tool> {
    let name = t3_tool_name(tool_name?)?;
    if name == "pull_request_list" {
        let query = input
            .get("query")
            .or_else(|| input.get("args").and_then(|args| args.get("query")));
        if query
            .and_then(Value::as_str)
            .is_some_and(|query| !query.trim().is_empty())
        {
            return Some(PULL_REQUEST_SEARCH);
        }
    }
    if name == "t3_mcp_server_update" && input.get("server").is_some_and(Value::is_null) {
        return Some(MCP_SERVER_REMOVE);
    }
    let action_tool = str_at(input, "action").and_then(|action| match name {
        "preview_act" => Some(format!("preview_{action}")),
        "t3_queue" => Some(format!("t3_queue_{action}")),
        "t3_pending_request" => Some(format!("t3_pending_request_{action}")),
        "t3_thread_transfer" => match action {
            "fork" => Some("t3_thread_fork".to_owned()),
            "merge_back" => Some("t3_thread_merge_back".to_owned()),
            "status" => Some("t3_thread_transfers".to_owned()),
            _ => None,
        },
        _ => None,
    });
    action_tool
        .as_deref()
        .and_then(t3_tool_named)
        .or_else(|| t3_tool_named(name))
        .copied()
}

/// The pull request a T3 pull request tool names: its `number`, or the one its `url` links,
/// with the forge's word for it (`PR`, GitLab's `MR`).
fn change_request(input: &Value) -> Option<(&'static str, u64)> {
    if let Some(url) = str_at(input, "url") {
        let parts: Vec<&str> = url.split(['/', '?', '#']).collect();
        for (index, part) in parts.iter().enumerate() {
            let short = match *part {
                "pull" | "pulls" | "pull-requests" | "pullrequest" => "PR",
                "merge_requests" => "MR",
                _ => continue,
            };
            if let Some(number) = parts
                .get(index + 1)
                .and_then(|number| number.parse::<u64>().ok())
                .filter(|number| *number > 0)
            {
                return Some((short, number));
            }
        }
    }
    input
        .get("number")
        .and_then(Value::as_u64)
        .filter(|number| *number > 0 && *number <= (1 << 53))
        .map(|number| ("PR", number))
}

/// `resolveT3McpToolPresentation`'s sentence: the status verb, then the pull request
/// (`Watching PR #3625`) or the tool's detail (`Linked a pull request`).
fn t3_tool_sentence(tool: &T3Tool, status: WorkStatus, input: &Value) -> String {
    let [action, running, completed, detail] = tool.labels;
    let verb = match status {
        WorkStatus::Completed => completed.to_owned(),
        WorkStatus::Failed => format!("Failed to {}", action.to_lowercase()),
        WorkStatus::Declined => format!("Declined to {}", action.to_lowercase()),
        WorkStatus::Stopped => format!("Stopped {}", running.to_lowercase()),
        WorkStatus::InProgress | WorkStatus::Idle => running.to_owned(),
    };
    let numbered = matches!(
        tool.action,
        "link-pr" | "unlink-pr" | "watch-pr" | "unwatch-pr"
    );
    match change_request(input).filter(|_| numbered) {
        Some((short, number)) => format!("{verb} {short} #{number}"),
        None => format!("{verb} {detail}"),
    }
}

const MAX_COMMAND_SEGMENTS: usize = 64;
const SHELL_PROGRAMS: [&str; 7] = ["sh", "bash", "zsh", "dash", "ash", "ksh", "fish"];
const SHELL_OPTIONS_WITH_VALUE: [&str; 4] = ["-o", "-O", "--rcfile", "--init-file"];
const SHELL_COMMAND_WRAPPERS: [&str; 3] = ["builtin", "command", "exec"];
const SHELL_PRECOMMAND_MODIFIERS: [&str; 3] = ["nocorrect", "noglob", "time"];
const NON_PROGRAM_PREFIX: &str = "<>(){}[];|&$`#!%@:";
const NON_PROGRAM_SUFFIX: &str = "){]}`";
const ENV_OPTIONS_WITH_VALUE: &[&str] = &[
    "-a",
    "--argv0",
    "-C",
    "--chdir",
    "-S",
    "--split-string",
    "-u",
    "--unset",
];
const ENV_FLAGS: &[&str] = &[
    "-",
    "-0",
    "--null",
    "-i",
    "--ignore-environment",
    "--debug",
    "-v",
];
const SUDO_OPTIONS_WITH_VALUE: &[&str] = &[
    "-C",
    "--close-from",
    "-D",
    "--chdir",
    "-g",
    "--group",
    "-h",
    "--host",
    "-p",
    "--prompt",
    "-R",
    "--chroot",
    "-r",
    "--role",
    "-T",
    "--command-timeout",
    "-t",
    "--type",
    "-u",
    "--user",
];
const SUDO_FLAGS: &[&str] = &[
    "-A",
    "--askpass",
    "-B",
    "--bell",
    "-b",
    "--background",
    "-E",
    "-H",
    "--set-home",
    "-i",
    "--login",
    "-k",
    "--reset-timestamp",
    "-N",
    "--no-update",
    "-n",
    "--non-interactive",
    "-P",
    "--preserve-groups",
    "-S",
    "--stdin",
    "-s",
    "--shell",
];

/// `NON_DESCRIPTIVE_SHELL_PROGRAMS`: builtins and keywords no row is named after.
const NON_DESCRIPTIVE: &[&str] = &[
    "!",
    "#",
    ".",
    ":",
    "[",
    "[[",
    "alias",
    "and",
    "autoload",
    "begin",
    "bg",
    "bind",
    "bindkey",
    "break",
    "builtin",
    "caller",
    "case",
    "catch",
    "cd",
    "command",
    "compgen",
    "complete",
    "compopt",
    "continue",
    "coproc",
    "declare",
    "dirs",
    "disown",
    "do",
    "done",
    "elif",
    "else",
    "enable",
    "end",
    "esac",
    "eval",
    "exec",
    "exit",
    "export",
    "false",
    "fc",
    "fg",
    "fi",
    "finally",
    "for",
    "foreach",
    "function",
    "getopts",
    "history",
    "if",
    "in",
    "jobs",
    "let",
    "local",
    "logout",
    "mapfile",
    "nocorrect",
    "noglob",
    "not",
    "or",
    "popd",
    "pushd",
    "read",
    "readarray",
    "readonly",
    "repeat",
    "return",
    "select",
    "set",
    "setopt",
    "shift",
    "shopt",
    "source",
    "switch",
    "suspend",
    "test",
    "then",
    "time",
    "times",
    "trap",
    "try",
    "true",
    "type",
    "typeset",
    "ulimit",
    "umask",
    "unalias",
    "until",
    "unset",
    "unsetopt",
    "wait",
    "while",
];

/// `TERMINAL_SHELL_PROGRAMS`: keywords after which the next command is not the one that runs.
const TERMINAL: &[&str] = &[
    "and", "begin", "break", "case", "catch", "continue", "coproc", "do", "done", "elif", "else",
    "end", "esac", "exec", "exit", "false", "fi", "finally", "for", "foreach", "function", "if",
    "in", "not", "or", "repeat", "return", "select", "switch", "then", "try", "until", "while",
];

fn non_descriptive(program: &str) -> bool {
    NON_DESCRIPTIVE.contains(&program)
}

/// The first command of a script and what follows its separator (`;`, `&&`, `||`, `|`, `&` or a
/// newline), outside quotes, substitutions and groups.
struct CommandSplit<'a> {
    first: &'a str,
    separator: Option<&'a str>,
    rest: Option<&'a str>,
}

fn split_first_command(command: &str) -> CommandSplit<'_> {
    let bytes = command.as_bytes();
    // Open quotes, `$(` substitutions and groups, innermost last.
    let mut open: Vec<u8> = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        let next = bytes.get(index + 1).copied();
        match open.last().copied() {
            Some(b'\'') => {
                if byte == b'\'' {
                    open.pop();
                }
            }
            Some(b'`') => match byte {
                b'\\' => index += 1,
                b'`' => {
                    open.pop();
                }
                _ => {}
            },
            Some(b'"') => match (byte, next) {
                (b'\\', _) => index += 1,
                (b'"', _) => {
                    open.pop();
                }
                (b'$', Some(b'(')) => {
                    open.push(b'(');
                    index += 1;
                }
                (b'`', _) => open.push(b'`'),
                _ => {}
            },
            top => match byte {
                b'\\' => index += 1,
                b'\'' | b'"' | b'`' | b'(' | b'{' => open.push(byte),
                b')' | b'}' => {
                    if top == Some(if byte == b')' { b'(' } else { b'{' }) {
                        open.pop();
                    }
                }
                b'#' if top.is_none() && (index == 0 || bytes[index - 1].is_ascii_whitespace()) => {
                    // A comment runs to the end of its line.
                    while index < bytes.len() && bytes[index] != b'\n' {
                        index += 1;
                    }
                    continue;
                }
                b';' | b'&' | b'|' | b'\n' if top.is_none() => {
                    let redirect = byte == b'&'
                        && (next == Some(b'>')
                            || (index > 0 && matches!(bytes[index - 1], b'>' | b'<')));
                    if !redirect {
                        let width = match (byte, next) {
                            (b'&', Some(b'&')) | (b'|', Some(b'|')) | (b';', Some(b';')) => 2,
                            _ => 1,
                        };
                        let rest = command[index + width..].trim();
                        return CommandSplit {
                            first: &command[..index],
                            separator: Some(&command[index..index + width]),
                            rest: (!rest.is_empty()).then_some(rest),
                        };
                    }
                }
                _ => {}
            },
        }
        index += 1;
    }
    CommandSplit {
        first: command,
        separator: None,
        rest: None,
    }
}

/// A `$( … )` substitution's text after its `$`, its own quotes and groups included.
fn substitution(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    word: &mut String,
) -> Option<()> {
    let mut depth = 0_usize;
    let mut quote: Option<char> = None;
    loop {
        let c = chars.next()?;
        word.push(c);
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some('"') | None, '\\') => word.push(chars.next()?),
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(());
                }
            }
            _ => {}
        }
    }
}

/// The script's words as the shell splits them, quotes removed; `None` when a quote never
/// closes.
fn tokenize(command: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(next) = chars.next()
                    && next != '\n'
                {
                    word.push(next);
                }
                in_word = true;
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        other => word.push(other),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            escaped @ ('"' | '\\' | '$' | '`') => word.push(escaped),
                            '\n' => {}
                            other => {
                                word.push('\\');
                                word.push(other);
                            }
                        },
                        '$' if chars.peek() == Some(&'(') => {
                            word.push('$');
                            substitution(&mut chars, &mut word)?;
                        }
                        other => word.push(other),
                    }
                }
            }
            '$' if chars.peek() == Some(&'(') => {
                in_word = true;
                word.push('$');
                substitution(&mut chars, &mut word)?;
            }
            c if c.is_whitespace() => {
                if in_word {
                    tokens.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            other => {
                word.push(other);
                in_word = true;
            }
        }
    }
    if in_word {
        tokens.push(word);
    }
    Some(tokens)
}

/// `commandWithoutLeadingShellComments`: the script after its leading comment lines.
fn without_leading_comments(command: &str) -> Option<&str> {
    let mut rest = command.trim_start();
    while rest.starts_with('#') {
        rest = rest.split_once('\n')?.1.trim_start();
    }
    (!rest.is_empty()).then_some(rest)
}

/// Where a redirection at `index` ends: `2>/dev/null` is one word, `> out.txt` two.
fn after_redirection(tokens: &[String], index: usize) -> Option<usize> {
    let token = tokens[index].as_str();
    let operator = token
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start_matches('&');
    if !operator.starts_with(['<', '>']) || token.starts_with("<(") || token.starts_with(">(") {
        return None;
    }
    let bare = operator
        .trim_start_matches(['<', '>'])
        .trim_start_matches('&')
        .is_empty();
    Some(if bare { index + 2 } else { index + 1 })
}

fn is_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    let name = name.strip_suffix('+').unwrap_or(name);
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `shellCommandArgumentIndex`: where a shell's `-c` script sits among its arguments.
fn shell_script_index(shell: &str, tokens: &[String], start: usize) -> Option<usize> {
    let mut command_mode = false;
    let mut index = start;
    while index < tokens.len() {
        let option = tokens[index].as_str();
        if option == "--" || option == "-" {
            return command_mode.then_some(index + 1);
        }
        if !option.starts_with(['-', '+']) {
            return command_mode.then_some(index);
        }
        let attaches_name = shell == "zsh" || shell == "ksh";
        let letters =
            |text: &str| text.len() > 1 && text[1..].chars().all(|c| c.is_ascii_alphabetic());
        let takes_value = if attaches_name {
            letters(option) && option.find('o') == Some(option.len() - 1)
        } else {
            letters(option) && option.ends_with(['o', 'O'])
        };
        let flags = if attaches_name {
            option.split('o').next().unwrap_or(option)
        } else {
            option
        };
        let short_command = letters(flags)
            && flags[1..].contains('c')
            && (shell == "zsh" || flags.starts_with('-'));
        if short_command && shell != "fish" {
            index += if attaches_name {
                usize::from(takes_value)
            } else {
                flags.matches(['o', 'O']).count()
            };
            command_mode = true;
            index += 1;
            continue;
        }
        if SHELL_OPTIONS_WITH_VALUE.contains(&option) || takes_value {
            index += 2;
            continue;
        }
        if option == "--command" || short_command {
            let skip = shell != "fish" && tokens.get(index + 1).is_some_and(|next| next == "--");
            return Some(index + 1 + usize::from(skip));
        }
        index += 1;
    }
    command_mode.then_some(tokens.len())
}

/// The script `cmd /c` or `powershell -Command` runs.
fn windows_script_index(shell: &str, tokens: &[String]) -> Option<usize> {
    for (index, token) in tokens.iter().enumerate().skip(1) {
        let option = token.to_ascii_lowercase();
        if shell == "cmd" {
            if option == "/c" {
                return Some(index + 1);
            }
            if !option.starts_with('/') {
                return None;
            }
        } else if matches!(option.as_str(), "-c" | "-command" | "-com" | "-comm") {
            return Some(index + 1);
        } else if !option.starts_with('-') {
            return None;
        }
    }
    None
}

/// `timeout 10s`, `nohup` and `nice` around the program that runs.
fn wrapped_target(wrapper: &str, tokens: &[String], index: usize) -> Option<usize> {
    let at = |offset: usize| tokens.get(index + offset).map(String::as_str);
    match wrapper {
        "nohup" => {
            let target = index + 1 + usize::from(at(1) == Some("--"));
            tokens
                .get(target)
                .filter(|target| !target.starts_with('-'))
                .map(|_| target)
        }
        "timeout" | "gtimeout" => {
            let mut target = index + 1;
            while let Some(option) = tokens.get(target).filter(|option| option.starts_with('-')) {
                if option == "--" {
                    target += 1;
                    break;
                }
                target += if matches!(option.as_str(), "-k" | "-s" | "--kill-after" | "--signal") {
                    2
                } else {
                    1
                };
            }
            let duration = tokens.get(target)?;
            let digits = duration.trim_end_matches(['s', 'm', 'h', 'd']);
            (!digits.is_empty()
                && digits.chars().all(|c| c.is_ascii_digit() || c == '.')
                && tokens.get(target + 1).is_some())
            .then_some(target + 1)
        }
        _ => None,
    }
}

/// `commandProgramName`: the program a shell command runs, past environment assignments,
/// `sudo`/`env`/`timeout` wrappers, `bash -lc` scripts and leading `cd` steps, or `None` when
/// only shell syntax or builtins run.
#[must_use]
pub fn command_program_name(command: &str) -> Option<String> {
    program_name(command, 0, true, MAX_COMMAND_SEGMENTS)
}

#[allow(clippy::too_many_lines)]
fn program_name(command: &str, depth: usize, shell: bool, segments: usize) -> Option<String> {
    if depth >= 8 || segments == 0 {
        return None;
    }
    let command = without_leading_comments(command)?;
    if command.starts_with("[[") {
        return None;
    }
    let split = split_first_command(command);
    let next = |shell: bool| {
        split
            .rest
            .and_then(|rest| program_name(rest, depth, shell, segments - 1))
    };
    let tokens = tokenize(split.first.trim())?;
    let mut index = 0;
    let mut wrapper: Option<&str> = None;
    let mut shell = shell;
    let mut skipped = false;
    while index < tokens.len() {
        let token = tokens[index].as_str();
        if let Some(after) = after_redirection(&tokens, index) {
            skipped = true;
            index = after;
            continue;
        }
        if wrapper.is_none() && is_assignment(token) {
            skipped = true;
            index += 1;
            continue;
        }
        if shell && token == ":" {
            return if split.separator == Some("||") {
                None
            } else {
                next(shell)
            };
        }
        if token.starts_with(|c| NON_PROGRAM_PREFIX.contains(c))
            && !(token.starts_with('$') && token.contains('/'))
        {
            return (shell && token.starts_with('['))
                .then(|| next(true))
                .flatten();
        }
        let program = token.rsplit(['/', '\\']).next().unwrap_or(token);
        let unqualified = program == token;
        if program == "env" || program == "sudo" {
            wrapper = Some(program);
            shell = false;
            index += 1;
            continue;
        }
        if let Some(wrapping) = wrapper {
            if token == "--" {
                wrapper = None;
                index += 1;
                continue;
            }
            if let Some(letters) = token.strip_prefix('-') {
                let (with_value, flags): (&[&str], &[&str]) = if wrapping == "env" {
                    (ENV_OPTIONS_WITH_VALUE, ENV_FLAGS)
                } else {
                    (SUDO_OPTIONS_WITH_VALUE, SUDO_FLAGS)
                };
                if wrapping == "env" && matches!(token, "-S" | "--split-string") {
                    return tokens
                        .get(index + 1)
                        .and_then(|split| program_name(split, depth + 1, false, segments));
                }
                if wrapping == "sudo" && token.starts_with("--preserve-env") {
                    index += 1;
                    continue;
                }
                if with_value.contains(&token) {
                    tokens.get(index + 1)?;
                    index += 2;
                    continue;
                }
                if flags.contains(&token) {
                    index += 1;
                    continue;
                }
                if let Some((option, _)) = token.split_once('=')
                    && token.starts_with("--")
                {
                    if !with_value.contains(&option) {
                        return None;
                    }
                    index += 1;
                    continue;
                }
                if !token.starts_with("--") && token.len() > 2 {
                    let mut consumes = false;
                    for (offset, letter) in letters.char_indices() {
                        let short = format!("-{letter}");
                        if with_value.contains(&short.as_str()) {
                            consumes = offset == token.len() - 2;
                            break;
                        }
                        if !flags.contains(&short.as_str()) {
                            return None;
                        }
                    }
                    if consumes {
                        tokens.get(index + 1)?;
                    }
                    index += if consumes { 2 } else { 1 };
                    continue;
                }
                return None;
            }
        }
        let lower = program.to_ascii_lowercase();
        let bare = lower.strip_suffix(".exe").unwrap_or(&lower);
        if SHELL_PROGRAMS.contains(&bare)
            && let Some(script) = shell_script_index(bare, &tokens, index + 1)
        {
            return tokens
                .get(script)
                .and_then(|script| program_name(script, depth + 1, true, segments));
        }
        if matches!(bare, "cmd" | "powershell" | "pwsh")
            && let Some(script) = windows_script_index(bare, &tokens[index..])
        {
            return tokens
                .get(index + script)
                .and_then(|script| program_name(script, depth + 1, true, segments));
        }
        if shell && unqualified && SHELL_PRECOMMAND_MODIFIERS.contains(&program) {
            index += 1;
            if program == "time" && tokens.get(index).is_some_and(|next| next == "-p") {
                index += 1;
            }
            if tokens.get(index).is_some_and(|next| next.starts_with('-')) {
                return None;
            }
            continue;
        }
        if unqualified
            && let Some(target) = wrapped_target(program, &tokens, index)
            && let Some(program) =
                program_name(&tokens[target..].join(" "), depth + 1, false, segments)
        {
            return Some(program);
        }
        if unqualified && SHELL_COMMAND_WRAPPERS.contains(&program) {
            let mut target = index + 1;
            while tokens
                .get(target)
                .is_some_and(|option| option == "-p" || option == "--")
            {
                target += 1;
            }
            if tokens
                .get(target)
                .is_none_or(|option| option.starts_with('-'))
            {
                return None;
            }
            return program_name(
                &tokens[target..].join(" "),
                depth + 1,
                program != "exec",
                segments,
            );
        }
        if shell
            && unqualified
            && non_descriptive(program)
            && (!TERMINAL.contains(&program)
                || (program == "false" && split.separator != Some("&&")))
            && !(program == "true" && split.separator == Some("||"))
            && split.rest.is_some()
        {
            return next(true);
        }
        if program.is_empty()
            || (unqualified && non_descriptive(program))
            || program.starts_with(|c| NON_PROGRAM_PREFIX.contains(c))
            || program.ends_with(|c| NON_PROGRAM_SUFFIX.contains(c))
            || program.ends_with("()")
        {
            return None;
        }
        return Some(program.to_owned());
    }
    if skipped && wrapper.is_none() {
        return next(shell);
    }
    None
}

/// `commandDisplayText`: a lone `bash -lc '…'` (or `cmd /c`, `powershell -Command`) shows the
/// script it runs; control characters show as their Unicode pictures (ESC as ␛).
#[must_use]
pub fn command_display_text(command: &str) -> String {
    visible_control_characters(&without_shell_wrapper(command))
}

fn without_shell_wrapper(command: &str) -> String {
    let trimmed = command.trim();
    let split = split_first_command(trimmed);
    if split.rest.is_some() || split.separator.is_some() {
        return trimmed.to_owned();
    }
    let Some(tokens) = tokenize(trimmed) else {
        return trimmed.to_owned();
    };
    let Some(executable) = tokens
        .first()
        .and_then(|first| first.rsplit(['/', '\\']).next())
        .map(str::to_ascii_lowercase)
    else {
        return trimmed.to_owned();
    };
    let program = executable.strip_suffix(".exe").unwrap_or(&executable);
    let script = if SHELL_PROGRAMS.contains(&program) {
        shell_script_index(program, &tokens, 1)
    } else if matches!(program, "cmd" | "powershell" | "pwsh") {
        windows_script_index(program, &tokens)
    } else {
        None
    };
    match script {
        Some(index) if index + 1 == tokens.len() => {
            let script = tokens[index].trim();
            if script.is_empty() {
                trimmed.to_owned()
            } else {
                script.to_owned()
            }
        }
        _ => trimmed.to_owned(),
    }
}

/// `withVisibleControlCharacters`.
fn visible_control_characters(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{7f}' => '␡',
            '\t' | '\n' | '\r' => c,
            c if u32::from(c) < 0x20 => char::from_u32(0x2400 + u32::from(c)).unwrap_or(c),
            c => c,
        })
        .collect()
}

/// Text on one line, as a single-line label shows it: whitespace runs closed to single spaces.
#[must_use]
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `THOUGHT_PREVIEW_SOURCE_MAX_LENGTH`: how much of a thought the live line reads.
const THOUGHT_SOURCE_MAX: usize = 8_192;

/// `liveThoughtLine`: a thought's bold heading, else its first sentence, as plain words.
#[must_use]
pub fn live_thought_line(markdown: &str) -> String {
    let end = markdown
        .char_indices()
        .nth(THOUGHT_SOURCE_MAX)
        .map_or(markdown.len(), |(index, _)| index);
    let source = &markdown[..end];
    let heading = thought_heading(source);
    let mut text = plain_markdown(heading.unwrap_or(source));
    text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if heading.is_some() {
        return text;
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (position, &(_, c)) in chars.iter().enumerate() {
        let closer = |offset: usize, set: &str| {
            chars
                .get(position + offset)
                .is_some_and(|&(_, next)| set.contains(next))
        };
        let cut = |offset: usize| {
            chars
                .get(position + offset)
                .map_or(text.len(), |&(next, _)| next)
        };
        if matches!(c, '.' | '?' | '!') {
            let quoted = usize::from(closer(1, "\"'”’)"));
            if chars
                .get(position + 1 + quoted)
                .is_some_and(|&(_, next)| next.is_whitespace())
            {
                return text[..cut(1 + quoted)].to_owned();
            }
        } else if matches!(c, '。' | '！' | '？') {
            let quoted = usize::from(closer(1, "\"'”’）」』"));
            return text[..cut(1 + quoted)].to_owned();
        }
    }
    text
}

/// A thought's leading `**Heading**` line.
fn thought_heading(source: &str) -> Option<&str> {
    let rest = source.trim_start().strip_prefix("**")?;
    let close = rest.find("**")?;
    let heading = &rest[..close];
    if heading.is_empty() || heading.contains(['*', '\r', '\n']) {
        return None;
    }
    let after = rest[close + 2..].trim_start_matches([' ', '\t']);
    let after = after.strip_prefix('\r').unwrap_or(after);
    (after.is_empty() || after.starts_with('\n')).then_some(heading)
}

/// Markdown's marks dropped: links to their text, list and heading markers, bold, code ticks,
/// strikes and emphasis.
fn plain_markdown(markdown: &str) -> String {
    let mut linked = String::with_capacity(markdown.len());
    let mut rest = markdown;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = after.find(']').and_then(|close| {
            after[close + 1..]
                .strip_prefix('(')
                .and_then(|target| target.find(')'))
                .map(|end| (close, close + 2 + end + 1))
        });
        let Some((close, end)) = link.filter(|(close, _)| !after[..*close].contains('[')) else {
            linked.push_str(&rest[..=open]);
            rest = after;
            continue;
        };
        linked.push_str(rest[..open].strip_suffix('!').unwrap_or(&rest[..open]));
        linked.push_str(&after[..close]);
        rest = &after[end..];
    }
    linked.push_str(rest);
    let lines: Vec<&str> = linked
        .lines()
        .map(|line| {
            let body = line.trim_start_matches([' ', '\t']);
            let marker = body.find([' ', '\t']).filter(|&at| {
                let mark = &body[..at];
                (mark.chars().all(|c| c == '#') && mark.len() <= 6)
                    || matches!(mark, "-" | "*" | "+")
                    || mark.strip_suffix('.').is_some_and(|digits| {
                        !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
                    })
            });
            marker.map_or(line, |at| body[at..].trim_start_matches([' ', '\t']))
        })
        .collect();
    let joined = lines
        .join("\n")
        .replace("***", "")
        .replace("**", "")
        .replace("~~", "")
        .replace('`', "");
    strip_emphasis(&joined)
}

/// `*word*` and `_word_` emphasis without its marks, where a word boundary surrounds it
/// (`liveThoughtLine`'s two emphasis patterns; `_` may sit inside a word: `_foo_bar_`).
fn strip_emphasis(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        let before = index.checked_sub(1).map(|at| chars[at]);
        let opens = match c {
            '*' => before.is_none_or(|b| !(word(b) || b == '*')),
            '_' => before.is_none_or(|b| !word(b)),
            _ => false,
        } && chars
            .get(index + 1)
            .is_some_and(|&next| !(next.is_whitespace() || (c == '_' && next == '_')));
        let close = opens
            .then(|| {
                let mut at = index + 1;
                while let Some(&inner) = chars.get(at) {
                    let inside_word = c == '_'
                        && inner == '_'
                        && word(chars[at - 1])
                        && chars.get(at + 1).is_some_and(|&next| word(next));
                    if inner == '\n' || (inner == c && !inside_word) {
                        break;
                    }
                    if c == '*' && inner == '*' {
                        break;
                    }
                    at += 1;
                }
                (chars.get(at) == Some(&c)).then_some(at)
            })
            .flatten()
            .filter(|&at| {
                let last = chars[at - 1];
                at > index + 1
                    && !last.is_whitespace()
                    && last != '_'
                    && chars
                        .get(at + 1)
                        .is_none_or(|&after| !(word(after) || (c == '*' && after == '*')))
            });
        if let Some(at) = close {
            out.extend(&chars[index + 1..at]);
            index = at + 1;
            continue;
        }
        out.push(c);
        index += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn command_program_names_match_nightly() {
        for (command, program) in [
            ("bash -euo pipefail -c \"ls -la\"", Some("ls")),
            (
                "zsh -lc 'CI=1 env -u DEBUG sudo -u root vp test run'",
                Some("vp"),
            ),
            (
                "/bin/zsh -lc 'git status\nsed -n '\"'1,20p' apps/web/src/components/DiffPanel.tsx\"",
                Some("git"),
            ),
            ("powershell -NoP -c \"git status\"", Some("git")),
            ("sudo -u root pnpm test", Some("pnpm")),
            ("zsh script.sh -c 'git status'", Some("zsh")),
            ("if test -f package.json; then vp test; fi", None),
            ("vp test && git status", Some("vp")),
            ("cd packages/client-runtime && vp test run", Some("vp")),
            ("source ~/.nvm/nvm.sh && nvm use", Some("nvm")),
            (
                "DIR=\"$(python3 -c \"import sys; print(sys.version)\")\" && pnpm test",
                Some("pnpm"),
            ),
            ("timeout 10s python3 script.py", Some("python3")),
            ("command -v git", None),
            (
                "# first comment\n  # second comment\ngit status",
                Some("git"),
            ),
            (
                "ssh pve-home 'pct exec 101 -- bash -c \"\n  systemctl status t3\n\"'",
                Some("ssh"),
            ),
            ("/usr/bin/python3 -m pytest", Some("python3")),
        ] {
            assert_eq!(
                command_program_name(command).as_deref(),
                program,
                "{command:?}"
            );
        }
    }

    #[test]
    fn command_display_text_unwraps_a_lone_shell_script() {
        assert_eq!(
            command_display_text("bash -eo pipefail -c \"printf ok\""),
            "printf ok"
        );
        assert_eq!(
            command_display_text(
                "/bin/zsh -lc 'curl -H \"Authorization: Bearer [REDACTED_SECRET]\" https://example.com'"
            ),
            "curl -H \"Authorization: Bearer [REDACTED_SECRET]\" https://example.com"
        );
        assert_eq!(command_display_text("cmd.exe /c \"npm test\""), "npm test");
        assert_eq!(
            command_display_text("git status && git diff"),
            "git status && git diff",
            "two commands stay as written"
        );
        assert_eq!(command_display_text("printf '\u{1b}[1m'"), "printf '␛[1m'");
    }

    #[test]
    fn commands_read_as_their_program_without_cutting_a_quote() {
        let item = json!({
            "type": "command_execution", "status": "completed",
            "input": "ssh pve-home 'pct exec 101 -- bash -c \"\n  journalctl -u t3 -n 50\n\"'",
        });
        let label = work_label(&item, Some("/w/t3code")).expect("a command row");
        assert_eq!(label.label, "Ran ssh");
        assert_eq!(label.icon, WorkIcon::Terminal);
        assert_eq!(
            one_line(label.command.as_deref().expect("its command")),
            "ssh pve-home 'pct exec 101 -- bash -c \" journalctl -u t3 -n 50 \"'"
        );
        let running =
            json!({ "type": "command_execution", "status": "running", "input": "cargo test" });
        assert_eq!(
            work_label(&running, None).map(|label| label.label),
            Some("Running cargo".into())
        );
        let failed = json!({ "type": "command_execution", "status": "failed", "input": "if true; then :; fi" });
        assert_eq!(
            work_label(&failed, None).map(|label| label.label),
            Some("Failed command".into()),
            "no program reads from shell syntax"
        );
    }

    #[test]
    fn reads_and_edits_read_from_the_workspace_folder() {
        let read = json!({
            "type": "dynamic_tool", "status": "completed", "toolName": "Read",
            "title": "Read /Volumes/dev-disk/t3code-worktrees/w6b/apps/server/src/lifecycle.ts",
            "input": { "file_path": "/Volumes/dev-disk/t3code-worktrees/w6b/apps/server/src/lifecycle.ts" },
        });
        let label =
            work_label(&read, Some("/Volumes/dev-disk/t3code-worktrees/w6b")).expect("a read");
        assert_eq!(label.label, "Read w6b/apps/server/src/lifecycle.ts");
        assert_eq!(label.icon, WorkIcon::Eye);
        assert_eq!(
            workspace_relative_path("/etc/hosts", Some("/w/t3code")),
            "/etc/hosts",
            "a path outside the workspace stays whole"
        );
        assert_eq!(
            workspace_relative_path("src/a.ts", Some("/w/t3code")),
            "t3code/src/a.ts"
        );
        let edit = json!({
            "type": "file_change", "status": "completed", "fileName": "/w/t3code/src/links.ts",
            "changes": [{ "path": "/w/t3code/src/links.ts" }, { "path": "/w/t3code/src/ttl.ts" }],
        });
        let label = work_label(&edit, Some("/w/t3code")).expect("an edit");
        assert_eq!(
            (label.label.as_str(), label.icon),
            ("t3code/src/links.ts +1 more", WorkIcon::SquarePen)
        );
        let grep = json!({
            "type": "dynamic_tool", "status": "completed", "toolName": "Grep",
            "input": { "pattern": "derivePendingBackgroundWork", "path": "/w/t3code/packages" },
        });
        assert_eq!(
            work_label(&grep, Some("/w/t3code")).map(|label| (label.label, label.icon)),
            Some((
                "Searched derivePendingBackgroundWork in packages".into(),
                WorkIcon::Search
            ))
        );
    }

    #[test]
    fn t3_tools_read_as_their_sentence() {
        let watch = json!({
            "type": "dynamic_tool", "status": "completed",
            "toolName": "mcp__t3-code__watch_pull_request",
            "input": { "number": 3625 },
        });
        let label = work_label(&watch, None).expect("a T3 tool");
        assert_eq!(label.label, "Watching PR #3625");
        assert_eq!(label.icon, WorkIcon::PullRequest);
        let by_url = json!({
            "type": "dynamic_tool", "status": "failed", "toolName": "t3-code.link_pull_request",
            "input": { "url": "https://gitlab.com/acme/app/-/merge_requests/12" },
        });
        assert_eq!(
            work_label(&by_url, None).map(|label| label.label),
            Some("Failed to link MR #12".into())
        );
        let delegate = json!({
            "type": "dynamic_tool", "status": "running", "toolName": "mcp__t3-code__delegate_task",
            "input": { "task": "Audit" },
        });
        let label = work_label(&delegate, None).expect("delegate_task");
        assert_eq!(label.icon, WorkIcon::T3Code);
        let snapshot = json!({
            "type": "dynamic_tool", "status": "completed", "toolName": "mcp__t3-code__preview_act",
            "input": { "action": "snapshot" },
        });
        assert_eq!(
            work_label(&snapshot, None).map(|label| (label.label, label.icon)),
            Some((
                "Took a snapshot of the preview page".into(),
                WorkIcon::Browser
            ))
        );
    }

    #[test]
    fn notifications_read_as_their_summary_under_their_source() {
        let finished = json!({
            "type": "notification", "status": "completed",
            "summary": "Delegated task \"Audit share links\" finished", "outcome": "completed",
            "source": { "kind": "delegated_task", "taskIds": ["t1"], "childThreadId": "child" },
        });
        assert_eq!(
            work_label(&finished, None).map(|label| (label.label, label.icon)),
            Some((
                "Delegated task \"Audit share links\" finished".into(),
                WorkIcon::Bot
            ))
        );
        let failed = json!({
            "type": "notification", "summary": "Command \"vp test\" failed (exit 1)",
            "outcome": "failed", "source": { "kind": "command" },
        });
        assert_eq!(
            work_label(&failed, None).map(|label| label.icon),
            Some(WorkIcon::CircleAlert)
        );
        assert_eq!(work_label(&json!({ "type": "notification" }), None), None);
    }

    #[test]
    fn live_thought_lines_read_a_heading_or_the_first_sentence() {
        assert_eq!(
            live_thought_line("**Checking the settings read**\n\nThe error indicates a failure."),
            "Checking the settings read"
        );
        assert_eq!(
            live_thought_line(
                "The error indicates a settings read failure in `lifecycle.ts`. I'll check the \
                 [loader](https://x.dev) next."
            ),
            "The error indicates a settings read failure in lifecycle.ts."
        );
        assert_eq!(
            live_thought_line("- Look at *both* files\n- then decide"),
            "Look at both files then decide"
        );
        assert_eq!(
            live_thought_line("Rename _snake_case_ but keep snake_case and 2*3*4"),
            "Rename snake_case but keep snake_case and 2*3*4"
        );
    }
}
