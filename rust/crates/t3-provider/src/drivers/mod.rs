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
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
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

/// Pending approval requests of every running turn, keyed by `(thread, request)` pair. Drivers
/// register a request and await its receiver; the server resolves it when the user answers.
#[derive(Debug, Clone, Default)]
pub struct ApprovalBroker {
    pending: Arc<Mutex<PendingSenders>>,
}

/// Decision senders of every pending approval, keyed by `(thread, request)` pair.
type PendingSenders = HashMap<(String, String), oneshot::Sender<ApprovalDecision>>;

impl ApprovalBroker {
    /// An empty broker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `request_id` on `thread_id` and returns the receiver its decision arrives on.
    /// A second registration of the same thread and id replaces the first, whose receiver then
    /// reports closed.
    pub fn register(
        &self,
        thread_id: &str,
        request_id: &str,
    ) -> oneshot::Receiver<ApprovalDecision> {
        let (sender, receiver) = oneshot::channel();
        self.lock()
            .insert((thread_id.to_owned(), request_id.to_owned()), sender);
        receiver
    }

    /// Delivers `decision` to the request; `false` when no such request is pending. Only the
    /// named thread's request is touched.
    pub fn resolve(&self, thread_id: &str, request_id: &str, decision: ApprovalDecision) -> bool {
        self.lock()
            .remove(&(thread_id.to_owned(), request_id.to_owned()))
            .is_some_and(|sender| sender.send(decision).is_ok())
    }

    /// Forgets a request without answering it (its receiver reports closed).
    pub fn forget(&self, thread_id: &str, request_id: &str) {
        self.lock()
            .remove(&(thread_id.to_owned(), request_id.to_owned()));
    }

    /// The `"thread/request"` pairs of every pending request, sorted.
    #[must_use]
    pub fn pending_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .lock()
            .keys()
            .map(|(thread_id, request_id)| format!("{thread_id}/{request_id}"))
            .collect();
        ids.sort();
        ids
    }

    fn lock(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<(String, String), oneshot::Sender<ApprovalDecision>>>
    {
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

/// The first line [`NdjsonProcess::stderr_tail`] truncates stderr lines to.
const MAX_STDERR_LINE_BYTES: usize = 64 * 1024;

/// TS `MAX_PI_RECORD_CHARS`: one stdout line may never buffer more than this many bytes.
const MAX_NDJSON_LINE_BYTES: usize = 16 * 1024 * 1024;

/// The framing error an oversized stdout line ends the stream with.
const LINE_OVERFLOW: &str = "ndjson line exceeds the maximum line size";

/// Reads one `\n`-terminated line into `buf` without ever buffering more than `limit` bytes;
/// `Ok(false)` means the line exceeded the limit.
/// One chunk decision of the line readers.
enum Step {
    /// The chunk was copied into the line buffer.
    Read {
        /// Bytes to consume.
        consumed: usize,
        /// The chunk ended in a newline.
        has_newline: bool,
    },
    /// The line is longer than the cap; the chunk itself must still be consumed.
    Overflow {
        /// Bytes to consume.
        consumed: usize,
        /// Whether the consumed bytes already carried the line's newline.
        line_ended: bool,
    },
}

async fn read_capped_line<R>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<CappedLine>
where
    R: AsyncBufRead + Unpin,
{
    buf.clear();
    loop {
        // One borrow per iteration: NLL cannot see across the `await` that the slice died.
        let step = {
            let filled = reader.fill_buf().await?;
            if filled.is_empty() {
                return Ok(CappedLine::Eof(!buf.is_empty()));
            }
            let newline = filled
                .iter()
                .position(|byte| *byte == b'\n')
                .unwrap_or(filled.len());
            // Without a newline the whole chunk belongs to an unfinished line.
            let consumed = usize::from(newline < filled.len()).saturating_add(newline);
            if buf.len() + consumed > limit {
                // Keep what fits; the rest of this line is the oversized tail.
                let room = limit - buf.len();
                let end = newline.min(room);
                buf.extend_from_slice(&filled[..end]);
                Step::Overflow {
                    consumed,
                    line_ended: newline < filled.len(),
                }
            } else {
                let take = consumed.min(filled.len());
                buf.extend_from_slice(&filled[..take]);
                Step::Read {
                    consumed,
                    has_newline: newline < filled.len(),
                }
            }
        };
        let (consumed, has_newline) = match step {
            Step::Read {
                consumed,
                has_newline,
            } => (consumed, has_newline),
            // Consume the whole oversized chunk before reporting the overflow.
            Step::Overflow { consumed, .. } => {
                reader.consume(consumed);
                return Ok(CappedLine::Overflow);
            }
        };
        reader.consume(consumed);
        if has_newline {
            return Ok(CappedLine::Line);
        }
    }
}

/// One [`read_capped_line`] outcome.
enum CappedLine {
    /// One complete, newline-terminated line.
    Line,
    /// The line exceeded the cap.
    Overflow,
    /// EOF; the `bool` is whether `buf` still holds an unterminated tail.
    Eof(bool),
}

/// Reads stderr lines up to `limit` bytes, truncating longer ones, and keeps the tail.
async fn read_stderr_tail(stderr: tokio::process::ChildStderr, tail: Arc<Mutex<Vec<String>>>) {
    let mut reader = BufReader::new(stderr);
    let mut buf: Vec<u8> = Vec::new();
    read_stderr_lines(&mut reader, &mut buf, &tail).await;
}

/// Reads stderr lines into `buf`, pushing each complete or truncated line onto `tail`, and
/// returns at EOF.
async fn read_stderr_lines(
    reader: &mut BufReader<tokio::process::ChildStderr>,
    buf: &mut Vec<u8>,
    tail: &Mutex<Vec<String>>,
) {
    loop {
        // One borrow per iteration: NLL cannot see across the `await` that the slice died.
        let step = {
            let Ok(filled) = reader.fill_buf().await else {
                return;
            };
            if filled.is_empty() {
                if !buf.is_empty() {
                    push_tail(tail, String::from_utf8_lossy(buf).trim_end().to_owned());
                }
                return;
            }
            let newline = filled
                .iter()
                .position(|byte| *byte == b'\n')
                .unwrap_or(filled.len());
            // Without a newline the whole chunk belongs to an unfinished line.
            let consumed = usize::from(newline < filled.len()).saturating_add(newline);
            let room = MAX_STDERR_LINE_BYTES - buf.len();
            if consumed > room {
                // Buffer the fitting prefix of this chunk; the rest of the line is dropped. Keep
                // whatever follows the newline: it belongs to the next line.
                let take = room.min(filled.len());
                buf.extend_from_slice(&filled[..take]);
                let newline = filled.iter().position(|byte| *byte == b'\n');
                Step::Overflow {
                    consumed: newline.map_or(filled.len(), |position| position + 1),
                    // `true` when this chunk already ended the oversized line.
                    line_ended: newline.is_some(),
                }
            } else {
                let take = consumed.min(filled.len());
                buf.extend_from_slice(&filled[..take]);
                Step::Read {
                    consumed,
                    has_newline: newline < filled.len(),
                }
            }
        };
        let (consumed, has_newline) = match step {
            Step::Overflow {
                consumed,
                line_ended,
            } => {
                // The line is longer than the cap: keep the truncated prefix, drop the rest of it,
                // then keep reading later lines.
                push_tail(tail, String::from_utf8_lossy(buf).trim_end().to_owned());
                buf.clear();
                reader.consume(consumed);
                if !line_ended {
                    // The chunk ran out mid-line: skip what is left of it.
                    let _ = drain_line(reader).await;
                }
                continue;
            }
            Step::Read {
                consumed,
                has_newline,
            } => (consumed, has_newline),
        };
        reader.consume(consumed);
        if has_newline {
            let line = String::from_utf8_lossy(buf).trim_end().to_owned();
            buf.clear();
            if !line.is_empty() {
                push_tail(tail, line);
            }
        }
    }
}

/// Records one truncated stderr line in the tail, dropping the oldest when full.
fn push_tail(tail: &Mutex<Vec<String>>, line: String) {
    let mut tail = tail
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if tail.len() == STDERR_TAIL_LINES {
        tail.remove(0);
    }
    tail.push(line);
}

/// Skips one `\n`-terminated line, byte by byte, without buffering it.
async fn drain_line<R>(reader: &mut R) -> std::io::Result<bool>
where
    R: AsyncBufRead + Unpin,
{
    // Consumes until the next newline; `Ok(false)` is EOF.
    loop {
        let (consumed, newline) = {
            let filled = reader.fill_buf().await?;
            if filled.is_empty() {
                return Ok(false);
            }
            let newline = filled.iter().position(|byte| *byte == b'\n');
            // Consume only through the newline; the rest of the chunk is the next line.
            let consumed = newline.map_or(filled.len(), |position| position + 1);
            (consumed, newline.is_some())
        };
        reader.consume(consumed);
        if newline {
            return Ok(true);
        }
    }
}

/// Reads stdout lines up to `limit` bytes; a longer line sends [`NdjsonLine::Text`] describing the
/// overflow and ends the stream (the driver then fails the turn with the stderr tail).
async fn read_stdout_lines(
    stdout: tokio::process::ChildStdout,
    lines_tx: mpsc::UnboundedSender<NdjsonLine>,
    limit: usize,
) {
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    loop {
        match read_capped_line(&mut reader, &mut buf, limit).await {
            Ok(CappedLine::Line) => {
                let text = String::from_utf8_lossy(&buf);
                let text = text.trim();
                if text.is_empty() {
                    continue;
                }
                if lines_tx.send(classify_line(text.to_owned())).is_err() {
                    break;
                }
            }
            Ok(CappedLine::Overflow) => {
                // `buf` holds a full-cap prefix of the oversized line; drop it and end the
                // stream with the framing error.
                let _ = lines_tx.send(NdjsonLine::Text(format!("{LINE_OVERFLOW}: {limit} bytes")));
                break;
            }
            // An unterminated tail is data, not an overflow: flush it, then end the stream.
            Ok(CappedLine::Eof(true)) => {
                let text = String::from_utf8_lossy(&buf).trim().to_owned();
                if !text.is_empty() {
                    let _ = lines_tx.send(classify_line(text));
                }
                break;
            }
            Ok(CappedLine::Eof(false)) | Err(_) => break,
        }
    }
}

/// Parses one trimmed stdout line as JSON, falling back to lossy text.
fn classify_line(text: String) -> NdjsonLine {
    serde_json::from_str::<Value>(&text).map_or_else(|_| NdjsonLine::Text(text), NdjsonLine::Json)
}

/// A child speaking NDJSON; `spawn_with_line_limit` lets tests shrink the line cap.
fn spawn_with_line_limit(
    program: &str,
    args: &[String],
    cwd: Option<&Path>,
    env: &[(String, String)],
    limit: usize,
) -> Result<(NdjsonProcess, mpsc::UnboundedReceiver<NdjsonLine>), ProviderError> {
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
        tokio::spawn(read_stderr_tail(stderr, tail))
    });
    let (lines_tx, lines_rx) = mpsc::unbounded_channel();
    let reader = tokio::spawn(read_stdout_lines(stdout, lines_tx, limit));
    Ok((
        NdjsonProcess {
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

impl NdjsonProcess {
    /// Spawns `program` with piped stdio in its own process group.
    pub fn spawn(
        program: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &[(String, String)],
    ) -> Result<(Self, mpsc::UnboundedReceiver<NdjsonLine>), ProviderError> {
        spawn_with_line_limit(program, args, cwd, env, MAX_NDJSON_LINE_BYTES)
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

    /// Waits for the stderr tail reader to finish draining, then returns the captured tail.
    pub async fn stderr_tail_async(&mut self) -> Vec<String> {
        if let Some(reader) = self.stderr.take() {
            let _ = reader.await;
        }
        self.stderr_tail()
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
        let mut receiver = broker.register("thread-a", "req-1");
        assert_eq!(broker.pending_ids(), vec!["thread-a/req-1".to_owned()]);
        assert!(broker.resolve("thread-a", "req-1", ApprovalDecision::Accept));
        assert!(!broker.resolve("thread-a", "req-1", ApprovalDecision::Decline));
        assert_eq!(receiver.try_recv().unwrap(), ApprovalDecision::Accept);
        assert!(broker.pending_ids().is_empty());
    }

    #[test]
    fn the_same_request_id_on_two_threads_resolves_independently() {
        let broker = ApprovalBroker::new();
        let mut receiver_a = broker.register("thread-a", "1");
        let mut receiver_b = broker.register("thread-b", "1");
        assert_eq!(
            broker.pending_ids(),
            vec!["thread-a/1".to_owned(), "thread-b/1".to_owned()]
        );
        assert!(broker.resolve("thread-a", "1", ApprovalDecision::Accept));
        assert_eq!(receiver_a.try_recv().unwrap(), ApprovalDecision::Accept);
        assert!(matches!(
            receiver_b.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert_eq!(broker.pending_ids(), vec!["thread-b/1".to_owned()]);
        assert!(broker.resolve("thread-b", "1", ApprovalDecision::Decline));
        assert_eq!(receiver_b.try_recv().unwrap(), ApprovalDecision::Decline);
        assert!(broker.pending_ids().is_empty());
    }

    #[tokio::test]
    async fn an_ndjson_child_streams_json_and_lossy_text_lines() {
        let script = "printf '{\"a\":1}\\nnot json \\377\\n{\"b\":2}\\n'";
        let (mut process, mut lines) =
            NdjsonProcess::spawn("sh", &["-c".to_owned(), script.to_owned()], None, &[]).unwrap();
        let mut seen = Vec::new();
        while let Some(line) = lines.recv().await {
            seen.push(line);
        }
        assert_eq!(seen.len(), 3, "json, lossy text and json: {seen:?}");
        assert_eq!(seen[0], NdjsonLine::Json(serde_json::json!({"a": 1})));
        assert!(matches!(&seen[1], NdjsonLine::Text(text) if text.starts_with("not json")));
        assert_eq!(seen[2], NdjsonLine::Json(serde_json::json!({"b": 2})));
        process.close_stdin();
        assert_eq!(process.wait().await, Some(0), "the child exited cleanly");
    }

    #[tokio::test]
    async fn an_oversized_stdout_line_ends_the_stream_with_a_framing_error() {
        let script = "printf '{\"a\":1}\\n'; printf 'x%.0s' $(seq 1 100); printf '\\n'";
        let (mut process, mut lines) =
            spawn_with_line_limit("sh", &["-c".to_owned(), script.to_owned()], None, &[], 64)
                .unwrap();
        let mut seen = Vec::new();
        while let Some(line) = lines.recv().await {
            seen.push(line);
        }
        let overflow = seen.iter().position(
            |line| matches!(line, NdjsonLine::Text(text) if text.contains(LINE_OVERFLOW)),
        );
        let Some(overflow) = overflow else {
            panic!("the stream ends with the overflow marker, got {seen:?}");
        };
        assert_eq!(seen[0], NdjsonLine::Json(serde_json::json!({"a": 1})));
        assert!(
            overflow == seen.len() - 1,
            "the overflow is the last line: {seen:?}"
        );
        process.shutdown(std::time::Duration::from_secs(2)).await;
    }

    #[tokio::test]
    async fn an_oversized_stderr_line_is_truncated() {
        // One 70000-byte stderr line, then `after`: the tail keeps the truncated prefix and the
        // next line.
        let script = "printf 'y%.0s' $(seq 1 70000) >&2; printf '\\n' >&2; echo after >&2";
        let (mut process, mut lines) =
            spawn_with_line_limit("sh", &["-c".to_owned(), script.to_owned()], None, &[], 64)
                .unwrap();
        // The child writes nothing to stdout; its stdout stream ends at EOF.
        while lines.recv().await.is_some() {}
        process.close_stdin();
        // The tail reader truncates the huge line; waiting for the child's exit closes the pipe.
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), process.wait()).await;
        let mut tail = process.stderr_tail_async().await;
        // The reader may still be catching up on the child's last writes.
        for _ in 0..20 {
            if tail.iter().any(|line| line == "after") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            tail = process.stderr_tail();
        }
        let first = tail.first().map_or(0, String::len);
        assert_eq!(
            first, MAX_STDERR_LINE_BYTES,
            "the first line is truncated to the cap"
        );
        assert!(
            tail.iter().any(|line| line == "after"),
            "first={} rest arrives: {} lines {:?}",
            first,
            tail.len(),
            tail.iter()
                .map(|line| line.chars().take(20).collect::<String>())
                .collect::<Vec<_>>()
        );
        process.shutdown(std::time::Duration::from_secs(2)).await;
    }
}
