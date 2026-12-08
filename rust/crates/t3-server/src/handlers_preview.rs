//! `preview.*` RPCs: per-server preview session state with contract validation (Wave 4D).

#![allow(clippy::unused_async)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use serde_json::{Map, Value, json};
use t3_rpc::server::{RpcFailure, RpcRouter};

use crate::handlers::{ServerContext, now_iso};

pub const PREVIEW_OPEN: &str = "preview.open";
pub const PREVIEW_RESIZE: &str = "preview.resize";
pub const PREVIEW_ADJUST: &str = "preview.adjust";
pub const PREVIEW_CLOSE: &str = "preview.close";
pub const PREVIEW_LIST: &str = "preview.list";
pub const PREVIEW_CLEAR_PROFILE: &str = "preview.clearProfile";
pub const PREVIEW_REPORT_PROFILES: &str = "preview.reportProfiles";
pub const PREVIEW_REPORT_STATUS: &str = "preview.reportStatus";
pub const PREVIEW_STOP_LOCAL_SERVER: &str = "preview.stopLocalServer";

const MAX_URL_LEN: usize = 2048;
const MIN_VIEWPORT: i64 = 240;
const MAX_VIEWPORT: i64 = 3840;
const MAX_VIEWPORT_AREA: i64 = 3840 * 2160;

#[derive(Debug)]
pub struct PreviewState {
    inner: Mutex<PreviewInner>,
    server_epoch: String,
}

#[derive(Debug)]
struct PreviewInner {
    revision: u64,
    next_tab: u64,
    sessions: BTreeMap<(String, String), Value>,
    profiles: Vec<Value>,
    default_profile_id: Option<String>,
    recording_frame_rate: Option<i64>,
}

impl Default for PreviewState {
    fn default() -> Self {
        Self {
            inner: Mutex::new(PreviewInner {
                revision: 0,
                next_tab: 1,
                sessions: BTreeMap::new(),
                profiles: Vec::new(),
                default_profile_id: None,
                recording_frame_rate: None,
            }),
            server_epoch: crate::bootstrap::uuid_v4().unwrap_or_else(|_| "server-epoch".to_owned()),
        }
    }
}

fn fail(value: Value) -> RpcFailure {
    RpcFailure::Fail(value)
}

fn defect(message: impl Into<String>) -> RpcFailure {
    RpcFailure::Die(Value::String(message.into()))
}

fn object(input: &Value) -> Result<&Map<String, Value>, RpcFailure> {
    input
        .as_object()
        .ok_or_else(|| defect("preview input must be a JSON object"))
}

fn required_string(input: &Value, key: &str, max: usize) -> Result<String, RpcFailure> {
    let value = object(input)?
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| defect(format!("preview input requires a string {key}")))?;
    let trimmed = t3_contracts::js::js_trim(value);
    if trimmed.is_empty() || trimmed != value || value.chars().count() > max {
        return Err(defect(format!("preview input has an invalid {key}")));
    }
    Ok(value.to_owned())
}

/// `Schema.optional(..)`: the key may be absent, never `null`.
fn optional_string(input: &Value, key: &str, max: usize) -> Result<Option<String>, RpcFailure> {
    match object(input)?.get(key) {
        None => Ok(None),
        Some(Value::String(value)) => {
            if value.is_empty()
                || t3_contracts::js::js_trim(value) != value
                || value.chars().count() > max
            {
                Err(defect(format!("preview input has an invalid {key}")))
            } else {
                Ok(Some(value.clone()))
            }
        }
        _ => Err(defect(format!("preview input has an invalid {key}"))),
    }
}

fn invalid_url(input: &str, reason: &str, protocol: Option<&str>) -> RpcFailure {
    let mut error = Map::new();
    error.insert("_tag".to_owned(), json!("PreviewInvalidUrlError"));
    error.insert("inputLength".to_owned(), json!(input.chars().count()));
    error.insert("reason".to_owned(), json!(reason));
    if let Some(protocol) = protocol {
        error.insert("protocol".to_owned(), json!(protocol));
    }
    error.insert(
        "cause".to_owned(),
        json!({ "message": "unsupported preview URL" }),
    );
    fail(Value::Object(error))
}

/// TS `KNOWN_NON_WEB_SCHEMES`, plus `vbscript:`; never a preview, however it is written.
const KNOWN_NON_WEB_SCHEMES: [&str; 15] = [
    "about:",
    "blob:",
    "chrome:",
    "data:",
    "file:",
    "ftp:",
    "javascript:",
    "mailto:",
    "sms:",
    "ssh:",
    "tel:",
    "vbscript:",
    "view-source:",
    "ws:",
    "wss:",
];

fn pattern(source: &str) -> regex::Regex {
    regex::Regex::new(source).expect("the preview URL pattern compiles")
}
static PROTOCOL: LazyLock<regex::Regex> = LazyLock::new(|| pattern(r"^([A-Za-z][A-Za-z\d+.-]*):"));
static LOOPBACK_PREFIX: LazyLock<regex::Regex> =
    LazyLock::new(|| pattern(r"(?i)^(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1?\])(?::|/|$)"));
static BARE_HOST_PORT: LazyLock<regex::Regex> =
    LazyLock::new(|| pattern(r"^[^/?#:@]+:\d+(?:[/?#]|$)"));
static SCHEME_WITH_AUTHORITY: LazyLock<regex::Regex> =
    LazyLock::new(|| pattern(r"(?i)^(?:[a-z][a-z\d+.-]*://|https?:/)"));

/// TS `previewUrlProtocol`: the lowercased scheme with its colon.
fn url_protocol(raw: &str) -> Option<String> {
    PROTOCOL
        .captures(raw)
        .and_then(|captures| captures.get(1))
        .map(|scheme| format!("{}:", scheme.as_str().to_ascii_lowercase()))
}

/// RFC 6761 keeps every `*.localhost` name on loopback; wildcards serve what loopback reaches.
fn previews_on_loopback(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(address)) => address.is_loopback() || address.is_unspecified(),
        Some(url::Host::Ipv6(address)) => address.is_loopback() || address.is_unspecified(),
        None => false,
    }
}

/// TS `normalizePreviewUrl`: a schemeless host becomes `https://`, except loopback, wildcard
/// and `*.localhost` hosts, which become `http://`. Non-web schemes, credentials and control
/// characters never make a URL a browser navigation or a request can be tricked by.
fn normalize_url(raw: &str) -> Result<String, RpcFailure> {
    let trimmed = t3_contracts::js::js_trim(raw);
    if trimmed.is_empty() {
        return Err(invalid_url(raw, "empty", None));
    }
    if trimmed.chars().count() > MAX_URL_LEN || trimmed.chars().any(char::is_control) {
        return Err(invalid_url(raw, "parse", None));
    }
    let explicit = url_protocol(trimmed);
    if let Some(protocol) = explicit
        .as_deref()
        .filter(|protocol| KNOWN_NON_WEB_SCHEMES.contains(protocol))
    {
        return Err(invalid_url(raw, "unsupported-protocol", Some(protocol)));
    }
    let use_http = LOOPBACK_PREFIX.is_match(trimmed);
    let has_explicit_scheme = SCHEME_WITH_AUTHORITY.is_match(trimmed)
        || (matches!(explicit.as_deref(), Some("http:" | "https:"))
            && !BARE_HOST_PORT.is_match(trimmed));
    let candidate = if has_explicit_scheme {
        trimmed.to_owned()
    } else {
        format!("{}://{trimmed}", if use_http { "http" } else { "https" })
    };
    let parsed = url::Url::parse(&candidate)
        .map_err(|_| invalid_url(raw, "parse", url_protocol(&candidate).as_deref()))?;
    let protocol = format!("{}:", parsed.scheme());
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(invalid_url(raw, "unsupported-protocol", Some(&protocol)));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid_url(raw, "parse", Some(&protocol)));
    }
    if !has_explicit_scheme && !use_http && previews_on_loopback(&parsed) {
        // Re-parsed rather than re-schemed, so an explicit :443 survives as an HTTP port.
        return url::Url::parse(&format!("http://{trimmed}"))
            .map(|url| url.to_string())
            .map_err(|_| invalid_url(raw, "parse", Some("http:")));
    }
    Ok(parsed.to_string())
}

fn lookup_error(thread_id: &str, tab_id: &str) -> RpcFailure {
    fail(json!({
        "_tag": "PreviewSessionLookupError",
        "threadId": thread_id,
        "tabId": tab_id,
    }))
}

fn validate_viewport(viewport: &Value) -> Result<(), RpcFailure> {
    let Some(object) = viewport.as_object() else {
        return Err(defect("viewport must be an object"));
    };
    match object.get("_tag").and_then(Value::as_str) {
        Some("fill") => Ok(()),
        Some("freeform" | "preset") => {
            let width = object.get("width").and_then(Value::as_i64);
            let height = object.get("height").and_then(Value::as_i64);
            let Some((width, height)) = width.zip(height) else {
                return Err(defect("viewport dimensions must be integers"));
            };
            if !(MIN_VIEWPORT..=MAX_VIEWPORT).contains(&width)
                || !(MIN_VIEWPORT..=MAX_VIEWPORT).contains(&height)
                || width.saturating_mul(height) > MAX_VIEWPORT_AREA
            {
                return Err(defect(
                    "viewport dimensions are outside the contract bounds",
                ));
            }
            Ok(())
        }
        _ => Err(defect("viewport has an unknown kind")),
    }
}

fn touch(inner: &mut PreviewInner) -> u64 {
    inner.revision = inner.revision.saturating_add(1);
    inner.revision
}

fn with_update(session: &mut Value, revision: u64) {
    if let Some(object) = session.as_object_mut() {
        object.insert(
            "updatedAt".to_owned(),
            json!(now_iso().unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".to_owned())),
        );
        object.insert("revision".to_owned(), json!(revision));
    }
}

fn get_session<'a>(
    inner: &'a mut PreviewInner,
    thread_id: &str,
    tab_id: &str,
) -> Result<&'a mut Value, RpcFailure> {
    inner
        .sessions
        .get_mut(&(thread_id.to_owned(), tab_id.to_owned()))
        .ok_or_else(|| lookup_error(thread_id, tab_id))
}

fn copy_optional(input: &Value, snapshot: &mut Map<String, Value>, keys: &[&str]) {
    for key in keys {
        if let Some(value) = input.get(*key) {
            snapshot.insert((*key).to_owned(), value.clone());
        }
    }
}

async fn open(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let thread_id = required_string(&input, "threadId", 256)?;
    let url = optional_string(&input, "url", MAX_URL_LEN)?
        .map(|raw| normalize_url(&raw))
        .transpose()?;
    if let Some(viewport) = input.get("viewport") {
        validate_viewport(viewport)?;
    }
    let mut inner = ctx
        .preview_state
        .inner
        .lock()
        .map_err(|_| defect("preview state poisoned"))?;
    let tab_id = format!("tab-{}", inner.next_tab);
    inner.next_tab = inner.next_tab.saturating_add(1);
    let revision = touch(&mut inner);
    let nav_status = match &url {
        Some(url) => json!({ "_tag": "Success", "url": url, "title": "" }),
        None => json!({ "_tag": "Idle" }),
    };
    let mut snapshot = Map::new();
    snapshot.insert("threadId".to_owned(), json!(thread_id));
    snapshot.insert("tabId".to_owned(), json!(tab_id));
    snapshot.insert("navStatus".to_owned(), nav_status);
    snapshot.insert("canGoBack".to_owned(), json!(false));
    snapshot.insert("canGoForward".to_owned(), json!(false));
    copy_optional(
        &input,
        &mut snapshot,
        &[
            "viewport",
            "profileId",
            "runtime",
            "colorScheme",
            "zoomFactor",
            "reveal",
        ],
    );
    snapshot.insert(
        "updatedAt".to_owned(),
        json!(now_iso().map_err(|error| defect(error.to_string()))?),
    );
    snapshot.insert("revision".to_owned(), json!(revision));
    let snapshot = Value::Object(snapshot);
    let key = (
        snapshot["threadId"].as_str().unwrap_or_default().to_owned(),
        snapshot["tabId"].as_str().unwrap_or_default().to_owned(),
    );
    inner.sessions.insert(key, snapshot.clone());
    Ok(snapshot)
}

async fn resize(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let thread_id = required_string(&input, "threadId", 256)?;
    let tab_id = required_string(&input, "tabId", 128)?;
    let viewport = input
        .get("viewport")
        .cloned()
        .ok_or_else(|| defect("resize requires viewport"))?;
    validate_viewport(&viewport)?;
    let mut inner = ctx
        .preview_state
        .inner
        .lock()
        .map_err(|_| defect("preview state poisoned"))?;
    let revision = touch(&mut inner);
    let session = get_session(&mut inner, &thread_id, &tab_id)?;
    if let Some(object) = session.as_object_mut() {
        object.insert("viewport".to_owned(), viewport);
    }
    with_update(session, revision);
    Ok(session.clone())
}

async fn adjust(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let thread_id = required_string(&input, "threadId", 256)?;
    let tab_id = required_string(&input, "tabId", 128)?;
    if let Some(clear) = input.get("clear")
        && !matches!(clear.as_str(), Some("cookies" | "cache"))
    {
        return Err(defect("clear must be cookies or cache"));
    }
    let mut inner = ctx
        .preview_state
        .inner
        .lock()
        .map_err(|_| defect("preview state poisoned"))?;
    let revision = touch(&mut inner);
    let session = get_session(&mut inner, &thread_id, &tab_id)?;
    if let Some(object) = session.as_object_mut() {
        for key in ["colorScheme", "zoomFactor"] {
            if let Some(value) = input.get(key) {
                object.insert(key.to_owned(), value.clone());
            }
        }
    }
    with_update(session, revision);
    Ok(session.clone())
}

async fn close(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let thread_id = required_string(&input, "threadId", 256)?;
    let tab_id = optional_string(&input, "tabId", 128)?;
    let mut inner = ctx
        .preview_state
        .inner
        .lock()
        .map_err(|_| defect("preview state poisoned"))?;
    touch(&mut inner);
    match tab_id {
        Some(tab_id) => {
            inner.sessions.remove(&(thread_id, tab_id));
        }
        None => inner.sessions.retain(|(thread, _), _| thread != &thread_id),
    }
    Ok(Value::Null)
}

async fn list(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let thread_id = required_string(&input, "threadId", 256)?;
    let inner = ctx
        .preview_state
        .inner
        .lock()
        .map_err(|_| defect("preview state poisoned"))?;
    let sessions = inner
        .sessions
        .iter()
        .filter(|((thread, _), _)| thread == &thread_id)
        .map(|(_, session)| session.clone())
        .collect::<Vec<_>>();
    Ok(json!({
        "sessions": sessions,
        "serverEpoch": ctx.preview_state.server_epoch,
        "revision": inner.revision,
    }))
}

async fn report_status(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let thread_id = required_string(&input, "threadId", 256)?;
    let tab_id = required_string(&input, "tabId", 128)?;
    if !input.get("navStatus").is_some_and(Value::is_object) {
        return Err(defect("reportStatus requires navStatus"));
    }
    let mut inner = ctx
        .preview_state
        .inner
        .lock()
        .map_err(|_| defect("preview state poisoned"))?;
    let revision = touch(&mut inner);
    let session = get_session(&mut inner, &thread_id, &tab_id)?;
    if let Some(object) = session.as_object_mut() {
        object.insert("navStatus".to_owned(), input["navStatus"].clone());
        object.insert(
            "canGoBack".to_owned(),
            json!(
                input
                    .get("canGoBack")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            ),
        );
        object.insert(
            "canGoForward".to_owned(),
            json!(
                input
                    .get("canGoForward")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            ),
        );
    }
    with_update(session, revision);
    Ok(Value::Null)
}

async fn report_profiles(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let profiles = input
        .get("profiles")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| defect("reportProfiles requires a profiles array"))?;
    if profiles.len() > 32 {
        return Err(defect("too many browser profiles"));
    }
    let default_profile_id = required_string(&input, "defaultProfileId", 128)?;
    let mut inner = ctx
        .preview_state
        .inner
        .lock()
        .map_err(|_| defect("preview state poisoned"))?;
    touch(&mut inner);
    inner.profiles = profiles;
    inner.default_profile_id = Some(default_profile_id);
    inner.recording_frame_rate = input.get("recordingFrameRate").and_then(Value::as_i64);
    Ok(Value::Null)
}

async fn clear_profile(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let profile_id = required_string(&input, "profileId", 128)?;
    let mut inner = ctx
        .preview_state
        .inner
        .lock()
        .map_err(|_| defect("preview state poisoned"))?;
    touch(&mut inner);
    inner
        .profiles
        .retain(|profile| profile.get("id").and_then(Value::as_str) != Some(profile_id.as_str()));
    if inner.default_profile_id.as_deref() == Some(profile_id.as_str()) {
        inner.default_profile_id = None;
    }
    Ok(Value::Null)
}

const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(3);
const STOP_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

/// The PIDs `ss -H -ltnp` reports listening on TCP `port`. The port comes from the local-address
/// column (the text after its last `:`), so `:80` never matches `:8080` or a peer column.
fn listening_pids(ss_output: &str, port: i64) -> Vec<i32> {
    let mut pids = Vec::new();
    for line in ss_output.lines() {
        let columns: Vec<&str> = line.split_whitespace().collect();
        let Some(local) = columns.get(3) else {
            continue;
        };
        let local_port = local.rsplit_once(':').map(|(_, port)| port);
        if local_port.and_then(|text| text.parse::<i64>().ok()) != Some(port) {
            continue;
        }
        for process in columns.iter().skip(5) {
            for part in process.split("pid=").skip(1) {
                let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
                if let Ok(pid) = digits.parse::<i32>() {
                    pids.push(pid);
                }
            }
        }
    }
    pids
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProcessRow {
    ppid: i32,
    pgid: i32,
}

/// TS `parseProcessTable` over `ps -A -o pid=,ppid=,pgid=`.
fn parse_process_table(raw: &str) -> HashMap<i32, ProcessRow> {
    raw.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().map(str::parse::<i32>);
            let (Some(Ok(process)), Some(Ok(parent)), Some(Ok(group))) =
                (fields.next(), fields.next(), fields.next())
            else {
                return None;
            };
            Some((
                process,
                ProcessRow {
                    ppid: parent,
                    pgid: group,
                },
            ))
        })
        .collect()
}

fn command_stdout(program: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).ok())
        .flatten()
}

fn read_process_table() -> Option<HashMap<i32, ProcessRow>> {
    command_stdout("ps", &["-A", "-o", "pid=,ppid=,pgid="]).map(|raw| parse_process_table(&raw))
}

/// The ancestors of `pid`, nearest first, bounded so a cyclic table cannot loop.
fn ancestors(table: &HashMap<i32, ProcessRow>, pid: i32) -> Vec<i32> {
    let mut chain = Vec::new();
    let mut current = table.get(&pid).map(|row| row.ppid);
    while let Some(parent) = current.filter(|parent| *parent > 1 && !chain.contains(parent)) {
        chain.push(parent);
        if chain.len() > table.len() {
            break;
        }
        current = table.get(&parent).map(|row| row.ppid);
    }
    chain
}

/// Whether this server owns `pid`: one of its own descendants (a terminal shell's or an agent's
/// job), never this server itself. A client-supplied pid outside that tree is never signaled.
fn owned_by_server(table: &HashMap<i32, ProcessRow>, pid: i32, server_pid: i32) -> bool {
    pid != server_pid && ancestors(table, pid).contains(&server_pid)
}

/// TS `stoppableProcessGroup`: the group stopping `pid` signals, or `None` when that group also
/// holds this server, one of its ancestors, or a process it spawned directly (terminal shells
/// and agent CLIs), so signaling it would take those down too.
fn stoppable_group(table: &HashMap<i32, ProcessRow>, pid: i32, server_pid: i32) -> Option<i32> {
    let group = table.get(&pid)?.pgid;
    if group <= 1 {
        return None;
    }
    let mut guarded: HashSet<i32> = ancestors(table, server_pid).into_iter().collect();
    guarded.insert(server_pid);
    let shared = table.iter().any(|(member, row)| {
        row.pgid == group && (guarded.contains(member) || row.ppid == server_pid)
    });
    (!shared).then_some(group)
}

fn stop_error(reason: &str) -> RpcFailure {
    fail(json!({ "_tag": "PreviewStopLocalServerError", "reason": reason }))
}

fn positive_int(input: &Value, key: &str, max: i64) -> Result<i64, RpcFailure> {
    object(input)?
        .get(key)
        .and_then(Value::as_i64)
        .filter(|value| (1..=max).contains(value))
        .ok_or_else(|| defect(format!("stopLocalServer requires a valid {key}")))
}

/// TS `signalUntilStopped`: only a server this server owns, listening on the named port, is
/// stopped, by signaling its own process group: SIGTERM, then SIGKILL past the grace period
/// while one of the group's original members is still in it.
#[cfg(unix)]
async fn stop_local_server(input: Value) -> Result<Value, RpcFailure> {
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;

    let pid = positive_int(&input, "pid", i64::from(i32::MAX))?;
    let port = positive_int(&input, "port", 65_535)?;
    let pid = i32::try_from(pid).map_err(|_| stop_error("not-found"))?;
    let server_pid = i32::try_from(std::process::id()).map_err(|_| stop_error("signal-failed"))?;
    if pid == server_pid {
        return Err(stop_error("shared-group"));
    }
    let listening = tokio::task::spawn_blocking(move || {
        command_stdout("ss", &["-H", "-ltnp"]).map(|raw| listening_pids(&raw, port))
    })
    .await
    .ok()
    .flatten()
    .ok_or_else(|| stop_error("signal-failed"))?;
    if !listening.contains(&pid) {
        return Err(stop_error("not-found"));
    }
    let table = tokio::task::spawn_blocking(read_process_table)
        .await
        .ok()
        .flatten()
        .ok_or_else(|| stop_error("signal-failed"))?;
    // It exited after the scan, so there is nothing left to stop.
    if !table.contains_key(&pid) {
        return Ok(Value::Null);
    }
    if !owned_by_server(&table, pid, server_pid) {
        return Err(stop_error("not-found"));
    }
    let group =
        stoppable_group(&table, pid, server_pid).ok_or_else(|| stop_error("shared-group"))?;
    let signal = |signal: Signal| match killpg(Pid::from_raw(group), signal) {
        Ok(()) => Ok(true),
        Err(nix::errno::Errno::ESRCH) => Ok(false),
        Err(_) => Err(stop_error("signal-failed")),
    };
    if !signal(Signal::SIGTERM)? {
        return Ok(Value::Null);
    }
    let members: Vec<i32> = table
        .iter()
        .filter(|(_, row)| row.pgid == group)
        .map(|(member, _)| *member)
        .collect();
    let deadline = tokio::time::Instant::now() + STOP_GRACE;
    while tokio::time::Instant::now() < deadline {
        tokio::time::sleep(STOP_POLL_INTERVAL).await;
        let running = tokio::task::spawn_blocking(read_process_table)
            .await
            .ok()
            .flatten()
            .is_some_and(|current| {
                members
                    .iter()
                    .any(|member| current.get(member).is_some_and(|row| row.pgid == group))
            });
        if !running {
            return Ok(Value::Null);
        }
    }
    signal(Signal::SIGKILL)?;
    Ok(Value::Null)
}

#[cfg(not(unix))]
async fn stop_local_server(_input: Value) -> Result<Value, RpcFailure> {
    Err(stop_error("unsupported"))
}

/// Adds the nine `preview.*` methods to `router`.
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let open_ctx = Arc::clone(ctx);
    let resize_ctx = Arc::clone(ctx);
    let adjust_ctx = Arc::clone(ctx);
    let close_ctx = Arc::clone(ctx);
    let list_ctx = Arc::clone(ctx);
    let report_status_ctx = Arc::clone(ctx);
    let report_profiles_ctx = Arc::clone(ctx);
    let clear_profile_ctx = Arc::clone(ctx);
    router
        .typed_unary(PREVIEW_OPEN, move |_context, input: Value| {
            open(Arc::clone(&open_ctx), input)
        })
        .typed_unary(PREVIEW_RESIZE, move |_context, input: Value| {
            resize(Arc::clone(&resize_ctx), input)
        })
        .typed_unary(PREVIEW_ADJUST, move |_context, input: Value| {
            adjust(Arc::clone(&adjust_ctx), input)
        })
        .typed_unary(PREVIEW_CLOSE, move |_context, input: Value| {
            close(Arc::clone(&close_ctx), input)
        })
        .typed_unary(PREVIEW_LIST, move |_context, input: Value| {
            list(Arc::clone(&list_ctx), input)
        })
        .typed_unary(PREVIEW_CLEAR_PROFILE, move |_context, input: Value| {
            clear_profile(Arc::clone(&clear_profile_ctx), input)
        })
        .typed_unary(PREVIEW_REPORT_PROFILES, move |_context, input: Value| {
            report_profiles(Arc::clone(&report_profiles_ctx), input)
        })
        .typed_unary(PREVIEW_REPORT_STATUS, move |_context, input: Value| {
            report_status(Arc::clone(&report_status_ctx), input)
        })
        .typed_unary(
            PREVIEW_STOP_LOCAL_SERVER,
            move |_context, input: Value| async move { stop_local_server(input).await },
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SS: &str = "LISTEN 0 128 127.0.0.1:8080 0.0.0.0:* users:((\"node\",pid=41,fd=20))\nLISTEN 0 128 [::]:80 [::]:* users:((\"nginx\",pid=7,fd=6),(\"nginx\",pid=8,fd=6))\nESTAB 0 0 127.0.0.1:5000 127.0.0.1:80 users:((\"curl\",pid=99,fd=3))\n";

    #[test]
    fn listening_pids_read_the_local_address_column() {
        assert_eq!(listening_pids(SS, 8080), vec![41]);
        assert_eq!(
            listening_pids(SS, 80),
            vec![7, 8],
            "the peer column matched"
        );
        assert!(listening_pids(SS, 808).is_empty(), "a port prefix matched");
        assert!(listening_pids(SS, 5000).iter().all(|pid| *pid == 99));
    }

    fn table(rows: &[(i32, i32, i32)]) -> HashMap<i32, ProcessRow> {
        rows.iter()
            .map(|&(pid, ppid, pgid)| (pid, ProcessRow { ppid, pgid }))
            .collect()
    }

    #[test]
    fn only_owned_jobs_in_their_own_group_are_stoppable() {
        // init(1) → launcher(10) → server(100) → shell(200) → job(300, own group)
        //                                          shell(200) → inline(400, shell's group)
        // init(1) → stranger(500)
        let processes = table(&[
            (10, 1, 10),
            (100, 10, 10),
            (200, 100, 200),
            (300, 200, 300),
            (400, 200, 200),
            (500, 1, 500),
        ]);
        assert!(owned_by_server(&processes, 300, 100));
        assert!(
            !owned_by_server(&processes, 500, 100),
            "a stranger was owned"
        );
        assert!(
            !owned_by_server(&processes, 100, 100),
            "the server owned itself"
        );
        assert_eq!(stoppable_group(&processes, 300, 100), Some(300));
        assert_eq!(
            stoppable_group(&processes, 400, 100),
            None,
            "a terminal shell's group was stoppable"
        );
        assert_eq!(stoppable_group(&processes, 100, 100), None);
        assert_eq!(
            parse_process_table("  1 0 1\n 42 1 42\nbad line\n"),
            table(&[(1, 0, 1), (42, 1, 42)])
        );
    }

    #[test]
    fn preview_urls_follow_the_ts_normalizer() {
        for (input, expected) in [
            ("example.com", "https://example.com/"),
            ("localhost", "http://localhost/"),
            ("[::1]:3000", "http://[::1]:3000/"),
            ("foo.localhost:443", "http://foo.localhost:443/"),
            ("https:/example.com", "https://example.com/"),
        ] {
            assert_eq!(
                normalize_url(input).ok().as_deref(),
                Some(expected),
                "{input}"
            );
        }
        for input in [
            "javascript:123",
            "data:80/foo",
            "vbscript:x",
            "file:///etc",
            "ws://a",
        ] {
            assert!(normalize_url(input).is_err(), "{input} accepted");
        }
    }
}
