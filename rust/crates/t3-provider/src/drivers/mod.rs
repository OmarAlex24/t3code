//! Real provider drivers and what they share: the approval broker that bridges a provider's
//! permission request to the user's reply, and the newline-delimited JSON subprocess the
//! Claude, Pi and Codex CLIs speak.

pub mod acp_driver;
pub mod claude_driver;
pub mod codex_driver;
pub mod cursor_driver;
pub mod grok_driver;
pub mod muse_driver;
pub mod opencode_driver;
pub mod pi_driver;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};

use crate::traits::{ProviderError, ProviderRuntimeEvent};

/// The user's answer to a provider approval request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecision {
    /// Allow this one action.
    Accept,
    /// Allow this action for the rest of the session.
    AcceptForSession,
    /// Refuse the action; the turn continues.
    Decline,
    /// Refuse and stop the turn (also sent when the turn is interrupted).
    Cancel,
}

/// Pending approval requests of every running turn, keyed by request id. Drivers register a
/// request and await its receiver; the server resolves it when the user answers.
#[derive(Debug, Clone, Default)]
pub struct ApprovalBroker {
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>>,
}

impl ApprovalBroker {
    /// An empty broker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `request_id` and returns the receiver its decision arrives on. A second
    /// registration of the same id replaces the first, whose receiver then reports closed.
    pub fn register(&self, request_id: &str) -> oneshot::Receiver<ApprovalDecision> {
        let (sender, receiver) = oneshot::channel();
        self.lock().insert(request_id.to_owned(), sender);
        receiver
    }

    /// Delivers `decision` to the request; `false` when no such request is pending.
    pub fn resolve(&self, request_id: &str, decision: ApprovalDecision) -> bool {
        self.lock()
            .remove(request_id)
            .is_some_and(|sender| sender.send(decision).is_ok())
    }

    /// Forgets a request without answering it (its receiver reports closed).
    pub fn forget(&self, request_id: &str) {
        self.lock().remove(request_id);
    }

    /// The ids of every pending request, sorted.
    #[must_use]
    pub fn pending_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.lock().keys().cloned().collect();
        ids.sort();
        ids
    }

    fn lock(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<String, oneshot::Sender<ApprovalDecision>>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Sends one runtime event, mapping a dropped receiver to a transport failure.
pub fn emit(
    events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
    event: ProviderRuntimeEvent,
) -> Result<(), ProviderError> {
    events
        .send(event)
        .map_err(|_| ProviderError::Transport("the turn event receiver is gone".to_owned()))
}

/// One line the subprocess wrote to stdout.
#[derive(Debug, Clone, PartialEq)]
pub enum NdjsonLine {
    /// A line that parsed as JSON.
    Json(Value),
    /// A non-empty line that is not JSON (read lossily, so invalid UTF-8 never ends the stream).
    Text(String),
}

/// A subprocess speaking newline-delimited JSON over stdio, leading its own process group.
/// Stdout lines arrive on the receiver `spawn` returns; the receiver ends at stdout EOF.
/// Dropping the value kills the whole process group.
pub struct NdjsonProcess {
    child: Option<Child>,
    pid: Option<u32>,
    stdin: Option<ChildStdin>,
    reader: Option<tokio::task::JoinHandle<()>>,
    stderr: Option<tokio::task::JoinHandle<()>>,
    stderr_tail: Arc<Mutex<Vec<String>>>,
}

/// How many stderr lines [`NdjsonProcess::stderr_tail`] keeps.
const STDERR_TAIL_LINES: usize = 20;

impl NdjsonProcess {
    /// Spawns `program` with piped stdio in its own process group.
    pub fn spawn(
        program: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &[(String, String)],
    ) -> Result<(Self, mpsc::UnboundedReceiver<NdjsonLine>), ProviderError> {
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .process_group(0);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        for (key, value) in env {
            command.env(key, value);
        }
        let mut child = command
            .spawn()
            .map_err(|error| ProviderError::Transport(format!("spawn {program}: {error}")))?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ProviderError::Transport(format!("{program} has no stdout")))?;
        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        let stderr = child.stderr.take().map(|stderr| {
            let tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut stderr = BufReader::new(stderr);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match stderr.read_until(b'\n', &mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let line = String::from_utf8_lossy(&buf).trim_end().to_owned();
                            if line.is_empty() {
                                continue;
                            }
                            let mut tail = tail
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            if tail.len() == STDERR_TAIL_LINES {
                                tail.remove(0);
                            }
                            tail.push(line);
                        }
                    }
                }
            })
        });
        let (lines_tx, lines_rx) = mpsc::unbounded_channel();
        let reader = tokio::spawn(async move {
            let mut stdout = BufReader::new(stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match stdout.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let text = String::from_utf8_lossy(&buf);
                        let text = text.trim();
                        if text.is_empty() {
                            continue;
                        }
                        let line = serde_json::from_str::<Value>(text)
                            .map_or_else(|_| NdjsonLine::Text(text.to_owned()), NdjsonLine::Json);
                        if lines_tx.send(line).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Ok((
            Self {
                child: Some(child),
                pid,
                stdin,
                reader: Some(reader),
                stderr,
                stderr_tail,
            },
            lines_rx,
        ))
    }

    /// Writes `message` as one JSON line to the child's stdin.
    pub async fn send(&mut self, message: &Value) -> Result<(), ProviderError> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| ProviderError::Transport("stdin is closed".to_owned()))?;
        let mut line = serde_json::to_vec(message)
            .map_err(|error| ProviderError::Transport(error.to_string()))?;
        line.push(b'\n');
        stdin
            .write_all(&line)
            .await
            .map_err(|error| ProviderError::Transport(format!("write: {error}")))?;
        stdin
            .flush()
            .await
            .map_err(|error| ProviderError::Transport(format!("flush: {error}")))
    }

    /// Closes the child's stdin (end of input).
    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// The child's pid while it runs.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// The last stderr lines, oldest first, for failure messages.
    #[must_use]
    pub fn stderr_tail(&self) -> Vec<String> {
        self.stderr_tail
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Sends `signal` to the child's whole process group.
    pub fn signal_group(&self, signal: nix::sys::signal::Signal) {
        if let Some(pid) = self.pid.and_then(|pid| i32::try_from(pid).ok()) {
            let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pid), signal);
        }
    }

    /// Waits up to `grace` for the child to exit after closing stdin, then kills its process
    /// group, and reaps it.
    pub async fn shutdown(&mut self, grace: std::time::Duration) {
        self.close_stdin();
        if let Some(mut child) = self.child.take()
            && tokio::time::timeout(grace, child.wait()).await.is_err()
        {
            self.signal_group(nix::sys::signal::Signal::SIGKILL);
            let _ = child.wait().await;
        }
        self.pid = None;
        if let Some(reader) = self.reader.take() {
            reader.abort();
        }
        if let Some(stderr) = self.stderr.take() {
            stderr.abort();
        }
    }

    /// Waits for the child to exit and returns its exit code (`None` when killed by a signal).
    pub async fn wait(&mut self) -> Option<i32> {
        let child = self.child.as_mut()?;
        let status = child.wait().await.ok()?;
        self.pid = None;
        status.code()
    }
}

impl Drop for NdjsonProcess {
    fn drop(&mut self) {
        if let Some(reader) = self.reader.take() {
            reader.abort();
        }
        if let Some(stderr) = self.stderr.take() {
            stderr.abort();
        }
        self.signal_group(nix::sys::signal::Signal::SIGKILL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_broker_delivers_a_decision_once() {
        let broker = ApprovalBroker::new();
        let mut receiver = broker.register("req-1");
        assert_eq!(broker.pending_ids(), vec!["req-1".to_owned()]);
        assert!(broker.resolve("req-1", ApprovalDecision::Accept));
        assert!(!broker.resolve("req-1", ApprovalDecision::Decline));
        assert_eq!(receiver.try_recv().unwrap(), ApprovalDecision::Accept);
        assert!(broker.pending_ids().is_empty());
    }

    #[tokio::test]
    async fn an_ndjson_child_streams_json_and_lossy_text_lines() {
        let script = r#"printf '{"a":1}\nnot json \377\n\n{"b":2}\n'"#;
        let (mut process, mut lines) =
            NdjsonProcess::spawn("sh", &["-c".to_owned(), script.to_owned()], None, &[]).unwrap();
        let mut seen = Vec::new();
        while let Some(line) = lines.recv().await {
            seen.push(line);
        }
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0], NdjsonLine::Json(serde_json::json!({"a": 1})));
        assert!(matches!(&seen[1], NdjsonLine::Text(text) if text.starts_with("not json")));
        assert_eq!(seen[2], NdjsonLine::Json(serde_json::json!({"b": 2})));
        assert_eq!(process.wait().await, Some(0));
    }
}
