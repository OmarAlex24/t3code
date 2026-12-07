//! `packages/contracts/src/terminal.ts` wire types and `OutputProtocol.ts` (lane F3-02).

use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

use serde::de::{Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

/// The terminal id the client uses before it opens anything.
pub const DEFAULT_TERMINAL_ID: &str = "term-1";
/// The history budget one snapshot carries for a client with no `maxHistoryBytes`.
pub const DEFAULT_MAX_TERMINAL_BUFFER_BYTES: usize = 512 * 1024;
/// Longest `data` one `terminal.write` carries, in UTF-16 code units.
pub const TERMINAL_WRITE_MAX_LENGTH: usize = 65_536;
/// The marker that opens a bracketed paste.
pub const TERMINAL_BRACKETED_PASTE_START: &str = "\u{1b}[200~";
/// The marker that closes a bracketed paste.
pub const TERMINAL_BRACKETED_PASTE_END: &str = "\u{1b}[201~";
/// `Manager.ts`'s retained history line limit.
pub const HISTORY_LINE_LIMIT: usize = 5_000;
/// `Manager.ts`'s retained history byte limit.
pub const HISTORY_BYTE_LIMIT: usize = 8 * 1024 * 1024;

/// Failures of decoding a `terminal.*` payload, which the router answers as a `Die` exit.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProtocolError {
    /// A field is missing, of the wrong type, or outside its bounds.
    #[error("invalid {field}: {reason}")]
    Invalid {
        /// The payload key the value came from.
        field: &'static str,
        /// Why the value is rejected.
        reason: &'static str,
    },
    /// A `binary` write carried a UTF-16 unit that does not fit one byte.
    #[error("invalid data: unit {unit} does not fit a binary write")]
    BinaryUnit {
        /// The offending UTF-16 code unit.
        unit: u32,
    },
}

/// One ECMAScript whitespace code unit, which is not the same set as `char::is_whitespace`.
const fn is_ecma_whitespace(unit: u32) -> bool {
    matches!(
        unit,
        0x09..=0x0d | 0x20 | 0xa0 | 0x1680 | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff
    )
}

/// The length of a JS string, in UTF-16 code units.
#[must_use]
pub fn js_length(value: &str) -> usize {
    value.encode_utf16().count()
}

/// `String.prototype.trim`, which strips ECMAScript whitespace from both ends.
#[must_use]
pub fn js_trim(value: &str) -> &str {
    let start = value
        .char_indices()
        .find(|(_, c)| !is_ecma_whitespace(*c as u32))
        .map_or(value.len(), |(index, _)| index);
    let end = value
        .char_indices()
        .rev()
        .find(|(_, c)| !is_ecma_whitespace(*c as u32))
        .map_or(start, |(index, c)| index + c.len_utf8());
    &value[start..end]
}

fn invalid<T>(field: &'static str, reason: &'static str) -> Result<T, ProtocolError> {
    Err(ProtocolError::Invalid { field, reason })
}

fn trimmed<'a>(
    field: &'static str,
    value: &'a str,
    max_units: Option<usize>,
) -> Result<&'a str, ProtocolError> {
    let trimmed = js_trim(value);
    if trimmed.is_empty() {
        return invalid(field, "must not be empty");
    }
    if max_units.is_some_and(|max| js_length(trimmed) > max) {
        return invalid(field, "is too long");
    }
    Ok(trimmed)
}

fn bounded_int(
    field: &'static str,
    value: Option<i64>,
    min: i64,
    max: i64,
) -> Result<(), ProtocolError> {
    match value {
        Some(value) if (min..=max).contains(&value) => Ok(()),
        Some(_) => invalid(field, "is outside the allowed range"),
        None => Ok(()),
    }
}

fn env_entries(entries: Option<&BTreeMap<String, String>>) -> Result<(), ProtocolError> {
    let Some(entries) = entries else {
        return Ok(());
    };
    if entries.len() > 128 {
        return invalid("env", "carries too many entries");
    }
    for (key, value) in entries {
        let mut chars = key.chars();
        let first = chars.next();
        let valid_key = first.is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
            && js_length(key) <= 128;
        if !valid_key {
            return invalid("env", "keys must match /^[A-Za-z_][A-Za-z0-9_]*$/");
        }
        if js_length(value) > 8_192 {
            return invalid("env", "values are too long");
        }
    }
    Ok(())
}

/// Decodes a key that may be absent (`None`), `null` (`Some(None)`) or a value, like TS
/// `Schema.optional(Schema.NullOr(..))`.
fn deserialize_nullable<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Decodes a key that may be absent but never an explicit `null`, like TS `Schema.optionalKey`.
fn deserialize_present<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    deserializer.deserialize_option(PresentVisitor(PhantomData))
}

struct PresentVisitor<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> Visitor<'de> for PresentVisitor<T> {
    type Value = Option<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("an omitted key or a non-null value")
    }

    fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom("null is not allowed for this key"))
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom("null is not allowed for this key"))
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        Deserialize::deserialize(deserializer).map(Some)
    }
}

/// One phase of a split terminal write, `TerminalWriteInput`'s `bracketedPaste`/`plainWrite`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WritePhase {
    /// The first chunk of a split write.
    Start,
    /// A middle chunk of a split write.
    Continue,
    /// The last chunk of a split write.
    End,
    /// A cancelled split write, which carries no data.
    Abort,
}

const WRITE_PHASES: [&str; 4] = ["start", "continue", "end", "abort"];

impl<'de> Deserialize<'de> for WritePhase {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let tag = String::deserialize(deserializer)?;
        WRITE_PHASES
            .iter()
            .position(|phase| *phase == tag)
            .map(|index| match index {
                0 => Self::Start,
                1 => Self::Continue,
                2 => Self::End,
                _ => Self::Abort,
            })
            .ok_or_else(|| serde::de::Error::custom("expected start, continue, end or abort"))
    }
}

/// A `worktreePath` key, whose value may be absent, `null`, or a trimmed non-empty string.
fn trimmed_worktree_path(
    raw: Option<Option<String>>,
) -> Result<Option<Option<String>>, ProtocolError> {
    match raw {
        Some(Some(path)) => Ok(Some(Some(trimmed("worktreePath", &path, None)?.to_owned()))),
        other => Ok(other),
    }
}

/// `TerminalOpenInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalOpenInput {
    /// The thread that owns the terminal.
    pub thread_id: String,
    /// The terminal id the client chose.
    pub terminal_id: String,
    /// The folder the shell starts in.
    pub cwd: String,
    /// The worktree path, when the client sent one.
    pub worktree_path: Option<Option<String>>,
    /// The grid columns, `None` for the server default.
    pub cols: Option<i64>,
    /// The grid rows, `None` for the server default.
    pub rows: Option<i64>,
    /// Extra environment for the shell.
    pub env: Option<BTreeMap<String, String>>,
    /// The provider instance that asked for the terminal.
    pub provider_instance_id: Option<String>,
    /// Whether the terminal closes when the agent settles.
    pub stop_on_settle: Option<bool>,
}

/// `TerminalObserveInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalObserveInput {
    /// The thread that owns the terminal.
    pub thread_id: String,
    /// The terminal id the client chose.
    pub terminal_id: String,
    /// Whether the client understands `historySequenceState`.
    pub supports_snapshot_sequence_state: Option<bool>,
}

/// `TerminalAttachInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalAttachInput {
    /// The thread that owns the terminal.
    pub thread_id: String,
    /// The terminal id the client chose.
    pub terminal_id: String,
    /// Whether the client understands `historySequenceState`.
    pub supports_snapshot_sequence_state: Option<bool>,
    /// The folder a missing session starts in.
    pub cwd: Option<String>,
    /// The worktree path, when the client sent one.
    pub worktree_path: Option<Option<String>>,
    /// The grid columns, `None` for the server default.
    pub cols: Option<i64>,
    /// The grid rows, `None` for the server default.
    pub rows: Option<i64>,
    /// Extra environment for the shell.
    pub env: Option<BTreeMap<String, String>>,
    /// The provider instance that asked for the terminal.
    pub provider_instance_id: Option<String>,
    /// Whether the terminal closes when the agent settles.
    pub stop_on_settle: Option<bool>,
    /// Whether attach may start a terminal that is not running.
    pub restart_if_not_running: Option<bool>,
    /// Whether attach replays a terminal the server closed.
    pub resume: Option<bool>,
    /// The history budget the client keeps.
    pub max_history_bytes: Option<u64>,
}

/// `TerminalWriteInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalWriteInput {
    /// The thread that owns the terminal.
    pub thread_id: String,
    /// The terminal id the client chose.
    pub terminal_id: String,
    /// The bytes to write to the PTY.
    pub data: String,
    /// The bracketed paste phase of a split write.
    pub bracketed_paste: Option<WritePhase>,
    /// The plain write phase of a split write.
    pub plain_write: Option<WritePhase>,
    /// Whether `data` holds one byte per UTF-16 code unit.
    pub binary: Option<bool>,
    /// Whether `data` is a renderer's answer to a terminal query.
    pub reply: Option<bool>,
    /// Reject the write when the owning process has gone.
    pub expected_pid: Option<i64>,
}

/// `TerminalResizeInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalResizeInput {
    /// The thread that owns the terminal.
    pub thread_id: String,
    /// The terminal id the client chose.
    pub terminal_id: String,
    /// The new grid columns.
    pub cols: i64,
    /// The new grid rows.
    pub rows: i64,
}

/// `TerminalClearInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalClearInput {
    /// The thread that owns the terminal.
    pub thread_id: String,
    /// The terminal id the client chose.
    pub terminal_id: String,
}

/// `TerminalCloseInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalCloseInput {
    /// The thread that owns the terminals.
    pub thread_id: String,
    /// The terminal to close, or every terminal of the thread when absent.
    pub terminal_id: Option<String>,
    /// Whether the thread's persisted history is deleted too.
    pub delete_history: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalOpenInputRaw {
    thread_id: String,
    terminal_id: String,
    cwd: String,
    #[serde(default, deserialize_with = "deserialize_nullable")]
    worktree_path: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_present")]
    cols: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_present")]
    rows: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_present")]
    env: Option<BTreeMap<String, String>>,
    #[serde(default, deserialize_with = "deserialize_present")]
    provider_instance_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_present")]
    stop_on_settle: Option<bool>,
}

impl TryFrom<TerminalOpenInputRaw> for TerminalOpenInput {
    type Error = ProtocolError;

    fn try_from(raw: TerminalOpenInputRaw) -> Result<Self, Self::Error> {
        bounded_int("cols", raw.cols, 1, 1_000)?;
        bounded_int("rows", raw.rows, 1, 500)?;
        env_entries(raw.env.as_ref())?;
        Ok(Self {
            thread_id: trimmed("threadId", &raw.thread_id, None)?.to_owned(),
            terminal_id: trimmed("terminalId", &raw.terminal_id, Some(128))?.to_owned(),
            cwd: trimmed("cwd", &raw.cwd, None)?.to_owned(),
            worktree_path: trimmed_worktree_path(raw.worktree_path)?,
            cols: raw.cols,
            rows: raw.rows,
            env: raw.env,
            provider_instance_id: raw.provider_instance_id,
            stop_on_settle: raw.stop_on_settle,
        })
    }
}

impl<'de> Deserialize<'de> for TerminalOpenInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        TerminalOpenInputRaw::deserialize(deserializer)?
            .try_into()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalObserveInputRaw {
    thread_id: String,
    terminal_id: String,
    #[serde(default, deserialize_with = "deserialize_present")]
    supports_snapshot_sequence_state: Option<bool>,
}

impl TryFrom<TerminalObserveInputRaw> for TerminalObserveInput {
    type Error = ProtocolError;

    fn try_from(raw: TerminalObserveInputRaw) -> Result<Self, Self::Error> {
        Ok(Self {
            thread_id: trimmed("threadId", &raw.thread_id, None)?.to_owned(),
            terminal_id: trimmed("terminalId", &raw.terminal_id, Some(128))?.to_owned(),
            supports_snapshot_sequence_state: raw.supports_snapshot_sequence_state,
        })
    }
}

impl<'de> Deserialize<'de> for TerminalObserveInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        TerminalObserveInputRaw::deserialize(deserializer)?
            .try_into()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalAttachInputRaw {
    thread_id: String,
    terminal_id: String,
    #[serde(default, deserialize_with = "deserialize_present")]
    supports_snapshot_sequence_state: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_present")]
    cwd: Option<String>,
    #[serde(default, deserialize_with = "deserialize_nullable")]
    worktree_path: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_present")]
    cols: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_present")]
    rows: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_present")]
    env: Option<BTreeMap<String, String>>,
    #[serde(default, deserialize_with = "deserialize_present")]
    provider_instance_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_present")]
    stop_on_settle: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_present")]
    restart_if_not_running: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_present")]
    resume: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_present")]
    max_history_bytes: Option<u64>,
}

impl TryFrom<TerminalAttachInputRaw> for TerminalAttachInput {
    type Error = ProtocolError;

    fn try_from(raw: TerminalAttachInputRaw) -> Result<Self, Self::Error> {
        bounded_int("cols", raw.cols, 1, 1_000)?;
        bounded_int("rows", raw.rows, 1, 500)?;
        env_entries(raw.env.as_ref())?;
        let thread_id = trimmed("threadId", &raw.thread_id, None)?.to_owned();
        let terminal_id = trimmed("terminalId", &raw.terminal_id, Some(128))?.to_owned();
        let supports = raw.supports_snapshot_sequence_state;
        Ok(Self {
            thread_id: thread_id.clone(),
            terminal_id: terminal_id.clone(),
            supports_snapshot_sequence_state: supports,
            cwd: raw
                .cwd
                .map(|cwd| trimmed("cwd", &cwd, None).map(str::to_owned))
                .transpose()?,
            worktree_path: trimmed_worktree_path(raw.worktree_path)?,
            cols: raw.cols,
            rows: raw.rows,
            env: raw.env,
            provider_instance_id: raw.provider_instance_id,
            stop_on_settle: raw.stop_on_settle,
            restart_if_not_running: raw.restart_if_not_running,
            resume: raw.resume,
            max_history_bytes: raw.max_history_bytes,
        })
    }
}

impl<'de> Deserialize<'de> for TerminalAttachInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        TerminalAttachInputRaw::deserialize(deserializer)?
            .try_into()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalWriteInputRaw {
    thread_id: String,
    terminal_id: String,
    data: String,
    #[serde(default, deserialize_with = "deserialize_present")]
    bracketed_paste: Option<WritePhase>,
    #[serde(default, deserialize_with = "deserialize_present")]
    plain_write: Option<WritePhase>,
    #[serde(default, deserialize_with = "deserialize_present")]
    binary: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_present")]
    reply: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_present")]
    expected_pid: Option<i64>,
}

impl TryFrom<TerminalWriteInputRaw> for TerminalWriteInput {
    type Error = ProtocolError;

    fn try_from(raw: TerminalWriteInputRaw) -> Result<Self, Self::Error> {
        if js_length(&raw.data) > TERMINAL_WRITE_MAX_LENGTH {
            return invalid("data", "is longer than 65536 UTF-16 code units");
        }
        if (raw.plain_write == Some(WritePhase::Abort)) != raw.data.is_empty() {
            return invalid("plainWrite", "must be \"abort\" exactly when data is empty");
        }
        if raw.expected_pid.is_some_and(|pid| pid <= 0) {
            return invalid("expectedPid", "must be greater than zero");
        }
        Ok(Self {
            thread_id: trimmed("threadId", &raw.thread_id, None)?.to_owned(),
            terminal_id: trimmed("terminalId", &raw.terminal_id, Some(128))?.to_owned(),
            data: raw.data,
            bracketed_paste: raw.bracketed_paste,
            plain_write: raw.plain_write,
            binary: raw.binary,
            reply: raw.reply,
            expected_pid: raw.expected_pid,
        })
    }
}

impl<'de> Deserialize<'de> for TerminalWriteInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        TerminalWriteInputRaw::deserialize(deserializer)?
            .try_into()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalResizeInputRaw {
    thread_id: String,
    terminal_id: String,
    cols: i64,
    rows: i64,
}

impl TryFrom<TerminalResizeInputRaw> for TerminalResizeInput {
    type Error = ProtocolError;

    fn try_from(raw: TerminalResizeInputRaw) -> Result<Self, Self::Error> {
        bounded_int("cols", Some(raw.cols), 1, 1_000)?;
        bounded_int("rows", Some(raw.rows), 1, 500)?;
        Ok(Self {
            thread_id: trimmed("threadId", &raw.thread_id, None)?.to_owned(),
            terminal_id: trimmed("terminalId", &raw.terminal_id, Some(128))?.to_owned(),
            cols: raw.cols,
            rows: raw.rows,
        })
    }
}

impl<'de> Deserialize<'de> for TerminalResizeInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        TerminalResizeInputRaw::deserialize(deserializer)?
            .try_into()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalSessionInputRaw {
    thread_id: String,
    terminal_id: String,
}

impl TryFrom<TerminalSessionInputRaw> for TerminalClearInput {
    type Error = ProtocolError;

    fn try_from(raw: TerminalSessionInputRaw) -> Result<Self, Self::Error> {
        Ok(Self {
            thread_id: trimmed("threadId", &raw.thread_id, None)?.to_owned(),
            terminal_id: trimmed("terminalId", &raw.terminal_id, Some(128))?.to_owned(),
        })
    }
}

impl<'de> Deserialize<'de> for TerminalClearInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        TerminalSessionInputRaw::deserialize(deserializer)?
            .try_into()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalCloseInputRaw {
    thread_id: String,
    #[serde(default, deserialize_with = "deserialize_present")]
    terminal_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_present")]
    delete_history: Option<bool>,
}

impl TryFrom<TerminalCloseInputRaw> for TerminalCloseInput {
    type Error = ProtocolError;

    fn try_from(raw: TerminalCloseInputRaw) -> Result<Self, Self::Error> {
        Ok(Self {
            thread_id: trimmed("threadId", &raw.thread_id, None)?.to_owned(),
            terminal_id: raw
                .terminal_id
                .map(|id| trimmed("terminalId", &id, Some(128)).map(str::to_owned))
                .transpose()?,
            delete_history: raw.delete_history,
        })
    }
}

impl<'de> Deserialize<'de> for TerminalCloseInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        TerminalCloseInputRaw::deserialize(deserializer)?
            .try_into()
            .map_err(serde::de::Error::custom)
    }
}

/// `TerminalSessionStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TerminalSessionStatus {
    /// The shell is being spawned.
    Starting,
    /// The shell runs.
    Running,
    /// The shell exited.
    Exited,
    /// The shell failed to start.
    Error,
}

impl fmt::Display for TerminalSessionStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str(match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Exited => "exited",
            Self::Error => "error",
        })
    }
}

/// `TerminalSessionSnapshot`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSessionSnapshot {
    /// The thread that owns the terminal.
    pub thread_id: String,
    /// The terminal id.
    pub terminal_id: String,
    /// The folder the shell runs in.
    pub cwd: String,
    /// The worktree path, `null` when the session has none.
    pub worktree_path: Option<String>,
    /// The session status.
    pub status: TerminalSessionStatus,
    /// The shell pid, `null` while the session has no process.
    pub pid: Option<i64>,
    /// Whether the server accepts conditional writes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_conditional_writes: Option<bool>,
    /// The retained history a client replays.
    pub history: String,
    /// The parser state of an unfinished prefix omitted after `history`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_sequence_state: Option<u32>,
    /// The shell exit code, `null` while it runs.
    pub exit_code: Option<i64>,
    /// The shell exit signal, `null` while it runs.
    pub exit_signal: Option<i64>,
    /// The label renderers show.
    pub label: String,
    /// When the session last changed, as ISO-8601 UTC.
    pub updated_at: String,
    /// The last event sequence included in `history`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u64>,
    /// The grid columns, absent from older servers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cols: Option<i64>,
    /// The grid rows, absent from older servers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<i64>,
    /// Why the shell failed to start, when it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The session a terminal event names, with its sequence stamp.
#[derive(Debug, Clone, PartialEq)]
pub struct EventTarget {
    /// The thread that owns the terminal.
    pub thread_id: String,
    /// The terminal id.
    pub terminal_id: String,
    /// The event's sequence, absent when the server has none.
    pub sequence: Option<u64>,
}

/// One `TerminalEvent`, the manager's fan-out unit.
#[derive(Debug, Clone, PartialEq)]
pub enum TerminalEvent {
    /// A session started; attach streams send it as a snapshot.
    Started {
        /// The session the event names.
        target: EventTarget,
        /// The session's snapshot.
        snapshot: TerminalSessionSnapshot,
    },
    /// PTY output.
    Output {
        /// The session the event names.
        target: EventTarget,
        /// The decoded text.
        data: String,
    },
    /// The shell exited.
    Exited {
        /// The session the event names.
        target: EventTarget,
        /// The exit code, `null` when a signal ended it.
        exit_code: Option<i64>,
        /// The exit signal, `null` when the code ended it.
        exit_signal: Option<i64>,
    },
    /// The session was closed and removed.
    Closed {
        /// The session the event names.
        target: EventTarget,
    },
    /// The shell failed to start.
    Error {
        /// The session the event names.
        target: EventTarget,
        /// Why it failed.
        message: String,
    },
    /// The history was cleared.
    Cleared {
        /// The session the event names.
        target: EventTarget,
        /// The unfinished control sequence the clear kept.
        pending_control_sequence: Option<String>,
    },
    /// The session restarted on the same terminal id.
    Restarted {
        /// The session the event names.
        target: EventTarget,
        /// The restarted session's snapshot.
        snapshot: TerminalSessionSnapshot,
    },
    /// Subprocess activity, and the shared PTY grid changes.
    Activity {
        /// The session the event names.
        target: EventTarget,
        /// Whether a child process of the shell runs.
        has_running_subprocess: bool,
        /// The label renderers show.
        label: String,
        /// The new grid columns, absent for a plain activity event.
        cols: Option<i64>,
        /// The new grid rows, absent for a plain activity event.
        rows: Option<i64>,
    },
}

/// One item of a `terminal.attach` or `terminal.observe` stream.
#[derive(Debug, Clone, PartialEq)]
pub enum TerminalAttachStreamEvent {
    /// A snapshot item, which is also how `started` reaches an attachment.
    Snapshot(TerminalSessionSnapshot),
    /// Any other event, carried unchanged.
    Event(TerminalEvent),
}

fn put(map: &mut Map<String, Value>, key: &str, value: Value) {
    map.insert(key.to_owned(), value);
}

fn put_target(map: &mut Map<String, Value>, target: &EventTarget) {
    put(map, "threadId", Value::String(target.thread_id.clone()));
    put(map, "terminalId", Value::String(target.terminal_id.clone()));
    if let Some(sequence) = target.sequence {
        put(map, "sequence", Value::from(sequence));
    }
}

impl TerminalEvent {
    /// The session this event names.
    pub fn target(&self) -> &EventTarget {
        match self {
            Self::Started { target, .. }
            | Self::Output { target, .. }
            | Self::Exited { target, .. }
            | Self::Closed { target }
            | Self::Error { target, .. }
            | Self::Cleared { target, .. }
            | Self::Restarted { target, .. }
            | Self::Activity { target, .. } => target,
        }
    }

    /// The event as the `terminal.attach` item it fans out to.
    pub fn to_attach_event(&self) -> TerminalAttachStreamEvent {
        match self {
            Self::Started { snapshot, .. } => TerminalAttachStreamEvent::Snapshot(snapshot.clone()),
            other => TerminalAttachStreamEvent::Event(other.clone()),
        }
    }

    /// The event in its TS key order: identity, then `type`, then the payload.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        let target = self.target();
        put_target(&mut map, target);
        match self {
            Self::Started { snapshot, .. } => {
                put(&mut map, "type", Value::String("started".to_owned()));
                put(&mut map, "snapshot", snapshot_json(snapshot));
            }
            Self::Output { data, .. } => {
                put(&mut map, "type", Value::String("output".to_owned()));
                put(&mut map, "data", Value::String(data.clone()));
            }
            Self::Exited {
                exit_code,
                exit_signal,
                ..
            } => {
                put(&mut map, "type", Value::String("exited".to_owned()));
                put(
                    &mut map,
                    "exitCode",
                    exit_code.map_or(Value::Null, Value::from),
                );
                put(
                    &mut map,
                    "exitSignal",
                    exit_signal.map_or(Value::Null, Value::from),
                );
            }
            Self::Closed { .. } => {
                put(&mut map, "type", Value::String("closed".to_owned()));
            }
            Self::Error { message, .. } => {
                put(&mut map, "type", Value::String("error".to_owned()));
                put(&mut map, "message", Value::String(message.clone()));
            }
            Self::Cleared {
                pending_control_sequence,
                ..
            } => {
                put(&mut map, "type", Value::String("cleared".to_owned()));
                if let Some(pending) = pending_control_sequence {
                    put(
                        &mut map,
                        "pendingControlSequence",
                        Value::String(pending.clone()),
                    );
                }
            }
            Self::Restarted { snapshot, .. } => {
                put(&mut map, "type", Value::String("restarted".to_owned()));
                put(&mut map, "snapshot", snapshot_json(snapshot));
            }
            Self::Activity {
                has_running_subprocess,
                label,
                cols,
                rows,
                ..
            } => {
                put(&mut map, "type", Value::String("activity".to_owned()));
                put(
                    &mut map,
                    "hasRunningSubprocess",
                    Value::Bool(*has_running_subprocess),
                );
                put(&mut map, "label", Value::String(label.clone()));
                if let Some(cols) = cols {
                    put(&mut map, "cols", Value::from(*cols));
                }
                if let Some(rows) = rows {
                    put(&mut map, "rows", Value::from(*rows));
                }
            }
        }
        Value::Object(map)
    }
}

fn snapshot_json(snapshot: &TerminalSessionSnapshot) -> Value {
    serde_json::to_value(snapshot).unwrap_or(Value::Null)
}

impl Serialize for TerminalEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl Serialize for TerminalAttachStreamEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Snapshot(snapshot) => {
                let mut map = Map::new();
                put(&mut map, "type", Value::String("snapshot".to_owned()));
                put(&mut map, "snapshot", snapshot_json(snapshot));
                Value::Object(map).serialize(serializer)
            }
            Self::Event(event) => event.to_value().serialize(serializer),
        }
    }
}

/// The libghostty-vt parser state where ground state lives.
pub const TERMINAL_SEQUENCE_GROUND: u32 = 0;
const SEQUENCE_ESCAPE: u32 = 1;
const SEQUENCE_ESCAPE_INTERMEDIATE: u32 = 2;
const SEQUENCE_CSI: u32 = 3;
const SEQUENCE_DCS: u32 = 4;
const SEQUENCE_SOS_PM_APC: u32 = 5;
const SEQUENCE_OSC: u32 = 6;

/// `nextTerminalSequenceState`, plus the C1 return-to-ground the snapshot scan reports.
fn next_terminal_sequence_state(state: u32, unit: u16) -> (u32, Option<(u8, u32)>) {
    if unit == 0x1b {
        return (SEQUENCE_ESCAPE, None);
    }
    if state == TERMINAL_SEQUENCE_GROUND || unit == 0x18 || unit == 0x1a {
        return (TERMINAL_SEQUENCE_GROUND, None);
    }
    let mode = state & 7;
    if unit < 0x80 {
        let next = match mode {
            SEQUENCE_ESCAPE => {
                if unit < 0x20 || unit == 0x7f {
                    mode
                } else if unit < 0x30 {
                    SEQUENCE_ESCAPE_INTERMEDIATE
                } else if unit == 0x5b {
                    SEQUENCE_CSI
                } else if unit == 0x5d {
                    SEQUENCE_OSC
                } else if unit == 0x50 {
                    SEQUENCE_DCS
                } else if unit == 0x58 || unit == 0x5e || unit == 0x5f {
                    SEQUENCE_SOS_PM_APC
                } else {
                    TERMINAL_SEQUENCE_GROUND
                }
            }
            SEQUENCE_ESCAPE_INTERMEDIATE if unit >= 0x30 && unit != 0x7f => {
                TERMINAL_SEQUENCE_GROUND
            }
            SEQUENCE_CSI if unit >= 0x40 && unit != 0x7f => TERMINAL_SEQUENCE_GROUND,
            SEQUENCE_OSC if unit == 0x07 => TERMINAL_SEQUENCE_GROUND,
            _ => mode,
        };
        return (next, None);
    }
    if mode == SEQUENCE_OSC {
        return (mode, None);
    }
    if (0xd800..=0xdbff).contains(&unit) {
        return (mode | u32::from(unit) << 3, None);
    }
    let mut code_point = u32::from(unit);
    if (0xdc00..=0xdfff).contains(&unit) {
        if state < 8 {
            return (mode, None);
        }
        code_point = 0x10000 + ((state >> 3) - 0xd800) * 1024 + u32::from(unit - 0xdc00);
    }
    let mut mode = mode;
    // Outside ground and OSC the parser reads UTF-8 bytes one at a time; `shift` walks those bytes.
    let shifts: [u32; 3] = if code_point > 0xffff {
        [12, 6, 0]
    } else if code_point > 0x7ff {
        [6, 0, 0]
    } else {
        [0, 0, 0]
    };
    for shift in shifts {
        let byte = 0x80u32 | ((code_point >> shift) & 0x3f);
        if byte >= 0xa0 {
            continue;
        }
        if byte == 0x9d {
            return (SEQUENCE_OSC, None);
        }
        // Every C1 byte here is at most 0x9f, so the u8 conversion cannot truncate.
        let byte = u8::try_from(byte).unwrap_or_default();
        if byte == 0x90 {
            mode = SEQUENCE_DCS;
        } else if byte == 0x9b {
            mode = SEQUENCE_CSI;
        } else if byte == 0x98 || byte >= 0x9e {
            mode = SEQUENCE_SOS_PM_APC;
        } else {
            return (TERMINAL_SEQUENCE_GROUND, Some((byte, shift / 6)));
        }
    }
    (mode, None)
}

/// `terminalSequenceStateAfter`: the parser state after `text[start..end]` in UTF-16 units.
#[must_use]
pub fn terminal_sequence_state_after(state: u32, text: &str, start: usize, end: usize) -> u32 {
    let units: Vec<u16> = text.encode_utf16().collect();
    let start = start.min(units.len());
    let end = end.min(units.len());
    if end <= start {
        return state;
    }
    let mut state = state;
    let mut index = start;
    // ESC enters the escape state from every state, so only what follows the last one matters.
    if let Some(escape) = units[start..end].iter().rposition(|unit| *unit == 0x1b) {
        state = SEQUENCE_ESCAPE;
        index = start + escape + 1;
    }
    while index < end && state != TERMINAL_SEQUENCE_GROUND {
        state = next_terminal_sequence_state(state, units[index]).0;
        index += 1;
    }
    state
}

/// `terminalSequenceEnd`: where a terminal in `state` is first back in ground state.
#[must_use]
pub fn terminal_sequence_end(state: u32, text: &str) -> usize {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut state = state;
    let mut index = 0;
    while state != TERMINAL_SEQUENCE_GROUND && index < units.len() {
        state = next_terminal_sequence_state(state, units[index]).0;
        index += 1;
    }
    index
}

fn scan_snapshot_continuation(state: u32, data: &str, limit: usize) -> (u32, usize, String, usize) {
    let units: Vec<u16> = data.encode_utf16().collect();
    let limit = limit.min(units.len());
    let mut control = String::new();
    let mut replacement_count = 0usize;
    let mut executed = String::new();
    let mut end = 0usize;
    let mut state = state;
    while state != TERMINAL_SEQUENCE_GROUND && end < limit {
        let unit = units[end];
        if (state & 7) == SEQUENCE_CSI && unit < 0x10 {
            // Inside a CSI Ghostty executes 0x00-0x0F as they arrive, so a dropped CSI keeps them.
            executed.push(char::from_u32(u32::from(unit)).unwrap_or('\u{0}'));
        }
        let (next, c1) = next_terminal_sequence_state(state, unit);
        if let Some((byte, remaining_bytes)) = c1 {
            // Replay IND, NEL, HTS and RI from ground; the rest are stray continuation bytes.
            if matches!(byte, 0x84 | 0x85 | 0x88 | 0x8d) {
                control.push('\u{1b}');
                control.push(char::from_u32(u32::from(byte - 0x40)).unwrap_or('\u{0}'));
            }
            replacement_count = usize::try_from(remaining_bytes).unwrap_or(0);
        }
        state = next;
        end += 1;
    }
    (state, end, executed + &control, replacement_count)
}

/// `retainedTerminalHistory`: the final `maxBytes` of UTF-8, on a code point boundary.
#[must_use]
pub fn retained_terminal_history(history: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    let encoded = history.as_bytes();
    if encoded.len() <= max_bytes {
        return history.to_owned();
    }
    let mut start = encoded.len() - max_bytes;
    while start < encoded.len() && encoded[start] & 0b1100_0000 == 0b1000_0000 {
        start += 1;
    }
    let retained = String::from_utf8_lossy(&encoded[start..]).into_owned();
    let dropped = js_length(history) - js_length(&retained);
    let state = terminal_sequence_state_after(TERMINAL_SEQUENCE_GROUND, history, 0, dropped);
    if state == TERMINAL_SEQUENCE_GROUND {
        return retained;
    }
    let limit = retained.find('\u{1b}').map_or_else(
        || js_length(&retained),
        |escape| js_length(&retained[..escape]),
    );
    let (next, end, control, replacement_count) =
        scan_snapshot_continuation(state, &retained, limit);
    let units: Vec<u16> = retained.encode_utf16().collect();
    let tail_start =
        if next != TERMINAL_SEQUENCE_GROUND && units.get(end + 1) == Some(&u16::from(b'\\')) {
            end + 2
        } else {
            end
        };
    let tail = slice_from_units(&retained, tail_start);
    if replacement_count == 0 {
        return control + &tail;
    }
    // Each replacement glyph takes three bytes, so keep only as many as fit beside the control.
    let available = max_bytes
        .saturating_sub(tail.len())
        .saturating_sub(js_length(&control));
    let replacements = replacement_count.min(available / 3);
    format!("{}{}{}", control, "\u{fffd}".repeat(replacements), tail)
}

/// What `retainTerminalSnapshotHistory` keeps for a client.
#[derive(Debug, Clone, PartialEq)]
pub struct RetainedHistory {
    /// The retained history text.
    pub history: String,
    /// The parser state of an omitted prefix, `None` when nothing was omitted mid-sequence.
    pub history_sequence_state: Option<u32>,
}

/// `retainTerminalSnapshotHistory`: retain what fits, or report the skipped parser state.
#[must_use]
pub fn retain_terminal_snapshot_history(history: &str, max_bytes: usize) -> RetainedHistory {
    let retained = retained_terminal_history(history, max_bytes);
    // Without an ESC in the retained text, a history ending outside ground was cut mid-sequence.
    let Some(start) = history.rfind('\u{1b}') else {
        return RetainedHistory {
            history: retained,
            history_sequence_state: None,
        };
    };
    if retained.contains('\u{1b}') {
        return RetainedHistory {
            history: retained,
            history_sequence_state: None,
        };
    }
    let start_units = js_length(&history[..start]);
    let state = terminal_sequence_state_after(
        TERMINAL_SEQUENCE_GROUND,
        history,
        start_units,
        js_length(history),
    );
    if state == TERMINAL_SEQUENCE_GROUND {
        return RetainedHistory {
            history: retained,
            history_sequence_state: None,
        };
    }
    RetainedHistory {
        history: retained,
        history_sequence_state: Some(state),
    }
}

/// The text UTF-16 code units spell, joining surrogate pairs and replacing lone halves.
fn units_to_string(units: &[u16]) -> String {
    let mut result = String::new();
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        let next = units.get(index + 1).copied();
        if (0xd800..=0xdbff).contains(&unit)
            && next.is_some_and(|next| (0xdc00..=0xdfff).contains(&next))
        {
            let code = 0x1_0000
                + ((u32::from(unit) - 0xd800) << 10)
                + u32::from(next.unwrap_or_default() - 0xdc00);
            result.push(char::from_u32(code).unwrap_or('\u{fffd}'));
            index += 2;
            continue;
        }
        result.push(char::from_u32(u32::from(unit)).unwrap_or('\u{fffd}'));
        index += 1;
    }
    result
}

/// The suffix of `text` from UTF-16 unit `start`, which lands on a code point boundary here.
fn slice_from_units(text: &str, start: usize) -> String {
    let mut unit = 0usize;
    for (index, character) in text.char_indices() {
        if unit >= start {
            return text[index..].to_owned();
        }
        unit += character.len_utf16();
    }
    String::new()
}

/// The bytes `OutputProtocol.ts` charges one queued event, envelope included.
#[must_use]
pub fn queued_size(event: &TerminalAttachStreamEvent) -> usize {
    const EVENT_OVERHEAD: usize = 128;
    let strings = |value: &str| value.len();
    match event {
        TerminalAttachStreamEvent::Snapshot(snapshot) => {
            EVENT_OVERHEAD
                + strings(&snapshot.thread_id)
                + strings(&snapshot.terminal_id)
                + strings(&snapshot.history)
                + strings(&snapshot.cwd)
                + snapshot
                    .worktree_path
                    .as_ref()
                    .map_or(0, |path| strings(path))
                + strings(&snapshot.label)
        }
        TerminalAttachStreamEvent::Event(event) => {
            let target = event.target();
            let payload = match event {
                TerminalEvent::Output { data, .. } => strings(data),
                TerminalEvent::Error { message, .. } => strings(message),
                TerminalEvent::Activity { label, .. } => strings(label),
                TerminalEvent::Cleared {
                    pending_control_sequence,
                    ..
                } => pending_control_sequence
                    .as_ref()
                    .map_or(0, |pending| strings(pending)),
                TerminalEvent::Started { snapshot, .. }
                | TerminalEvent::Restarted { snapshot, .. } => strings(&snapshot.history),
                TerminalEvent::Exited { .. } | TerminalEvent::Closed { .. } => 0,
            };
            EVENT_OVERHEAD + strings(&target.thread_id) + strings(&target.terminal_id) + payload
        }
    }
}

/// `OutputProtocol.ts`'s pending window limits.
pub const MAX_PENDING_CHUNKS: usize = 8;
/// The byte budget one stream window carries.
pub const MAX_PENDING_BYTES: usize = 64 * 1024;

/// Whether a window of queued event sizes is full, like `OutputProtocol.ts`'s `isFull`.
#[must_use]
pub fn window_is_full(sizes: &[usize]) -> bool {
    sizes.len() >= MAX_PENDING_CHUNKS || sizes.iter().sum::<usize>() >= MAX_PENDING_BYTES
}

/// `chunkTerminalWrite`: split `data` into writes that fit `TerminalWriteInput`.
#[must_use]
pub fn chunk_terminal_write(data: &str) -> Vec<String> {
    let units: Vec<u16> = data.encode_utf16().collect();
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < units.len() {
        let mut end = (start + TERMINAL_WRITE_MAX_LENGTH).min(units.len());
        if end < units.len() && (0xd800..=0xdbff).contains(&units[end - 1]) {
            end -= 1;
        }
        chunks.push(units_to_string(&units[start..end]));
        start = end;
    }
    chunks
}

/// `terminalWritePhase`: the phase one chunk of `count` carries.
#[must_use]
pub fn terminal_write_phase(index: usize, count: usize) -> Option<WritePhase> {
    if count <= 1 {
        return None;
    }
    Some(match index {
        0 => WritePhase::Start,
        last if last + 1 == count => WritePhase::End,
        _ => WritePhase::Continue,
    })
}

/// The bytes `binary: true` writes, one byte per UTF-16 code unit.
///
/// # Errors
/// [`ProtocolError::BinaryUnit`] when a unit does not fit one byte.
pub fn binary_write_bytes(data: &str) -> Result<Vec<u8>, ProtocolError> {
    data.encode_utf16()
        .map(|unit| {
            u8::try_from(unit).map_err(|_| ProtocolError::BinaryUnit {
                unit: u32::from(unit),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn open(payload: serde_json::Value) -> Result<TerminalOpenInput, serde_json::Error> {
        serde_json::from_value::<TerminalOpenInput>(payload)
    }

    #[test]
    fn worktree_path_may_be_null_absent_or_a_path() {
        // apps/web sends `worktreePath: null` for a thread without a worktree.
        let attach = |worktree: serde_json::Value| {
            serde_json::from_value::<TerminalAttachInput>(json!({
                "threadId": "t1", "terminalId": "term-1", "worktreePath": worktree,
            }))
            .map(|input| input.worktree_path)
        };
        assert_eq!(attach(json!(null)).expect("null decodes"), Some(None));
        assert_eq!(
            attach(json!("/w")).expect("a path decodes"),
            Some(Some("/w".to_owned()))
        );
        assert!(attach(json!("  ")).is_err(), "case a blank path is refused");
        let opened = open(json!({
            "threadId": "t1", "terminalId": "term-1", "cwd": "/tmp", "worktreePath": null,
        }))
        .expect("open with a null worktreePath decodes");
        assert_eq!(opened.worktree_path, Some(None));
        let absent = open(json!({ "threadId": "t1", "terminalId": "term-1", "cwd": "/tmp" }))
            .expect("open without worktreePath decodes");
        assert_eq!(absent.worktree_path, None);
    }

    #[test]
    fn cols_and_rows_are_bounded() {
        let base = json!({ "threadId": "t1", "terminalId": "term-1", "cwd": "/tmp" });
        for (cols, rows, ok) in [
            (json!(1), json!(1), true),
            (json!(1000), json!(500), true),
            (json!(0), json!(1), false),
            (json!(1001), json!(1), false),
            (json!(1), json!(0), false),
            (json!(1), json!(501), false),
        ] {
            let mut payload = base.clone();
            payload["cols"] = cols.clone();
            payload["rows"] = rows.clone();
            assert_eq!(open(payload).is_ok(), ok, "case {cols}x{rows}");
        }
    }

    #[test]
    fn ids_and_cwd_are_trimmed() {
        let payload = json!({ "threadId": " t1 ", "terminalId": " term-1 ", "cwd": " /tmp " });
        let input = open(payload).expect("a valid open");
        assert_eq!(input.thread_id, "t1");
        assert_eq!(input.terminal_id, "term-1");
        assert_eq!(input.cwd, "/tmp");
        assert!(open(json!({ "threadId": "  ", "terminalId": "t", "cwd": "/tmp" })).is_err());
        assert!(open(json!({ "threadId": "t", "terminalId": "", "cwd": "/tmp" })).is_err());
    }

    #[test]
    fn env_keys_values_and_count_are_bounded() {
        let mut payload =
            json!({ "threadId": "t1", "terminalId": "t", "cwd": "/tmp", "env": { "A_1": "x" } });
        assert!(open(payload.clone()).is_ok(), "case a valid key");
        payload["env"] = json!({ "1A": "x" });
        assert!(open(payload).is_err(), "case 1A");
        let mut long = json!({ "threadId": "t1", "terminalId": "t", "cwd": "/tmp" });
        long["env"] = json!({ "A": "x".repeat(8_193) });
        assert!(open(long).is_err(), "case a long value");
        let mut many = json!({ "threadId": "t1", "terminalId": "t", "cwd": "/tmp", "env": {} });
        let entries: serde_json::Map<String, Value> = (0..129)
            .map(|index| (format!("E{index}"), json!("x")))
            .collect();
        many["env"] = Value::Object(entries);
        assert!(open(many).is_err(), "case 129 entries");
    }

    #[test]
    fn write_bounds_and_the_abort_filter() {
        let base = json!({ "threadId": "t1", "terminalId": "t", "data": "echo", "expectedPid": 5 });
        assert!(serde_json::from_value::<TerminalWriteInput>(base.clone()).is_ok());
        let mut bad_pid = base.clone();
        bad_pid["expectedPid"] = json!(0);
        assert!(
            serde_json::from_value::<TerminalWriteInput>(bad_pid).is_err(),
            "case a non-positive expectedPid"
        );
        let mut long = base.clone();
        long["data"] = Value::String("x".repeat(65_537));
        assert!(
            serde_json::from_value::<TerminalWriteInput>(long).is_err(),
            "case 65537 units"
        );
        let mut abort = base.clone();
        abort["plainWrite"] = json!("abort");
        assert!(
            serde_json::from_value::<TerminalWriteInput>(abort.clone()).is_err(),
            "case abort with data"
        );
        abort["data"] = json!("");
        assert!(
            serde_json::from_value::<TerminalWriteInput>(abort).is_ok(),
            "case abort without data"
        );
        let mut empty = json!({ "threadId": "t1", "terminalId": "t", "data": "" });
        assert!(
            serde_json::from_value::<TerminalWriteInput>(empty.clone()).is_err(),
            "case empty data without a phase"
        );
        empty["plainWrite"] = json!("start");
        assert!(
            serde_json::from_value::<TerminalWriteInput>(empty).is_err(),
            "case empty data with a non-abort phase"
        );
        let mut null_phase = base;
        null_phase["plainWrite"] = Value::Null;
        assert!(
            serde_json::from_value::<TerminalWriteInput>(null_phase).is_err(),
            "case an explicit null phase"
        );
    }

    #[test]
    fn binary_writes_reject_units_above_ff() {
        assert_eq!(binary_write_bytes("ab").expect("ascii"), vec![b'a', b'b']);
        assert_eq!(
            binary_write_bytes("\u{4e2d}"),
            Err(ProtocolError::BinaryUnit { unit: 0x4e2d })
        );
    }

    #[test]
    fn a_snapshot_keeps_the_ts_key_names_and_order() {
        let snapshot = TerminalSessionSnapshot {
            thread_id: "t1".to_owned(),
            terminal_id: "term-1".to_owned(),
            cwd: "/tmp".to_owned(),
            worktree_path: None,
            status: TerminalSessionStatus::Running,
            pid: Some(42),
            supports_conditional_writes: Some(true),
            history: "hi".to_owned(),
            history_sequence_state: None,
            exit_code: None,
            exit_signal: None,
            label: "Terminal 1".to_owned(),
            updated_at: "2025-01-01T00:00:00.000Z".to_owned(),
            sequence: Some(3),
            cols: Some(120),
            rows: Some(30),
            error: None,
        };
        let value = serde_json::to_value(&snapshot).expect("a snapshot");
        let map = value.as_object().expect("an object");
        assert_eq!(
            map.keys().map(String::as_str).collect::<Vec<_>>().join(","),
            "threadId,terminalId,cwd,worktreePath,status,pid,supportsConditionalWrites,history,exitCode,exitSignal,label,updatedAt,sequence,cols,rows"
        );
        assert_eq!(map["worktreePath"], Value::Null);
        assert_eq!(map["status"], json!("running"));
    }

    #[test]
    fn attach_events_carry_the_ts_key_order() {
        let target = EventTarget {
            thread_id: "t1".to_owned(),
            terminal_id: "term-1".to_owned(),
            sequence: Some(7),
        };
        let output = TerminalEvent::Output {
            target,
            data: "hi".to_owned(),
        };
        assert_eq!(
            serde_json::to_value(&output).expect("an event"),
            json!({ "threadId": "t1", "terminalId": "term-1", "sequence": 7, "type": "output", "data": "hi" })
        );
        let cleared = TerminalEvent::Cleared {
            target: EventTarget {
                thread_id: "t1".to_owned(),
                terminal_id: "term-1".to_owned(),
                sequence: None,
            },
            pending_control_sequence: None,
        };
        assert_eq!(
            serde_json::to_value(&cleared).expect("an event"),
            json!({ "threadId": "t1", "terminalId": "term-1", "type": "cleared" })
        );
        assert_eq!(
            output.to_attach_event(),
            TerminalAttachStreamEvent::Event(output.clone())
        );
        let activity = TerminalEvent::Activity {
            target: EventTarget {
                thread_id: "t1".to_owned(),
                terminal_id: "term-1".to_owned(),
                sequence: Some(1),
            },
            has_running_subprocess: false,
            label: "Terminal 1".to_owned(),
            cols: Some(80),
            rows: Some(24),
        };
        assert_eq!(
            activity.to_value(),
            json!({
                "threadId": "t1",
                "terminalId": "term-1",
                "sequence": 1,
                "type": "activity",
                "hasRunningSubprocess": false,
                "label": "Terminal 1",
                "cols": 80,
                "rows": 24
            })
        );
    }

    #[test]
    fn the_parser_state_machine_matches_the_ts_transitions() {
        assert_eq!(
            terminal_sequence_state_after(TERMINAL_SEQUENCE_GROUND, "\u{1b}[31m", 0, 6),
            TERMINAL_SEQUENCE_GROUND
        );
        assert_eq!(
            terminal_sequence_state_after(TERMINAL_SEQUENCE_GROUND, "\u{1b}[", 0, 2),
            SEQUENCE_CSI
        );
        assert_eq!(
            terminal_sequence_state_after(TERMINAL_SEQUENCE_GROUND, "plain", 0, 5),
            TERMINAL_SEQUENCE_GROUND
        );
        assert_eq!(terminal_sequence_end(SEQUENCE_CSI, "\u{1b}[31mx"), 5);
        assert_eq!(
            terminal_sequence_end(TERMINAL_SEQUENCE_GROUND, "\u{1b}[31m"),
            0
        );
    }

    #[test]
    fn retained_history_never_splits_a_code_point() {
        let history = "a\u{4e2d}b";
        for max_bytes in 1..=history.len() {
            let retained = retained_terminal_history(history, max_bytes);
            assert!(retained.is_char_boundary(retained.len()));
            assert!(js_length(&retained) <= js_length(history));
            let bytes = retained.len();
            assert!(bytes <= max_bytes, "case {max_bytes} kept {bytes}");
        }
        assert_eq!(retained_terminal_history(history, 0), "");
        assert_eq!(retained_terminal_history(history, 100), history);
        assert_eq!(retained_terminal_history(history, 4), "\u{4e2d}b");
    }

    #[test]
    fn a_cut_inside_a_sequence_reports_its_parser_state() {
        let history = "\u{1b}[31\u{4e2d}";
        let retained = retain_terminal_snapshot_history(history, 4);
        // The retained prefix is an unfinished CSI, so the client skips its continuation.
        assert_eq!(retained.history, "", "case a cut inside a CSI");
        assert_eq!(retained.history_sequence_state, Some(SEQUENCE_CSI));
        let plain = retain_terminal_snapshot_history("plain text", 5);
        assert_eq!(plain.history, " text");
        assert_eq!(plain.history_sequence_state, None);
    }

    #[test]
    fn chunking_never_splits_a_surrogate_pair() {
        let data = format!(
            "{}{}",
            "x".repeat(TERMINAL_WRITE_MAX_LENGTH - 1),
            "\u{1d306}"
        );
        let chunks = chunk_terminal_write(&data);
        assert_eq!(chunks.len(), 2, "case a split surrogate pair");
        assert!(chunks[0].ends_with('x'));
        assert_eq!(chunks[1], "\u{1d306}");
        assert_eq!(terminal_write_phase(0, 3), Some(WritePhase::Start));
        assert_eq!(terminal_write_phase(1, 3), Some(WritePhase::Continue));
        assert_eq!(terminal_write_phase(2, 3), Some(WritePhase::End));
        assert_eq!(terminal_write_phase(0, 1), None);
    }

    #[test]
    fn the_output_window_charges_an_envelope() {
        assert!(!window_is_full(&[]));
        assert!(window_is_full(&[0; MAX_PENDING_CHUNKS]));
        assert!(window_is_full(&[MAX_PENDING_BYTES]));
        assert!(
            queued_size(&TerminalAttachStreamEvent::Event(TerminalEvent::Closed {
                target: EventTarget {
                    thread_id: "t1".to_owned(),
                    terminal_id: "term-1".to_owned(),
                    sequence: None,
                },
            })) >= 128
        );
    }
}
