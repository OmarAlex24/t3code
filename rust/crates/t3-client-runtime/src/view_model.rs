//! `AppViewModel`: what a native workspace shell shows, derived purely from the [`ClientStore`]
//! and the UI's own selection. Views read it and nothing else, so every surface (desktop, a future
//! mobile shell, headless snapshots) shows the same thing for the same state.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;
use t3_contracts::base::WireString as _;
pub use t3_contracts::environment::EnvironmentMachineKind;
use t3_contracts::orchestration_v2::{
    OrchestrationV2ShellThreadStatus, OrchestrationV2ThreadProjection, OrchestrationV2ThreadShell,
};

use crate::ansi::{StyledLine, plain_terminal_lines};
use crate::commands::{ModelSelection, RuntimeMode};
use crate::store::{ClientStore, ConnectionStatus, Notice, SettingsSave};
use crate::wire::ProviderSummary;

pub mod background_work;
pub mod details;
pub mod diff;
pub mod keybindings;
pub mod palette;
pub mod pull_requests;
pub mod requests;
mod sidebar;
mod t3_tools;
pub mod work_log;

use background_work::{BackgroundWork, WorkItemRef};
use diff::{DiffModel, parse_unified_diff, replacement_diff};
use requests::{ApprovalCard, UserInputCard};
pub use sidebar::{SnoozePreset, snooze_presets};
use work_log::{WorkIcon, WorkLabel};

/// The composer's placeholder, the web client's `DEFAULT_COMPOSER_PLACEHOLDER`.
pub const COMPOSER_PLACEHOLDER: &str = "Ask anything. @ files, $ skills, / commands";

/// How many output lines a tool card previews.
const TOOL_OUTPUT_LINES: usize = 6;

/// How many scrollback lines the terminal drawer shows.
const TERMINAL_LINES: usize = 400;

/// How many diff lines a file-change card shows inline.
const CARD_DIFF_LINES: usize = 14;

/// How many diff lines a file change keeps.
const PANEL_DIFF_LINES: usize = 600;

/// The UI's own state the view model reads.
// reason: the flags are independent panels and sections the user opens in any combination.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiState {
    /// The open thread.
    pub selected_thread: Option<String>,
    /// Whether the terminal drawer is open.
    pub terminal_open: bool,
    /// The terminal the drawer shows.
    pub terminal_id: String,
    /// Whether the sidebar's Settled section is expanded.
    pub settled_open: bool,
    /// Whether the sidebar's Working section is expanded.
    pub working_open: bool,
    /// Whether the sidebar's Snoozed section is expanded.
    pub snoozed_open: bool,
    /// Whether this device turned the Working section off (`sidebarWorkingShelfEnabled`), so
    /// working threads stay in the inbox.
    pub working_shelf_off: bool,
    /// Whether the archived threads were asked for (Settings → Archive); a reconnect asks again.
    pub archived_open: bool,
    /// Whether the thread details card is open where it fits on the canvas (`inlineOpen`).
    pub inspector_open: bool,
    /// Whether the right split pane shows, whose surfaces read the details model too.
    pub right_panel_open: bool,
    /// Whether the card is open as a popover under the topbar (`popoverOpen`).
    pub inspector_popover: bool,
    /// The model the user picked for the open thread's next message, if any.
    pub model_choice: Option<ModelSelection>,
    /// The side chat the right split pane shows beside the open thread.
    pub side_chat: Option<String>,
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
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
    #[default]
    Idle,
}

/// One sidebar thread row, in the web client's default card layout (`DEFAULT_STORED_LAYOUT`):
/// the project and the time, the title, then the environment and the provider.
// reason: each flag is an independent fact about the row the view reads on its own.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarRow {
    /// The thread id.
    pub thread_id: String,
    /// The project as the list names it: its repository (`owner/name`) unless the user renamed
    /// it, else its title, else "No project".
    pub repo_slug: String,
    /// The project's badge.
    pub badge: ProjectBadge,
    /// The project's workspace root, which keys its favicon; `None` when the project is gone.
    pub workspace_root: Option<String>,
    /// The thread title.
    pub title: String,
    /// The server the thread runs on, by its label ("Omar's MacBook Pro").
    pub environment_label: String,
    /// The kind of machine that server says it is; `None` reads as a server.
    pub environment_machine: Option<EnvironmentMachineKind>,
    /// The status slot.
    pub status: RowStatus,
    /// The status text, or the age when idle ("7m", "2h"); on the Snoozed shelf, when it wakes.
    pub meta: String,
    /// What a Working or Waiting status counts its live duration from, in Unix milliseconds:
    /// when the run started working (`resolveWorkingStartedAt`), or when it went idle. `None`
    /// shows the bare status word.
    pub status_since: Option<i64>,
    /// How many subagents run on the thread now (`runningSubagentCount`).
    pub running_subagents: u32,
    /// Whether this is the open thread.
    pub selected: bool,
    /// Whether the thread is pinned to the top of the list.
    pub is_pinned: bool,
    /// Whether the agent waits on the user: an approval or a question (its own or a subagent's),
    /// or a failure. Such a thread stays in the inbox rather than folding into Working.
    pub needs_attention: bool,
    /// Whether the thread can be snoozed now (`canSnooze`): nobody waits on an answer and no run
    /// is about to start.
    pub can_snooze: bool,
    /// The driver of the provider running the thread (`codex`, `claudeAgent`, ...), when the
    /// server lists that provider.
    pub provider_kind: Option<String>,
    /// That provider's instance, for its mark.
    pub provider_instance: Option<String>,
    /// The thread's pull request badge, when it has one.
    pub pull_request: Option<RowPullRequest>,
    /// Whether the thread holds an unsent composer draft while another thread is open
    /// (`useThreadHasUnsentDraft`); see [`SidebarModel::mark_unsent_drafts`].
    pub has_unsent_draft: bool,
}

/// A row's pull request badge (`resolveThreadPullRequestBadgePresentation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowPullRequest {
    /// One pull request: its number, and its state once a snapshot says (`None` until then).
    Single {
        /// The number.
        number: u64,
        /// Its state.
        state: Option<PullRequestState>,
    },
    /// Several linked pull requests that are not one stack: how many, and their combined state.
    Many {
        /// How many are linked.
        count: usize,
        /// Draft when all are, else open when any is, merged when all are, else closed.
        state: PullRequestState,
    },
    /// One stack of linked pull requests: its layers, and their combined state.
    Stack {
        /// How many layers are linked.
        layers: usize,
        /// As for [`RowPullRequest::Many`].
        state: PullRequestState,
    },
}

impl RowPullRequest {
    /// The badge's text: the number alone, `+N` for several, or a stack's layer count.
    #[must_use]
    pub fn text(self) -> String {
        match self {
            Self::Single { number, .. } => number.to_string(),
            Self::Many { count, .. } => format!("+{count}"),
            Self::Stack { layers, .. } => layers.to_string(),
        }
    }

    /// The state its glyph and tone follow.
    #[must_use]
    pub fn state(self) -> Option<PullRequestState> {
        match self {
            Self::Single { state, .. } => state,
            Self::Many { state, .. } | Self::Stack { state, .. } => Some(state),
        }
    }
}

/// A pull request's state, as its snapshot reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestState {
    /// Open and ready.
    Open,
    /// Open as a draft.
    Draft,
    /// Merged.
    Merged,
    /// Closed without merging.
    Closed,
}

/// The sidebar, in the web client's sections (`partitionThreadList`): Pinned, the inbox, then the
/// Working, Snoozed and Settled shelves. Archived threads live in Settings → Archive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidebarModel {
    /// Every unsettled, awake root thread in list order: pinned, the inbox, then all of Working.
    pub rows: Vec<SidebarRow>,
    /// Pinned threads, in the user's order.
    pub pinned: Vec<SidebarRow>,
    /// Threads neither pinned, snoozed, settled nor working, the most recently returned first.
    pub inbox: Vec<SidebarRow>,
    /// Threads an agent is working on without waiting on the user.
    pub working_count: usize,
    /// The working rows while the section is expanded; folded, only the open thread.
    pub working: Vec<SidebarRow>,
    /// Threads snoozed until later (`effectiveSnoozed`).
    pub snoozed_count: usize,
    /// The snoozed rows, soonest to wake first, while the section is expanded; folded, only the
    /// open thread.
    pub snoozed: Vec<SidebarRow>,
    /// The soonest snooze to end (`nextSnoozeWakeAt`), in epoch ms: the list re-sorts then.
    pub next_snooze_wake: Option<i64>,
    /// Settled threads.
    pub settled_count: usize,
    /// The settled rows while the section is expanded; folded, only the open thread.
    pub settled: Vec<SidebarRow>,
    /// Archived threads, for Settings → Archive.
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
    /// Background work reporting back (`notification`): a delegated task finished, a command
    /// ended.
    Notification,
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
    /// The row's words (`liveWorkEntryLabel`): `Ran ssh`, `Read t3code/src/app.ts`,
    /// `Watching PR #3625`, `Delegated task "Audit" finished`.
    pub label: String,
    /// The row's glyph (`workEntryIconName`).
    pub icon: WorkIcon,
    /// A command's text (`commandDisplayText`), shown whole when the row opens.
    pub command: Option<String>,
    /// A file change's path, which heads its diff.
    pub path: Option<String>,
    /// The local thread a finished subagent ran in, which "Open subagent" opens.
    pub child_thread_id: Option<String>,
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
    /// A file change's diff, when the item carries one.
    pub diff: Option<DiffModel>,
}

/// A subagent's state (`STATUS_VISUALS` in `V2LifecycleRow.tsx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentState {
    /// `pending`.
    Queued,
    /// `running`.
    Running,
    /// `waiting`.
    Waiting,
    /// `idle`: finished a turn and can be resumed.
    Idle,
    /// `completed`.
    Completed,
    /// `failed`.
    Failed,
    /// `cancelled` or `interrupted`.
    Stopped,
}

impl SubagentState {
    fn from_wire(status: Option<&str>) -> Self {
        match status {
            Some("running") => Self::Running,
            Some("waiting") => Self::Waiting,
            Some("idle") => Self::Idle,
            Some("completed") => Self::Completed,
            Some("failed") => Self::Failed,
            Some("cancelled" | "interrupted") => Self::Stopped,
            _ => Self::Queued,
        }
    }

    /// The status line's words.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Running => "Running",
            Self::Waiting => "Waiting",
            Self::Idle => "Idle · resumable",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
        }
    }

    /// `isOrchestrationV2WorkActive`: queued, running or waiting.
    #[must_use]
    pub fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Waiting)
    }

    /// Whether it ended (`SETTLED_SUBAGENT_STATUSES`).
    #[must_use]
    pub fn settled(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Stopped)
    }
}

/// A subagent the agent started (`SubagentTimelineLink`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentCard {
    /// The turn item id.
    pub id: String,
    /// Its title (`formatSubagentDisplayTitle`).
    pub title: String,
    /// The provider driver it runs on (`codex`, `claudeAgent`, ...).
    pub driver: String,
    /// Its state.
    pub state: SubagentState,
    /// The line under the title (`subagentCardDetail` of its result or progress).
    pub detail: Option<String>,
    /// When it started, in Unix milliseconds.
    pub started_at: Option<i64>,
    /// When it ended, in Unix milliseconds.
    pub completed_at: Option<i64>,
    /// The local thread it runs in, which a press opens.
    pub child_thread_id: Option<String>,
    /// The provider instance it runs on; for a task in a linked environment, the instance there.
    pub provider_instance_id: String,
    /// The linked environment a delegated task runs in (`remoteChild`), else `None`.
    pub remote: Option<RemoteTask>,
}

/// Where a task delegated to a linked environment runs (`OrchestrationV2RemoteTaskChild`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTask {
    /// The environment it runs in.
    pub environment_id: String,
    /// Its thread there.
    pub thread_id: String,
    /// The environment's name (`on Boat`).
    pub label: String,
}

impl RemoteTask {
    fn of(record: &Value) -> Option<Self> {
        let remote = record.get("remoteChild")?;
        let environment_id = str_field(remote, "environmentId")?.to_owned();
        Some(Self {
            thread_id: str_field(remote, "threadId")?.to_owned(),
            label: str_field(remote, "label")
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .map_or_else(|| environment_id.clone(), str::to_owned),
            environment_id,
        })
    }
}

impl SubagentCard {
    /// `deriveSubagentElapsedMs`: how long it has run (to `now_ms` while active).
    #[must_use]
    pub fn elapsed_ms(&self, now_ms: i64) -> Option<i64> {
        let start = self.started_at?;
        let end = if self.state.active() {
            now_ms
        } else {
            self.completed_at?
        };
        Some((end - start).max(0))
    }
}

/// `formatSubagentDisplayTitle`: drops a `Subagent:` prefix and names a `/root/...` path by its
/// last segment, title-cased.
#[must_use]
pub fn subagent_title(title: &str) -> String {
    let title = title
        .get(..9)
        .filter(|prefix| prefix.eq_ignore_ascii_case("subagent:"))
        .map_or(title, |_| title[9..].trim_start());
    let Some(path) = title.strip_prefix("/root/") else {
        return title.to_owned();
    };
    let Some(name) = path.trim_end_matches('/').rsplit('/').next() else {
        return title.to_owned();
    };
    let words: Vec<String> = name
        .split(|c: char| c == '_' || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            })
        })
        .collect();
    if words.is_empty() {
        title.to_owned()
    } else {
        words.join(" ")
    }
}

/// `subagentCardDetail`: the result or progress as one line, without link targets, backticks
/// or bullets; `None` for the server's own "Child task ended with status" note.
#[must_use]
pub fn subagent_detail(detail: Option<&str>) -> Option<String> {
    let detail = detail?;
    if detail
        .get(..29)
        .is_some_and(|head| head.eq_ignore_ascii_case("child task ended with status"))
    {
        return None;
    }
    let mut plain = String::with_capacity(detail.len());
    let mut rest = detail;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = after.find("](").and_then(|close| {
            let target = &after[close + 2..];
            target.find(')').map(|end| (close, close + 2 + end + 1))
        });
        let Some((close, end)) = link else {
            plain.push_str(&rest[..=open]);
            rest = after;
            continue;
        };
        plain.push_str(rest[..open].strip_suffix('!').unwrap_or(&rest[..open]));
        plain.push_str(&after[..close]);
        rest = &after[end..];
    }
    plain.push_str(rest);
    let lines: Vec<&str> = plain
        .lines()
        .map(|line| {
            let trimmed = line.trim_start_matches([' ', '\t']);
            trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .unwrap_or(line)
        })
        .collect();
    let joined = lines.join(" ").replace('`', "");
    let compact = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    (!compact.is_empty()).then_some(compact)
}

/// A notice's tone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Informational.
    Info,
    /// An error.
    Error,
}

/// An image a message carried (`ChatImageAttachment`): the server serves it by its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageImage {
    /// The attachment id.
    pub id: String,
    /// Its file name.
    pub name: String,
    /// Its `image/*` type.
    pub mime_type: String,
    /// Its size, when the message said.
    pub size_bytes: Option<u64>,
    /// The id of the inline chip naming it in the text: its `context` record's `contextId`.
    pub context_id: Option<String>,
}

/// The images among a message item's `attachments`, each with the chip its `context` binds to
/// it (an `image` record whose `attachmentId` is its id).
fn message_images(item: &Value) -> Vec<MessageImage> {
    let records: Vec<&Value> = item
        .pointer("/context/records")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|record| record.get("kind").and_then(Value::as_str) == Some("image"))
        .collect();
    item.get("attachments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|attachment| attachment.get("type").and_then(Value::as_str) == Some("image"))
        .filter_map(|attachment| {
            let field = |key: &str| attachment.get(key).and_then(Value::as_str);
            let id = field("id")?;
            let context_id = records
                .iter()
                .find(|record| record.get("attachmentId").and_then(Value::as_str) == Some(id))
                .and_then(|record| record.get("contextId").and_then(Value::as_str));
            Some(MessageImage {
                id: id.to_owned(),
                name: field("name").unwrap_or("image").to_owned(),
                mime_type: field("mimeType").unwrap_or_default().to_owned(),
                size_bytes: attachment.get("sizeBytes").and_then(Value::as_u64),
                context_id: context_id.map(str::to_owned),
            })
        })
        .collect()
}

/// What an assistant reply's footer acts on (`projectedItem`): Fork forks the thread at its run
/// (`thread.fork`), Reply cites its message (`ResponseContextRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplySource {
    /// The thread the item lives on (`sourceThreadId`).
    pub thread_id: String,
    /// `item.runId`; Fork hides without one.
    pub run_id: Option<String>,
    /// `item.messageId`, which Reply cites.
    pub message_id: String,
    /// Whether the item completed (`canForkProjectedAssistantItem`).
    pub completed: bool,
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
        /// The images it carried (`attachments` of type `image`).
        images: Vec<MessageImage>,
        /// When it was sent, in Unix milliseconds (`createdAt`).
        at: Option<i64>,
    },
    /// An assistant reply.
    Assistant {
        /// The turn item id.
        id: String,
        /// The reply (markdown).
        text: String,
        /// Whether it is still streaming.
        streaming: bool,
        /// When it last changed, in Unix milliseconds (`updatedAt`).
        at: Option<i64>,
        /// The item's run and message, which the footer's Fork and Reply act on.
        source: Option<ReplySource>,
    },
    /// Model reasoning.
    Reasoning {
        /// The turn item id.
        id: String,
        /// The reasoning text.
        text: String,
        /// Whether the model is still thinking it (`toolLifecycleStatus === "inProgress"`).
        active: bool,
    },
    /// A tool call.
    Tool(ToolCard),
    /// A subagent the agent started.
    Subagent(SubagentCard),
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
    /// The agent asks to run a command, edit a file or use a permission.
    Approval(ApprovalCard),
    /// The agent asks the user questions.
    UserInput(UserInputCard),
}

/// The open conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
// reason: each flag is a separate fact the views read (projection loaded, own worktree, the
// run's phase), not states of one machine.
#[allow(clippy::struct_field_names, clippy::struct_excessive_bools)]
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
    /// The timeline; empty until the projection arrives. Shared with the derivation cache, so an
    /// unchanged projection is never rebuilt.
    pub entries: Arc<Vec<TimelineEntry>>,
    /// Whether the projection arrived.
    pub loaded: bool,
    /// Why the projection last failed to load, until a retry starts or it arrives.
    pub load_error: Option<String>,
    /// Whether the thread runs in its own worktree.
    pub worktree: bool,
    /// When the active run started, in Unix milliseconds, while one is working
    /// (`activeTurnStartedAt`).
    pub working_since: Option<i64>,
    /// Whether the run works, as the chat view's "Working for" row reads it: preparing,
    /// starting, running or waiting, but not parked on background work (`isWorking`).
    pub working: bool,
    /// Whether the run is live: working and not waiting (`runIsLive`). The composer owns that
    /// run's Stop, so the background line's Stop waits it out.
    pub run_live: bool,
    /// The background work at the end of the timeline (`backgroundWorkNowItem`).
    pub background_work: Option<BackgroundWork>,
}

/// The composer dock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerModel {
    /// The placeholder.
    pub placeholder: String,
    /// The model chip.
    pub model_label: String,
    /// The model and options the next message runs on.
    pub model: Option<ModelSelection>,
    /// The open thread's runtime mode.
    pub runtime_mode: RuntimeMode,
    /// Whether sending is possible (live and a thread is open).
    pub enabled: bool,
    /// Whether a run is going: an empty composer offers Stop, a typed one steers or queues.
    pub running: bool,
    /// The run Stop interrupts (`runId`), while one is active.
    pub run_id: Option<String>,
    /// Whether the running turn takes steering (`canSteer`): not once a stop was asked of it.
    pub can_steer: bool,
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
    /// The last scrollback lines, with their colours.
    pub lines: Vec<StyledLine>,
}

/// A project script the details card runs (`ProjectScript`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectScriptRow {
    /// The script's id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The command it types into the terminal.
    pub command: String,
    /// `play`, `test`, `lint`, `configure`, `build` or `debug`.
    pub icon: String,
}

/// A local branch the details card's branch menu checks out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectorBranch {
    /// The branch.
    pub name: String,
    /// Whether it is checked out.
    pub current: bool,
}

/// The thread details card (`ThreadDetailsPanel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectorModel {
    /// The checkout.
    pub cwd: Option<String>,
    /// Whether the thread runs in its own worktree.
    pub worktree: bool,
    /// Whether `vcs.refreshStatus` answered.
    pub loaded: bool,
    /// Whether the checkout is a repository.
    pub is_repo: bool,
    /// The branch.
    pub branch: Option<String>,
    /// What the `Changes` row counts.
    pub changes: details::ChangesTotals,
    /// The `Commit, push & PR` split's primary half.
    pub quick_action: details::GitQuickAction,
    /// The split's menu.
    pub git_menu: Vec<details::GitMenuItem>,
    /// The forge the primary remote lives on (`github`, ...), when known.
    pub source_control: Option<String>,
    /// The local branches `vcs.listRefs` answered, once it did.
    pub branches: Vec<InspectorBranch>,
    /// The project's scripts.
    pub scripts: Vec<ProjectScriptRow>,
    /// The editors the server can open the checkout in (`availableEditors`).
    pub editors: Vec<t3_contracts::server::EditorId>,
    /// The subagents this thread started, newest first, then the tasks it delegated to linked
    /// environments (`ThreadRelationshipsControl`'s lineage).
    pub agents: Vec<InspectorAgent>,
    /// The linked pull requests under the branch: the current one, then the rest in list order.
    pub pull_requests: Vec<pull_requests::PullRequestLine>,
}

/// A subagent the open thread started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InspectorAgent {
    /// Its thread.
    pub thread_id: String,
    /// The linked environment a delegated task runs in (`remoteChild`), else `None`.
    pub environment_id: Option<String>,
    /// Its title.
    pub title: String,
    /// Where it stands.
    pub status: RowStatus,
    /// Its subagent record's own status, when the thread's projection holds one.
    pub state: Option<SubagentState>,
    /// The provider driver it runs on (`remote` for a task in a linked environment).
    pub driver: Option<String>,
    /// The provider instance it runs on; for a task in a linked environment, the instance there.
    pub provider_instance_id: Option<String>,
    /// The linked environment's name (`remoteChild.label`) for a task that runs there.
    pub environment_label: Option<String>,
    /// When its record says it started, in Unix milliseconds.
    pub started_at: Option<i64>,
    /// When its record says it ended, in Unix milliseconds.
    pub completed_at: Option<i64>,
}

impl InspectorAgent {
    /// `deriveSubagentElapsedMs` over its record: how long it has run (to `now_ms` while
    /// active), or `None` without a start.
    #[must_use]
    pub fn elapsed_ms(&self, now_ms: i64) -> Option<i64> {
        let start = self.started_at?;
        let end = if self.state.is_none_or(SubagentState::active) && self.is_active() {
            now_ms
        } else {
            self.completed_at?
        };
        Some((end - start).max(0))
    }

    /// Whether it has not finished (`isFinishedAgentStatus`); the rest are previous agents.
    #[must_use]
    pub fn is_active(&self) -> bool {
        matches!(
            self.status,
            RowStatus::Working | RowStatus::Waiting | RowStatus::Approval
        )
    }
}

/// What the settings view reads besides its own draft.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsModel {
    /// Whether `server.getSettings` answered.
    pub loaded: bool,
    /// The configured providers.
    pub providers: Vec<ProviderSummary>,
    /// Where the last save stands.
    pub save: SettingsSave,
}

/// A side chat beside the open thread (`SideThreadPane`): its conversation once its shell
/// arrived, and what its composer sends with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideChatModel {
    /// The side chat thread.
    pub thread_id: String,
    /// Its title (`Side chat` until renamed).
    pub title: String,
    /// Its timeline and state; `None` until its shell reaches this client.
    pub conversation: Option<ConversationModel>,
    /// Whether the server deleted it (`This side chat was deleted.`).
    pub deleted: bool,
    /// The model its next message runs on.
    pub model: Option<ModelSelection>,
    /// That model as the composer's chip names it.
    pub model_label: String,
    /// Whether a run is going.
    pub running: bool,
    /// The run Stop interrupts, while one is active.
    pub run_id: Option<String>,
    /// Whether the running turn takes steering.
    pub can_steer: bool,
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
    /// The side chat the right split pane shows beside it.
    pub side_chat: Option<SideChatModel>,
    /// The composer.
    pub composer: ComposerModel,
    /// The terminal drawer, when open.
    pub terminal: Option<TerminalModel>,
    /// The thread details panel, when open.
    pub inspector: Option<InspectorModel>,
    /// The settings view's server data.
    pub settings: SettingsModel,
    /// The notice to show.
    pub notice: Option<Notice>,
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

/// `workingDurationShownMs`: the part of `elapsed_ms` [`format_working_duration`] shows, whole
/// seconds for the first minute and whole minutes after, so a ticking label redraws only when
/// this changes.
#[must_use]
pub fn working_duration_shown_ms(elapsed_ms: i64) -> i64 {
    let seconds = elapsed_ms.max(0) / 1_000;
    (if seconds < 60 {
        seconds
    } else {
        seconds - seconds % 60
    }) * 1_000
}

/// `formatWorkingDurationLabel`, beside a row's Working or Waiting: `7s`, `4m`, `2h 5m`.
#[must_use]
pub fn format_working_duration(elapsed_ms: i64) -> String {
    let seconds = elapsed_ms.max(0) / 1_000;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    format!("{}h {}m", minutes / 60, minutes % 60)
}

/// When a row's [`format_working_duration`] label next changes, for a status counted from
/// `since`: the next whole second in the first minute, then the next whole minute.
#[must_use]
pub fn working_duration_next_change(since: i64, now_ms: i64) -> i64 {
    let elapsed = (now_ms - since).max(0);
    let step = if elapsed < 59_000 { 1_000 } else { 60_000 };
    since + (elapsed / step + 1) * step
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
            // `hasUnseenCompletion`: finished after the last visit; never visited is not unseen.
            match (completed, visited) {
                (Some(completed), Some(visited)) if completed > visited => RowStatus::Done,
                _ => RowStatus::Idle,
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

/// `isListedThreadLineage`: subagents, side chats and a workflow run's agent steps live inside
/// their parent's view, never in thread lists; a fork is a thread of its own.
fn is_listed_lineage(thread: &OrchestrationV2ThreadShell) -> bool {
    let lineage = &thread.lineage;
    lineage.get("relationshipToParent").and_then(Value::as_str) != Some("subagent")
        && lineage.get("sideChat").and_then(Value::as_bool) != Some(true)
        && lineage.get("workflowStep").and_then(Value::as_bool) != Some(true)
}

fn project_title(store: &ClientStore, project_id: &str) -> String {
    store.project(project_id).map_or_else(
        || "No project".to_owned(),
        |project| project.title.as_str().to_owned(),
    )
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

fn tool(id: String, kind: ToolKind, words: WorkLabel, item: &Value) -> ToolCard {
    let state = match (kind, item.get("outcome").and_then(Value::as_str)) {
        (ToolKind::Notification, Some("failed")) => ToolState::Failed,
        (ToolKind::Notification, _) => ToolState::Done,
        _ => tool_state(item),
    };
    ToolCard {
        id,
        kind,
        label: words.label,
        icon: words.icon,
        command: words.command,
        path: None,
        child_thread_id: None,
        output: Vec::new(),
        state,
        additions: None,
        deletions: None,
        exit_code: None,
        diff: None,
    }
}

fn command_card(id: String, item: &Value, words: WorkLabel) -> ToolCard {
    let output = item.get("output").and_then(Value::as_str).unwrap_or("");
    let exit_code = item.get("exitCode").and_then(Value::as_i64);
    let mut card = tool(id, ToolKind::Command, words, item);
    if exit_code.is_some_and(|code| code != 0)
        || item.get("outputIndicatesFailure").and_then(Value::as_bool) == Some(true)
    {
        card.state = ToolState::Failed;
    }
    card.output = last_lines(output, TOOL_OUTPUT_LINES);
    card.exit_code = exit_code;
    card
}

fn file_diff(item: &Value) -> Option<DiffModel> {
    let text = |key: &str| item.get(key).and_then(Value::as_str);
    let diff = match (text("diffStr"), text("oldStr"), text("newStr")) {
        (Some(diff), _, _) if !diff.trim().is_empty() => parse_unified_diff(diff, PANEL_DIFF_LINES),
        (_, old, Some(new)) => replacement_diff(old.unwrap_or_default(), new, PANEL_DIFF_LINES),
        _ => return None,
    };
    (!diff.is_empty()).then_some(diff)
}

/// A `subagent` turn item: its card shows the result once settled, else its progress.
fn subagent_card(id: String, item: &Value) -> TimelineEntry {
    let text = |key: &str| item.get(key).and_then(Value::as_str);
    let at = |key: &str| {
        text(key)
            .and_then(|raw| t3_contracts::DateTimeUtc::parse(raw).ok())
            .map(t3_contracts::DateTimeUtc::epoch_millis)
    };
    let state = SubagentState::from_wire(text("status"));
    let (result, progress) = (
        text("result")
            .map(str::trim)
            .filter(|text| !text.is_empty()),
        text("progress")
            .map(str::trim)
            .filter(|text| !text.is_empty()),
    );
    let detail = if state.settled() {
        result.or(progress)
    } else {
        progress.or(result)
    };
    TimelineEntry::Subagent(SubagentCard {
        id,
        title: subagent_title(text("title").unwrap_or("Subagent")),
        driver: text("driver").unwrap_or_default().to_owned(),
        state,
        detail: subagent_detail(detail),
        started_at: at("startedAt"),
        completed_at: at("completedAt"),
        child_thread_id: text("childThreadId").map(str::to_owned),
        provider_instance_id: text("providerInstanceId").unwrap_or_default().to_owned(),
        remote: RemoteTask::of(item),
    })
}

/// An assistant item's [`ReplySource`], when it names its thread and message.
fn reply_source(item: &Value) -> Option<ReplySource> {
    let field = |key: &str| item.get(key).and_then(Value::as_str);
    Some(ReplySource {
        thread_id: field("threadId")?.to_owned(),
        run_id: field("runId").map(str::to_owned),
        message_id: field("messageId")?.to_owned(),
        completed: field("status") == Some("completed"),
    })
}

/// One turn item as a timeline entry, or `None` for items the timeline does not show. Paths
/// read from `workspace_root`'s folder.
fn timeline_entry(
    item: &Value,
    requests: &std::collections::HashMap<String, requests::RequestInfo>,
    workspace_root: Option<&str>,
) -> Option<TimelineEntry> {
    let id = item.get("id").and_then(Value::as_str)?.to_owned();
    let kind = item.get("type").and_then(Value::as_str)?;
    let words = || work_log::work_label(item, workspace_root);
    let entry = match kind {
        "user_message" => TimelineEntry::User {
            id,
            text: text_of(item, &["text"]).unwrap_or_default(),
            images: message_images(item),
            at: subagent_millis(item, "createdAt"),
        },
        "assistant_message" => TimelineEntry::Assistant {
            id,
            text: text_of(item, &["text"]).unwrap_or_default(),
            streaming: item.get("streaming").and_then(Value::as_bool) == Some(true),
            at: subagent_millis(item, "updatedAt"),
            source: reply_source(item),
        },
        "reasoning" => TimelineEntry::Reasoning {
            id,
            text: text_of(item, &["text"])?,
            active: item.get("streaming").and_then(Value::as_bool) == Some(true)
                || matches!(
                    item.get("status").and_then(Value::as_str),
                    Some("pending" | "running" | "waiting")
                ),
        },
        "command_execution" => TimelineEntry::Tool(command_card(id, item, words()?)),
        "file_change" => {
            let mut card = tool(id, ToolKind::FileChange, words()?, item);
            card.path = text_of(item, &["fileName", "title"]);
            card.diff = file_diff(item);
            let counted = card.diff.as_ref();
            card.additions = item
                .get("additions")
                .and_then(Value::as_u64)
                .or_else(|| counted.map(|diff| diff.additions));
            card.deletions = item
                .get("deletions")
                .and_then(Value::as_u64)
                .or_else(|| counted.map(|diff| diff.deletions));
            TimelineEntry::Tool(card)
        }
        "approval_request" => {
            let request_id = item.get("requestId").and_then(Value::as_str)?.to_owned();
            TimelineEntry::Approval(requests::approval_card(
                id,
                &request_id,
                Some(item),
                requests,
            ))
        }
        "user_input_request" => {
            TimelineEntry::UserInput(requests::user_input_card(id, item, requests)?)
        }
        "file_search" | "web_search" => {
            TimelineEntry::Tool(tool(id, ToolKind::Search, words()?, item))
        }
        "dynamic_tool" => {
            let mut card = tool(id, ToolKind::Tool, words()?, item);
            card.output = match item.get("output") {
                Some(Value::String(text)) => last_lines(text, TOOL_OUTPUT_LINES),
                Some(Value::Null) | None => Vec::new(),
                Some(other) => last_lines(&other.to_string(), TOOL_OUTPUT_LINES),
            };
            TimelineEntry::Tool(card)
        }
        "notification" => {
            let mut card = tool(id, ToolKind::Notification, words()?, item);
            card.child_thread_id = item
                .get("source")
                .filter(|source| {
                    matches!(
                        source.get("kind").and_then(Value::as_str),
                        Some("subagent" | "delegated_task")
                    )
                })
                .and_then(|source| source.get("childThreadId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            TimelineEntry::Tool(card)
        }
        "error" => TimelineEntry::Notice {
            text: text_of(item, &["message", "text", "title"])?,
            tone: Tone::Error,
            id,
        },
        "subagent" => subagent_card(id, item),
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
/// before the first non-prompt item of every completed run, and approval and question cards for
/// its runtime requests. A run without `startedAt` is timed from its request, as the web client
/// times a turn from its first entry.
/// Paths read from `workspace_root`'s folder.
#[must_use]
pub fn timeline(
    projection: &OrchestrationV2ThreadProjection,
    workspace_root: Option<&str>,
) -> Vec<TimelineEntry> {
    timeline_and_work_items(projection, workspace_root).0
}

/// [`timeline`], with the turn items background work may name (see
/// [`background_work::background_work`]), read in the same pass.
fn timeline_and_work_items(
    projection: &OrchestrationV2ThreadProjection,
    workspace_root: Option<&str>,
) -> (Vec<TimelineEntry>, Vec<WorkItemRef>) {
    let items: Vec<Value> = projection
        .turn_items
        .iter()
        .filter_map(|item| serde_json::to_value(item).ok())
        .collect();
    let work_items = items.iter().filter_map(WorkItemRef::of).collect();
    let runs: Vec<(String, i64)> = projection
        .runs
        .iter()
        .filter_map(|run| {
            let started = run.started_at.unwrap_or(run.requested_at).epoch_millis();
            let completed = run.completed_at?.epoch_millis();
            Some((run.id.to_string(), completed - started))
        })
        .collect();
    let entries = timeline_from_items(&items, &runs, &projection.runtime_requests, workspace_root);
    (entries, work_items)
}

/// [`timeline`] over raw turn items, `(run id, worked millis)` pairs and runtime requests.
#[must_use]
pub fn timeline_from_items(
    items: &[Value],
    runs: &[(String, i64)],
    runtime_requests: &[Value],
    workspace_root: Option<&str>,
) -> Vec<TimelineEntry> {
    let requests = requests::request_index(runtime_requests);
    let mut announced: HashSet<&str> = HashSet::new();
    let mut described: HashSet<String> = HashSet::new();
    let mut entries = Vec::new();
    for item in items {
        let Some(entry) = timeline_entry(item, &requests, workspace_root) else {
            continue;
        };
        if let TimelineEntry::Approval(ApprovalCard { request_id, .. })
        | TimelineEntry::UserInput(UserInputCard { request_id, .. }) = &entry
        {
            described.insert(request_id.clone());
        }
        // A prompt or a notification starts the response (`timelineEntryStartsResponse`), so the
        // run's "Worked for" comes after it.
        if !matches!(entry, TimelineEntry::User { .. })
            && !is_notification(&entry)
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
    entries.extend(
        requests::orphan_approvals(&requests, &described)
            .into_iter()
            .map(TimelineEntry::Approval),
    );
    entries
}

/// Background work reporting back (`itemType === "notification"`).
fn is_notification(entry: &TimelineEntry) -> bool {
    matches!(entry, TimelineEntry::Tool(card) if card.kind == ToolKind::Notification)
}

fn title_case(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The model a thread's next message runs on: the user's pick, else the thread's own.
fn effective_model(
    thread: Option<&OrchestrationV2ThreadShell>,
    ui: &UiState,
) -> Option<ModelSelection> {
    ui.model_choice
        .clone()
        .or_else(|| ModelSelection::from_wire(&thread?.model_selection))
}

fn model_name(providers: &[ProviderSummary], selection: &ModelSelection) -> String {
    providers
        .iter()
        .find(|provider| provider.instance_id == selection.instance_id)
        .and_then(|provider| {
            provider
                .models
                .iter()
                .find(|model| model.slug == selection.model)
        })
        .map_or_else(|| title_case(&selection.model), |model| model.name.clone())
}

/// The composer's model chip: the provider's short name and the model's, as far as known.
#[must_use]
pub fn model_label(providers: &[ProviderSummary], model: Option<&ModelSelection>) -> String {
    let Some(model) = model else {
        return providers.first().map_or_else(
            || "Model".to_owned(),
            |provider| provider.short_name().to_owned(),
        );
    };
    let provider = providers
        .iter()
        .find(|provider| provider.instance_id == model.instance_id);
    match (provider, model.model.is_empty()) {
        (Some(provider), false) => {
            format!("{} {}", provider.short_name(), model_name(providers, model))
        }
        (Some(provider), true) => provider.short_name().to_owned(),
        (None, false) => model_name(providers, model),
        (None, true) => "Model".to_owned(),
    }
}

fn providers_of(store: &ClientStore) -> Vec<ProviderSummary> {
    store
        .config()
        .map(|config| ProviderSummary::list(&config.providers))
        .unwrap_or_default()
}

/// Caches what is expensive to derive, keyed by what it was derived from.
#[derive(Debug, Clone, Default)]
pub struct ViewModelCache {
    timeline: Option<CachedTimeline>,
    /// The side chat's, kept apart so the open thread's never rebuilds for it.
    side_timeline: Option<CachedTimeline>,
}

/// A thread's timeline and the turn items its background work may name, at one projection
/// revision and workspace root.
#[derive(Debug, Clone)]
struct CachedTimeline {
    thread_id: String,
    revision: u64,
    workspace_root: Option<String>,
    entries: Arc<Vec<TimelineEntry>>,
    work_items: Arc<Vec<WorkItemRef>>,
}

impl CachedTimeline {
    /// `slot`'s timeline and work items for `thread_id`, rebuilt only when its projection
    /// changed.
    fn read(
        slot: &mut Option<Self>,
        store: &ClientStore,
        thread_id: &str,
        workspace_root: Option<&str>,
    ) -> (Arc<Vec<TimelineEntry>>, Arc<Vec<WorkItemRef>>) {
        let revision = store.projection_revision(thread_id);
        if let Some(cached) = &*slot
            && cached.thread_id == thread_id
            && cached.revision == revision
            && cached.workspace_root.as_deref() == workspace_root
        {
            return (Arc::clone(&cached.entries), Arc::clone(&cached.work_items));
        }
        let (entries, work_items) = store
            .projection(thread_id)
            .map(|projection| timeline_and_work_items(projection, workspace_root))
            .unwrap_or_default();
        let (entries, work_items) = (Arc::new(entries), Arc::new(work_items));
        *slot = Some(Self {
            thread_id: thread_id.to_owned(),
            revision,
            workspace_root: workspace_root.map(str::to_owned),
            entries: Arc::clone(&entries),
            work_items: Arc::clone(&work_items),
        });
        (entries, work_items)
    }
}

fn conversation(
    store: &ClientStore,
    thread: &OrchestrationV2ThreadShell,
    slot: &mut Option<CachedTimeline>,
) -> ConversationModel {
    let thread_id = thread.id.to_string();
    let project_id = thread.project_id.to_string();
    let project = project_title(store, &project_id);
    let cwd = thread_cwd(store, thread);
    let status = row_status(thread);
    let (working, run_live) = sidebar::run_phase(thread);
    // A run the projection has not caught up on reads "Working..." until it does.
    let working_since = working
        .then(|| {
            let run_id = thread.active_run_id.as_ref()?;
            store
                .projection(&thread_id)?
                .runs
                .iter()
                .find(|run| run.id == *run_id)
                .map(|run| run.started_at.unwrap_or(run.requested_at).epoch_millis())
        })
        .flatten();
    let (entries, work_items) = CachedTimeline::read(slot, store, &thread_id, cwd.as_deref());
    ConversationModel {
        title: thread.title.clone(),
        badge: ProjectBadge::for_name(&project),
        project_title: project,
        background_work: background_work::background_work(
            &thread.pending_background_tasks,
            &work_items,
        ),
        cwd,
        status,
        entries,
        working,
        run_live,
        loaded: store.projection(&thread_id).is_some(),
        load_error: store.projection_error(&thread_id).map(str::to_owned),
        worktree: thread.worktree_path.is_some(),
        working_since,
        thread_id,
    }
}

/// The side chat `thread_id` (`SideThreadPane`): absent from the shell while its fork is on
/// its way, deleted once the server drops it.
fn side_chat(
    store: &ClientStore,
    thread_id: &str,
    providers: &[ProviderSummary],
    slot: &mut Option<CachedTimeline>,
) -> SideChatModel {
    let thread = store.thread_or_archived(thread_id);
    let deleted = thread.is_some_and(|thread| thread.deleted_at.is_some())
        || (thread.is_none() && store.projection(thread_id).is_some());
    let selection = thread.and_then(|thread| ModelSelection::from_wire(&thread.model_selection));
    SideChatModel {
        thread_id: thread_id.to_owned(),
        title: thread.map_or_else(|| "Side chat".to_owned(), |thread| thread.title.clone()),
        conversation: thread
            .filter(|_| !deleted)
            .map(|thread| conversation(store, thread, slot)),
        deleted,
        model_label: model_label(providers, selection.as_ref()),
        model: selection,
        running: thread.is_some_and(|thread| row_status(thread) == RowStatus::Working),
        run_id: thread
            .and_then(|thread| thread.active_run_id.as_ref())
            .map(ToString::to_string),
        can_steer: thread
            .is_none_or(|thread| thread.latest_run_stop_requested.flatten() != Some(true)),
    }
}

/// A thread's checkout: its worktree, else its project's root.
fn thread_cwd(store: &ClientStore, thread: &OrchestrationV2ThreadShell) -> Option<String> {
    thread
        .worktree_path
        .as_ref()
        .map(|path| path.as_str().to_owned())
        .or_else(|| {
            store
                .project(thread.project_id.as_str())
                .map(|project| project.workspace_root.as_str().to_owned())
        })
}

fn terminal(store: &ClientStore, ui: &UiState) -> Option<TerminalModel> {
    let thread_id = ui.selected_thread.as_deref().filter(|_| ui.terminal_open)?;
    let buffer = store.terminal(thread_id, &ui.terminal_id)?;
    Some(TerminalModel {
        title: if buffer.label.is_empty() || buffer.label == buffer.terminal_id {
            "Terminal".to_owned()
        } else {
            buffer.label.clone()
        },
        cwd: buffer.cwd.clone(),
        status: buffer.status.clone(),
        lines: buffer.styled_tail(TERMINAL_LINES),
    })
}

/// `resolveProjectScripts`: a project's scripts as the server's settings override them: its
/// `projectSettingsOverrides` entry, else the folded defaults, else the legacy
/// `projectScriptOverrides` entry (`null` meaning the defaults), else its own scripts or the
/// defaults when it has none.
#[must_use]
pub fn resolve_project_scripts(store: &ClientStore, project_id: &str) -> Vec<Value> {
    let empty = serde_json::Map::new();
    let settings = store.config().map_or(&empty, |config| &config.settings);
    let list = |value: Option<&Value>| value.and_then(Value::as_array).cloned();
    let defaults = || list(settings.get("defaultProjectScripts")).unwrap_or_default();
    if let Some(scripts) = list(
        settings
            .get("projectSettingsOverrides")
            .and_then(|overrides| overrides.get(project_id))
            .and_then(|entry| entry.get("defaultProjectScripts")),
    ) {
        return scripts;
    }
    if settings
        .get("projectSettingsFolded")
        .and_then(Value::as_bool)
        == Some(true)
    {
        return defaults();
    }
    match settings
        .get("projectScriptOverrides")
        .and_then(|overrides| overrides.get(project_id))
    {
        Some(Value::Null) => return defaults(),
        Some(legacy @ Value::Array(_)) => return list(Some(legacy)).unwrap_or_default(),
        _ => {}
    }
    match store.project(project_id) {
        Some(project) if !project.scripts.is_empty() => project.scripts.clone(),
        _ => defaults(),
    }
}

fn project_scripts(store: &ClientStore, thread_id: &str) -> Vec<ProjectScriptRow> {
    let Some(project_id) = store
        .thread_or_archived(thread_id)
        .map(|thread| thread.project_id.to_string())
    else {
        return Vec::new();
    };
    resolve_project_scripts(store, &project_id)
        .iter()
        .filter_map(|script| {
            let field = |key: &str| script.get(key).and_then(Value::as_str).map(str::to_owned);
            Some(ProjectScriptRow {
                id: field("id")?,
                name: field("name")?,
                command: field("command")?,
                icon: field("icon").unwrap_or_else(|| "play".to_owned()),
            })
        })
        .collect()
}

/// `subagent.status` as a row reads it; `rolled_back` reads as interrupted, which has finished.
fn subagent_status(status: &str) -> RowStatus {
    match status {
        "pending" | "running" => RowStatus::Working,
        "waiting" => RowStatus::Waiting,
        "failed" | "error" => RowStatus::Failed,
        _ => RowStatus::Idle,
    }
}

/// A JSON record's string field.
fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// A record's instant `key` (a subagent's, a turn item's) in epoch milliseconds.
fn subagent_millis(subagent: &Value, key: &str) -> Option<i64> {
    let raw = subagent.get(key)?.as_str()?;
    t3_contracts::DateTimeUtc::parse(raw)
        .ok()
        .map(t3_contracts::DateTimeUtc::epoch_millis)
}

/// When a subagent record started, else last changed.
fn subagent_started(subagent: &Value) -> Option<i64> {
    subagent_millis(subagent, "startedAt").or_else(|| subagent_millis(subagent, "updatedAt"))
}

/// A row's title, "Subagent" when it has none.
fn agent_title(title: Option<&str>) -> String {
    title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or("Subagent")
        .to_owned()
}

/// `selectLatestSubagentsByChildThread`: per child thread, its running record over a finished
/// one, else its latest.
fn latest_subagents(subagents: &[Value]) -> Vec<&Value> {
    let running =
        |subagent: &Value| matches!(str_field(subagent, "status"), Some("running" | "waiting"));
    let mut latest: Vec<&Value> = Vec::new();
    for subagent in subagents {
        let Some(child) = str_field(subagent, "childThreadId") else {
            continue;
        };
        match latest
            .iter_mut()
            .find(|held| str_field(held, "childThreadId") == Some(child))
        {
            None => latest.push(subagent),
            Some(held) => {
                let (was, is) = (running(held), running(subagent));
                if (!was && is)
                    || (was == is && subagent_started(subagent) >= subagent_started(held))
                {
                    *held = subagent;
                }
            }
        }
    }
    latest
}

/// What a subagent record says of the agent beyond its row: its own status, provider and
/// timing.
fn record_facts(subagent: &Value) -> InspectorAgent {
    InspectorAgent {
        state: Some(SubagentState::from_wire(str_field(subagent, "status"))),
        driver: str_field(subagent, "driver").map(str::to_owned),
        provider_instance_id: str_field(subagent, "providerInstanceId").map(str::to_owned),
        started_at: subagent_millis(subagent, "startedAt"),
        completed_at: subagent_millis(subagent, "completedAt"),
        ..InspectorAgent::default()
    }
}

/// The tasks a thread delegated to linked environments (`remoteChild`): no thread here.
fn remote_agents(subagents: &[Value]) -> impl Iterator<Item = InspectorAgent> + '_ {
    subagents.iter().filter_map(|subagent| {
        let remote = subagent.get("remoteChild")?;
        if str_field(subagent, "childThreadId").is_some() {
            return None;
        }
        let task = RemoteTask::of(subagent)?;
        Some(InspectorAgent {
            title: agent_title(
                str_field(remote, "title")
                    .or_else(|| str_field(subagent, "title"))
                    .or_else(|| str_field(remote, "label")),
            ),
            status: subagent_status(str_field(subagent, "status").unwrap_or_default()),
            environment_label: Some(task.label),
            thread_id: task.thread_id,
            environment_id: Some(task.environment_id),
            ..record_facts(subagent)
        })
    })
}

/// `ThreadRelationshipsControl`'s subagent rows for `thread_id`. The shell leaves idle children
/// out (`omitIdleSubagents`), so the projection's `subagents` name the rest: the latest record
/// per child thread, a child's own shell standing in for its status when loaded. Rows run
/// newest first; tasks delegated to a linked environment follow.
fn inspector_agents(store: &ClientStore, thread_id: &str) -> Vec<InspectorAgent> {
    let shells: HashMap<&str, &OrchestrationV2ThreadShell> = store
        .threads()
        .iter()
        .map(|thread| (thread.id.as_str(), thread))
        .collect();
    // Each row with the instant it orders by.
    let mut rows: Vec<(InspectorAgent, Option<i64>)> = store
        .threads()
        .iter()
        .filter(|thread| {
            let lineage = |key: &str| thread.lineage.get(key).and_then(Value::as_str);
            lineage("parentThreadId") == Some(thread_id)
                && lineage("relationshipToParent") == Some("subagent")
        })
        .map(|thread| {
            let agent = InspectorAgent {
                thread_id: thread.id.as_str().to_owned(),
                title: agent_title(Some(&thread.title)),
                status: row_status(thread),
                provider_instance_id: ModelSelection::from_wire(&thread.model_selection)
                    .map(|selection| selection.instance_id),
                ..InspectorAgent::default()
            };
            (agent, Some(thread.created_at.epoch_millis()))
        })
        .collect();
    let subagents = store
        .projection(thread_id)
        .map(|projection| projection.subagents.as_slice())
        .unwrap_or_default();
    for subagent in latest_subagents(subagents) {
        let Some(child) = str_field(subagent, "childThreadId") else {
            continue;
        };
        let status = subagent_status(str_field(subagent, "status").unwrap_or_default());
        if let Some((agent, _)) = rows.iter_mut().find(|(agent, _)| agent.thread_id == child) {
            // A loaded child reports for itself unless the record says it runs again.
            if matches!(status, RowStatus::Working | RowStatus::Waiting) {
                agent.status = status;
            }
            let facts = record_facts(subagent);
            agent.state = facts.state;
            agent.driver = facts.driver;
            agent.provider_instance_id = agent
                .provider_instance_id
                .take()
                .or(facts.provider_instance_id);
            agent.started_at = facts.started_at;
            agent.completed_at = facts.completed_at;
            continue;
        }
        let shell = shells.get(child);
        let agent = InspectorAgent {
            thread_id: child.to_owned(),
            title: agent_title(
                shell
                    .map(|thread| thread.title.as_str())
                    .or_else(|| str_field(subagent, "title")),
            ),
            status: shell.map_or(status, |thread| row_status(thread)),
            ..record_facts(subagent)
        };
        rows.push((agent, subagent_started(subagent)));
    }
    // `orderWebThreadLineageRows`: newest created first, unknown instants last, then by id.
    rows.sort_by(|(left, left_at), (right, right_at)| {
        right_at
            .is_some()
            .cmp(&left_at.is_some())
            .then(right_at.cmp(left_at))
            .then_with(|| left.thread_id.cmp(&right.thread_id))
    });
    rows.into_iter()
        .map(|(agent, _)| agent)
        .chain(remote_agents(subagents))
        .collect()
}

fn inspector(store: &ClientStore, conversation: &ConversationModel) -> InspectorModel {
    let cwd = conversation.cwd.as_deref();
    let status = cwd.and_then(|cwd| store.vcs_status(cwd));
    let branches = cwd
        .and_then(|cwd| store.vcs_refs(cwd))
        .map(|refs| {
            refs.refs
                .iter()
                .filter(|branch| branch.is_remote != Some(true))
                .map(|branch| InspectorBranch {
                    name: branch.name.clone(),
                    current: branch.current,
                })
                .collect()
        })
        .unwrap_or_default();
    let agents = inspector_agents(store, &conversation.thread_id);
    InspectorModel {
        cwd: conversation.cwd.clone(),
        worktree: conversation.worktree,
        loaded: status.is_some(),
        is_repo: status.is_some_and(|status| status.is_repo),
        branch: status.and_then(|status| status.ref_name.clone()),
        changes: status.map(details::changes_totals).unwrap_or_default(),
        quick_action: details::quick_action(status, false),
        git_menu: details::menu_items(status, false),
        source_control: status
            .and_then(|status| status.source_control_provider.as_ref())
            .map(|provider| provider.kind.clone()),
        branches,
        scripts: project_scripts(store, &conversation.thread_id),
        editors: store
            .config()
            .map(|config| config.available_editors.clone())
            .unwrap_or_default(),
        agents,
        pull_requests: store
            .thread_or_archived(&conversation.thread_id)
            .map(pull_requests::details_lines)
            .unwrap_or_default(),
    }
}

/// A file-change card's inline diff: the first lines of its full diff.
#[must_use]
pub fn card_diff(diff: &DiffModel) -> DiffModel {
    let shown = diff.lines.len().min(CARD_DIFF_LINES);
    DiffModel {
        lines: diff.lines[..shown].to_vec(),
        additions: diff.additions,
        deletions: diff.deletions,
        hidden: diff.hidden + diff.lines.len() - shown,
    }
}

impl AppViewModel {
    /// Derives the view model; `now_ms` dates the age labels.
    #[must_use]
    pub fn derive(store: &ClientStore, ui: &UiState, now_ms: i64) -> Self {
        Self::derive_cached(store, ui, now_ms, &mut ViewModelCache::default())
    }

    /// [`Self::derive`], reusing what `cache` holds of an unchanged projection.
    #[must_use]
    pub fn derive_cached(
        store: &ClientStore,
        ui: &UiState,
        now_ms: i64,
        cache: &mut ViewModelCache,
    ) -> Self {
        let selected = ui
            .selected_thread
            .as_deref()
            .and_then(|thread_id| store.thread_or_archived(thread_id));
        let providers = providers_of(store);
        let model = effective_model(selected, ui);
        let conversation = selected.map(|thread| conversation(store, thread, &mut cache.timeline));
        let side_chat = ui
            .side_chat
            .as_deref()
            .filter(|_| selected.is_some())
            .map(|thread_id| side_chat(store, thread_id, &providers, &mut cache.side_timeline));
        let inspector = conversation
            .as_ref()
            .filter(|_| ui.inspector_open || ui.inspector_popover || ui.right_panel_open)
            .map(|conversation| inspector(store, conversation));
        Self {
            environment_label: store.config().map_or_else(
                || "T3 Code".to_owned(),
                |config| config.environment.label.as_str().to_owned(),
            ),
            connection: store.connection(),
            sidebar: sidebar::sidebar(store, ui, &providers, now_ms),
            composer: ComposerModel {
                placeholder: COMPOSER_PLACEHOLDER.to_owned(),
                model_label: model_label(&providers, model.as_ref()),
                model,
                runtime_mode: selected
                    .and_then(|thread| {
                        serde_json::to_value(thread.runtime_mode)
                            .ok()
                            .and_then(|mode| RuntimeMode::parse(mode.as_str()?))
                    })
                    .unwrap_or(RuntimeMode::FullAccess),
                enabled: store.connection() == ConnectionStatus::Live && selected.is_some(),
                running: selected.is_some_and(|thread| row_status(thread) == RowStatus::Working),
                run_id: selected
                    .and_then(|thread| thread.active_run_id.as_ref())
                    .map(ToString::to_string),
                can_steer: selected
                    .is_none_or(|thread| thread.latest_run_stop_requested.flatten() != Some(true)),
            },
            conversation,
            side_chat,
            inspector,
            terminal: terminal(store, ui),
            settings: SettingsModel {
                loaded: store.settings().is_some(),
                providers,
                save: store.settings_save().clone(),
            },
            notice: store.notice().cloned(),
        }
    }

    /// Re-reads only the terminal drawer: what a PTY chunk changes.
    pub fn refresh_terminal(&mut self, store: &ClientStore, ui: &UiState) {
        self.terminal = terminal(store, ui);
    }
}

#[cfg(test)]
mod tests;
