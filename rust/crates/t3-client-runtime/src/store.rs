//! `ClientStore`: the client's copy of server state, fed by shell stream items, thread projections,
//! terminal events and VCS status. Every visible change bumps a revision, and [`StoreHandle`]
//! publishes it so a UI re-renders only when something it shows changed.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use t3_contracts::orchestration_v2::{
    OrchestrationProjectShell, OrchestrationV2ThreadProjection, OrchestrationV2ThreadShell,
};
use t3_contracts::server::ServerConfig;
use tokio::sync::watch;

use crate::wire::{
    ArchivedShellSnapshot, ShellLocation, ShellStreamItem, TerminalSnapshot, TerminalStreamEvent,
    VcsStatusSummary,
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
    /// The connection is gone; the text says why.
    Offline(String),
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
}

impl TerminalBuffer {
    fn from_snapshot(snapshot: TerminalSnapshot) -> Self {
        let mut buffer = Self {
            thread_id: snapshot.thread_id,
            terminal_id: snapshot.terminal_id,
            cwd: snapshot.cwd,
            label: snapshot.label,
            status: snapshot.status,
            output: String::new(),
        };
        buffer.push(&snapshot.history);
        buffer
    }

    fn push(&mut self, data: &str) {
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
        plain_terminal_lines(&self.output)
    }
}

/// Strips ANSI escape sequences (CSI, OSC and two-byte escapes) from terminal output.
#[must_use]
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(char) = chars.next() {
        if char != '\u{1b}' {
            out.push(char);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(next) = chars.next() {
                    if next == '\u{7}' {
                        break;
                    }
                    if next == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Terminal output as display lines: a full-screen clear (`ESC[2J`, `ESC[3J`, `ESC c`) drops
/// what came before it, a bare `\r` rewinds the line, other controls drop.
#[must_use]
pub fn plain_terminal_lines(raw: &str) -> Vec<String> {
    let visible = ["\u{1b}[2J", "\u{1b}[3J", "\u{1b}c"]
        .iter()
        .filter_map(|clear| raw.rfind(clear).map(|at| at + clear.len()))
        .max()
        .map_or(raw, |start| &raw[start..]);
    let text = strip_ansi(visible);
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let visible = line.rsplit('\r').next().unwrap_or(line);
        lines.push(visible.chars().filter(|char| !char.is_control()).collect());
    }
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

/// The client's copy of one server's state.
#[derive(Debug, Default)]
pub struct ClientStore {
    config: Option<ServerConfig>,
    connection: Option<ConnectionStatus>,
    projects: Vec<OrchestrationProjectShell>,
    threads: Vec<OrchestrationV2ThreadShell>,
    archived: HashSet<String>,
    archive_stale: bool,
    thread_sequences: HashMap<String, u64>,
    sequence: u64,
    synchronized: bool,
    projections: HashMap<String, OrchestrationV2ThreadProjection>,
    terminals: HashMap<(String, String), TerminalBuffer>,
    vcs: HashMap<String, VcsStatusSummary>,
    revision: u64,
}

impl ClientStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn changed(&mut self) {
        self.revision += 1;
    }

    /// Bumps on every visible change.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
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

    /// Records the archive the server reported.
    pub fn set_archived(&mut self, archive: &ArchivedShellSnapshot) {
        let archived: HashSet<String> = archive
            .threads
            .iter()
            .map(|thread| thread.id.to_string())
            .collect();
        self.archive_stale = false;
        if archived != self.archived {
            self.archived = archived;
            self.changed();
        }
    }

    fn remove_active(&mut self, thread_id: &str) {
        self.threads
            .retain(|thread| thread.id.to_string() != thread_id);
        self.thread_sequences.remove(thread_id);
        self.projections.remove(thread_id);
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

    /// Applies one shell stream item. A delta at or below the applied sequence is a duplicate.
    pub fn apply_shell_item(&mut self, item: ShellStreamItem) -> ShellApply {
        if let ShellStreamItem::Snapshot(snapshot) = item {
            let snapshot = *snapshot;
            let sequence = snapshot.snapshot_sequence.get();
            self.sequence = sequence;
            self.projects = snapshot.projects;
            self.threads = snapshot.threads;
            self.thread_sequences = self
                .threads
                .iter()
                .map(|thread| (thread.id.to_string(), sequence))
                .collect();
            let active: HashSet<String> = self.thread_sequences.keys().cloned().collect();
            self.projections
                .retain(|thread_id, _| active.contains(thread_id));
            self.archived = snapshot
                .archived_threads
                .iter()
                .map(|thread| thread.id.to_string())
                .collect();
            self.synchronized = true;
            self.changed();
            return ShellApply::Applied;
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
                    self.archived.remove(&thread_id);
                    self.thread_sequences.insert(thread_id, sequence);
                    match self.threads.iter_mut().find(|known| known.id == thread.id) {
                        Some(known) => *known = thread,
                        None => self.threads.push(thread),
                    }
                } else {
                    self.remove_active(&thread_id);
                    if thread.archived_at.is_some() {
                        self.archived.insert(thread_id);
                    }
                }
            }
            ShellStreamItem::ThreadRemoved { thread_id, .. } => {
                let was_active = self.thread_sequences.contains_key(&thread_id);
                self.remove_active(&thread_id);
                // A removal does not say whether the thread was archived or deleted.
                if !self.archived.remove(&thread_id) && was_active {
                    self.archive_stale = true;
                }
            }
            ShellStreamItem::ProjectUpdated { project, .. } => {
                let project = *project;
                match self
                    .projects
                    .iter_mut()
                    .find(|known| known.id == project.id)
                {
                    Some(known) => *known = project,
                    None => self.projects.push(project),
                }
            }
            ShellStreamItem::ProjectRemoved { project_id, .. } => {
                self.projects
                    .retain(|project| project.id.to_string() != project_id);
            }
            ShellStreamItem::Unknown { .. } | ShellStreamItem::Snapshot(_) => {
                return ShellApply::Ignored;
            }
        }
        self.changed();
        ShellApply::Applied
    }

    /// Records a thread's projection.
    pub fn set_projection(&mut self, projection: OrchestrationV2ThreadProjection) {
        let thread_id = projection.thread.id.to_string();
        if self.projections.get(&thread_id) != Some(&projection) {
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
                    TerminalStreamEvent::Cleared => buffer.output.clear(),
                    TerminalStreamEvent::Activity { label, .. } => buffer.label = label,
                    TerminalStreamEvent::Snapshot(_) | TerminalStreamEvent::Unknown(_) => {}
                }
            }
        }
        self.changed();
    }

    /// Records that a terminal session could not start, so the drawer says so instead of waiting.
    pub fn fail_terminal(&mut self, thread_id: &str, terminal_id: &str, cwd: &str, message: &str) {
        let mut buffer = TerminalBuffer {
            thread_id: thread_id.to_owned(),
            terminal_id: terminal_id.to_owned(),
            cwd: cwd.to_owned(),
            label: String::new(),
            status: "error".to_owned(),
            output: String::new(),
        };
        buffer.push(message);
        self.terminals
            .insert((thread_id.to_owned(), terminal_id.to_owned()), buffer);
        self.changed();
    }

    /// Records the VCS status of a checkout.
    pub fn set_vcs_status(&mut self, cwd: &str, status: VcsStatusSummary) {
        if self.vcs.get(cwd) != Some(&status) {
            self.vcs.insert(cwd.to_owned(), status);
            self.changed();
        }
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
