//! `preview.*` RPCs: per-server preview session state with contract validation (Wave 4D).

#![allow(clippy::unused_async)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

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

fn optional_string(input: &Value, key: &str, max: usize) -> Result<Option<String>, RpcFailure> {
    match object(input)?.get(key) {
        None | Some(Value::Null) => Ok(None),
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

/// TS `normalizePreviewUrl`: schemeless hosts become `http://`; credentials and control
/// characters never make a URL that a browser navigation or a request can be tricked by.
fn normalize_url(raw: &str) -> Result<String, RpcFailure> {
    if raw.is_empty() {
        return Err(invalid_url(raw, "empty", None));
    }
    if raw.chars().count() > MAX_URL_LEN || raw.chars().any(char::is_control) {
        return Err(invalid_url(raw, "parse", None));
    }
    let candidate = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("http://{raw}")
    };
    let parsed = url::Url::parse(&candidate)
        .map_err(|_| invalid_url(raw, "parse", candidate.split(':').next()))?;
    if parsed.username() != "" || parsed.password().is_some() {
        return Err(invalid_url(raw, "parse", Some(parsed.scheme())));
    }
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(invalid_url(
            raw,
            "unsupported-protocol",
            Some(parsed.scheme()),
        ));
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

/// The PID listening on `port`, parsed from `ss`; no shell interpolation is involved.
fn pid_for_port(port: i64) -> Option<i32> {
    let output = std::process::Command::new("ss")
        .args(["-H", "-ltnp"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    let needle = format!(":{port} ");
    stdout.lines().find_map(|line| {
        if !line.contains(&needle) {
            return None;
        }
        let pid_position = line.find("pid=")? + 4;
        line[pid_position..]
            .split(|character: char| !character.is_ascii_digit())
            .next()?
            .parse::<i32>()
            .ok()
    })
}

async fn stop_local_server(input: Value) -> Result<Value, RpcFailure> {
    let pid = input.get("pid").and_then(Value::as_i64).unwrap_or(0);
    let port = input.get("port").and_then(Value::as_i64).unwrap_or(0);
    let error = |reason: &str| {
        fail(json!({
            "_tag": "PreviewStopLocalServerError",
            "reason": reason,
        }))
    };
    if pid <= 0 || pid > i64::from(i32::MAX) || !(1..65536).contains(&port) {
        return Err(defect("stopLocalServer requires positive pid and port"));
    }
    let Ok(pid_i32) = i32::try_from(pid) else {
        return Err(error("not-found"));
    };
    if pid_for_port(port) != Some(pid_i32) {
        return Err(error("not-found"));
    }
    #[cfg(unix)]
    {
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid_i32),
            nix::sys::signal::Signal::SIGTERM,
        )
        .map_err(|_| error("signal-failed"))?;
        Ok(Value::Null)
    }
    #[cfg(not(unix))]
    Err(error("unsupported"))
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
