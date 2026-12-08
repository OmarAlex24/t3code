//! `<stateDir>/server-runtime.json`, the record a running server leaves so `t3 pair` and
//! `t3 up` can find it, TS `apps/server/src/serverRuntimeState.ts`.

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use http_body_util::BodyExt;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use t3_shared::pure::atomic_write::write_file_string_atomically;

/// The file's name inside the state directory.
pub const RUNTIME_STATE_FILE: &str = "server-runtime.json";
/// The route `t3 pair` probes to find a server's environment descriptor.
pub const ENVIRONMENT_PROBE_PATH: &str = "/.well-known/t3/environment";
/// How long the environment probe waits, TS `PAIR_PROBE_TIMEOUT`.
pub const PAIR_PROBE_TIMEOUT: Duration = Duration::from_millis(2_500);
/// The runtime record's schema version.
pub const RUNTIME_STATE_VERSION: i64 = 1;

/// One running server's runtime record, `PersistedServerRuntimeState`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeState {
    /// Always `1`: a record from another version is not this server's.
    pub version: i64,
    /// The server's process id.
    pub pid: i32,
    /// The host the server binds to, absent when it was left unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Whether the server refuses clients outside its network, TS `privateNetworkOnly`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_network_only: Option<bool>,
    /// The listening port.
    pub port: u16,
    /// The plain HTTP origin clients pair through.
    pub origin: String,
    /// The dev web origin, which single-origin dev servers pair through instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev_url: Option<String>,
    /// When the server started, as an ISO timestamp.
    pub started_at: String,
    /// The server's version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
}

/// Why the runtime record could not be written or read.
#[derive(Debug, thiserror::Error)]
pub enum RuntimeStateError {
    /// The record could not be written, TS `ServerRuntimeStateError` with `persist`.
    #[error("Failed to persist server runtime state at {state_path}: {source}")]
    Persist {
        /// The record's path.
        state_path: PathBuf,
        /// Why the write failed.
        source: std::io::Error,
    },
    /// The record could not be read, TS `ServerRuntimeStateError` with `read`.
    #[error("Failed to read server runtime state at {state_path}: {source}")]
    Read {
        /// The record's path.
        state_path: PathBuf,
        /// Why the read failed.
        source: std::io::Error,
    },
    /// The record is not a `PersistedServerRuntimeState`, TS `ServerRuntimeStateError` with
    /// `decode`.
    #[error("Failed to decode server runtime state at {state_path}: {cause}")]
    Decode {
        /// The record's path.
        state_path: PathBuf,
        /// Why the record does not decode.
        cause: String,
    },
}

impl RuntimeStateError {
    /// The error a failed write raised.
    #[must_use]
    pub fn persist(state_path: PathBuf, source: std::io::Error) -> Self {
        Self::Persist { state_path, source }
    }

    /// The error a failed read raised.
    #[must_use]
    pub fn read(state_path: PathBuf, source: std::io::Error) -> Self {
        Self::Read { state_path, source }
    }

    /// The error a record that does not decode raised.
    #[must_use]
    pub fn decode(state_path: PathBuf, cause: impl Into<String>) -> Self {
        Self::Decode {
            state_path,
            cause: cause.into(),
        }
    }

    /// The operation the error names, for callers that log it.
    #[must_use]
    pub fn operation(&self) -> Operation {
        match self {
            Self::Persist { .. } => Operation::Persist,
            Self::Read { .. } => Operation::Read,
            Self::Decode { .. } => Operation::Decode,
        }
    }
}

/// The operation a `RuntimeStateError` names, TS `ServerRuntimeStateError["operation"]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    /// Writing the record.
    Persist,
    /// Reading the record.
    Read,
    /// Decoding the record.
    Decode,
}

/// The record's path: `<stateDir>/server-runtime.json`.
#[must_use]
pub fn runtime_state_path(state_dir: &Path) -> PathBuf {
    state_dir.join(RUNTIME_STATE_FILE)
}

/// `runtimeOriginForConfig`: a wildcard host reads as loopback, since a wildcard is not a
/// hostname a client can dial.
#[must_use]
pub fn runtime_origin_for_config(host: Option<&str>, port: u16) -> String {
    let hostname = match host.filter(|host| !is_wildcard_host(host)) {
        Some(host) => format_host_for_url(host),
        None => "127.0.0.1".to_owned(),
    };
    format!("http://{hostname}:{port}")
}

/// The record a freshly bound listener leaves behind, `makePersistedServerRuntimeState`.
#[must_use]
pub fn build_runtime_state(host: Option<&str>, port: u16) -> RuntimeState {
    RuntimeState {
        version: RUNTIME_STATE_VERSION,
        pid: std::process::id().cast_signed(),
        host: host.map(str::to_owned),
        private_network_only: None,
        port,
        origin: runtime_origin_for_config(host, port),
        dev_url: None,
        started_at: crate::handlers::now_iso()
            .unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".to_owned()),
        server_version: Some(crate::SERVER_VERSION.to_owned()),
    }
}

/// `persistServerRuntimeState`: one line of JSON, written atomically.
///
/// # Errors
/// [`RuntimeStateError`] when the file could not be written.
pub fn write_runtime_state(path: &Path, state: &RuntimeState) -> Result<(), RuntimeStateError> {
    let encoded = serde_json::to_string(state)
        .map_err(|cause| RuntimeStateError::decode(path.to_path_buf(), cause.to_string()))?;
    write_file_string_atomically(path, &format!("{encoded}\n"))
        .map_err(|source| RuntimeStateError::persist(path.to_path_buf(), source))
}

/// `clearPersistedServerRuntimeState`: removes the record, and never fails a stopping server.
pub fn clear_runtime_state(path: &Path) {
    // A newer server on the same home may already have replaced the record; only our own goes.
    let ours = read_runtime_state(path)
        .ok()
        .flatten()
        .is_some_and(|state| i64::from(state.pid) == i64::from(std::process::id()));
    if ours {
        let _ = std::fs::remove_file(path);
    }
}

/// `readPersistedServerRuntimeState`: `None` for a missing, empty or undecodable record. A
/// caller that must know about a broken record reads it with [`read_runtime_state`] and decides.
#[must_use]
pub fn read_live_runtime_state(path: &Path) -> Option<RuntimeState> {
    read_runtime_state(path)
        .ok()
        .flatten()
        .filter(|state| is_process_alive(state.pid))
}

/// `readPersistedServerRuntimeState`: `None` when the file is missing or blank; an undecodable
/// record is logged and read as absent, the way TS's `catchTags` turns it into `Option.none`.
///
/// # Errors
/// [`RuntimeStateError`] only when the file exists and could not be read.
pub fn read_runtime_state(path: &Path) -> Result<Option<RuntimeState>, RuntimeStateError> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(RuntimeStateError::read(path.to_path_buf(), source)),
    };
    if t3_contracts::js::js_trim(&raw).is_empty() {
        return Ok(None);
    }
    match serde_json::from_str::<RuntimeState>(t3_contracts::js::js_trim_end(&raw)) {
        Ok(state) if state.version == RUNTIME_STATE_VERSION => Ok(Some(state)),
        Ok(state) => Err(RuntimeStateError::decode(
            path.to_path_buf(),
            format!("unsupported runtime state version {}", state.version),
        )),
        Err(cause) => Err(RuntimeStateError::decode(
            path.to_path_buf(),
            cause.to_string(),
        )),
    }
}

/// `isProcessAlive`: signal 0 only probes existence, and `EPERM` still means alive.
#[must_use]
pub fn is_process_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // `kill(pid, 0)` sends no signal; `libc` is not a dependency, so `nix` asks the same question.
    matches!(
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None),
        Ok(()) | Err(nix::errno::Errno::EPERM)
    )
}

/// What `t3 pair` learns from probing an origin, TS `EnvironmentProbeResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnvironmentProbe {
    /// The origin answered with an environment descriptor.
    Descriptor(Value),
    /// The origin never answered, or answered with a gateway error.
    Unreachable,
    /// The origin answered, but not with a T3 Code server.
    NotAT3Server,
}

impl EnvironmentProbe {
    /// Whether the probe found a T3 Code server and its descriptor.
    #[must_use]
    pub fn descriptor(&self) -> Option<&Value> {
        match self {
            Self::Descriptor(descriptor) => Some(descriptor),
            Self::Unreachable | Self::NotAT3Server => None,
        }
    }
}

/// `probeEnvironmentDescriptor`: `GET {baseUrl}/.well-known/t3/environment`, waiting at most
/// [`PAIR_PROBE_TIMEOUT`] for the whole exchange.
///
/// # Errors
/// Never: a probe that cannot reach the origin is the [`EnvironmentProbe::Unreachable`] result.
pub async fn probe_environment(base_url: &str) -> EnvironmentProbe {
    probe_environment_timed(base_url, PAIR_PROBE_TIMEOUT).await
}

/// [`probe_environment`] with an injectable timeout, so the tests can assert the cap without
/// waiting for it.
async fn probe_environment_timed(base_url: &str, timeout: std::time::Duration) -> EnvironmentProbe {
    let Some(url) = probe_url(base_url) else {
        return EnvironmentProbe::Unreachable;
    };
    let Ok(request) = hyper::Request::builder()
        .method(hyper::Method::GET)
        .uri(url)
        .header("accept", "application/json")
        .body(http_body_util::Full::<bytes::Bytes>::new(
            bytes::Bytes::new(),
        ))
    else {
        return EnvironmentProbe::Unreachable;
    };
    let client = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
        .build(hyper_util::client::legacy::connect::HttpConnector::new());
    // The request and the whole body read share one timeout, so a peer that never answers is cut off.
    match tokio::time::timeout(timeout, async {
        let Ok(response) = client.request(request).await else {
            return EnvironmentProbe::Unreachable;
        };
        let status = response.status().as_u16();
        // Gateway errors identify stale proxy mappings that pairing may repair.
        if matches!(status, 502..=504) {
            return EnvironmentProbe::Unreachable;
        }
        if !(200..300).contains(&status) {
            return EnvironmentProbe::NotAT3Server;
        }
        // The body is capped: a peer that never stops talking cannot hold the probe open.
        let body = http_body_util::Limited::new(response.into_body(), MAX_PROBE_BODY_BYTES);
        let Ok(collected) = body.collect().await else {
            return EnvironmentProbe::NotAT3Server;
        };
        let bytes = collected.to_bytes();
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(descriptor) if is_environment_descriptor(&descriptor) => {
                EnvironmentProbe::Descriptor(descriptor)
            }
            _ => EnvironmentProbe::NotAT3Server,
        }
    })
    .await
    {
        Ok(result) => result,
        Err(_) => EnvironmentProbe::Unreachable,
    }
}

/// The cap on a probe's body, so a hostile origin cannot exhaust the pairing probe.
const MAX_PROBE_BODY_BYTES: usize = 64 * 1024;

/// `ExecutionEnvironmentDescriptor`'s required keys, enough to tell a T3 Code server apart from
/// whatever else answers the port.
fn is_environment_descriptor(value: &Value) -> bool {
    value.get("environmentId").and_then(Value::as_str).is_some()
        && value.get("label").and_then(Value::as_str).is_some()
        && value.get("serverVersion").and_then(Value::as_str).is_some()
}

/// The absolute URL of the environment route under `base_url`.
fn probe_url(base_url: &str) -> Option<String> {
    let (scheme, rest) = base_url.split_once("://")?;
    if !matches!(scheme, "http" | "https") {
        return None;
    }
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .filter(|value| !value.is_empty())?;
    Some(format!("{scheme}://{authority}{ENVIRONMENT_PROBE_PATH}"))
}

/// `isWildcardHost` from `hostClassification.ts`.
fn is_wildcard_host(host: &str) -> bool {
    matches!(host.trim(), "0.0.0.0" | "::" | "*")
}

/// `formatHostForUrl`: brackets an IPv6 literal so the origin stays dialable.
fn format_host_for_url(host: &str) -> String {
    let host = host.trim();
    if host.contains(':') && !host.starts_with('[') {
        return format!("[{host}]");
    }
    host.to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A listener that answers every request with `body`, then holds the connection open.
    async fn answering_server(body: Vec<u8>, drip: bool) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("the local address").port();
        let handle = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};

            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = [0u8; 1024];
            let _ = socket.read(&mut buffer).await;
            // A drip promises a body it never finishes sending.
            let (declared, sent) = if drip {
                (body.len() + 64, &body[..])
            } else {
                (body.len(), &body[..])
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {declared}\r\ncontent-type: application/json\r\n\r\n"
            );
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(sent).await;
            if drip {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            }
        });
        (format!("http://127.0.0.1:{port}"), handle)
    }

    #[tokio::test]
    async fn a_dripping_probe_body_fails_within_the_timeout() {
        let (origin, handle) = answering_server(Vec::new(), true).await;
        let started = std::time::Instant::now();
        let probe = probe_environment_timed(&origin, std::time::Duration::from_millis(200)).await;
        assert!(
            matches!(probe, EnvironmentProbe::Unreachable),
            "case a stalled body is unreachable, got {probe:?}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "case the probe gives up on the timeout, took {:?}",
            started.elapsed()
        );
        handle.abort();
    }

    #[tokio::test]
    async fn an_over_cap_probe_body_is_not_a_descriptor() {
        let body = vec![b'x'; MAX_PROBE_BODY_BYTES + 1];
        let (origin, handle) = answering_server(body, false).await;
        let probe = probe_environment(&origin).await;
        assert!(
            probe.descriptor().is_none(),
            "case an over-cap body is refused, got {probe:?}"
        );
        handle.abort();
    }

    #[test]
    fn the_record_round_trips_through_the_state_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = runtime_state_path(dir.path());
        let state = RuntimeState {
            version: RUNTIME_STATE_VERSION,
            pid: std::process::id().cast_signed(),
            host: Some("127.0.0.1".to_owned()),
            private_network_only: Some(true),
            port: 3773,
            origin: String::from("http://127.0.0.1:3773"),
            dev_url: None,
            started_at: String::from("2026-01-01T00:00:00.000Z"),
            server_version: Some(String::from("0.0.0")),
        };
        write_runtime_state(&path, &state).expect("write the record");
        let written = std::fs::read_to_string(&path).expect("read the record");
        assert!(
            written.ends_with('\n'),
            "case one line of JSON, got {written}"
        );
        assert_eq!(
            serde_json::from_str::<Value>(&written).expect("parse the record"),
            json!({
                "version": 1,
                "pid": state.pid,
                "host": "127.0.0.1",
                "privateNetworkOnly": true,
                "port": 3773,
                "origin": "http://127.0.0.1:3773",
                "startedAt": "2026-01-01T00:00:00.000Z",
                "serverVersion": "0.0.0",
            }),
            "case the wire shape"
        );
        assert_eq!(
            read_runtime_state(&path).expect("read").as_ref(),
            Some(&state)
        );

        clear_runtime_state(&path);
        assert!(
            read_runtime_state(&path)
                .expect("read after the clear")
                .is_none(),
            "case the record is gone"
        );
    }

    #[test]
    fn clearing_keeps_a_newer_servers_record() {
        // A server stopping after another one started on the same home must not erase its record.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = runtime_state_path(dir.path());
        let mut newer = build_runtime_state(Some("127.0.0.1"), 3774);
        newer.pid = newer.pid.wrapping_add(1);
        write_runtime_state(&path, &newer).expect("write the newer record");
        clear_runtime_state(&path);
        assert_eq!(
            read_runtime_state(&path).expect("read").as_ref(),
            Some(&newer),
            "case another process's record survives"
        );
    }

    #[test]
    fn a_missing_blank_or_undecodable_record_reads_as_absent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = runtime_state_path(dir.path());
        assert!(
            read_runtime_state(&path)
                .expect("a missing record")
                .is_none(),
            "case a missing file"
        );
        std::fs::write(&path, "   \n").expect("write a blank record");
        assert!(
            read_runtime_state(&path).expect("a blank record").is_none(),
            "case a blank file"
        );
        std::fs::write(&path, r#"{"version":1}"#).expect("write a short record");
        assert!(
            read_runtime_state(&path).is_err(),
            "case a record without the required keys is a decode error"
        );
    }

    #[test]
    fn a_wildcard_host_reads_as_loopback_in_the_origin() {
        assert_eq!(
            runtime_origin_for_config(Some("0.0.0.0"), 3773),
            "http://127.0.0.1:3773",
            "case the wildcard"
        );
        assert_eq!(
            runtime_origin_for_config(Some("::"), 3773),
            "http://127.0.0.1:3773",
            "case the IPv6 wildcard"
        );
        assert_eq!(
            runtime_origin_for_config(Some("::1"), 3773),
            "http://[::1]:3773",
            "case a bracketed IPv6 literal"
        );
        assert_eq!(
            runtime_origin_for_config(None, 3773),
            "http://127.0.0.1:3773",
            "case no host"
        );
    }

    #[tokio::test]
    async fn a_probe_of_a_dead_origin_is_unreachable() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("address").port();
        drop(listener);
        assert_eq!(
            probe_environment(&format!("http://127.0.0.1:{port}")).await,
            EnvironmentProbe::Unreachable,
            "case a closed port"
        );
        assert_eq!(
            probe_environment("not a url").await,
            EnvironmentProbe::Unreachable,
            "case a malformed base URL"
        );
    }

    #[tokio::test]
    async fn a_probe_tells_a_t3_server_apart_from_other_ones() {
        let t3_url = stub(axum::Json(json!({
            "environmentId": "env-1",
            "label": "dev",
            "serverVersion": "1",
        })))
        .await;
        assert_eq!(
            probe_environment(&t3_url)
                .await
                .descriptor()
                .map(|descriptor| descriptor["label"].clone()),
            Some(json!("dev")),
            "case a T3 Code server"
        );

        let other_url = stub(axum::Json(json!({ "hello": "world" }))).await;
        assert_eq!(
            probe_environment(&other_url).await,
            EnvironmentProbe::NotAT3Server,
            "case something else on the port"
        );

        let quiet_url = stub(axum::Json(json!({}))).await;
        assert_eq!(
            probe_environment(&quiet_url).await,
            EnvironmentProbe::NotAT3Server,
            "case a route that answers nothing a T3 Code server would"
        );
    }

    /// Serves one JSON handler on an ephemeral loopback port and returns its origin.
    async fn stub(body: axum::Json<Value>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        let routes = axum::Router::new().route(
            "/.well-known/t3/environment",
            axum::routing::get(move || {
                let body = body.clone();
                async move { body }
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, routes).await;
        });
        format!("http://{address}")
    }
}
