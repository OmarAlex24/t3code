//! `ClientStore`: the client's copy of server state, fed by shell stream items, thread projections,
//! terminal events and VCS status. Every visible change bumps a revision, and [`StoreHandle`]
//! publishes it so a UI re-renders only when something it shows changed.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use t3_contracts::orchestration_v2::{
    OrchestrationProjectShell, OrchestrationV2ShellSnapshot, OrchestrationV2ThreadProjection,
    OrchestrationV2ThreadShell,
};
use t3_contracts::server::ServerConfig;
use tokio::sync::watch;

use crate::ansi::{StyledLine, TerminalScreen};
use crate::local_server::LiveT3Server;
use crate::paired_session::SavedPairing;
use crate::wire::{
    ArchivedShellSnapshot, KeybindingsSnapshot, McpGateway, ServerSettings, ShellLocation,
    ShellStreamItem, TerminalSnapshot, TerminalStreamEvent, VcsRefList, VcsStatusSummary,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeTone {
    /// Something went through.
    Info,
    /// Something failed.
    Error,
}

/// A transient message about a user action (a refused command, a saved form).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Increases with every notice, so a UI can dismiss exactly the one it shows.
    pub id: u64,
    /// The tone.
    pub tone: NoticeTone,
    /// The message.
    pub text: String,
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
    settings_save: SettingsSave,
    notice: Option<Notice>,
    next_notice: u64,
    failed_responses: Vec<String>,
    failed_thread_creates: Vec<String>,
    projection_revisions: HashMap<String, u64>,
    snapshots: u64,
    thread_sequences: HashMap<String, u64>,
    sequence: u64,
    synchronized: bool,
    projections: HashMap<String, OrchestrationV2ThreadProjection>,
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

    /// The notice a UI shows, if any.
    #[must_use]
    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// Shows a notice, replacing the one before it.
    pub fn push_notice(&mut self, tone: NoticeTone, text: impl Into<String>) {
        self.next_notice += 1;
        self.notice = Some(Notice {
            id: self.next_notice,
            tone,
            text: text.into(),
        });
        self.changed();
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

    /// Records the server config.
    pub fn set_config(&mut self, config: ServerConfig) {
        self.config = Some(config);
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

    /// Records a thread's projection.
    pub fn set_projection(&mut self, projection: OrchestrationV2ThreadProjection) {
        let thread_id = projection.thread.id.to_string();
        if self.projections.get(&thread_id) != Some(&projection) {
            *self
                .projection_revisions
                .entry(thread_id.clone())
                .or_default() += 1;
            self.projections.insert(thread_id, projection);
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
mod tests;
