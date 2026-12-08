//! `apps/server/src/terminal/Manager.ts`: PTY session lifecycle (lane F3-02).

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::broadcast;

use crate::protocol::{
    DEFAULT_MAX_TERMINAL_BUFFER_BYTES, HISTORY_BYTE_LIMIT, HISTORY_LINE_LIMIT, ProtocolError,
    RetainedHistory, TerminalAttachInput, TerminalClearInput, TerminalCloseInput, TerminalEvent,
    TerminalOpenInput, TerminalResizeInput, TerminalSessionSnapshot, TerminalSessionStatus,
    TerminalWriteInput, binary_write_bytes, retain_terminal_snapshot_history,
    retained_terminal_history,
};

pub use crate::protocol::EventTarget;

/// Events one session buffers for a slow reader before the reader is told it lagged.
pub const EVENT_BUFFER: usize = 1_024;
/// The grid `open` uses when the client names none.
pub const DEFAULT_OPEN_COLS: i64 = 120;
/// The grid `open` uses when the client names none.
pub const DEFAULT_OPEN_ROWS: i64 = 30;
/// How long a closing session's process group gets before it is killed outright.
pub const KILL_GRACE: Duration = Duration::from_secs(2);

/// Failures of the terminal session manager.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ManagerError {
    /// The terminal folder does not exist.
    #[error("terminal folder does not exist: {cwd}")]
    CwdNotFound {
        /// The folder the client asked for.
        cwd: String,
    },
    /// The terminal folder is a file.
    #[error("terminal cwd is not a directory: {cwd}")]
    CwdNotDirectory {
        /// The folder the client asked for.
        cwd: String,
    },
    /// No session is open for that thread and terminal id.
    #[error("unknown terminal thread: {thread_id}, terminal: {terminal_id}")]
    SessionLookup {
        /// The thread the client asked for.
        thread_id: String,
        /// The terminal id the client asked for.
        terminal_id: String,
    },
    /// The session exists but its shell is not running.
    #[error("terminal is not running for thread: {thread_id}, terminal: {terminal_id}")]
    NotRunning {
        /// The thread of the session.
        thread_id: String,
        /// The terminal id of the session.
        terminal_id: String,
    },
    /// The process that owns the terminal changed under the caller.
    #[error("the terminal process changed")]
    ProcessChanged,
    /// The PTY refused the write.
    #[error(
        "failed to write to terminal thread: {thread_id}, terminal: {terminal_id}, PID: {terminal_pid}"
    )]
    Write {
        /// The thread of the session.
        thread_id: String,
        /// The terminal id of the session.
        terminal_id: String,
        /// The shell pid.
        terminal_pid: i64,
        /// Why the write failed.
        cause: String,
    },
    /// The PTY refused the resize.
    #[error(
        "failed to resize terminal thread: {thread_id}, terminal: {terminal_id}, PID: {terminal_pid} to {cols}x{rows}"
    )]
    Resize {
        /// The thread of the session.
        thread_id: String,
        /// The terminal id of the session.
        terminal_id: String,
        /// The shell pid.
        terminal_pid: i64,
        /// The requested columns.
        cols: i64,
        /// The requested rows.
        rows: i64,
        /// Why the resize failed.
        cause: String,
    },
    /// The shell could not be spawned.
    #[error("failed to start the terminal shell: {cause}")]
    Spawn {
        /// Why the spawn failed.
        cause: String,
    },
    /// A payload the manager was handed did not fit its contract.
    #[error("{0}")]
    Protocol(#[from] ProtocolError),
}

/// The retained output of one session, bounded by bytes and by lines.
#[derive(Debug, Default)]
pub struct BoundedHistory {
    text: String,
}

impl BoundedHistory {
    /// An empty history.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The retained text.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.text
    }

    /// Whether nothing is retained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Drops everything retained.
    pub fn clear(&mut self) {
        self.text.clear();
    }

    /// Appends PTY output and drops what the limits no longer keep.
    pub fn push(&mut self, text: &str) {
        self.text.push_str(text);
        if self.text.len() > HISTORY_BYTE_LIMIT {
            self.text = retained_terminal_history(&self.text, HISTORY_BYTE_LIMIT);
        }
        let lines = self.text.matches('\n').count();
        if lines <= HISTORY_LINE_LIMIT {
            return;
        }
        let mut wanted = lines - HISTORY_LINE_LIMIT;
        let mut cut = 0usize;
        for (index, character) in self.text.char_indices() {
            if character != '\n' {
                continue;
            }
            wanted -= 1;
            cut = index + 1;
            if wanted == 0 {
                break;
            }
        }
        self.text.drain(..cut);
    }
}

/// `terminalLabel`: the number of a `term-1` style id, or the id itself.
#[must_use]
pub fn terminal_label(terminal_id: &str) -> String {
    let lower = terminal_id.to_ascii_lowercase();
    let suffix = lower
        .strip_prefix("terminal-")
        .or_else(|| lower.strip_prefix("term-"));
    let Some(suffix) = suffix else {
        return terminal_id.to_owned();
    };
    let digits: String = suffix.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return terminal_id.to_owned();
    }
    let tail = &suffix[digits.len()..];
    let labelled = tail.is_empty() || is_uuid_suffix(tail);
    if labelled {
        format!("Terminal {digits}")
    } else {
        terminal_id.to_owned()
    }
}

/// Whether a label's id keeps a `-uuid` suffix after its digits.
fn is_uuid_suffix(tail: &str) -> bool {
    if !tail.starts_with('-') || tail.len() != 37 {
        return false;
    }
    let mut seen = 0;
    for character in tail[1..].chars() {
        if character == '-' {
            seen += 1;
            continue;
        }
        if !character.is_ascii_hexdigit() {
            return false;
        }
    }
    seen == 4
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessState {
    /// Nothing has been spawned yet.
    Idle,
    /// The shell runs.
    Running,
    /// The shell exited or never started.
    Stopped,
}

struct SessionData {
    thread_id: String,
    terminal_id: String,
    cwd: String,
    worktree_path: Option<String>,
    launch_env: BTreeMap<String, String>,
    status: TerminalSessionStatus,
    pid: Option<i64>,
    cols: i64,
    rows: i64,
    history: BoundedHistory,
    event_sequence: u64,
    updated_at: String,
    startup_error: Option<String>,
    exit_code: Option<i64>,
    exit_signal: Option<i64>,
    process: ProcessState,
    writer: Option<Box<dyn Write + Send>>,
    master: Option<Arc<Mutex<Box<dyn MasterPty>>>>,
    reader: Option<std::thread::JoinHandle<()>>,
    waiter: Option<std::thread::JoinHandle<()>>,
}

impl SessionData {
    fn snapshot(&self, supports_sequence_state: bool) -> TerminalSessionSnapshot {
        // A client that cannot replay a cut prefix is told the whole history instead.
        let history = if supports_sequence_state {
            retain_terminal_snapshot_history(
                self.history.value(),
                DEFAULT_MAX_TERMINAL_BUFFER_BYTES,
            )
        } else {
            RetainedHistory {
                history: self.history.value().to_owned(),
                history_sequence_state: None,
            }
        };
        TerminalSessionSnapshot {
            thread_id: self.thread_id.clone(),
            terminal_id: self.terminal_id.clone(),
            cwd: self.cwd.clone(),
            worktree_path: self.worktree_path.clone(),
            status: self.status,
            pid: self.pid,
            supports_conditional_writes: Some(true),
            history: history.history,
            history_sequence_state: history.history_sequence_state,
            exit_code: self.exit_code,
            exit_signal: self.exit_signal,
            label: terminal_label(&self.terminal_id),
            updated_at: self.updated_at.clone(),
            sequence: Some(self.event_sequence),
            cols: Some(self.cols),
            rows: Some(self.rows),
            error: self.startup_error.clone(),
        }
    }

    /// The identity of the next event this session publishes, stamping the time.
    fn advance(&mut self) -> EventTarget {
        self.updated_at = now_iso();
        self.event_sequence += 1;
        EventTarget {
            thread_id: self.thread_id.clone(),
            terminal_id: self.terminal_id.clone(),
            sequence: Some(self.event_sequence),
        }
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Session")
            .field("status", &self.state().status)
            .finish_non_exhaustive()
    }
}

/// One open terminal session: its state plus the channel its events fan out on.
pub struct Session {
    data: Mutex<SessionData>,
    events: broadcast::Sender<TerminalEvent>,
    reader_done: Arc<(Mutex<bool>, Condvar)>,
}

impl Session {
    /// The session state, poisoned locks answered with the inner data.
    fn state(&self) -> MutexGuard<'_, SessionData> {
        self.data.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The retained history so far.
    #[must_use]
    pub fn history(&self) -> String {
        self.state().history.value().to_owned()
    }

    /// The shell pid, `None` while the session has no process, including once it was reaped.
    #[must_use]
    pub fn pid(&self) -> Option<i64> {
        self.state().pid
    }

    /// The grid the session runs at.
    #[must_use]
    pub fn grid(&self) -> (i64, i64) {
        let state = self.state();
        (state.cols, state.rows)
    }

    /// The environment the session was last launched with.
    #[must_use]
    pub fn launch_env(&self) -> BTreeMap<String, String> {
        self.state().launch_env.clone()
    }

    /// A receiver of this session's events, registered before its next event is published.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<TerminalEvent> {
        self.events.subscribe()
    }

    /// The snapshot a client sees, optionally with the parser state of a cut prefix.
    #[must_use]
    pub fn snapshot(&self, supports_sequence_state: bool) -> TerminalSessionSnapshot {
        self.state().snapshot(supports_sequence_state)
    }

    /// The snapshot a client sees, with `history` cut to `max_history_bytes` the way
    /// `attachOutputStream`'s retention does.
    #[must_use]
    pub fn snapshot_with_limit(
        &self,
        supports_sequence_state: bool,
        max_history_bytes: Option<u64>,
    ) -> TerminalSessionSnapshot {
        let mut snapshot = self.snapshot(supports_sequence_state);
        let Some(limit) = max_history_bytes.and_then(|bytes| usize::try_from(bytes).ok()) else {
            return snapshot;
        };
        let retained = retain_terminal_snapshot_history(&snapshot.history, limit);
        snapshot.history = retained.history;
        // A client that cannot replay a cut prefix is never told about the cut.
        snapshot.history_sequence_state = supports_sequence_state
            .then_some(retained.history_sequence_state)
            .flatten();
        snapshot
    }

    fn publish(&self, event: TerminalEvent) {
        let _ = self.events.send(event);
    }

    /// Records PTY output and publishes it.
    fn append_output(&self, text: &str) {
        let mut state = self.state();
        state.history.push(text);
        let target = state.advance();
        drop(state);
        self.publish(TerminalEvent::Output {
            target,
            data: text.to_owned(),
        });
    }

    fn resize(&self, cols: i64, rows: i64) -> Result<(), ManagerError> {
        let mut state = self.state();
        if state.process != ProcessState::Running || (state.cols == cols && state.rows == rows) {
            return Ok(());
        }
        let Some(master) = state.master.clone() else {
            return Ok(());
        };
        let pid = state.pid.unwrap_or_default();
        let resized = {
            let master = master.lock().unwrap_or_else(PoisonError::into_inner);
            master.resize(PtySize {
                rows: u16::try_from(rows).unwrap_or(24),
                cols: u16::try_from(cols).unwrap_or(80),
                pixel_width: 0,
                pixel_height: 0,
            })
        };
        if let Err(error) = resized {
            return Err(ManagerError::Resize {
                thread_id: state.thread_id.clone(),
                terminal_id: state.terminal_id.clone(),
                terminal_pid: pid,
                cols,
                rows,
                cause: error.to_string(),
            });
        }
        state.cols = cols;
        state.rows = rows;
        let target = state.advance();
        let label = terminal_label(&state.terminal_id);
        drop(state);
        self.publish(TerminalEvent::Activity {
            target,
            has_running_subprocess: false,
            label,
            cols: Some(cols),
            rows: Some(rows),
        });
        Ok(())
    }

    fn write(&self, input: &TerminalWriteInput) -> Result<(), ManagerError> {
        let mut state = self.state();
        if let Some(expected) = input.expected_pid
            && (state.pid != Some(expected) || state.status != TerminalSessionStatus::Running)
        {
            return Err(ManagerError::ProcessChanged);
        }
        if state.status == TerminalSessionStatus::Exited {
            return Ok(());
        }
        if state.status != TerminalSessionStatus::Running || state.writer.is_none() {
            return Err(ManagerError::NotRunning {
                thread_id: state.thread_id.clone(),
                terminal_id: state.terminal_id.clone(),
            });
        }
        let bytes = if input.binary == Some(true) {
            binary_write_bytes(&input.data)?
        } else {
            input.data.as_bytes().to_vec()
        };
        let pid = state.pid.unwrap_or_default();
        let thread_id = state.thread_id.clone();
        let terminal_id = state.terminal_id.clone();
        let Some(writer) = state.writer.as_mut() else {
            return Err(ManagerError::NotRunning {
                thread_id,
                terminal_id,
            });
        };
        writer
            .write_all(&bytes)
            .map_err(|error| ManagerError::Write {
                thread_id,
                terminal_id,
                terminal_pid: pid,
                cause: error.to_string(),
            })?;
        state.updated_at = now_iso();
        Ok(())
    }

    fn clear(&self) {
        let mut state = self.state();
        state.history.clear();
        let target = state.advance();
        drop(state);
        self.publish(TerminalEvent::Cleared {
            target,
            pending_control_sequence: None,
        });
    }

    /// Ends the shell's process group and joins its threads, keeping the session in place.
    fn stop_process(&self) {
        let (pid, handles) = {
            let mut state = self.state();
            let handles = (state.reader.take(), state.waiter.take());
            (state.pid, handles)
        };
        if let Some(pid) = pid {
            kill_process_group(pid, nix::sys::signal::Signal::SIGHUP);
            let deadline = Instant::now() + KILL_GRACE;
            while Instant::now() < deadline && process_alive(pid) {
                std::thread::sleep(Duration::from_millis(20));
            }
            if process_alive(pid) {
                kill_process_group(pid, nix::sys::signal::Signal::SIGKILL);
            }
        }
        {
            let mut state = self.state();
            state.writer = None;
            state.master = None;
        }
        // The reader is not joined: it ends at the PTY's EOF, which a daemon that left the shell's
        // session can postpone indefinitely.
        drop(handles.0);
        if let Some(handle) = handles.1 {
            let _ = handle.join();
        }
        let mut state = self.state();
        state.process = ProcessState::Stopped;
        state.pid = None;
        if state.status == TerminalSessionStatus::Running {
            state.status = TerminalSessionStatus::Exited;
        }
    }

    /// Records a new launch context, clearing what the old process printed.
    fn set_launch_context(
        &self,
        cwd: &str,
        worktree_path: Option<String>,
        env: &BTreeMap<String, String>,
    ) {
        let mut state = self.state();
        cwd.clone_into(&mut state.cwd);
        state.worktree_path = worktree_path;
        state.launch_env = env.clone();
        state.history.clear();
    }

    /// Whether a shell of this session runs.
    fn is_running(&self) -> bool {
        let state = self.state();
        state.status == TerminalSessionStatus::Running && state.pid.is_some()
    }

    /// Ends the shell's process group, joins its threads and publishes the close.
    fn close(&self) {
        self.stop_process();
        let target = {
            let mut state = self.state();
            state.advance()
        };
        self.publish(TerminalEvent::Closed { target });
    }
}

/// What a session is launched with.
#[derive(Debug, Clone)]
struct LaunchInput {
    shell: String,
    cwd: String,
    cols: i64,
    rows: i64,
    env: BTreeMap<String, String>,
}

/// A session's state before it has spawned anything.
fn new_session(
    thread_id: &str,
    terminal_id: &str,
    cwd: &str,
    worktree_path: Option<&str>,
    cols: i64,
    rows: i64,
) -> Session {
    let (events, _receiver) = broadcast::channel(EVENT_BUFFER);
    Session {
        data: Mutex::new(SessionData {
            thread_id: thread_id.to_owned(),
            terminal_id: terminal_id.to_owned(),
            cwd: cwd.to_owned(),
            worktree_path: worktree_path.map(str::to_owned),
            launch_env: BTreeMap::new(),
            status: TerminalSessionStatus::Starting,
            pid: None,
            cols,
            rows,
            history: BoundedHistory::new(),
            event_sequence: 0,
            updated_at: now_iso(),
            startup_error: None,
            exit_code: None,
            exit_signal: None,
            process: ProcessState::Idle,
            writer: None,
            master: None,
            reader: None,
            waiter: None,
        }),
        events,
        reader_done: Arc::new((Mutex::new(false), Condvar::new())),
    }
}

/// Spawns the session's shell, replacing any process it holds, and publishes `started`.
fn start_session(session: &Arc<Session>, input: &LaunchInput) -> Result<(), ManagerError> {
    // A restart of an exited session must wait for the new reader, so the flag starts over. This
    // happens before the state lock: a reader takes that lock while it raises the flag.
    {
        let (flag, _) = &*session.reader_done;
        let mut flag = flag.lock().unwrap_or_else(PoisonError::into_inner);
        *flag = false;
    }
    let mut state = session.state();
    if state.process == ProcessState::Running {
        return Ok(());
    }
    let pty = native_pty_system()
        .openpty(PtySize {
            rows: u16::try_from(input.rows.max(1)).unwrap_or(24),
            cols: u16::try_from(input.cols.max(1)).unwrap_or(80),
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(spawn_failure)?;
    let mut builder = CommandBuilder::new(input.shell.clone());
    builder.cwd(input.cwd.clone());
    builder.env_clear();
    for (key, value) in std::env::vars() {
        builder.env(key, value);
    }
    builder.env("TERM", "xterm-256color");
    for (key, value) in &input.env {
        builder.env(key, value);
    }
    let child = pty.slave.spawn_command(builder).map_err(spawn_failure)?;
    let master = pty.master;
    let reader = master.try_clone_reader().map_err(spawn_failure)?;
    let writer = master.take_writer().map_err(spawn_failure)?;
    let pid = child.process_id().map_or(0, i64::from);

    let reader_session = Arc::clone(session);
    let reader_done = Arc::clone(&session.reader_done);
    let reader_thread = std::thread::spawn(move || {
        pump_output(reader, &reader_session, &reader_done);
    });
    let waiter_session = Arc::clone(session);
    let waiter_done = Arc::clone(&session.reader_done);
    let waiter_thread = std::thread::spawn(move || {
        let (exit_code, exit_signal) = wait_for_exit(pid);
        let _ = child;
        wait_for_reader(&waiter_done);
        let mut state = waiter_session.state();
        {
            state.exit_code = exit_code;
            state.exit_signal = exit_signal;
            // A reaped pid names a process the OS may hand to someone else, so it is dropped.
            state.pid = None;
        }
        state.status = TerminalSessionStatus::Exited;
        state.process = ProcessState::Stopped;
        let target = state.advance();
        waiter_session.publish(TerminalEvent::Exited {
            target,
            exit_code: state.exit_code,
            exit_signal: state.exit_signal,
        });
    });

    state.history.clear();
    state.exit_code = None;
    state.exit_signal = None;
    state.startup_error = None;
    state.status = TerminalSessionStatus::Running;
    state.process = ProcessState::Running;
    state.pid = Some(pid);
    state.cols = i64::from(u16::try_from(input.cols.max(1)).unwrap_or(80));
    state.rows = i64::from(u16::try_from(input.rows.max(1)).unwrap_or(24));
    state.launch_env = input.env.clone();
    state.writer = Some(writer);
    state.master = Some(Arc::new(Mutex::new(master)));
    state.reader = Some(reader_thread);
    state.waiter = Some(waiter_thread);
    let snapshot = state.snapshot(false);
    let target = state.advance();
    drop(state);
    session.publish(TerminalEvent::Started { target, snapshot });
    Ok(())
}

fn spawn_failure(error: impl std::fmt::Display) -> ManagerError {
    ManagerError::Spawn {
        cause: error.to_string(),
    }
}

/// Reads the PTY until it closes, decoding UTF-8 across read boundaries.
fn pump_output(
    mut reader: Box<dyn Read + Send>,
    session: &Arc<Session>,
    done: &Arc<(Mutex<bool>, Condvar)>,
) {
    let mut buffer = [0u8; 8_192];
    let mut pending: Vec<u8> = Vec::new();
    let mut text = String::new();
    loop {
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                pending.extend_from_slice(&buffer[..count]);
                decode_utf8(&mut pending, &mut text);
                if !text.is_empty() {
                    let chunk = std::mem::take(&mut text);
                    session.append_output(&chunk);
                }
            }
        }
    }
    decode_utf8(&mut pending, &mut text);
    if !text.is_empty() {
        session.append_output(&text);
    }
    let (flag, wakeup) = &**done;
    let mut flag = flag.lock().unwrap_or_else(PoisonError::into_inner);
    *flag = true;
    wakeup.notify_all();
}

/// Moves the whole UTF-8 prefix of `pending` into `text`, keeping an incomplete tail.
fn decode_utf8(pending: &mut Vec<u8>, text: &mut String) {
    let mut offset = 0usize;
    while offset < pending.len() {
        match std::str::from_utf8(&pending[offset..]) {
            Ok(chunk) => {
                text.push_str(chunk);
                offset = pending.len();
                break;
            }
            Err(error) => {
                let valid = error.valid_up_to();
                if valid > 0 {
                    if let Ok(chunk) = std::str::from_utf8(&pending[offset..offset + valid]) {
                        text.push_str(chunk);
                    }
                    offset += valid;
                }
                if error.error_len().is_none() {
                    break;
                }
                text.push('\u{fffd}');
                offset += 1;
            }
        }
    }
    pending.drain(..offset);
}

/// How long an exit waits for the PTY reader to drain, so output precedes the exit. A process
/// that left the shell's session can hold the PTY open indefinitely, so the wait is bounded.
const READER_DRAIN: Duration = Duration::from_millis(250);

/// Waits up to [`READER_DRAIN`] for the reader of an exited shell to finish.
fn wait_for_reader(done: &Arc<(Mutex<bool>, Condvar)>) {
    let (flag, wakeup) = &**done;
    let flag = flag.lock().unwrap_or_else(PoisonError::into_inner);
    let _drained = wakeup
        .wait_timeout_while(flag, READER_DRAIN, |finished| !*finished)
        .unwrap_or_else(PoisonError::into_inner);
}

/// Sends `signal` to the process group of `pid`, the escalation `Manager.ts` uses.
fn kill_process_group(pid: i64, signal: nix::sys::signal::Signal) {
    use nix::sys::signal::killpg;
    use nix::unistd::Pid;
    let Ok(pid) = i32::try_from(pid) else {
        return;
    };
    let _ = killpg(Pid::from_raw(pid), signal);
}

/// Waits for the shell to be reaped and reports how it ended.
fn wait_for_exit(pid: i64) -> (Option<i64>, Option<i64>) {
    use nix::sys::wait::{WaitStatus, waitpid};
    use nix::unistd::Pid;
    let Ok(raw) = i32::try_from(pid) else {
        return (None, None);
    };
    let pid = Pid::from_raw(raw);
    loop {
        match waitpid(pid, None) {
            Ok(WaitStatus::Exited(_, code)) => return (Some(i64::from(code)), None),
            Ok(WaitStatus::Signaled(_, signal, _)) => {
                return (None, signal_number(signal.as_ref()));
            }
            Ok(_) => {}
            Err(_) => return (None, None),
        }
    }
}

/// The number of the signal `Manager.ts`'s `onExit` reports by name.
fn signal_number(name: &str) -> Option<i64> {
    Some(match name.trim_start_matches("SIG") {
        "HUP" => 1,
        "INT" => 2,
        "QUIT" => 3,
        "ILL" => 4,
        "TRAP" => 5,
        "ABRT" => 6,
        "BUS" => 7,
        "FPE" => 8,
        "KILL" => 9,
        "USR1" => 10,
        "SEGV" => 11,
        "USR2" => 12,
        "PIPE" => 13,
        "ALRM" => 14,
        "TERM" => 15,
        "STKFLT" => 16,
        "CHLD" => 17,
        "CONT" => 18,
        "STOP" => 19,
        "TSTP" => 20,
        "TTIN" => 21,
        "TTOU" => 22,
        "URG" => 23,
        "XCPU" => 24,
        "XFSZ" => 25,
        "VTALRM" => 26,
        "PROF" => 27,
        "WINCH" => 28,
        "LOST" => 30,
        _ => return None,
    })
}

/// Whether `pid` still names a process, which a signal-zero `kill` answers.
fn process_alive(pid: i64) -> bool {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    kill(Pid::from_raw(pid), None).is_ok()
}

/// The PTY session manager: sessions keyed by `(threadId, terminalId)`.
#[derive(Debug, Default)]
pub struct TerminalManager {
    sessions: Mutex<HashMap<(String, String), Arc<Session>>>,
}

impl TerminalManager {
    /// An empty manager.
    #[must_use]
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
        }
    }

    fn sessions(&self) -> MutexGuard<'_, HashMap<(String, String), Arc<Session>>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lookup(&self, thread_id: &str, terminal_id: &str) -> Option<Arc<Session>> {
        self.sessions()
            .get(&(thread_id.to_owned(), terminal_id.to_owned()))
            .cloned()
    }

    /// Every open session's snapshot with `history` left empty, for `subscribeTerminalMetadata`.
    #[must_use]
    pub fn metadata_snapshots(&self) -> Vec<TerminalSessionSnapshot> {
        let sessions: Vec<Arc<Session>> = self.sessions().values().cloned().collect();
        sessions
            .iter()
            .map(|session| {
                let state = session.state();
                TerminalSessionSnapshot {
                    thread_id: state.thread_id.clone(),
                    terminal_id: state.terminal_id.clone(),
                    cwd: state.cwd.clone(),
                    worktree_path: state.worktree_path.clone(),
                    status: state.status,
                    pid: state.pid,
                    supports_conditional_writes: Some(true),
                    history: String::new(),
                    history_sequence_state: None,
                    exit_code: state.exit_code,
                    exit_signal: state.exit_signal,
                    label: terminal_label(&state.terminal_id),
                    updated_at: state.updated_at.clone(),
                    sequence: Some(state.event_sequence),
                    cols: Some(state.cols),
                    rows: Some(state.rows),
                    error: state.startup_error.clone(),
                }
            })
            .collect()
    }

    /// `terminal.open`: the snapshot of the terminal, starting the shell when needed.
    ///
    /// A running session whose `cwd`, `env` or `worktreePath` changed is stopped and started
    /// again, like `Manager.ts`'s `launchContextChanged`.
    pub fn open(&self, input: &TerminalOpenInput) -> Result<TerminalSessionSnapshot, ManagerError> {
        validate_cwd(&input.cwd)?;
        let key = (input.thread_id.clone(), input.terminal_id.clone());
        let session = if let Some(session) = self.lookup(&input.thread_id, &input.terminal_id) {
            session
        } else {
            let session = Arc::new(new_session(
                &input.thread_id,
                &input.terminal_id,
                &input.cwd,
                input.worktree_path.clone().flatten().as_deref(),
                input.cols.unwrap_or(DEFAULT_OPEN_COLS),
                input.rows.unwrap_or(DEFAULT_OPEN_ROWS),
            ));
            self.sessions().insert(key, Arc::clone(&session));
            session
        };
        let env = input.env.clone().unwrap_or_default();
        let worktree_path = match &input.worktree_path {
            Some(path) => path.clone(),
            None => session.state().worktree_path.clone(),
        };
        let changed = session.state().cwd != input.cwd
            || session.launch_env() != env
            || session.state().worktree_path != worktree_path;
        let (cols, rows) = session.grid();
        let cols = input.cols.unwrap_or(cols);
        let rows = input.rows.unwrap_or(rows);
        if changed {
            session.stop_process();
            session.set_launch_context(&input.cwd, worktree_path, &env);
        }
        if session.is_running() {
            if session.grid() != (cols, rows) {
                session.resize(cols, rows)?;
            }
        } else {
            start_session(
                &session,
                &launch(&input.cwd, Some(cols), Some(rows), input.env.as_ref()),
            )?;
        }
        Ok(session.snapshot(false))
    }

    /// `terminal.attach`: the session a stream starts from, opening it when allowed.
    pub fn attach(&self, input: &TerminalAttachInput) -> Result<Arc<Session>, ManagerError> {
        let existing = self.lookup(&input.thread_id, &input.terminal_id);
        let Some(session) = existing else {
            let Some(cwd) = input.cwd.clone() else {
                return Err(ManagerError::SessionLookup {
                    thread_id: input.thread_id.clone(),
                    terminal_id: input.terminal_id.clone(),
                });
            };
            validate_cwd(&cwd)?;
            let session = Arc::new(new_session(
                &input.thread_id,
                &input.terminal_id,
                &cwd,
                input
                    .worktree_path
                    .as_ref()
                    .and_then(Option::as_ref)
                    .map(String::as_str),
                input.cols.unwrap_or(DEFAULT_OPEN_COLS),
                input.rows.unwrap_or(DEFAULT_OPEN_ROWS),
            ));
            self.sessions().insert(
                (input.thread_id.clone(), input.terminal_id.clone()),
                Arc::clone(&session),
            );
            start_session(
                &session,
                &launch(&cwd, input.cols, input.rows, input.env.as_ref()),
            )?;
            return Ok(session);
        };
        let stopped = !session.is_running();
        if stopped
            && input.restart_if_not_running == Some(true)
            && let Some(cwd) = input.cwd.clone()
        {
            validate_cwd(&cwd)?;
            start_session(
                &session,
                &launch(&cwd, input.cols, input.rows, input.env.as_ref()),
            )?;
        }
        if session.is_running()
            && let (Some(cols), Some(rows)) = (input.cols, input.rows)
        {
            session.resize(cols, rows)?;
        }
        Ok(session)
    }

    /// `terminal.observe`: a session without ever opening one.
    pub fn observe(
        &self,
        thread_id: &str,
        terminal_id: &str,
    ) -> Result<Arc<Session>, ManagerError> {
        self.lookup(thread_id, terminal_id)
            .ok_or_else(|| ManagerError::SessionLookup {
                thread_id: thread_id.to_owned(),
                terminal_id: terminal_id.to_owned(),
            })
    }

    /// The snapshot plus a receiver of the session's events, taken atomically.
    pub fn subscribe(
        &self,
        thread_id: &str,
        terminal_id: &str,
        supports_sequence_state: bool,
    ) -> Result<(TerminalSessionSnapshot, broadcast::Receiver<TerminalEvent>), ManagerError> {
        let session = self.observe(thread_id, terminal_id)?;
        let receiver = session.events.subscribe();
        let state = session.state();
        let snapshot = state.snapshot(supports_sequence_state);
        Ok((snapshot, receiver))
    }

    /// `terminal.write`.
    pub fn write(&self, input: &TerminalWriteInput) -> Result<(), ManagerError> {
        let session = self
            .lookup(&input.thread_id, &input.terminal_id)
            .ok_or_else(|| {
                if input.expected_pid.is_some() {
                    ManagerError::ProcessChanged
                } else {
                    ManagerError::SessionLookup {
                        thread_id: input.thread_id.clone(),
                        terminal_id: input.terminal_id.clone(),
                    }
                }
            })?;
        session.write(input)
    }

    /// `terminal.resize`; an unknown or stopped terminal is a no-op, like `Manager.ts`.
    pub fn resize(&self, input: &TerminalResizeInput) -> Result<(), ManagerError> {
        let Some(session) = self.lookup(&input.thread_id, &input.terminal_id) else {
            return Ok(());
        };
        session.resize(input.cols, input.rows)
    }

    /// `terminal.clear`.
    pub fn clear(&self, input: &TerminalClearInput) -> Result<(), ManagerError> {
        let session = self.observe(&input.thread_id, &input.terminal_id)?;
        session.clear();
        Ok(())
    }

    /// `terminal.close`: one terminal, or every terminal of the thread.
    ///
    /// A session's history lives with the session, so it goes with it either way.
    pub fn close(&self, input: &TerminalCloseInput) {
        let targets: Vec<((String, String), Arc<Session>)> = {
            let sessions = self.sessions();
            sessions
                .iter()
                .filter(|((thread_id, _), _)| *thread_id == input.thread_id)
                .filter(|((_, terminal_id), _)| {
                    input
                        .terminal_id
                        .as_ref()
                        .is_none_or(|id| id == terminal_id)
                })
                .map(|(key, session)| (key.clone(), Arc::clone(session)))
                .collect()
        };
        for (key, session) in targets {
            session.close();
            self.sessions().remove(&key);
        }
    }
}

impl Drop for TerminalManager {
    fn drop(&mut self) {
        // The server must not leave a shell behind when it goes away.
        let sessions: Vec<Arc<Session>> = self
            .sessions
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .map(|(_, session)| session)
            .collect();
        for session in sessions {
            session.close();
        }
    }
}

/// `Manager.ts` refuses a terminal folder that is not a directory.
fn validate_cwd(cwd: &str) -> Result<(), ManagerError> {
    let missing = |cwd: &str| ManagerError::CwdNotFound {
        cwd: cwd.to_owned(),
    };
    match std::fs::metadata(cwd) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(ManagerError::CwdNotDirectory {
            cwd: cwd.to_owned(),
        }),
        Err(_) => Err(missing(cwd)),
    }
}

/// The launch settings an open or attach payload asks for.
fn launch(
    cwd: &str,
    cols: Option<i64>,
    rows: Option<i64>,
    env: Option<&BTreeMap<String, String>>,
) -> LaunchInput {
    LaunchInput {
        shell: std::env::var("SHELL")
            .ok()
            .filter(|shell| !shell.is_empty())
            .unwrap_or_else(|| "/bin/sh".to_owned()),
        cwd: cwd.to_owned(),
        cols: cols.unwrap_or(DEFAULT_OPEN_COLS),
        rows: rows.unwrap_or(DEFAULT_OPEN_ROWS),
        env: env.cloned().unwrap_or_default(),
    }
}

/// The current UTC time as the ISO-8601 string `DateTime.formatIso` produces.
#[must_use]
pub fn now_iso() -> String {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = elapsed.as_secs();
    let (year, month, day) = civil_from_days(i64::try_from(seconds / 86_400).unwrap_or_default());
    let time = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        time / 3_600,
        (time % 3_600) / 60,
        time % 60,
        elapsed.subsec_millis()
    )
}

/// Days since the epoch to a civil date, the arithmetic `DateTime.formatIso` rests on.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (
        year,
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_open_defaults_are_the_ones_manager_ts_uses() {
        assert_eq!(DEFAULT_OPEN_COLS, 120);
        assert_eq!(DEFAULT_OPEN_ROWS, 30);
    }

    #[test]
    fn a_label_names_the_numeric_suffix_of_an_id() {
        assert_eq!(terminal_label("term-1"), "Terminal 1");
        assert_eq!(terminal_label("terminal-42"), "Terminal 42");
        assert_eq!(
            terminal_label("term-3-9f1e0c9a-1b2c-4d5e-8f60-71a2b3c4d5e6"),
            "Terminal 3"
        );
        assert_eq!(terminal_label("shell"), "shell");
        assert_eq!(terminal_label("term-x"), "term-x");
    }

    #[test]
    fn the_civil_date_matches_a_known_timestamp() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_000), (2024, 10, 4));
        assert!(now_iso().ends_with('Z'));
    }

    #[test]
    fn incremental_utf8_never_splits_a_code_point() {
        let bytes = "a\u{4e2d}\u{1d306}b".as_bytes();
        let mut pending = Vec::new();
        let mut text = String::new();
        for byte in &bytes[..3] {
            pending.push(*byte);
            decode_utf8(&mut pending, &mut text);
        }
        assert_eq!(text, "a");
        assert_eq!(pending, &bytes[1..3], "case the tail is kept");
        for byte in &bytes[3..] {
            pending.push(*byte);
            decode_utf8(&mut pending, &mut text);
        }
        assert_eq!(text, "a\u{4e2d}\u{1d306}b");
        assert!(pending.is_empty());
        pending.push(0xff);
        decode_utf8(&mut pending, &mut text);
        assert_eq!(text, "a\u{4e2d}\u{1d306}b\u{fffd}");
    }

    #[test]
    fn bounded_history_keeps_the_tail_and_the_line_limit() {
        let mut history = BoundedHistory::new();
        history.push("first\n");
        history.push("second\n");
        assert_eq!(history.value(), "first\nsecond\n");
        history.clear();
        assert!(history.is_empty());
        for line in 0..(HISTORY_LINE_LIMIT + 50) {
            history.push(&format!("line {line}\n"));
        }
        let lines: Vec<&str> = history.value().lines().collect();
        assert_eq!(lines.len(), HISTORY_LINE_LIMIT, "case the line limit trims");
        assert_eq!(lines.first(), Some(&"line 50"));
    }

    #[test]
    fn a_cwd_that_is_not_a_folder_is_reported_as_such() {
        assert_eq!(
            validate_cwd("/definitely/not/here"),
            Err(ManagerError::CwdNotFound {
                cwd: "/definitely/not/here".to_owned()
            })
        );
        let dir = tempfile::tempdir().expect("a tempdir");
        assert_eq!(validate_cwd(&dir.path().display().to_string()), Ok(()));
        let file = dir.path().join("file");
        std::fs::write(&file, "x").expect("write");
        assert_eq!(
            validate_cwd(&file.display().to_string()),
            Err(ManagerError::CwdNotDirectory {
                cwd: file.display().to_string()
            })
        );
    }
}
