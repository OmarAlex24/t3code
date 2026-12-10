//! `ClientStore`: the client's copy of server state, fed by shell stream items, thread projections,
//! terminal events and VCS status. Every visible change bumps a revision, and [`StoreHandle`]
//! publishes it so a UI re-renders only when something it shows changed.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;
use t3_contracts::orchestration_v2::{
    OrchestrationProjectShell, OrchestrationV2RunStatus, OrchestrationV2ShellSnapshot,
    OrchestrationV2ThreadDetailSnapshot, OrchestrationV2ThreadProjection,
    OrchestrationV2ThreadShell, OrchestrationV2TurnItem,
};
use t3_contracts::server::ServerConfig;
use tokio::sync::watch;

use crate::ansi::{StyledLine, TerminalScreen};
use crate::local_server::LiveT3Server;
use crate::paired_session::SavedPairing;
use crate::wire::{
    ArchivedShellSnapshot, KeybindingsSnapshot, McpGateway, ProjectedTurnRow, ServerSettings,
    ShellLocation, ShellStreamItem, TerminalSnapshot, TerminalStreamEvent, ThreadHistoryPage,
    VcsRefList, VcsStatusSummary,
};

/// The most terminal scrollback a client keeps per session, in bytes.
pub const TERMINAL_SCROLLBACK_BYTES: usize = 256 * 1024;

/// How the client reaches its server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    /// Connecting or reconnecting.
    Connecting,
    /// The shell is synchronized and live.
    Live,
    /// The connection dropped; the client retries on its own after a backoff.
    Reconnecting {
        /// Which retry this is, from 1.
        attempt: u32,
        /// Why the last connection ended.
        reason: String,
    },
    /// The connection is gone and the client stopped retrying; the text says why.
    Offline(String),
}

impl ConnectionStatus {
    /// Whether the user can ask for a reconnect now.
    #[must_use]
    pub fn can_reconnect(&self) -> bool {
        matches!(self, Self::Reconnecting { .. } | Self::Offline(_))
    }
}

/// A notice's tone.
///
/// `Success` and `Warning` from the product spec wait for a wave that can teach the Rune client's
/// exhaustive match of this enum about them; adding them here first would not compile there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeTone {
    /// Something went through.
    Info,
    /// Something failed.
    Error,
}

/// How long an info notice lasts.
pub const DEFAULT_NOTICE_DURATION_MS: u64 = 5_000;

/// How long an error notice lasts.
pub const DEFAULT_ERROR_NOTICE_DURATION_MS: u64 = 8_000;

/// A transient message about a user action (a refused command, a saved form).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Increases with every notice, so a UI can dismiss exactly the one it shows.
    pub id: u64,
    /// The tone.
    pub tone: NoticeTone,
    /// The message.
    pub text: String,
    /// When the notice was pushed, in Unix milliseconds.
    pub created_at_ms: i64,
    /// How long the notice lasts; `None` keeps it until dismissed.
    pub duration_ms: Option<u64>,
}

/// Where saving the settings stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SettingsSave {
    /// Nothing in flight.
    #[default]
    Idle,
    /// `server.updateSettings` is in flight.
    Saving,
    /// The server stored the last save.
    Saved,
    /// The server refused the last save.
    Failed(String),
}

/// What applying one shell item did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellApply {
    /// The store changed.
    Applied,
    /// A duplicate or unknown item; nothing changed.
    Ignored,
    /// The server asked for a fresh snapshot.
    NeedsSnapshot,
}

/// One terminal session as the client shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalBuffer {
    /// The owning thread.
    pub thread_id: String,
    /// The terminal id.
    pub terminal_id: String,
    /// The working directory.
    pub cwd: String,
    /// The running program's label.
    pub label: String,
    /// `running`, `exited`, `closed`, `error`, ...
    pub status: String,
    /// Raw output, ANSI included, trimmed to [`TERMINAL_SCROLLBACK_BYTES`].
    pub output: String,
    /// The output read incrementally into styled lines, so a chunk costs only its own length.
    pub screen: TerminalScreen,
}

impl TerminalBuffer {
    fn new(
        thread_id: String,
        terminal_id: String,
        cwd: String,
        label: String,
        status: String,
    ) -> Self {
        Self {
            thread_id,
            terminal_id,
            cwd,
            label,
            status,
            output: String::new(),
            screen: TerminalScreen::new(),
        }
    }

    fn from_snapshot(snapshot: TerminalSnapshot) -> Self {
        let mut buffer = Self::new(
            snapshot.thread_id,
            snapshot.terminal_id,
            snapshot.cwd,
            snapshot.label,
            snapshot.status,
        );
        buffer.push(&snapshot.history);
        buffer
    }

    fn push(&mut self, data: &str) {
        self.screen.feed(data);
        self.output.push_str(data);
        if self.output.len() > TERMINAL_SCROLLBACK_BYTES {
            let mut cut = self.output.len() - TERMINAL_SCROLLBACK_BYTES;
            while !self.output.is_char_boundary(cut) {
                cut += 1;
            }
            self.output.drain(..cut);
        }
    }

    /// The scrollback as plain lines: escape sequences removed, carriage returns applied.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.screen.plain_lines()
    }

    /// The last `count` lines with their colours.
    #[must_use]
    pub fn styled_tail(&self, count: usize) -> Vec<StyledLine> {
        self.screen.tail(count)
    }

    fn clear(&mut self) {
        self.output.clear();
        self.screen.clear();
    }
}

/// The server the window is connected to, as the runtime thread reached it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerLink {
    /// Its HTTP origin.
    pub origin: String,
    /// How the window reached it.
    pub kind: ServerLinkKind,
}

/// How the window reached its server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerLinkKind {
    /// A server this app started for a state directory, and stops on exit.
    Started {
        /// The state directory.
        t3_home: String,
    },
    /// A server already running for the state directory, joined with a pairing credential.
    Joined {
        /// The state directory.
        t3_home: String,
    },
    /// A server paired with by URL and token.
    Paired,
}

/// Where "Load earlier turns" stands for one thread whose projection is a bounded window of a
/// longer history (`ThreadHistoryMeta`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadHistoryPaging {
    /// Where the page before the oldest row held starts, while there is one.
    pub cursor: Option<String>,
    /// Whether rows older than the oldest one held exist.
    pub has_more: bool,
    /// Whether a page is in flight.
    pub loading: bool,
    /// Why the last page failed to load.
    pub error: Option<String>,
}

impl ThreadHistoryPaging {
    /// `shouldShowLoadEarlierControl`.
    #[must_use]
    pub fn shows_control(&self) -> bool {
        self.has_more || self.error.is_some()
    }

    fn from_snapshot(snapshot: &OrchestrationV2ThreadDetailSnapshot) -> Self {
        let has_more = snapshot.has_more_history.unwrap_or(false);
        Self {
            cursor: snapshot
                .history_cursor
                .clone()
                .flatten()
                .filter(|_| has_more)
                .map(|cursor| cursor.to_string()),
            has_more,
            loading: false,
            error: None,
        }
    }
}

/// A visible row's identity across windows and pages (`projectedItemKey`).
fn row_key(row: &Value) -> Option<(&str, &str)> {
    Some((
        row.get("sourceThreadId")?.as_str()?,
        row.get("sourceItemId")?.as_str()?,
    ))
}

fn item_id(item: &OrchestrationV2TurnItem) -> Option<String> {
    let value = serde_json::to_value(item).ok()?;
    value.get("id")?.as_str().map(str::to_owned)
}

/// `mergeOlderHistoryIntoProjection` (a contiguous page, `interleavePage`) and
/// `mergeOlderSubagentsIntoProjection`: puts `older` rows (oldest first) in front of the
/// timeline. A row the timeline holds keeps its newer copy, a hidden live item stays hidden, and
/// a rolled-back run's rows stay out. The web renders its visible rows; this client renders the
/// turn items, so the older local items go in front of them in row order. True when it changed.
fn merge_older_rows(
    projection: &mut OrchestrationV2ThreadProjection,
    older: Vec<ProjectedTurnRow>,
    subagents: &[Value],
) -> bool {
    let thread_id = projection.thread.id.to_string();
    let current: HashMap<(String, String), usize> = projection
        .visible_turn_items
        .iter()
        .enumerate()
        .filter_map(|(index, row)| {
            row_key(row).map(|(thread, item)| ((thread.to_owned(), item.to_owned()), index))
        })
        .collect();
    let rolled_back: HashSet<String> = projection
        .runs
        .iter()
        .filter(|run| run.status == OrchestrationV2RunStatus::RolledBack)
        .map(|run| run.id.to_string())
        .collect();
    let held_items: HashMap<String, usize> = projection
        .turn_items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| item_id(item).map(|id| (id, index)))
        .collect();
    let mut page_keys: HashSet<(String, String)> = HashSet::new();
    let mut page: Vec<Value> = Vec::new();
    let mut older_items: Vec<OrchestrationV2TurnItem> = Vec::new();
    let mut moved: HashSet<usize> = HashSet::new();
    for mut row in older {
        let key = (row.source_thread_id.clone(), row.source_item_id.clone());
        if page_keys.contains(&key) {
            continue;
        }
        if let Some(&index) = current.get(&key) {
            page_keys.insert(key);
            page.push(projection.visible_turn_items[index].clone());
            continue;
        }
        let Ok(raw) = serde_json::to_value(&row.item) else {
            continue;
        };
        let local = row.is_local_to(&thread_id);
        if local {
            let held = raw
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| held_items.get(id).copied());
            if let Some(at) = held {
                // Snapshots retain request cards outside the window; other held items are hidden.
                let card = matches!(
                    raw.get("type").and_then(Value::as_str),
                    Some("run_interrupt_request" | "approval_request" | "user_input_request")
                );
                if !card {
                    continue;
                }
                row.item = projection.turn_items[at].clone();
                moved.insert(at);
            }
            if raw
                .get("runId")
                .and_then(Value::as_str)
                .is_some_and(|run| rolled_back.contains(run))
            {
                continue;
            }
            older_items.push(row.item.clone());
        }
        let Ok(value) = serde_json::to_value(&row) else {
            continue;
        };
        page_keys.insert(key);
        page.push(value);
    }
    let mut changed = merge_older_subagents(projection, subagents);
    let visible = interleave_page(&projection.visible_turn_items, page, &page_keys);
    let same = visible.len() == projection.visible_turn_items.len()
        && visible
            .iter()
            .zip(&projection.visible_turn_items)
            .all(|(left, right)| row_key(left) == row_key(right));
    if !same {
        let mut items = older_items;
        items.extend(
            std::mem::take(&mut projection.turn_items)
                .into_iter()
                .enumerate()
                .filter(|(index, _)| !moved.contains(index))
                .map(|(_, item)| item),
        );
        projection.turn_items = items;
        projection.visible_turn_items = visible;
        for (position, row) in projection.visible_turn_items.iter_mut().enumerate() {
            if let Some(row) = row.as_object_mut() {
                row.insert("position".into(), Value::from(position));
            }
        }
        changed = true;
    }
    changed
}

/// `interleavePage`: a page is a contiguous range, so its new rows sit just before the next row
/// both lists share, and before every current row when they share none.
fn interleave_page(
    current: &[Value],
    page: Vec<Value>,
    page_keys: &HashSet<(String, String)>,
) -> Vec<Value> {
    let in_page = |row: &Value| {
        row_key(row)
            .is_some_and(|(thread, item)| page_keys.contains(&(thread.to_owned(), item.to_owned())))
    };
    let index: HashMap<(&str, &str), usize> = current
        .iter()
        .enumerate()
        .filter_map(|(at, row)| row_key(row).map(|key| (key, at)))
        .collect();
    let mut merged = Vec::with_capacity(current.len() + page.len());
    let mut pending = Vec::new();
    let mut next = 0;
    for row in page {
        let Some(&at) = row_key(&row).and_then(|key| index.get(&key)) else {
            pending.push(row);
            continue;
        };
        for held in &current[next..=at] {
            if !in_page(held) {
                merged.push(held.clone());
            }
        }
        next = at + 1;
        merged.append(&mut pending);
        merged.push(row);
    }
    merged.append(&mut pending);
    for held in &current[next..] {
        if !in_page(held) {
            merged.push(held.clone());
        }
    }
    merged
}

/// `mergeOlderSubagentsIntoProjection`: a record already held is newer and stays.
fn merge_older_subagents(
    projection: &mut OrchestrationV2ThreadProjection,
    older: &[Value],
) -> bool {
    let held: HashSet<&str> = projection
        .subagents
        .iter()
        .filter_map(|agent| agent.get("id")?.as_str())
        .collect();
    let added: Vec<Value> = older
        .iter()
        .filter(|agent| {
            agent
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| !held.contains(id))
        })
        .cloned()
        .collect();
    if added.is_empty() {
        return false;
    }
    let rest = std::mem::take(&mut projection.subagents);
    projection.subagents = added;
    projection.subagents.extend(rest);
    true
}

/// How a git command the window asked for ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcsOutcome {
    /// The checkout.
    pub cwd: String,
    /// What the user can read: a success summary, or why it failed.
    pub result: Result<String, String>,
}

fn repository_identity(
    project: &OrchestrationProjectShell,
) -> Option<&serde_json::Map<String, serde_json::Value>> {
    project
        .repository_identity
        .as_ref()
        .and_then(Option::as_ref)
}

/// `retainRepositoryIdentity` (`shellReducer.ts`): an identity-less project keeps the identity
/// already resolved for the same workspace root.
fn retain_repository_identity(
    previous: Option<&OrchestrationProjectShell>,
    next: &mut OrchestrationProjectShell,
) {
    if repository_identity(next).is_none()
        && let Some(previous) = previous
        && previous.workspace_root == next.workspace_root
        && repository_identity(previous).is_some()
    {
        next.repository_identity
            .clone_from(&previous.repository_identity);
    }
}

/// A message the server never took: its upload or its dispatch failed. The composer takes it
/// back so the user's words and images are not lost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedSend {
    /// The thread it was for.
    pub thread_id: String,
    /// The text.
    pub text: String,
    /// The model the user picked for it.
    pub model: Option<crate::commands::ModelSelection>,
    /// The images it carried.
    pub images: Vec<crate::commands::PendingImageAttachment>,
}

/// The client's copy of one server's state.
#[derive(Debug, Default)]
pub struct ClientStore {
    config: Option<ServerConfig>,
    connection: Option<ConnectionStatus>,
    projects: Vec<OrchestrationProjectShell>,
    threads: Vec<OrchestrationV2ThreadShell>,
    archived: HashSet<String>,
    archived_threads: Option<Vec<OrchestrationV2ThreadShell>>,
    archive_stale: bool,
    settings: Option<ServerSettings>,
    usage_limit_sources: Vec<crate::usage_limits::UsageLimitSourceSnapshot>,
    settings_save: SettingsSave,
    notice: Option<Notice>,
    next_notice: u64,
    failed_responses: Vec<String>,
    failed_thread_creates: Vec<String>,
    failed_side_chats: Vec<String>,
    failed_sends: Vec<FailedSend>,
    projection_revisions: HashMap<String, u64>,
    snapshots: u64,
    thread_sequences: HashMap<String, u64>,
    sequence: u64,
    synchronized: bool,
    projections: HashMap<String, OrchestrationV2ThreadProjection>,
    projection_errors: HashMap<String, String>,
    history: HashMap<String, ThreadHistoryPaging>,
    terminals: HashMap<(String, String), TerminalBuffer>,
    vcs: HashMap<String, VcsStatusSummary>,
    vcs_refs: HashMap<String, VcsRefList>,
    vcs_outcomes: Vec<VcsOutcome>,
    mcp_gateway: Option<McpGateway>,
    server_link: Option<ServerLink>,
    local_server_live: bool,
    pairing_failure: Option<String>,
    saved_session: Option<SavedPairing>,
    live_t3_server: Option<LiveT3Server>,
    revision: u64,
    view_revision: u64,
}

/// When a notice pushed at `created_at_ms` with lifetime `duration_ms` expires.
fn notice_expires_at(created_at_ms: i64, duration_ms: u64) -> i64 {
    created_at_ms.saturating_add(i64::try_from(duration_ms).unwrap_or(i64::MAX))
}

impl ClientStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn changed(&mut self) {
        self.revision += 1;
        self.view_revision += 1;
    }

    /// A change only the terminal drawer shows: it leaves [`Self::view_revision`] alone, so high
    /// frequency PTY output never re-derives the sidebar or the timeline.
    fn terminal_changed(&mut self) {
        self.revision += 1;
    }

    /// Bumps on every visible change.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Bumps on every visible change except terminal output.
    #[must_use]
    pub fn view_revision(&self) -> u64 {
        self.view_revision
    }

    /// Bumps whenever one thread's projection changes; `0` before it arrives.
    #[must_use]
    pub fn projection_revision(&self, thread_id: &str) -> u64 {
        self.projection_revisions
            .get(thread_id)
            .copied()
            .unwrap_or(0)
    }

    /// How many full shell snapshots were applied, so a resume can prove it needed none.
    #[must_use]
    pub fn snapshot_count(&self) -> u64 {
        self.snapshots
    }

    /// The cursor a reconnect resumes from: the applied sequence once a snapshot arrived.
    #[must_use]
    pub fn resume_cursor(&self) -> Option<u64> {
        (self.snapshots > 0).then_some(self.sequence)
    }

    /// The last applied shell sequence: the resume cursor.
    #[must_use]
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Whether a snapshot (and its completion marker, when asked for) arrived.
    #[must_use]
    pub fn is_synchronized(&self) -> bool {
        self.synchronized
    }

    /// The server config, once fetched.
    #[must_use]
    pub fn config(&self) -> Option<&ServerConfig> {
        self.config.as_ref()
    }

    /// The connection status, `Connecting` until told otherwise.
    #[must_use]
    pub fn connection(&self) -> ConnectionStatus {
        self.connection
            .clone()
            .unwrap_or(ConnectionStatus::Connecting)
    }

    /// The projects, in server order.
    #[must_use]
    pub fn projects(&self) -> &[OrchestrationProjectShell] {
        &self.projects
    }

    /// The active threads, in server order.
    #[must_use]
    pub fn threads(&self) -> &[OrchestrationV2ThreadShell] {
        &self.threads
    }

    /// One active thread.
    #[must_use]
    pub fn thread(&self, thread_id: &str) -> Option<&OrchestrationV2ThreadShell> {
        self.threads
            .iter()
            .find(|thread| thread.id.to_string() == thread_id)
    }

    /// One thread, active or (once the archive arrived) archived: what opening a thread shows.
    #[must_use]
    pub fn thread_or_archived(&self, thread_id: &str) -> Option<&OrchestrationV2ThreadShell> {
        self.thread(thread_id).or_else(|| {
            self.archived_threads
                .as_deref()?
                .iter()
                .find(|thread| thread.id.to_string() == thread_id)
        })
    }

    /// One project.
    #[must_use]
    pub fn project(&self, project_id: &str) -> Option<&OrchestrationProjectShell> {
        self.projects
            .iter()
            .find(|project| project.id.to_string() == project_id)
    }

    /// How many archived threads the client knows of.
    #[must_use]
    pub fn archived_count(&self) -> usize {
        self.archived.len()
    }

    /// Whether a thread left the active shell without saying where it went, so the archive
    /// count needs `orchestration.getArchivedShellSnapshot`.
    #[must_use]
    pub fn archive_stale(&self) -> bool {
        self.archive_stale
    }

    /// The sequence that last changed one active thread's shell, for reloading its projection.
    #[must_use]
    pub fn thread_sequence(&self, thread_id: &str) -> Option<u64> {
        self.thread_sequences.get(thread_id).copied()
    }

    /// The archived thread shells, once `orchestration.getArchivedShellSnapshot` answered.
    #[must_use]
    pub fn archived_threads(&self) -> Option<&[OrchestrationV2ThreadShell]> {
        self.archived_threads.as_deref()
    }

    /// Records the archive the server reported.
    pub fn set_archived(&mut self, archive: &ArchivedShellSnapshot) {
        let archived: HashSet<String> = archive
            .threads
            .iter()
            .map(|thread| thread.id.to_string())
            .collect();
        self.archive_stale = false;
        if archived != self.archived || self.archived_threads.as_ref() != Some(&archive.threads) {
            self.archived = archived;
            self.archived_threads = Some(archive.threads.clone());
            self.changed();
        }
    }

    /// The server settings, once fetched.
    #[must_use]
    pub fn settings(&self) -> Option<&ServerSettings> {
        self.settings.as_ref()
    }

    /// Records the server settings.
    pub fn set_settings(&mut self, settings: ServerSettings) {
        if self.settings.as_ref() != Some(&settings) {
            self.settings = Some(settings);
            self.changed();
        }
    }

    /// Where saving the settings stands.
    #[must_use]
    pub fn settings_save(&self) -> &SettingsSave {
        &self.settings_save
    }

    /// Records where saving the settings stands.
    pub fn set_settings_save(&mut self, save: SettingsSave) {
        if self.settings_save != save {
            self.settings_save = save;
            self.changed();
        }
    }

    /// Replaces the provider list of the config (`server.refreshProviders`).
    pub fn set_providers(&mut self, providers: Vec<serde_json::Value>) {
        if let Some(config) = &mut self.config
            && config.providers != providers
        {
            config.providers = providers;
            self.changed();
        }
    }

    /// Records the usage-limit sources the config stream last carried.
    pub fn set_usage_limit_sources(
        &mut self,
        sources: Vec<crate::usage_limits::UsageLimitSourceSnapshot>,
    ) {
        if self.usage_limit_sources != sources {
            self.usage_limit_sources = sources;
            self.changed();
        }
    }

    /// The usage-limit sources the config stream last carried.
    #[must_use]
    pub fn usage_limit_sources(&self) -> &[crate::usage_limits::UsageLimitSourceSnapshot] {
        &self.usage_limit_sources
    }

    /// The notice a UI shows, if any.
    #[must_use]
    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// Shows a notice, replacing the one before it, stamped with the real clock.
    pub fn push_notice(&mut self, tone: NoticeTone, text: impl Into<String>) {
        let now_ms = i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_millis()),
        )
        .unwrap_or(i64::MAX);
        self.push_notice_at(tone, text, now_ms);
    }

    /// Shows a notice stamped `created_at_ms`, replacing the one before it, with the tone's
    /// default lifetime.
    pub fn push_notice_at(
        &mut self,
        tone: NoticeTone,
        text: impl Into<String>,
        created_at_ms: i64,
    ) {
        self.next_notice += 1;
        let duration_ms = match tone {
            NoticeTone::Info => DEFAULT_NOTICE_DURATION_MS,
            NoticeTone::Error => DEFAULT_ERROR_NOTICE_DURATION_MS,
        };
        self.notice = Some(Notice {
            id: self.next_notice,
            tone,
            text: text.into(),
            created_at_ms,
            duration_ms: Some(duration_ms),
        });
        self.changed();
    }

    /// Clears the notice if its lifetime has passed by `now_ms`; true if it did.
    pub fn expire_notice_if_due(&mut self, now_ms: i64) -> bool {
        let due = self.notice.as_ref().is_some_and(|notice| {
            notice
                .duration_ms
                .is_some_and(|duration| notice_expires_at(notice.created_at_ms, duration) <= now_ms)
        });
        if due {
            self.notice = None;
            self.changed();
        }
        due
    }

    /// When the shown notice expires, in Unix milliseconds; `None` with no notice or one that
    /// never expires.
    #[must_use]
    pub fn notice_expires_at_ms(&self) -> Option<i64> {
        self.notice.as_ref().and_then(|notice| {
            notice
                .duration_ms
                .map(|duration| notice_expires_at(notice.created_at_ms, duration))
        })
    }

    /// Dismisses notice `id`; a newer notice stays.
    pub fn dismiss_notice(&mut self, id: u64) {
        if self.notice.as_ref().is_some_and(|notice| notice.id == id) {
            self.notice = None;
            self.changed();
        }
    }

    /// Records that the server refused an answer to `request_id`, so the card takes one again.
    pub fn fail_response(&mut self, request_id: &str) {
        self.failed_responses.push(request_id.to_owned());
        self.changed();
    }

    /// The refused answers since the last call; the UI re-enables their cards.
    pub fn take_failed_responses(&mut self) -> Vec<String> {
        std::mem::take(&mut self.failed_responses)
    }

    /// Records that the server refused (or never got) a `thread.create` for `thread_id`.
    pub fn fail_thread_create(&mut self, thread_id: &str) {
        self.failed_thread_creates.push(thread_id.to_owned());
        self.changed();
    }

    /// The refused thread creations since the last call; the UI drops their selection.
    pub fn take_failed_thread_creates(&mut self) -> Vec<String> {
        std::mem::take(&mut self.failed_thread_creates)
    }

    /// Records a side chat fork the server refused.
    pub fn fail_side_chat(&mut self, thread_id: &str) {
        self.failed_side_chats.push(thread_id.to_owned());
        self.changed();
    }

    /// The refused side chat forks since the last call.
    pub fn take_failed_side_chats(&mut self) -> Vec<String> {
        std::mem::take(&mut self.failed_side_chats)
    }

    /// Records a message the server never took, for the composer to take back.
    pub fn fail_send(&mut self, failed: FailedSend) {
        self.failed_sends.push(failed);
        self.changed();
    }

    /// The messages that failed since the last call.
    pub fn take_failed_sends(&mut self) -> Vec<FailedSend> {
        std::mem::take(&mut self.failed_sends)
    }

    fn archive_thread(&mut self, thread: OrchestrationV2ThreadShell) {
        self.archived.insert(thread.id.to_string());
        if let Some(threads) = &mut self.archived_threads {
            match threads.iter_mut().find(|known| known.id == thread.id) {
                Some(known) => *known = thread,
                None => threads.push(thread),
            }
        }
    }

    fn unarchive(&mut self, thread_id: &str) -> bool {
        if let Some(threads) = &mut self.archived_threads {
            threads.retain(|thread| thread.id.to_string() != thread_id);
        }
        self.archived.remove(thread_id)
    }

    fn remove_active(&mut self, thread_id: &str) {
        self.threads
            .retain(|thread| thread.id.to_string() != thread_id);
        self.thread_sequences.remove(thread_id);
        self.history.remove(thread_id);
        self.projection_errors.remove(thread_id);
        if self.projections.remove(thread_id).is_some() {
            *self
                .projection_revisions
                .entry(thread_id.to_owned())
                .or_default() += 1;
        }
    }

    /// A thread's projection, once fetched.
    #[must_use]
    pub fn projection(&self, thread_id: &str) -> Option<&OrchestrationV2ThreadProjection> {
        self.projections.get(thread_id)
    }

    /// One terminal session.
    #[must_use]
    pub fn terminal(&self, thread_id: &str, terminal_id: &str) -> Option<&TerminalBuffer> {
        self.terminals
            .get(&(thread_id.to_owned(), terminal_id.to_owned()))
    }

    /// The VCS status of a checkout, once fetched.
    #[must_use]
    pub fn vcs_status(&self, cwd: &str) -> Option<&VcsStatusSummary> {
        self.vcs.get(cwd)
    }

    /// Records the server config, with the usage-limit sources its snapshot carries.
    pub fn set_config(&mut self, config: ServerConfig) {
        if let Some(Some(raw)) = &config.usage_limit_sources {
            self.usage_limit_sources = crate::usage_limits::decode_usage_limit_sources(Some(
                &serde_json::Value::Array(raw.clone()),
            ));
        }
        self.config = Some(config);
        self.changed();
    }

    /// Applies a `server.updateSettings` patch to the config's settings as the server merges
    /// it: the record keys (`secretProviders`, `projectScriptOverrides`,
    /// `projectSettingsOverrides`) entry by entry, `null` dropping one; every other key whole.
    pub fn merge_config_settings(&mut self, patch: &serde_json::Map<String, Value>) {
        const RECORDS: [&str; 3] = [
            "secretProviders",
            "projectScriptOverrides",
            "projectSettingsOverrides",
        ];
        let Some(config) = self.config.as_mut() else {
            return;
        };
        for (key, value) in patch {
            match (value, RECORDS.contains(&key.as_str())) {
                (Value::Object(entries), true) => {
                    let held = config
                        .settings
                        .entry(key.clone())
                        .or_insert_with(|| Value::Object(serde_json::Map::new()));
                    if !held.is_object() {
                        *held = Value::Object(serde_json::Map::new());
                    }
                    if let Value::Object(held) = held {
                        for (id, entry) in entries {
                            // A legacy script override of `null` means "the defaults", kept.
                            if entry.is_null() && key != "projectScriptOverrides" {
                                held.remove(id);
                            } else {
                                held.insert(id.clone(), entry.clone());
                            }
                        }
                    }
                }
                _ => {
                    config.settings.insert(key.clone(), value.clone());
                }
            }
        }
        self.changed();
    }

    /// Records the connection status.
    pub fn set_connection(&mut self, status: ConnectionStatus) {
        if self.connection.as_ref() != Some(&status) {
            if status != ConnectionStatus::Live {
                self.synchronized = false;
            }
            self.connection = Some(status);
            self.changed();
        }
    }

    /// An authoritative snapshot: replaces the shell and moves the cursor to it.
    fn apply_snapshot(&mut self, snapshot: OrchestrationV2ShellSnapshot) {
        let sequence = snapshot.snapshot_sequence.get();
        self.sequence = sequence;
        let mut projects = snapshot.projects;
        for project in &mut projects {
            let previous = self.projects.iter().find(|known| known.id == project.id);
            retain_repository_identity(previous, project);
        }
        self.projects = projects;
        self.threads = snapshot.threads;
        self.thread_sequences = self
            .threads
            .iter()
            .map(|thread| (thread.id.to_string(), sequence))
            .collect();
        let active: HashSet<String> = self.thread_sequences.keys().cloned().collect();
        let revisions = &mut self.projection_revisions;
        self.projections.retain(|thread_id, _| {
            let keep = active.contains(thread_id);
            if !keep {
                *revisions.entry(thread_id.clone()).or_default() += 1;
            }
            keep
        });
        self.history
            .retain(|thread_id, _| active.contains(thread_id));
        self.archived = snapshot
            .archived_threads
            .iter()
            .map(|thread| thread.id.to_string())
            .collect();
        if !snapshot.archived_threads.is_empty() || self.archived_threads.is_some() {
            self.archived_threads = Some(snapshot.archived_threads);
        }
        self.snapshots += 1;
        self.synchronized = true;
        self.changed();
    }

    /// Applies one shell stream item. A delta at or below the applied sequence is a duplicate.
    pub fn apply_shell_item(&mut self, item: ShellStreamItem) -> ShellApply {
        if let ShellStreamItem::Snapshot(snapshot) = item {
            self.apply_snapshot(*snapshot);
            return ShellApply::Applied;
        }
        if let ShellStreamItem::EnrichmentRefresh {
            projects,
            resolved_roots,
        } = item
        {
            return self.apply_enrichment(&projects, &resolved_roots);
        }
        match item.sequence() {
            Some(sequence) if sequence <= self.sequence => return ShellApply::Ignored,
            Some(sequence) => self.sequence = sequence,
            None => {}
        }
        match item {
            ShellStreamItem::Synchronized => {
                if self.synchronized {
                    return ShellApply::Ignored;
                }
                self.synchronized = true;
            }
            ShellStreamItem::SnapshotRequired => return ShellApply::NeedsSnapshot,
            ShellStreamItem::ThreadUpdated {
                sequence,
                location,
                thread,
            } => {
                let thread = *thread;
                let thread_id = thread.id.to_string();
                // `shellReducer.ts`: only an active, unarchived thread stays in the active shell.
                if location == ShellLocation::Active && thread.archived_at.is_none() {
                    self.unarchive(&thread_id);
                    self.thread_sequences.insert(thread_id, sequence);
                    match self.threads.iter_mut().find(|known| known.id == thread.id) {
                        Some(known) => *known = thread,
                        None => self.threads.push(thread),
                    }
                } else {
                    self.remove_active(&thread_id);
                    if thread.archived_at.is_some() {
                        self.archive_thread(thread);
                    }
                }
            }
            ShellStreamItem::ThreadRemoved { thread_id, .. } => {
                let was_active = self.thread_sequences.contains_key(&thread_id);
                self.remove_active(&thread_id);
                // A removal does not say whether the thread was archived or deleted.
                if !self.unarchive(&thread_id) && was_active {
                    self.archive_stale = true;
                }
            }
            ShellStreamItem::ProjectUpdated { project, .. } => {
                let mut project = *project;
                match self
                    .projects
                    .iter_mut()
                    .find(|known| known.id == project.id)
                {
                    Some(known) => {
                        // Enrichment is async: an update can land without the identity an
                        // earlier snapshot already resolved for the same root.
                        retain_repository_identity(Some(known), &mut project);
                        *known = project;
                    }
                    None => self.projects.push(project),
                }
            }
            ShellStreamItem::ProjectRemoved { project_id, .. } => {
                self.projects
                    .retain(|project| project.id.to_string() != project_id);
            }
            ShellStreamItem::Unknown { .. }
            | ShellStreamItem::Snapshot(_)
            | ShellStreamItem::EnrichmentRefresh { .. } => {
                return ShellApply::Ignored;
            }
        }
        self.changed();
        ShellApply::Applied
    }

    /// `mergeShellSnapshotProjects` with options: listed roots take the refreshed identity
    /// exactly (`null` included), others only fill a missing one. Structure and cursor stay.
    fn apply_enrichment(
        &mut self,
        candidates: &[OrchestrationProjectShell],
        resolved_roots: &[String],
    ) -> ShellApply {
        let mut changed = false;
        for project in &mut self.projects {
            let Some(candidate) = candidates.iter().find(|candidate| {
                candidate.id == project.id && candidate.workspace_root == project.workspace_root
            }) else {
                continue;
            };
            let resolved = resolved_roots
                .iter()
                .any(|root| root.as_str() == project.workspace_root.as_ref());
            let current = repository_identity(project);
            let next = repository_identity(candidate);
            if (resolved && current != next) || (current.is_none() && next.is_some()) {
                project
                    .repository_identity
                    .clone_from(&candidate.repository_identity);
                changed = true;
            }
        }
        if !changed {
            return ShellApply::Ignored;
        }
        self.changed();
        ShellApply::Applied
    }

    /// Records a thread's complete projection: no earlier history to load.
    pub fn set_projection(&mut self, projection: OrchestrationV2ThreadProjection) {
        let thread_id = projection.thread.id.to_string();
        let paging = self.history.remove(&thread_id).is_some();
        if !self.put_projection(projection) && paging {
            self.changed();
        }
    }

    /// Stores a projection that loaded, dropping its load failure; whether anything changed.
    fn put_projection(&mut self, projection: OrchestrationV2ThreadProjection) -> bool {
        let thread_id = projection.thread.id.to_string();
        let cleared_error = self.projection_errors.remove(&thread_id).is_some();
        if self.projections.get(&thread_id) == Some(&projection) {
            if cleared_error {
                self.changed();
            }
            return cleared_error;
        }
        *self
            .projection_revisions
            .entry(thread_id.clone())
            .or_default() += 1;
        self.projections.insert(thread_id, projection);
        self.changed();
        true
    }

    /// Where "Load earlier turns" stands for a thread, once its projection arrived.
    #[must_use]
    pub fn thread_history(&self, thread_id: &str) -> Option<&ThreadHistoryPaging> {
        self.history.get(thread_id)
    }

    /// Records a thread's bounded snapshot: its projection is the latest window of the history,
    /// and its cursor says where earlier rows continue. Rows already held from before the new
    /// window's first row stay in front of it with the cursor they came with (the web client
    /// keeps them as live events grow its window); a window that shares no row with them
    /// replaces them, and the snapshot's cursor takes over.
    pub fn set_thread_snapshot(&mut self, snapshot: OrchestrationV2ThreadDetailSnapshot) {
        let thread_id = snapshot.projection.thread.id.to_string();
        let mut paging = ThreadHistoryPaging::from_snapshot(&snapshot);
        let mut projection = snapshot.projection;
        if paging.has_more
            && let Some(previous) = self.projections.get(&thread_id)
            && let Some(first) = projection.visible_turn_items.first().and_then(row_key)
            && let Some(at) = previous
                .visible_turn_items
                .iter()
                .position(|row| row_key(row) == Some(first))
        {
            let held: Vec<ProjectedTurnRow> = previous.visible_turn_items[..at]
                .iter()
                .filter_map(|row| serde_json::from_value(row.clone()).ok())
                .collect();
            let subagents = previous.subagents.clone();
            merge_older_rows(&mut projection, held, &subagents);
            if let Some(held) = self.history.get(&thread_id) {
                paging = held.clone();
            }
        }
        let changed_paging = self.history.get(&thread_id) != Some(&paging);
        self.history.insert(thread_id, paging);
        if !self.put_projection(projection) && changed_paging {
            self.changed();
        }
    }

    /// Why a thread's snapshot last failed to load, until a load starts again or lands.
    #[must_use]
    pub fn projection_error(&self, thread_id: &str) -> Option<&str> {
        self.projection_errors.get(thread_id).map(String::as_str)
    }

    /// Records why a thread's snapshot failed to load.
    pub fn set_projection_error(&mut self, thread_id: &str, error: String) {
        if self.projection_errors.get(thread_id) != Some(&error) {
            self.projection_errors.insert(thread_id.to_owned(), error);
            self.changed();
        }
    }

    /// Forgets a thread's snapshot load failure, as a load starts again.
    pub fn clear_projection_error(&mut self, thread_id: &str) {
        if self.projection_errors.remove(thread_id).is_some() {
            self.changed();
        }
    }

    /// Marks a thread's earlier history as loading and answers the cursor to load it from, or
    /// `None` while a page is in flight or nothing earlier is left.
    pub fn begin_history_load(&mut self, thread_id: &str) -> Option<String> {
        let paging = self.history.get_mut(thread_id)?;
        if paging.loading || !paging.has_more {
            return None;
        }
        let cursor = paging.cursor.clone()?;
        paging.loading = true;
        paging.error = None;
        self.changed();
        Some(cursor)
    }

    /// Merges a page loaded from `cursor` in front of the thread's timeline and moves the cursor
    /// to the page before it; `keep_loading` while another page follows. False (nothing
    /// applied) when a fresh window replaced the cursor since the request.
    pub fn prepend_history_page(
        &mut self,
        thread_id: &str,
        cursor: &str,
        page: ThreadHistoryPage,
        keep_loading: bool,
    ) -> bool {
        let Some(paging) = self.history.get_mut(thread_id) else {
            return false;
        };
        if paging.cursor.as_deref() != Some(cursor) {
            return false;
        }
        *paging = ThreadHistoryPaging {
            cursor: page.next_cursor.filter(|_| page.has_more_history),
            has_more: page.has_more_history,
            loading: keep_loading,
            error: None,
        };
        if let Some(projection) = self.projections.get_mut(thread_id)
            && merge_older_rows(projection, page.items, &page.subagents)
        {
            *self
                .projection_revisions
                .entry(thread_id.to_owned())
                .or_default() += 1;
        }
        self.changed();
        true
    }

    /// Records why loading the page from `cursor` failed; the control offers it again.
    pub fn fail_history_load(&mut self, thread_id: &str, cursor: &str, error: String) {
        if let Some(paging) = self.history.get_mut(thread_id)
            && paging.cursor.as_deref() == Some(cursor)
        {
            paging.loading = false;
            paging.error = Some(error);
            self.changed();
        }
    }

    /// Applies one terminal stream event to its session.
    pub fn apply_terminal_event(
        &mut self,
        thread_id: &str,
        terminal_id: &str,
        event: TerminalStreamEvent,
    ) {
        let key = (thread_id.to_owned(), terminal_id.to_owned());
        match event {
            TerminalStreamEvent::Snapshot(snapshot) => {
                self.terminals
                    .insert(key, TerminalBuffer::from_snapshot(snapshot));
            }
            TerminalStreamEvent::Unknown(_) => return,
            other => {
                let Some(buffer) = self.terminals.get_mut(&key) else {
                    return;
                };
                match other {
                    TerminalStreamEvent::Output(data) => buffer.push(&data),
                    TerminalStreamEvent::Exited { .. } => "exited".clone_into(&mut buffer.status),
                    TerminalStreamEvent::Closed => "closed".clone_into(&mut buffer.status),
                    TerminalStreamEvent::Error(message) => {
                        "error".clone_into(&mut buffer.status);
                        buffer.push(&format!("\n{message}\n"));
                    }
                    TerminalStreamEvent::Cleared => buffer.clear(),
                    TerminalStreamEvent::Activity { label, .. } => buffer.label = label,
                    TerminalStreamEvent::Snapshot(_) | TerminalStreamEvent::Unknown(_) => {}
                }
            }
        }
        self.terminal_changed();
    }

    /// Records that a terminal session could not start, so the drawer says so instead of waiting.
    pub fn fail_terminal(&mut self, thread_id: &str, terminal_id: &str, cwd: &str, message: &str) {
        let mut buffer = TerminalBuffer::new(
            thread_id.to_owned(),
            terminal_id.to_owned(),
            cwd.to_owned(),
            String::new(),
            "error".to_owned(),
        );
        buffer.push(message);
        self.terminals
            .insert((thread_id.to_owned(), terminal_id.to_owned()), buffer);
        self.terminal_changed();
    }

    /// Records the VCS status of a checkout.
    pub fn set_vcs_status(&mut self, cwd: &str, status: VcsStatusSummary) {
        if self.vcs.get(cwd) != Some(&status) {
            self.vcs.insert(cwd.to_owned(), status);
            self.changed();
        }
    }

    /// The branches of `cwd`, once loaded.
    #[must_use]
    pub fn vcs_refs(&self, cwd: &str) -> Option<&VcsRefList> {
        self.vcs_refs.get(cwd)
    }

    /// Records the branches of `cwd`.
    pub fn set_vcs_refs(&mut self, cwd: &str, refs: VcsRefList) {
        if self.vcs_refs.get(cwd) != Some(&refs) {
            self.vcs_refs.insert(cwd.to_owned(), refs);
            self.changed();
        }
    }

    /// Records how a git command ended; the window takes it with [`Self::take_vcs_outcomes`].
    pub fn push_vcs_outcome(&mut self, outcome: VcsOutcome) {
        self.vcs_outcomes.push(outcome);
        self.changed();
    }

    /// The git commands that ended since the last call.
    pub fn take_vcs_outcomes(&mut self) -> Vec<VcsOutcome> {
        std::mem::take(&mut self.vcs_outcomes)
    }

    /// The MCP servers `mcpGateway.servers` reported, once loaded.
    #[must_use]
    pub fn mcp_gateway(&self) -> Option<&McpGateway> {
        self.mcp_gateway.as_ref()
    }

    /// Records the MCP gateway's servers.
    pub fn set_mcp_gateway(&mut self, gateway: McpGateway) {
        if self.mcp_gateway.as_ref() != Some(&gateway) {
            self.mcp_gateway = Some(gateway);
            self.changed();
        }
    }

    /// Replaces the config's keybindings with what a keybinding edit answered.
    pub fn set_keybindings(&mut self, snapshot: KeybindingsSnapshot) {
        if let Some(config) = &mut self.config {
            config.keybindings = snapshot.keybindings;
            config.issues = snapshot.issues;
            self.changed();
        }
    }

    /// The server the window is connected to, once reached.
    #[must_use]
    pub fn server_link(&self) -> Option<&ServerLink> {
        self.server_link.as_ref()
    }

    /// Records the server the window reached.
    pub fn set_server_link(&mut self, link: ServerLink) {
        if self.server_link.as_ref() != Some(&link) {
            self.server_link = Some(link);
            self.changed();
        }
    }

    /// Whether this computer's own server answers, while the window is paired elsewhere.
    #[must_use]
    pub fn local_server_live(&self) -> bool {
        self.local_server_live
    }

    /// Records whether this computer's own server answers.
    pub fn set_local_server_live(&mut self, live: bool) {
        if self.local_server_live != live {
            self.local_server_live = live;
            self.changed();
        }
    }

    /// Records why pairing with another server failed before the window left this one.
    pub fn fail_pairing(&mut self, reason: impl Into<String>) {
        self.pairing_failure = Some(reason.into());
        self.changed();
    }

    /// Why the last pairing failed, once.
    pub fn take_pairing_failure(&mut self) -> Option<String> {
        self.pairing_failure.take()
    }

    /// The paired session this app reconnects to on launch, when one is saved.
    #[must_use]
    pub fn saved_session(&self) -> Option<&SavedPairing> {
        self.saved_session.as_ref()
    }

    /// Records the saved paired session (`None` once it is forgotten).
    pub fn set_saved_session(&mut self, saved: Option<SavedPairing>) {
        if self.saved_session != saved {
            self.saved_session = saved;
            self.changed();
        }
    }

    /// The server a TypeScript T3 Code runs on the live `~/.t3`, when one answers.
    #[must_use]
    pub fn live_t3_server(&self) -> Option<&LiveT3Server> {
        self.live_t3_server.as_ref()
    }

    /// Records the live `~/.t3` server.
    pub fn set_live_t3_server(&mut self, live: Option<LiveT3Server>) {
        if self.live_t3_server != live {
            self.live_t3_server = live;
            self.changed();
        }
    }

    /// Forgets everything the previous server sent, before the window joins another one; the
    /// revisions keep counting so every reader re-derives. What this machine has (a saved
    /// session, the live `~/.t3` server) stays.
    pub fn reset_for_new_server(&mut self) {
        let (revision, view_revision, next_notice, notice, saved_session, live_t3_server) = (
            self.revision,
            self.view_revision,
            self.next_notice,
            self.notice.take(),
            self.saved_session.take(),
            self.live_t3_server.take(),
        );
        *self = Self {
            notice,
            next_notice,
            saved_session,
            live_t3_server,
            revision,
            view_revision,
            ..Self::default()
        };
        self.changed();
    }
}

/// A shared, observable [`ClientStore`]: writers update it, readers watch its revision.
#[derive(Clone)]
pub struct StoreHandle {
    inner: Arc<Mutex<ClientStore>>,
    revision: Arc<watch::Sender<u64>>,
}

impl Default for StoreHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl StoreHandle {
    /// A handle over an empty store.
    #[must_use]
    pub fn new() -> Self {
        let (revision, _) = watch::channel(0);
        Self {
            inner: Arc::new(Mutex::new(ClientStore::new())),
            revision: Arc::new(revision),
        }
    }

    /// Mutates the store; watchers wake only when the revision moved.
    pub fn update<R>(&self, mutate: impl FnOnce(&mut ClientStore) -> R) -> R {
        let (result, revision) = {
            let mut store = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let result = mutate(&mut store);
            (result, store.revision())
        };
        self.revision.send_if_modified(|current| {
            let moved = *current != revision;
            *current = revision;
            moved
        });
        result
    }

    /// Reads the store.
    pub fn read<R>(&self, read: impl FnOnce(&ClientStore) -> R) -> R {
        let store = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        read(&store)
    }

    /// The current revision.
    #[must_use]
    pub fn revision(&self) -> u64 {
        *self.revision.borrow()
    }

    /// Watches the revision.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.revision.subscribe()
    }
}

#[cfg(test)]
pub(crate) mod tests;
