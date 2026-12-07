//! `AppViewModel`: what a native workspace shell shows, derived purely from the [`ClientStore`]
//! and the UI's own selection. Views read it and nothing else, so every surface (desktop, a future
//! mobile shell, headless snapshots) shows the same thing for the same state.

use std::collections::HashSet;

use serde_json::Value;
use t3_contracts::base::WireString as _;
use t3_contracts::orchestration_v2::{
    OrchestrationV2ShellThreadStatus, OrchestrationV2ThreadProjection, OrchestrationV2ThreadShell,
};

use crate::store::{ClientStore, ConnectionStatus, plain_terminal_lines};

/// The composer's placeholder, the web client's `DEFAULT_COMPOSER_PLACEHOLDER`.
pub const COMPOSER_PLACEHOLDER: &str = "Ask anything. @ files, $ skills, / commands";

/// How many output lines a tool card previews.
const TOOL_OUTPUT_LINES: usize = 6;

/// How many scrollback lines the terminal drawer shows.
const TERMINAL_LINES: usize = 400;

/// The UI's own state the view model reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiState {
    /// The open thread.
    pub selected_thread: Option<String>,
    /// Whether the terminal drawer is open.
    pub terminal_open: bool,
    /// The terminal the drawer shows.
    pub terminal_id: String,
}

/// The 18 project icon colours of the web client, in its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectColor {
    /// Gray.
    Gray,
    /// Red.
    Red,
    /// Orange.
    Orange,
    /// Amber.
    Amber,
    /// Yellow.
    Yellow,
    /// Lime.
    Lime,
    /// Green.
    Green,
    /// Emerald.
    Emerald,
    /// Teal.
    Teal,
    /// Cyan.
    Cyan,
    /// Sky.
    Sky,
    /// Blue.
    Blue,
    /// Indigo.
    Indigo,
    /// Violet.
    Violet,
    /// Purple.
    Purple,
    /// Fuchsia.
    Fuchsia,
    /// Pink.
    Pink,
    /// Rose.
    Rose,
}

impl ProjectColor {
    /// Every colour, in the web client's order.
    pub const ALL: [ProjectColor; 18] = [
        Self::Gray,
        Self::Red,
        Self::Orange,
        Self::Amber,
        Self::Yellow,
        Self::Lime,
        Self::Green,
        Self::Emerald,
        Self::Teal,
        Self::Cyan,
        Self::Sky,
        Self::Blue,
        Self::Indigo,
        Self::Violet,
        Self::Purple,
        Self::Fuchsia,
        Self::Pink,
        Self::Rose,
    ];

    /// `projectIdentity.ts`'s `projectColor`: a stable hash of the NFKC, trimmed, lowercased
    /// name.
    #[must_use]
    pub fn for_name(name: &str) -> Self {
        let seed = nfkc(name).trim().to_lowercase();
        let seed = if seed.is_empty() {
            "project".to_owned()
        } else {
            seed
        };
        let count = Self::ALL.len();
        let index = seed
            .chars()
            .fold(0usize, |index, glyph| (index * 31 + glyph as usize) % count);
        Self::ALL[index]
    }
}

/// A project's two-letter mark and colour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectBadge {
    /// The monogram, one or two glyphs.
    pub monogram: String,
    /// The tile colour.
    pub color: ProjectColor,
}

impl ProjectBadge {
    /// The badge of a project name.
    #[must_use]
    pub fn for_name(name: &str) -> Self {
        Self {
            monogram: project_monogram(name),
            color: ProjectColor::for_name(name),
        }
    }
}

fn nfkc(text: &str) -> std::borrow::Cow<'_, str> {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfkc().normalize(text)
}

fn is_mark(glyph: char) -> bool {
    use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
    GeneralCategoryGroup::Mark
        .contains(icu_properties::CodePointMapData::<GeneralCategory>::new().get(glyph))
}

/// `SINGLE_GLYPH_SCRIPT`: one ideograph or syllable block already reads as a compact mark.
fn is_single_glyph_script(glyph: char) -> bool {
    use icu_properties::props::Script;
    let scripts = icu_properties::script::ScriptWithExtensions::new();
    [
        Script::Han,
        Script::Hiragana,
        Script::Katakana,
        Script::Hangul,
    ]
    .into_iter()
    .any(|script| scripts.has_script(glyph, script))
}

/// A word's glyphs: each base character with the combining marks after it.
fn glyphs(word: &str) -> Vec<String> {
    let mut glyphs: Vec<String> = Vec::new();
    for glyph in word.chars() {
        match glyphs.last_mut() {
            Some(last) if is_mark(glyph) => last.push(glyph),
            _ => glyphs.push(glyph.to_string()),
        }
    }
    glyphs
}

/// The first glyph of `glyph` uppercased (`ß` → `S`), so neither initial is lost.
fn upper_initial(glyph: &str) -> String {
    glyphs(&glyph.to_uppercase())
        .into_iter()
        .next()
        .unwrap_or_else(|| glyph.to_owned())
}

/// `projectMonogram.ts`: on the NFKC name, one glyph for CJK and Hangul; otherwise the first
/// glyph, then a digit from the first word, else the last word's first glyph, else the first
/// word's last glyph. (Brahmic conjunct clusters are treated as their base glyphs.)
#[must_use]
pub fn project_monogram(name: &str) -> String {
    let normalized = nfkc(name);
    let words: Vec<Vec<String>> = normalized
        .trim()
        .split(|glyph: char| !(glyph.is_alphanumeric() || is_mark(glyph)))
        .map(|word| word.trim_start_matches(is_mark))
        .filter(|word| !word.is_empty())
        .map(glyphs)
        .collect();
    let Some(first_word) = words.first() else {
        return "PR".to_owned();
    };
    let Some(first) = first_word.first() else {
        return "PR".to_owned();
    };
    if first.chars().next().is_some_and(is_single_glyph_script) {
        return first.clone();
    }
    let second = first_word
        .iter()
        .skip(1)
        .find(|glyph| glyph.chars().any(char::is_numeric))
        .or_else(|| {
            if words.len() > 1 {
                words.last().and_then(|word| word.first())
            } else {
                first_word.last()
            }
        })
        .unwrap_or(first);
    format!("{}{}", upper_initial(first), upper_initial(second))
}

/// What a thread row's status slot says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowStatus {
    /// A run is preparing, queued or running.
    Working,
    /// The agent waits on the user.
    Waiting,
    /// A run asks for approval.
    Approval,
    /// A run completed since the thread was last opened.
    Done,
    /// The last run failed.
    Failed,
    /// Nothing to report: the row shows its age.
    Idle,
}

/// One sidebar thread row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarRow {
    /// The thread id.
    pub thread_id: String,
    /// The project's title.
    pub project_title: String,
    /// The project's badge.
    pub badge: ProjectBadge,
    /// The thread title.
    pub title: String,
    /// The branch, when the thread has one.
    pub branch: Option<String>,
    /// The status slot.
    pub status: RowStatus,
    /// The status text, or the age when idle ("7m", "2h").
    pub meta: String,
    /// Whether this is the open thread.
    pub selected: bool,
}

/// The sidebar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidebarModel {
    /// Active, unsettled root threads, most recently updated first.
    pub rows: Vec<SidebarRow>,
    /// Settled threads, collapsed into a count.
    pub settled_count: usize,
    /// Archived threads.
    pub archived_count: usize,
    /// Whether the server has any project, for the empty state.
    pub has_projects: bool,
}

/// A tool call's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    /// A shell command.
    Command,
    /// A file edit.
    FileChange,
    /// A file or web search.
    Search,
    /// Any other tool.
    Tool,
}

/// A tool call's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolState {
    /// Still running.
    Running,
    /// Finished.
    Done,
    /// Failed.
    Failed,
}

/// One tool call card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCard {
    /// The turn item id.
    pub id: String,
    /// The kind.
    pub kind: ToolKind,
    /// The headline: the command, the file or the tool name.
    pub title: String,
    /// The last output lines.
    pub output: Vec<String>,
    /// The state.
    pub state: ToolState,
    /// Added lines of a file change.
    pub additions: Option<u64>,
    /// Deleted lines of a file change.
    pub deletions: Option<u64>,
    /// A command's exit code.
    pub exit_code: Option<i64>,
}

/// A notice's tone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Informational.
    Info,
    /// An error.
    Error,
}

/// One conversation timeline entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimelineEntry {
    /// A user prompt.
    User {
        /// The turn item id.
        id: String,
        /// The prompt.
        text: String,
    },
    /// An assistant reply.
    Assistant {
        /// The turn item id.
        id: String,
        /// The reply (markdown).
        text: String,
        /// Whether it is still streaming.
        streaming: bool,
    },
    /// Model reasoning.
    Reasoning {
        /// The turn item id.
        id: String,
        /// The reasoning text.
        text: String,
    },
    /// A tool call.
    Tool(ToolCard),
    /// How long a completed run worked ("Worked for 2m 14s").
    WorkedFor {
        /// The run id.
        id: String,
        /// The label.
        label: String,
    },
    /// A notice, error or plan line.
    Notice {
        /// The turn item id.
        id: String,
        /// The text.
        text: String,
        /// The tone.
        tone: Tone,
    },
}

/// The VCS line of the conversation header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcsLine {
    /// The branch.
    pub branch: String,
    /// Changed files.
    pub files: usize,
    /// Added lines.
    pub insertions: u64,
    /// Deleted lines.
    pub deletions: u64,
}

/// The open conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationModel {
    /// The thread id.
    pub thread_id: String,
    /// The thread title.
    pub title: String,
    /// The project's title.
    pub project_title: String,
    /// The project's badge.
    pub badge: ProjectBadge,
    /// The workspace root.
    pub cwd: Option<String>,
    /// The status.
    pub status: RowStatus,
    /// The timeline; empty until the projection arrives.
    pub entries: Vec<TimelineEntry>,
    /// Whether the projection arrived.
    pub loaded: bool,
    /// The VCS line, once fetched.
    pub vcs: Option<VcsLine>,
}

/// The composer dock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerModel {
    /// The placeholder.
    pub placeholder: String,
    /// The model chip.
    pub model_label: String,
    /// Whether sending is possible (live and a thread is open).
    pub enabled: bool,
    /// Whether a run is going (the send button becomes stop).
    pub running: bool,
}

/// The terminal drawer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalModel {
    /// The drawer title (the running program).
    pub title: String,
    /// The working directory.
    pub cwd: String,
    /// `running`, `exited`, ...
    pub status: String,
    /// The last scrollback lines.
    pub lines: Vec<String>,
}

/// Everything the workspace shell shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppViewModel {
    /// The environment's label (the host name).
    pub environment_label: String,
    /// The connection.
    pub connection: ConnectionStatus,
    /// The sidebar.
    pub sidebar: SidebarModel,
    /// The open conversation.
    pub conversation: Option<ConversationModel>,
    /// The composer.
    pub composer: ComposerModel,
    /// The terminal drawer, when open.
    pub terminal: Option<TerminalModel>,
}

/// `orchestrationTimingCopy.ts`'s `formatDuration`: `450ms`, `2.3s`, `20s`, `2m 14s`,
/// `1h 3m 0s`, `1h 5s`, `1h`.
#[must_use]
pub fn duration_label(millis: i64) -> String {
    let rounded_div = |value: i64, by: i64| (value + by / 2) / by;
    if millis < 0 {
        return "0ms".to_owned();
    }
    if millis < 1_000 {
        return format!("{}ms", millis.max(1));
    }
    if millis < 10_000 {
        let tenths = rounded_div(millis, 100);
        return if tenths % 10 == 0 {
            format!("{}s", tenths / 10)
        } else {
            format!("{}.{}s", tenths / 10, tenths % 10)
        };
    }
    let total = rounded_div(millis, 1_000);
    if total < 60 {
        return format!("{total}s");
    }
    let (hours, minutes, seconds) = (total / 3_600, (total % 3_600) / 60, total % 60);
    if hours == 0 {
        format!("{minutes}m {seconds}s")
    } else if minutes > 0 {
        format!("{hours}h {minutes}m {seconds}s")
    } else if seconds > 0 {
        format!("{hours}h {seconds}s")
    } else {
        format!("{hours}h")
    }
}

/// `now`, `7m`, `2h`, `3d`, `5w`.
#[must_use]
pub fn age_label(millis: i64) -> String {
    let minutes = millis.max(0) / 60_000;
    if minutes < 1 {
        "now".to_owned()
    } else if minutes < 60 {
        format!("{minutes}m")
    } else if minutes < 60 * 24 {
        format!("{}h", minutes / 60)
    } else if minutes < 60 * 24 * 7 {
        format!("{}d", minutes / (60 * 24))
    } else {
        format!("{}w", minutes / (60 * 24 * 7))
    }
}

fn row_status(thread: &OrchestrationV2ThreadShell) -> RowStatus {
    use OrchestrationV2ShellThreadStatus as Status;
    match thread.status {
        Status::Preparing | Status::Queued | Status::Starting | Status::Running => {
            RowStatus::Working
        }
        Status::Waiting if thread.pending_runtime_request.is_some() => RowStatus::Approval,
        Status::Waiting => RowStatus::Waiting,
        Status::Failed => RowStatus::Failed,
        Status::Completed => {
            let completed = thread
                .latest_run_completed_at
                .flatten()
                .map(t3_contracts::DateTimeUtc::epoch_millis);
            let visited = thread
                .last_visited_at
                .flatten()
                .map(t3_contracts::DateTimeUtc::epoch_millis);
            match (completed, visited) {
                (Some(completed), Some(visited)) if visited >= completed => RowStatus::Idle,
                _ => RowStatus::Done,
            }
        }
        _ => RowStatus::Idle,
    }
}

fn status_meta(status: RowStatus, updated_ms: i64, now_ms: i64) -> String {
    match status {
        RowStatus::Working => "Working".to_owned(),
        RowStatus::Waiting => "Waiting".to_owned(),
        RowStatus::Approval => "Approval".to_owned(),
        RowStatus::Done => "Done".to_owned(),
        RowStatus::Failed => "Failed".to_owned(),
        RowStatus::Idle => age_label(now_ms - updated_ms),
    }
}

fn is_subagent(thread: &OrchestrationV2ThreadShell) -> bool {
    thread
        .lineage
        .get("parentThreadId")
        .is_some_and(|parent| !parent.is_null())
}

fn project_title(store: &ClientStore, project_id: &str) -> String {
    store.project(project_id).map_or_else(
        || "No project".to_owned(),
        |project| project.title.as_str().to_owned(),
    )
}

fn sidebar(store: &ClientStore, ui: &UiState, now_ms: i64) -> SidebarModel {
    let mut threads: Vec<&OrchestrationV2ThreadShell> = store
        .threads()
        .iter()
        .filter(|thread| !is_subagent(thread) && thread.deleted_at.is_none())
        .collect();
    let settled_count = threads
        .iter()
        .filter(|thread| thread.settled_at.is_some())
        .count();
    threads.retain(|thread| thread.settled_at.is_none());
    threads.sort_by_key(|thread| std::cmp::Reverse(thread.updated_at.epoch_millis()));
    let rows = threads
        .into_iter()
        .map(|thread| {
            let thread_id = thread.id.to_string();
            let project = project_title(store, thread.project_id.as_str());
            let status = row_status(thread);
            SidebarRow {
                selected: ui.selected_thread.as_deref() == Some(thread_id.as_str()),
                badge: ProjectBadge::for_name(&project),
                project_title: project,
                title: if thread.title.trim().is_empty() {
                    "New thread".to_owned()
                } else {
                    thread.title.clone()
                },
                branch: thread.branch.as_ref().map(ToString::to_string),
                meta: status_meta(status, thread.updated_at.epoch_millis(), now_ms),
                status,
                thread_id,
            }
        })
        .collect();
    SidebarModel {
        rows,
        settled_count,
        archived_count: store.archived_count(),
        has_projects: !store.projects().is_empty(),
    }
}

fn text_of(item: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|key| item.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .find(|text| !text.is_empty())
        .map(str::to_owned)
}

fn tool_state(item: &Value) -> ToolState {
    match item.get("status").and_then(Value::as_str) {
        Some("failed" | "cancelled" | "interrupted" | "declined") => ToolState::Failed,
        Some("completed") => ToolState::Done,
        _ => ToolState::Running,
    }
}

fn last_lines(text: &str, count: usize) -> Vec<String> {
    let lines = plain_terminal_lines(text);
    let skip = lines.len().saturating_sub(count);
    lines.into_iter().skip(skip).collect()
}

fn tool(id: String, kind: ToolKind, title: String, item: &Value) -> TimelineEntry {
    TimelineEntry::Tool(ToolCard {
        id,
        kind,
        title,
        output: Vec::new(),
        state: tool_state(item),
        additions: None,
        deletions: None,
        exit_code: None,
    })
}

fn command_card(id: String, item: &Value) -> TimelineEntry {
    let output = item.get("output").and_then(Value::as_str).unwrap_or("");
    let exit_code = item.get("exitCode").and_then(Value::as_i64);
    let mut state = tool_state(item);
    if exit_code.is_some_and(|code| code != 0)
        || item.get("outputIndicatesFailure").and_then(Value::as_bool) == Some(true)
    {
        state = ToolState::Failed;
    }
    TimelineEntry::Tool(ToolCard {
        id,
        kind: ToolKind::Command,
        title: text_of(item, &["input", "title"]).map_or_else(
            || "Command".to_owned(),
            |input| input.lines().next().unwrap_or_default().to_owned(),
        ),
        output: last_lines(output, TOOL_OUTPUT_LINES),
        state,
        additions: None,
        deletions: None,
        exit_code,
    })
}

/// One turn item as a timeline entry, or `None` for items the timeline does not show.
#[must_use]
pub fn timeline_entry(item: &Value) -> Option<TimelineEntry> {
    let id = item.get("id").and_then(Value::as_str)?.to_owned();
    let kind = item.get("type").and_then(Value::as_str)?;
    let entry = match kind {
        "user_message" => TimelineEntry::User {
            id,
            text: text_of(item, &["text"]).unwrap_or_default(),
        },
        "assistant_message" => TimelineEntry::Assistant {
            id,
            text: text_of(item, &["text"]).unwrap_or_default(),
            streaming: item.get("streaming").and_then(Value::as_bool) == Some(true),
        },
        "reasoning" => TimelineEntry::Reasoning {
            id,
            text: text_of(item, &["text"])?,
        },
        "command_execution" => command_card(id, item),
        "file_change" => {
            let title = text_of(item, &["fileName", "title"]).unwrap_or_else(|| "File".to_owned());
            let mut entry = tool(id, ToolKind::FileChange, title, item);
            if let TimelineEntry::Tool(card) = &mut entry {
                card.additions = item.get("additions").and_then(Value::as_u64);
                card.deletions = item.get("deletions").and_then(Value::as_u64);
            }
            entry
        }
        "file_search" | "web_search" => {
            let title = text_of(item, &["query", "title"]).unwrap_or_else(|| "Search".to_owned());
            tool(id, ToolKind::Search, title, item)
        }
        "dynamic_tool" => {
            let title = text_of(item, &["title", "toolName"]).unwrap_or_else(|| "Tool".to_owned());
            let mut entry = tool(id, ToolKind::Tool, title, item);
            if let TimelineEntry::Tool(card) = &mut entry {
                card.output = match item.get("output") {
                    Some(Value::String(text)) => last_lines(text, TOOL_OUTPUT_LINES),
                    Some(Value::Null) | None => Vec::new(),
                    Some(other) => last_lines(&other.to_string(), TOOL_OUTPUT_LINES),
                };
            }
            entry
        }
        "error" => TimelineEntry::Notice {
            text: text_of(item, &["message", "text", "title"])?,
            tone: Tone::Error,
            id,
        },
        "system_notice" | "proposed_plan" => TimelineEntry::Notice {
            text: text_of(item, &["text", "message", "title", "summary"])?,
            tone: Tone::Info,
            id,
        },
        _ => return None,
    };
    Some(entry)
}

/// The timeline of a projection: its turn items in server order, with a "Worked for" line
/// before the first non-prompt item of every completed run. A run without `startedAt` is timed
/// from its request, as the web client times a turn from its first entry.
#[must_use]
pub fn timeline(projection: &OrchestrationV2ThreadProjection) -> Vec<TimelineEntry> {
    let items: Vec<Value> = projection
        .turn_items
        .iter()
        .filter_map(|item| serde_json::to_value(item).ok())
        .collect();
    let runs: Vec<(String, i64)> = projection
        .runs
        .iter()
        .filter_map(|run| {
            let started = run.started_at.unwrap_or(run.requested_at).epoch_millis();
            let completed = run.completed_at?.epoch_millis();
            Some((run.id.to_string(), completed - started))
        })
        .collect();
    timeline_from_items(&items, &runs)
}

/// [`timeline`] over raw turn items and `(run id, worked millis)` pairs.
#[must_use]
pub fn timeline_from_items(items: &[Value], runs: &[(String, i64)]) -> Vec<TimelineEntry> {
    let mut announced: HashSet<&str> = HashSet::new();
    let mut entries = Vec::new();
    for item in items {
        let Some(entry) = timeline_entry(item) else {
            continue;
        };
        if !matches!(entry, TimelineEntry::User { .. })
            && let Some(run_id) = item.get("runId").and_then(Value::as_str)
            && let Some((run_id, worked)) = runs.iter().find(|(id, _)| id == run_id)
            && announced.insert(run_id.as_str())
        {
            entries.push(TimelineEntry::WorkedFor {
                id: run_id.clone(),
                label: format!("Worked for {}", duration_label(*worked)),
            });
        }
        entries.push(entry);
    }
    entries
}

fn title_case(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn model_label(store: &ClientStore, thread: Option<&OrchestrationV2ThreadShell>) -> String {
    let selection = thread.map(|thread| &thread.model_selection);
    let instance = selection
        .and_then(|selection| selection.get("instanceId"))
        .and_then(Value::as_str);
    let model = selection
        .and_then(|selection| selection.get("model"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let provider = store.config().and_then(|config| {
        config.providers.iter().find(|provider| {
            instance.is_none() || provider.get("instanceId").and_then(Value::as_str) == instance
        })
    });
    let provider_name = provider
        .and_then(|provider| provider.get("displayName"))
        .and_then(Value::as_str)
        .map(|name| name.split(" (").next().unwrap_or(name).to_owned());
    match (provider_name, model.is_empty()) {
        (Some(provider), false) => format!("{provider} {}", title_case(model)),
        (Some(provider), true) => provider,
        (None, false) => title_case(model),
        (None, true) => "Model".to_owned(),
    }
}

fn conversation(store: &ClientStore, thread: &OrchestrationV2ThreadShell) -> ConversationModel {
    let thread_id = thread.id.to_string();
    let project_id = thread.project_id.to_string();
    let project = project_title(store, &project_id);
    let cwd = thread
        .worktree_path
        .as_ref()
        .map(|path| path.as_str().to_owned())
        .or_else(|| {
            store
                .project(&project_id)
                .map(|project| project.workspace_root.as_str().to_owned())
        });
    let projection = store.projection(&thread_id);
    let vcs = cwd
        .as_deref()
        .and_then(|cwd| store.vcs_status(cwd))
        .filter(|status| status.is_repo)
        .map(|status| VcsLine {
            branch: status
                .ref_name
                .clone()
                .unwrap_or_else(|| "detached".to_owned()),
            files: status.working_tree.files.len(),
            insertions: status.working_tree.insertions,
            deletions: status.working_tree.deletions,
        });
    ConversationModel {
        title: thread.title.clone(),
        badge: ProjectBadge::for_name(&project),
        project_title: project,
        cwd,
        status: row_status(thread),
        entries: projection.map(timeline).unwrap_or_default(),
        loaded: projection.is_some(),
        vcs,
        thread_id,
    }
}

fn terminal(store: &ClientStore, ui: &UiState) -> Option<TerminalModel> {
    let thread_id = ui.selected_thread.as_deref().filter(|_| ui.terminal_open)?;
    let buffer = store.terminal(thread_id, &ui.terminal_id)?;
    let lines = buffer.lines();
    let skip = lines.len().saturating_sub(TERMINAL_LINES);
    Some(TerminalModel {
        title: if buffer.label.is_empty() || buffer.label == buffer.terminal_id {
            "Terminal".to_owned()
        } else {
            buffer.label.clone()
        },
        cwd: buffer.cwd.clone(),
        status: buffer.status.clone(),
        lines: lines.into_iter().skip(skip).collect(),
    })
}

impl AppViewModel {
    /// Derives the view model; `now_ms` dates the age labels.
    #[must_use]
    pub fn derive(store: &ClientStore, ui: &UiState, now_ms: i64) -> Self {
        let selected = ui
            .selected_thread
            .as_deref()
            .and_then(|thread_id| store.thread(thread_id));
        Self {
            environment_label: store.config().map_or_else(
                || "T3 Code".to_owned(),
                |config| config.environment.label.as_str().to_owned(),
            ),
            connection: store.connection(),
            sidebar: sidebar(store, ui, now_ms),
            conversation: selected.map(|thread| conversation(store, thread)),
            composer: ComposerModel {
                placeholder: COMPOSER_PLACEHOLDER.to_owned(),
                model_label: model_label(store, selected),
                enabled: store.connection() == ConnectionStatus::Live && selected.is_some(),
                running: selected.is_some_and(|thread| row_status(thread) == RowStatus::Working),
            },
            terminal: terminal(store, ui),
        }
    }
}

#[cfg(test)]
mod tests;
